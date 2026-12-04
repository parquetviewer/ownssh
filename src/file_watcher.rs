//! Open a remote file locally, watch it, and tell the UI when it is saved so the
//! change can be pushed back — atomically, never a half-written file on the server.

use crate::events::{Notifier, UiEvent};
use crate::local_fs::{ProgressFn, to_display_path};
use crate::sftp::{Resume, SftpPool, download_file, part_path, remote_base, replace_file, upload_file};
use crate::types::{Progress, ServerConfig};
use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::task::JoinHandle;

const UPLOAD_ATTEMPTS: u32 = 3;
const POLL: Duration = Duration::from_millis(700);
const SETTLE: Duration = Duration::from_millis(500);

struct Watched {
    task: JoinHandle<()>,
    created: Instant,
}

pub struct FileWatcher {
    events: Notifier,
    watched: Mutex<HashMap<PathBuf, Watched>>,
    // Opens still downloading, so that a double click does not fetch the same
    // file twice into the same local path.
    opening: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("ownssh");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl FileWatcher {
    pub fn new(events: Notifier) -> FileWatcher {
        FileWatcher { events, watched: Mutex::new(HashMap::new()), opening: Mutex::new(HashMap::new()) }
    }

    /// Downloads the file into a temp folder and starts watching it.
    pub async fn open_remote_file(
        &self,
        pool: &SftpPool,
        server: &ServerConfig,
        remote_path: &str,
        on_progress: Option<ProgressFn>,
    ) -> Result<PathBuf> {
        let key = format!("{}|{remote_path}", server.id);
        let gate = self.opening.lock().unwrap().entry(key).or_default().clone();
        let started = Instant::now();
        let _turn = gate.lock().await;

        let filename = remote_base(remote_path);
        let safe_host: String = server.host.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let dir = temp_dir().join(safe_host);
        std::fs::create_dir_all(&dir)?;
        let local = dir.join(&filename);

        // A second click that waited on the first reuses its download
        if self.watched.lock().unwrap().get(&local).is_some_and(|w| w.created > started) {
            return Ok(local);
        }

        // Before the download, not after: a watcher left over from the last open
        // would take our own write for an edit and offer to upload it back.
        self.stop_watching(&local);

        let (from, to) = (remote_path.to_string(), local.clone());
        // Shared by the attempts, so a reconnect carries on from where the last one got to
        let resume = Resume::default();
        let on_retry = {
            let (progress, resume) = (on_progress.clone(), resume.clone());
            move |n: usize, of: usize| {
                if let Some(p) = &progress {
                    let done = resume.at();
                    p(Progress { transferred: done, total: done.max(1), current_file: format!("Connection lost — reconnecting ({n}/{of})…") });
                }
            }
        };
        let result = pool
            .with_sftp_resilient(server, on_retry, |sftp| {
                let (from, to, progress, resume) = (from.clone(), to.clone(), on_progress.clone(), resume.clone());
                async move {
                    let total = sftp.metadata(from.clone()).await.map(|m| m.len()).unwrap_or(0);
                    let mut done = 0u64;
                    download_file(&sftp, &from, &to, &resume, &mut |n| {
                        done += n;
                        if let Some(p) = &progress {
                            p(Progress { transferred: done, total: total.max(done), current_file: String::new() });
                        }
                    })
                    .await
                }
            })
            .await;
        if result.is_err() {
            let _ = std::fs::remove_file(part_path(&local));
        }
        result?;

        self.watch(&local, remote_path, server);
        Ok(local)
    }

    fn watch(&self, local: &Path, remote_path: &str, server: &ServerConfig) {
        let (local_path, remote_path, server) = (local.to_path_buf(), remote_path.to_string(), server.clone());
        let events = self.events.clone();
        let task = tokio::spawn({
            let local_path = local_path.clone();
            async move {
                let mut last = mtime(&local_path);
                loop {
                    tokio::time::sleep(POLL).await;
                    let now = mtime(&local_path);
                    if now.is_none() || now == last {
                        continue;
                    }
                    // Editors write in bursts; report once the file has stopped changing
                    tokio::time::sleep(SETTLE).await;
                    let settled = mtime(&local_path);
                    if settled != now {
                        continue;
                    }
                    last = settled;
                    events.send(UiEvent::FileChanged {
                        local_path: local_path.clone(),
                        remote_path: remote_path.clone(),
                        server: server.clone(),
                    });
                }
            }
        });
        self.watched.lock().unwrap().insert(local_path, Watched { task, created: Instant::now() });
    }

    /// Stops watching. The local copy is kept — the user may still have it open.
    pub fn stop_watching(&self, local: &Path) {
        if let Some(w) = self.watched.lock().unwrap().remove(local) {
            w.task.abort();
        }
    }

    /// Called on quit: stop watching and remove the downloaded temp copies.
    pub fn cleanup_all(&self) {
        for (path, w) in self.watched.lock().unwrap().drain() {
            w.task.abort();
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Upload to a temporary name, then move it over the original.
pub async fn upload_file_atomic(pool: &SftpPool, server: &ServerConfig, local: &Path, remote: &str) -> Result<()> {
    let tmp_remote = format!("{remote}.ownssh-tmp");
    let mut last_error = None;
    // Kept across attempts: a retry goes on from what the server already confirmed
    let resume = Resume::default();

    for attempt in 1..=UPLOAD_ATTEMPTS {
        let result = pool
            .with_sftp(server, |sftp| {
                let (local, tmp_remote, remote, resume) = (local.to_path_buf(), tmp_remote.clone(), remote.to_string(), resume.clone());
                async move {
                    upload_file(&sftp, &local, &tmp_remote, &resume, &mut |_| {}).await?;
                    replace_file(&sftp, &tmp_remote, &remote).await
                }
            })
            .await;
        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_error = Some(e);
                if attempt < UPLOAD_ATTEMPTS {
                    tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("upload failed")))
}

pub fn display(p: &Path) -> String {
    to_display_path(p)
}
