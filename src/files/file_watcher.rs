//! Open a remote file locally, watch it, and tell the UI when it is saved so the
//! change can be pushed back — atomically, never a half-written file on the server.

use crate::cancel::Cancel;
use crate::events::{Notifier, UiEvent};
use crate::local_fs::{ProgressFn, safe_name, to_display_path};
use crate::sftp::{Resume, SftpPool, StandIn, download_file, is_special, part_path, remote_base, upload_file};
use crate::types::{Progress, ServerConfig};
use anyhow::{Result, anyhow, bail};
use russh_sftp::client::SftpSession;
use sha2::{Digest, Sha256};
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
    /// The copy as it was when it last matched the server. Anything else on disk is
    /// an edit that exists nowhere but here.
    in_step: Option<SystemTime>,
    /// The edit the user chose not to upload.
    dismissed: Option<SystemTime>,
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

/// Where the local copy of a remote file goes. A folder of its own for each remote
/// path: two files called `config.py` in different folders used to share one copy, so
/// saving the first, still open in an editor, sent it over the second.
fn local_copy(server: &ServerConfig, remote_path: &str) -> PathBuf {
    let safe_host: String = server.host.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let which = hex::encode(Sha256::digest(format!("{}|{remote_path}", server.id)));
    temp_dir().join(safe_host).join(&which[..12]).join(safe_name(&remote_base(remote_path)))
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
        cancel: &Cancel,
    ) -> Result<PathBuf> {
        let key = format!("{}|{remote_path}", server.id);
        let gate = self.opening.lock().unwrap().entry(key).or_default().clone();
        let started = Instant::now();
        let _turn = cancel.or(async { Ok(gate.lock().await) }).await?;

        let local = local_copy(server, remote_path);
        if let Some(dir) = local.parent() {
            std::fs::create_dir_all(dir)?;
        }

        // A second click that waited on the first reuses its download
        if self.watched.lock().unwrap().get(&local).is_some_and(|w| w.created > started) {
            return Ok(local);
        }
        // Edits that never reached the server are what opening it again should show,
        // not something to download over
        if self.watched.lock().unwrap().get(&local).is_some_and(|w| w.has_edits(&local) && w.dismissed != mtime(&local)) {
            return Ok(local);
        }

        // Before the download, not after: a watcher left over from the last open
        // would take our own write for an edit and offer to upload it back.
        let before = self.stop_watching(&local);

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
        let result = cancel
            .or(pool.with_sftp_resilient(server, on_retry, |sftp| {
                let (from, to, progress, resume) = (from.clone(), to.clone(), on_progress.clone(), resume.clone());
                async move {
                    let about = sftp.metadata(from.clone()).await.unwrap_or_default();
                    if is_special(&about) {
                        bail!("{} is a socket, a pipe or a device — there is nothing in it to open", remote_base(&from));
                    }
                    let total = about.len();
                    let mut done = 0u64;
                    download_file(&sftp, &from, &to, &resume, &mut |n| {
                        done += n;
                        if let Some(p) = &progress {
                            p(Progress { transferred: done, total: total.max(done), current_file: String::new() });
                        }
                    })
                    .await
                }
            }))
            .await;
        if let Err(e) = result {
            let _ = std::fs::remove_file(part_path(&local));
            // The copy from the last time is still there, quite possibly open in an
            // editor — which is what keeps Windows from replacing it. Its saves count.
            if let Some(before) = before {
                self.watch(&local, remote_path, server, before.in_step);
            }
            return Err(e);
        }

        self.watch(&local, remote_path, server, mtime(&local));
        Ok(local)
    }

    /// The user chose not to upload the edit that is in `local` now. The next save is
    /// a new one, and is offered again.
    pub fn dismiss_edits(&self, local: &Path) {
        if let Some(w) = self.watched.lock().unwrap().get_mut(local) {
            w.dismissed = mtime(local);
        }
    }

    /// Sends the edited copy back to where it came from.
    pub async fn upload_edits(&self, pool: &SftpPool, server: &ServerConfig, local: &Path, remote: &str) -> Result<()> {
        // As of before the upload: a save that lands during it is a new edit
        let sent = mtime(local);
        upload_file_atomic(pool, server, local, remote).await?;
        if let Some(w) = self.watched.lock().unwrap().get_mut(local) {
            w.in_step = sent;
        }
        Ok(())
    }

    fn watch(&self, local: &Path, remote_path: &str, server: &ServerConfig, in_step: Option<SystemTime>) {
        let (local_path, remote_path, server) = (local.to_path_buf(), remote_path.to_string(), server.clone());
        let events = self.events.clone();
        let task = tokio::spawn({
            let local_path = local_path.clone();
            async move {
                let mut last = in_step;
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
        self.watched.lock().unwrap().insert(local_path, Watched { task, created: Instant::now(), in_step, dismissed: None });
    }

    /// Stops watching. The local copy is kept — the user may still have it open.
    fn stop_watching(&self, local: &Path) -> Option<Watched> {
        let watched = self.watched.lock().unwrap().remove(local)?;
        watched.task.abort();
        Some(watched)
    }

    /// Called on quit: stop watching and remove the downloaded temp copies — all but
    /// those with edits that never reached the server, which are nowhere else.
    pub fn cleanup_all(&self) {
        for (path, w) in self.watched.lock().unwrap().drain() {
            w.task.abort();
            if w.has_edits(&path) {
                crate::log_warn!("[edit] closed with changes that were not uploaded, kept in {}", path.display());
                continue;
            }
            let _ = std::fs::remove_file(&path);
            // Its own folder; left alone if anything else is in it
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

impl Watched {
    fn has_edits(&self, local: &Path) -> bool {
        let now = mtime(local);
        now.is_some() && now != self.in_step
    }
}

/// Upload to a temporary name, then move it over the original.
async fn replace_contents(sftp: &SftpSession, local: &Path, remote: &str, resume: &Resume) -> Result<()> {
    let new = StandIn::new(sftp, remote).await;
    // If this cannot be done the upload cannot either, and that one says why
    let _ = new.create(sftp).await;
    upload_file(sftp, local, &new.path, resume, &mut |_| {}).await?;
    new.take_over(sftp).await
}

pub async fn upload_file_atomic(pool: &SftpPool, server: &ServerConfig, local: &Path, remote: &str) -> Result<()> {
    let mut last_error = None;
    // Kept across attempts: a retry goes on from what the server already confirmed —
    // unless the file was saved again meanwhile, when the two halves would not match
    let resume = Resume::default();
    let sending = Arc::new(Mutex::new(mtime(local)));

    for attempt in 1..=UPLOAD_ATTEMPTS {
        let result = pool
            .with_sftp(server, |sftp| {
                let (local, remote, resume) = (local.to_path_buf(), remote.to_string(), resume.clone());
                let now = mtime(&local);
                if std::mem::replace(&mut *sending.lock().unwrap(), now) != now {
                    resume.set(0);
                }
                async move { replace_contents(&sftp, &local, &remote, &resume).await }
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
