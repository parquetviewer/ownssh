//! A second copy of the vault's root key, in a file beside the vault and
//! wrapped by DPAPI (Windows), so it opens only for this Windows user.
//!
//! The OS credential store used to hold the only copy. One failed read there at
//! startup and the app made a new key — after which nothing in the vault could
//! be decrypted again. With this file the key survives the credential store
//! losing or refusing it, and every key that was ever replaced is kept in it as
//! well, so files written under an older key can still be opened.
//!
//! Only Windows has it; elsewhere `KeyFile::beside` gives none.

use crate::crypto::Key;
use crate::durable::write_file_durable;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const KEY_FILE: &str = "root-key.dpapi";

/// What the file holds: the key in use, and those it replaced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyRing {
    pub current: Option<Key>,
    /// Oldest first. Never shrinks.
    pub retired: Vec<Key>,
}

impl KeyRing {
    /// `key` becomes the current one; whatever it replaces, and `also_retire`, are kept.
    pub fn with_current(&self, key: Key, also_retire: Option<Key>) -> KeyRing {
        let mut retired = self.retired.clone();
        for old in [self.current, also_retire].into_iter().flatten() {
            if old != key && !retired.contains(&old) {
                retired.push(old);
            }
        }
        retired.retain(|k| *k != key);
        KeyRing { current: Some(key), retired }
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    v: u32,
    current: Option<String>,
    #[serde(default)]
    retired: Vec<String>,
}

pub struct KeyFile {
    path: PathBuf,
}

impl KeyFile {
    /// The backup for the vault in `dir`, where the platform can protect one.
    pub fn beside(dir: &Path) -> Option<KeyFile> {
        cfg!(windows).then(|| KeyFile { path: dir.join(KEY_FILE) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// None when there is no file yet.
    pub fn load(&self) -> Result<Option<KeyRing>> {
        let sealed = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", self.path.display())),
        };
        let plain = unprotect(&sealed).with_context(|| format!("cannot unwrap {}", self.path.display()))?;
        let stored: Stored = serde_json::from_slice(&plain).context("the key backup is malformed")?;
        let decode = |s: &String| -> Result<Key> {
            STANDARD.decode(s)?.try_into().map_err(|_| anyhow!("a key in the backup is not 32 bytes"))
        };
        Ok(Some(KeyRing {
            current: stored.current.as_ref().map(decode).transpose()?,
            retired: stored.retired.iter().map(decode).collect::<Result<_>>()?,
        }))
    }

    pub fn save(&self, ring: &KeyRing) -> Result<()> {
        let stored = Stored {
            v: 1,
            current: ring.current.map(|k| STANDARD.encode(k)),
            retired: ring.retired.iter().map(|k| STANDARD.encode(k)).collect(),
        };
        let sealed = protect(&serde_json::to_vec(&stored)?)?;
        write_file_durable(&self.path, &sealed).with_context(|| format!("cannot write {}", self.path.display()))
    }
}

/// Ties the blob to this app, so it is not just any DPAPI blob of this user.
#[cfg(windows)]
const ENTROPY: &[u8] = b"OwnSSH root key backup v1";

#[cfg(windows)]
mod dpapi {
    #[repr(C)]
    pub struct Blob {
        pub len: u32,
        pub data: *mut u8,
    }
    pub const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    #[link(name = "crypt32")]
    unsafe extern "system" {
        pub fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *mut std::ffi::c_void,
            prompt: *mut std::ffi::c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        pub fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut std::ffi::c_void,
            prompt: *mut std::ffi::c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LocalFree(mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
}

#[cfg(windows)]
fn dpapi_call(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use dpapi::*;
    let mut input = data.to_vec();
    let mut entropy = ENTROPY.to_vec();
    let input_blob = Blob { len: input.len() as u32, data: input.as_mut_ptr() };
    let entropy_blob = Blob { len: entropy.len() as u32, data: entropy.as_mut_ptr() };
    let mut out = Blob { len: 0, data: std::ptr::null_mut() };
    let null = std::ptr::null_mut();
    // SAFETY: the input blobs point at buffers that outlive the call; on success the
    // output is a LocalAlloc'd buffer of `out.len` bytes, copied and then freed.
    unsafe {
        let ok = if seal {
            CryptProtectData(&input_blob, std::ptr::null(), &entropy_blob, null, null, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input_blob, std::ptr::null_mut(), &entropy_blob, null, null, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            bail!("DPAPI refused: {}", std::io::Error::last_os_error());
        }
        let bytes = std::slice::from_raw_parts(out.data, out.len as usize).to_vec();
        LocalFree(out.data.cast());
        Ok(bytes)
    }
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi_call(data, true)
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi_call(data, false)
}

#[cfg(not(windows))]
fn protect(_: &[u8]) -> Result<Vec<u8>> {
    bail!("no key backup on this platform")
}

#[cfg(not(windows))]
fn unprotect(_: &[u8]) -> Result<Vec<u8>> {
    bail!("no key backup on this platform")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_the_key_keeps_the_old_ones() {
        let ring = KeyRing::default().with_current([1; 32], None);
        let ring = ring.with_current([2; 32], Some([3; 32]));
        assert_eq!(ring.current, Some([2; 32]));
        assert_eq!(ring.retired, vec![[1; 32], [3; 32]]);
        // Going back to an old key takes it off the retired list
        let ring = ring.with_current([1; 32], None);
        assert_eq!(ring.retired, vec![[3; 32], [2; 32]]);
    }

    #[cfg(windows)]
    #[test]
    fn round_trips_through_dpapi() {
        let dir = tempfile::tempdir().unwrap();
        let file = KeyFile::beside(dir.path()).unwrap();
        assert_eq!(file.load().unwrap(), None);
        let ring = KeyRing { current: Some([7; 32]), retired: vec![[8; 32]] };
        file.save(&ring).unwrap();
        assert_eq!(file.load().unwrap(), Some(ring));
        // Not readable as plain text
        let raw = std::fs::read(file.path()).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("current"));
    }
}
