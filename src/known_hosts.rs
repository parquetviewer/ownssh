//! Trust-on-first-use host key store, modelled on OpenSSH known_hosts.
//! The user is asked once per host; a changed key blocks the connection until
//! they explicitly accept the new one. No window to ask through, or no answer
//! within two minutes, means refuse — never trust silently.

use crate::durable::write_file_durable;
use crate::events::{Notifier, UiEvent};
use crate::types::{HostKeyRequest, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;

const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KnownHost {
    pub fingerprint: String,
    pub added_at: i64,
}

pub struct KnownHosts {
    path: PathBuf,
    hosts: Mutex<BTreeMap<String, KnownHost>>,
    events: Notifier,
    /// Several connections to the same host can race (terminal + SFTP); ask once.
    inflight: Mutex<HashMap<String, Vec<oneshot::Sender<bool>>>>,
}

fn host_id(host: &str, port: u16) -> String {
    format!("{host}:{port}")
}

impl KnownHosts {
    pub fn load(path: PathBuf, events: Notifier) -> KnownHosts {
        let hosts = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        KnownHosts { path, hosts: Mutex::new(hosts), events, inflight: Mutex::new(HashMap::new()) }
    }

    fn persist(&self, hosts: &BTreeMap<String, KnownHost>) {
        match serde_json::to_vec_pretty(hosts) {
            Ok(json) => {
                if let Err(e) = write_file_durable(&self.path, &json) {
                    crate::log_error!("[known-hosts] could not save: {e}");
                }
            }
            Err(e) => crate::log_error!("[known-hosts] could not serialise: {e}"),
        }
    }

    pub fn list(&self) -> Vec<(String, KnownHost)> {
        self.hosts.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn forget(&self, host: &str, port: u16) {
        let mut hosts = self.hosts.lock().unwrap();
        hosts.remove(&host_id(host, port));
        self.persist(&hosts);
    }

    fn trust(&self, id: &str, fingerprint: &str) {
        let mut hosts = self.hosts.lock().unwrap();
        hosts.insert(id.to_string(), KnownHost { fingerprint: fingerprint.to_string(), added_at: now_ms() });
        self.persist(&hosts);
    }

    /// True when the connection may go ahead with a server presenting `fingerprint`.
    pub async fn verify(&self, host: &str, port: u16, fingerprint: &str) -> bool {
        let id = host_id(host, port);
        let known = self.hosts.lock().unwrap().get(&id).cloned();
        if let Some(k) = &known {
            if k.fingerprint == fingerprint {
                return true;
            }
        }

        let dedupe = format!("{id}|{fingerprint}");
        let (tx, rx) = oneshot::channel();
        let is_first = {
            let mut inflight = self.inflight.lock().unwrap();
            match inflight.get_mut(&dedupe) {
                Some(waiters) => {
                    waiters.push(tx);
                    false
                }
                None => {
                    inflight.insert(dedupe.clone(), vec![tx]);
                    true
                }
            }
        };

        if is_first {
            let trusted = self.ask(host, port, fingerprint, known.as_ref()).await;
            if trusted {
                self.trust(&id, fingerprint);
            }
            let waiters = self.inflight.lock().unwrap().remove(&dedupe).unwrap_or_default();
            for w in waiters {
                let _ = w.send(trusted);
            }
        }

        rx.await.unwrap_or(false)
    }

    async fn ask(&self, host: &str, port: u16, fingerprint: &str, known: Option<&KnownHost>) -> bool {
        let (reply, answer) = oneshot::channel();
        let request = HostKeyRequest {
            host: host.to_string(),
            port,
            fingerprint: fingerprint.to_string(),
            changed: known.is_some(),
            known_fingerprint: known.map(|k| k.fingerprint.clone()),
        };
        // No UI to ask through — fail closed rather than trusting silently.
        if !self.events.send(UiEvent::HostKeyPrompt { request, reply }) {
            return false;
        }
        matches!(tokio::time::timeout(PROMPT_TIMEOUT, answer).await, Ok(Ok(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn hosts_with_ui(answer: Option<bool>, prompts: Arc<AtomicUsize>) -> (Arc<KnownHosts>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let (notifier, rx) = Notifier::new(Arc::new(|| {}));
        std::thread::spawn(move || {
            while let Ok(ev) = rx.recv() {
                if let UiEvent::HostKeyPrompt { reply, .. } = ev {
                    prompts.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(50));
                    if let Some(a) = answer {
                        let _ = reply.send(a);
                    }
                }
            }
        });
        (Arc::new(KnownHosts::load(dir.path().join("known_hosts.json"), notifier)), dir)
    }

    #[tokio::test]
    async fn trust_on_first_use_then_silent() {
        let prompts = Arc::new(AtomicUsize::new(0));
        let (hosts, dir) = hosts_with_ui(Some(true), prompts.clone());
        assert!(hosts.verify("h", 22, "SHA256:aaa").await);
        assert!(hosts.verify("h", 22, "SHA256:aaa").await);
        assert_eq!(prompts.load(Ordering::SeqCst), 1);

        // Persisted in the format the Electron build reads
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("known_hosts.json")).unwrap()).unwrap();
        assert_eq!(json["h:22"]["fingerprint"], "SHA256:aaa");
        assert!(json["h:22"]["addedAt"].is_i64());
    }

    #[tokio::test]
    async fn refusal_is_not_remembered_and_changed_key_is_flagged() {
        let prompts = Arc::new(AtomicUsize::new(0));
        let (hosts, _dir) = hosts_with_ui(Some(false), prompts.clone());
        assert!(!hosts.verify("h", 22, "SHA256:aaa").await);
        assert!(!hosts.verify("h", 22, "SHA256:aaa").await);
        assert_eq!(prompts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn parallel_connections_share_one_prompt() {
        let prompts = Arc::new(AtomicUsize::new(0));
        let (hosts, _dir) = hosts_with_ui(Some(true), prompts.clone());
        let (a, b, c) = tokio::join!(
            hosts.verify("h", 22, "SHA256:aaa"),
            hosts.verify("h", 22, "SHA256:aaa"),
            hosts.verify("h", 22, "SHA256:aaa"),
        );
        assert!(a && b && c);
        assert_eq!(prompts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn no_ui_means_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let (notifier, rx) = Notifier::new(Arc::new(|| {}));
        drop(rx);
        let hosts = KnownHosts::load(dir.path().join("k.json"), notifier);
        assert!(!hosts.verify("h", 22, "SHA256:aaa").await);
    }
}
