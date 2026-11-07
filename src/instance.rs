//! Launching the app a second time must not open a second copy: two instances would
//! share one encrypted vault and one known-hosts store behind each other's back, with
//! the last writer quietly winning.

use std::fs::{File, OpenOptions};
use std::path::Path;

/// Held for as long as the app runs; dropping it (or the process ending) releases the lock.
pub struct InstanceLock {
    _file: File,
}

pub enum Acquired {
    Yes(InstanceLock),
    /// Another copy already holds it.
    AlreadyRunning,
    /// The lock file could not be used at all — carry on rather than refuse to start.
    Unavailable,
}

pub fn acquire(dir: &Path) -> Acquired {
    let _ = std::fs::create_dir_all(dir);
    let Ok(file) = OpenOptions::new().create(true).write(true).truncate(false).open(dir.join("instance.lock")) else {
        return Acquired::Unavailable;
    };
    match file.try_lock() {
        Ok(()) => Acquired::Yes(InstanceLock { _file: file }),
        Err(std::fs::TryLockError::WouldBlock) => Acquired::AlreadyRunning,
        Err(_) => Acquired::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_holder_is_refused_until_the_first_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path());
        assert!(matches!(first, Acquired::Yes(_)));
        assert!(matches!(acquire(dir.path()), Acquired::AlreadyRunning));
        drop(first);
        assert!(matches!(acquire(dir.path()), Acquired::Yes(_)));
    }
}
