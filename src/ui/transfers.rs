//! Every transfer in the window, in one place. A file pane starts them and shows
//! its own, but the rows live here rather than in the pane: a pane that is not on
//! screen draws nothing and a closed one is gone, while what it started keeps
//! moving — so the window can still say what is happening, and when it is done.

use crate::cancel::Cancel;
use crate::types::{Progress, ServerConfig, TransferResult};
use eframe::egui;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a finished row stays up, long enough to see its check mark.
pub const LINGER: Duration = Duration::from_secs(5);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Up,
    Down,
    Across,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Running,
    Done,
    Skipped,
    Error,
}

#[derive(Clone)]
pub struct Transfer {
    pub id: u64,
    /// The file pane that started it (its uid).
    pub owner: u64,
    /// The server it talks to, None when both ends are on this machine.
    pub server: Option<ServerConfig>,
    pub direction: Direction,
    pub label: String,
    pub detail: Option<String>,
    pub progress: Progress,
    pub status: Status,
    pub error: Option<String>,
    pub updated: Instant,
    pub finished: Option<Instant>,
    /// Stops it. The row stays until what was half-done is cleared away.
    pub cancel: Cancel,
}

impl Transfer {
    pub fn place(&self) -> &str {
        self.server.as_ref().map(|s| s.name.as_str()).unwrap_or("This PC")
    }

    pub fn is_stopping(&self) -> bool {
        self.status == Status::Running && self.cancel.is_cancelled()
    }
}

#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<Vec<Transfer>>>);

impl Hub {
    /// The one hub of this window.
    pub fn of(ctx: &egui::Context) -> Hub {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Hub>(egui::Id::new("ownssh-transfer-hub")).clone())
    }

    pub fn begin(&self, owner: u64, server: Option<ServerConfig>, direction: Direction, label: String, detail: Option<String>) -> u64 {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.0.lock().unwrap().push(Transfer {
            id,
            owner,
            server,
            direction,
            label,
            detail,
            progress: Progress::default(),
            status: Status::Running,
            error: None,
            updated: Instant::now(),
            finished: None,
            cancel: Cancel::default(),
        });
        id
    }

    /// Asks a running transfer to stop.
    pub fn cancel(&self, id: u64) {
        if let Some(t) = self.0.lock().unwrap().iter().find(|t| t.id == id) {
            t.cancel.cancel();
        }
    }

    /// What `id` is stopped with, for the task that runs it.
    pub fn cancel_of(&self, id: u64) -> Cancel {
        self.0.lock().unwrap().iter().find(|t| t.id == id).map(|t| t.cancel.clone()).unwrap_or_default()
    }

    pub fn progress(&self, id: u64, p: Progress) {
        if let Some(t) = self.0.lock().unwrap().iter_mut().find(|t| t.id == id) {
            t.progress = p;
            t.status = Status::Running;
            t.updated = Instant::now();
        }
    }

    pub fn finish(&self, id: u64, result: Result<TransferResult, String>) {
        let mut rows = self.0.lock().unwrap();
        let Some(t) = rows.iter_mut().find(|t| t.id == id) else { return };
        match result {
            // Nothing saved and nothing skipped means the dialog was dismissed
            Ok(r) if r.saved == 0 && r.skipped == 0 => rows.retain(|t| t.id != id),
            Ok(r) => {
                t.progress.transferred = t.progress.total;
                t.progress.current_file.clear();
                t.status = if r.saved == 0 { Status::Skipped } else { Status::Done };
                t.detail = (r.skipped > 0).then(|| format!("{} skipped", r.skipped));
                t.finished = Some(Instant::now());
            }
            // Stopped by the user, who does not have to be told
            Err(_) if t.cancel.is_cancelled() => rows.retain(|t| t.id != id),
            Err(e) => {
                t.status = Status::Error;
                t.error = Some(e);
            }
        }
    }

    pub fn dismiss(&self, id: u64) {
        self.0.lock().unwrap().retain(|t| t.id != id);
    }

    /// Rows of one pane, or all of them.
    pub fn rows(&self, owner: Option<u64>) -> Vec<Transfer> {
        self.0.lock().unwrap().iter().filter(|t| owner.is_none_or(|o| t.owner == o)).cloned().collect()
    }

    /// Drops finished rows once they have had their moment. True while some are
    /// still waiting to go, so the caller keeps frames coming.
    pub fn prune(&self) -> bool {
        let mut rows = self.0.lock().unwrap();
        rows.retain(|t| t.finished.is_none_or(|at| at.elapsed() < LINGER));
        rows.iter().any(|t| t.finished.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_transfer_leaves_no_row_and_no_error() {
        let hub = Hub::default();
        let a = hub.begin(1, None, Direction::Up, "a".into(), None);
        let b = hub.begin(1, None, Direction::Up, "b".into(), None);
        hub.cancel(a);
        assert!(hub.cancel_of(a).is_cancelled() && !hub.cancel_of(b).is_cancelled());
        assert!(hub.rows(None)[0].is_stopping());
        hub.finish(a, Err("Cancelled".into()));
        let rows = hub.rows(None);
        assert_eq!((rows.len(), rows[0].id), (1, b));
    }

    #[test]
    fn a_dismissed_dialog_leaves_no_row_and_a_finished_one_is_marked() {
        let hub = Hub::default();
        let a = hub.begin(1, None, Direction::Up, "a".into(), None);
        let b = hub.begin(2, None, Direction::Down, "b".into(), None);
        hub.finish(a, Ok(TransferResult { saved: 0, skipped: 0 }));
        hub.finish(b, Ok(TransferResult { saved: 2, skipped: 1 }));
        let rows = hub.rows(None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, Status::Done);
        assert_eq!(rows[0].detail.as_deref(), Some("1 skipped"));
        assert!(hub.rows(Some(1)).is_empty());
        assert!(hub.prune());
    }
}
