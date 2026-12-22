//! Replaces a file so that a crash at any moment leaves either the old contents
//! or the new ones — never a file of the right size full of zeros.
//!
//! A plain write-then-rename is not enough on Windows: the rename is journaled
//! and lands at once, while the data can still be sitting in the cache. Lose
//! power in that window and NTFS keeps the new name and size with nothing
//! behind them. So the data is forced to disk before the name moves over to it.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn tmp_path(file: &Path) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    file.with_file_name(name)
}

pub fn write_file_durable(file: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path(file);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_existing_contents() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.bin");
        write_file_durable(&file, b"one").unwrap();
        write_file_durable(&file, b"two").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"two");
        assert!(!tmp_path(&file).exists());
    }
}
