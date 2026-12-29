//! Everything the UI needs, behind one handle: the vault, the host key store, the
//! SFTP pool, the file watcher and the sync schedule.

use crate::events::{Notifier, UiEvent};
use crate::file_watcher::FileWatcher;
use crate::known_hosts::KnownHosts;
use crate::lan_pair::{self, PairReport};
use crate::sftp::SftpPool;
use crate::sync;
use crate::types::SyncResult;
use crate::vault::{KeyStore, Vault};
use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SYNC_POLL: Duration = Duration::from_secs(5 * 60);

pub struct Core {
    pub rt: tokio::runtime::Handle,
    pub vault: Vault,
    pub hosts: Arc<KnownHosts>,
    pub pool: Arc<SftpPool>,
    pub watcher: FileWatcher,
    pub events: Notifier,
    sync_gate: tokio::sync::Mutex<()>,
    sync_generation: AtomicU64,
}

/// Where the app keeps its files: `%APPDATA%\OwnSSH` on Windows,
/// `~/Library/Application Support/OwnSSH` on macOS.
pub fn default_data_dir() -> PathBuf {
    directories::BaseDirs::new()
        .map(|d| d.config_dir().join("OwnSSH"))
        .unwrap_or_else(|| PathBuf::from("OwnSSH"))
}

impl Core {
    pub fn new(
        rt: tokio::runtime::Handle,
        data_dir: PathBuf,
        keys: Box<dyn KeyStore>,
        events: Notifier,
    ) -> Result<(Arc<Core>, Option<anyhow::Error>)> {
        let _guard = rt.enter();
        crate::proxy::set_settings(crate::proxy::ProxySettings::load(&data_dir));
        let vault = Vault::new(data_dir.clone(), keys);
        // Without the vault every credential read fails — the UI says so once, loudly.
        let vault_error = vault.init().err();

        let hosts = Arc::new(KnownHosts::load(data_dir.join("known_hosts.json"), events.clone()));
        let pool = SftpPool::new(hosts.clone());
        let core = Arc::new(Core {
            rt,
            vault,
            hosts,
            pool,
            watcher: FileWatcher::new(events.clone()),
            events,
            sync_gate: tokio::sync::Mutex::new(()),
            sync_generation: AtomicU64::new(0),
        });
        Ok((core, vault_error))
    }

    /// Catch up shortly after launch, then poll slowly for other devices' writes.
    pub fn start_background(self: &Arc<Self>) {
        self.schedule_sync(1500);
        let this = Arc::clone(self);
        self.rt.spawn(async move {
            loop {
                tokio::time::sleep(SYNC_POLL).await;
                this.schedule_sync(0);
            }
        });
    }

    /// One cycle at a time: two of them would race to write the same file.
    pub async fn sync_now(&self) -> Result<SyncResult> {
        let _turn = self.sync_gate.lock().await;
        let result = sync::run_sync(&self.vault, &self.pool).await;
        match &result {
            Ok(r) => {
                crate::log_info!(
                    "[sync] done: {} servers, {} changed here, {} peers, {} files rejected",
                    r.servers,
                    r.pulled,
                    r.peers,
                    r.rejected.len()
                );
                for why in &r.rejected {
                    crate::log_warn!("[sync] rejected {why}");
                }
                self.events.send(UiEvent::ServersChanged)
            }
            Err(e) => {
                crate::log_error!("[sync] failed: {e:#}");
                let message = format!("{e:#}");
                let _ = self.vault.update_sync_state(|s| s.last_error = Some(message));
                false
            }
        };
        result
    }

    /// Debounced push after local changes, plus a slow poll for remote ones.
    pub fn schedule_sync(self: &Arc<Self>, delay_ms: u64) {
        if !sync::is_sync_configured(&self.vault) {
            return;
        }
        let generation = self.sync_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let this = Arc::clone(self);
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            if this.sync_generation.load(Ordering::SeqCst) != generation {
                return; // a newer request took over
            }
            // sync_now has logged the outcome
            let _ = this.sync_now().await;
        });
    }

    /// Shows a code and pairs with the device that types it (see `lan_pair`).
    /// Takes the sync turn only while the lists are being exchanged.
    pub async fn lan_host(&self, host: lan_pair::Host, status: &lan_pair::HostStatus) -> Result<PairReport> {
        let result = host.serve(&self.vault, &self.sync_gate, status).await;
        self.after_lan_pair(&result);
        result
    }

    /// Pairs with the device that shows `code` at `target`.
    pub async fn lan_join(&self, target: &str, code: &str) -> Result<PairReport> {
        let result = lan_pair::join(target, code, &self.vault, &self.sync_gate).await;
        self.after_lan_pair(&result);
        result
    }

    fn after_lan_pair(&self, result: &Result<PairReport>) {
        if let Err(e) = result {
            crate::log_warn!("[lan] pairing did not finish: {e:#}");
        }
        // Also after a failure: one that broke off halfway may have merged already
        self.events.send(UiEvent::ServersChanged);
    }

    pub fn shutdown(&self) {
        self.watcher.cleanup_all();
        let pool = self.pool.clone();
        // A goodbye, not a condition for leaving: with a connection still being made
        // this would wait for that one, and the window would hang while it does
        self.rt.block_on(async move { tokio::time::timeout(Duration::from_secs(2), pool.close_all()).await.ok() });
    }
}
