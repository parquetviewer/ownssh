//! Stopping a transfer that is running.

use anyhow::Result;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::watch;

/// The user stopped it. Not a failure, so nothing is said about it.
#[derive(Debug, thiserror::Error)]
#[error("Cancelled")]
pub struct Cancelled;

/// Shared between the transfer and the row on screen with the button that stops it.
#[derive(Clone)]
pub struct Cancel(Arc<watch::Sender<bool>>);

impl Default for Cancel {
    fn default() -> Cancel {
        Cancel(Arc::new(watch::channel(false).0))
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Runs `work` until it is done or stopped, whichever comes first. Stopped work is
    /// dropped wherever it was, be it waiting for a server that does not answer, and
    /// the caller clears away what it left.
    pub async fn or<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let mut state = self.0.subscribe();
        let stopped = async {
            // The sender is `self`, so this can only end with the answer
            let _ = state.wait_for(|stopped| *stopped).await;
        };
        tokio::select! {
            biased;
            _ = stopped => Err(Cancelled.into()),
            result = work => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn work_runs_to_its_end_unless_it_is_stopped() {
        let cancel = Cancel::default();
        assert_eq!(cancel.or(async { Ok(5) }).await.unwrap(), 5);

        let button = cancel.clone();
        let (stuck, ()) = tokio::join!(cancel.or(std::future::pending::<Result<()>>()), async {
            tokio::task::yield_now().await;
            button.cancel();
        });
        assert!(stuck.unwrap_err().is::<Cancelled>());
        // Nothing starts once it is stopped
        assert!(cancel.is_cancelled());
        assert!(cancel.or(async { Ok(5) }).await.is_err());
    }
}
