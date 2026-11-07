//! How the background side talks to the UI without knowing anything about it.
//!
//! Work happens on the tokio runtime; whatever needs a person (a host key to
//! trust) or changes what the screen shows (a synced list, an edited file)
//! goes through here as a `UiEvent`, and the UI is woken to read it.

use crate::types::{HostKeyRequest, ServerConfig};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use tokio::sync::oneshot;

pub enum UiEvent {
    /// A host key needs the user's decision; the connection waits on `reply`.
    HostKeyPrompt { request: HostKeyRequest, reply: oneshot::Sender<bool> },
    /// A sync changed the server list underneath the UI.
    ServersChanged,
    /// A file that was opened from a server was saved locally.
    FileChanged { local_path: PathBuf, remote_path: String, server: ServerConfig },
}

/// Cloneable sender that also wakes the UI thread.
#[derive(Clone)]
pub struct Notifier {
    tx: Sender<UiEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Notifier {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> (Notifier, Receiver<UiEvent>) {
        let (tx, rx) = channel();
        (Notifier { tx, wake }, rx)
    }

    /// False when the UI is gone.
    pub fn send(&self, event: UiEvent) -> bool {
        let ok = self.tx.send(event).is_ok();
        (self.wake)();
        ok
    }

    pub fn wake(&self) {
        (self.wake)();
    }
}
