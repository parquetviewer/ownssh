//! Shared data types. Field names serialise to the same camelCase JSON the
//! Electron build wrote, so a vault or a sync file written by either build can
//! be read by the other.

use serde::{Deserialize, Serialize};

/// Directory names that never travel in either direction, at any depth of a
/// transfer. Everything here is rebuilt by a command at the destination: it
/// costs minutes on the wire — node_modules alone is tens of thousands of
/// files — and wherever it lands it is worse than useless, holding binaries
/// and bytecode built for another machine, OS or interpreter.
///
/// Only names that mean nothing else. `build`, `dist`, `target`, `env` or
/// `.cache` can just as well be somebody's real data, so they still move.
pub const NEVER_TRANSFERRED_DIRS: &[&str] = &[
    // JavaScript: `npm install` / `yarn` / `pnpm install`
    "node_modules",
    "bower_components",
    // Framework build caches, rebuilt on the next dev or build run
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    // Python: `python -m venv` + `pip install -r requirements.txt`
    "venv",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".nox",
    ".ipynb_checkpoints",
];

pub fn is_never_transferred(name: &str) -> bool {
    NEVER_TRANSFERRED_DIRS.contains(&name)
}

/// Shown when a transfer leaves some of these behind.
pub fn never_transferred_note(names: &[String]) -> String {
    format!(
        "{} {} not transferred — rebuild it where it is needed (npm install, pip install -r requirements.txt …)",
        names.join(", "),
        if names.len() == 1 { "is" } else { "are" }
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthType {
    #[default]
    Password,
    Key,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: AuthType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_path: Option<String>,
    /// Passphrase for an encrypted private key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// Directory both the shell and the SFTP panel start in. Empty = server default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Glyph id from the icon set; falls back to one derived from the server id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    /// Always connect to this server directly, even while the proxy is running.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_proxy: bool,
}

impl ServerConfig {
    /// The part of a server that is the same on every device.
    pub fn without_local_secrets(&self) -> ServerConfig {
        ServerConfig {
            private_key_path: None,
            passphrase: None,
            ..self.clone()
        }
    }

    pub fn initial_dir(&self) -> Option<&str> {
        self.initial_path.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

/// One row of a directory listing, local or remote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileEntry {
    pub name: String,
    pub mode: u32,
    pub size: u64,
    pub mtime: i64,
    pub is_dir: bool,
    pub is_symlink: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// Sent to the UI when a host key needs the user's decision.
#[derive(Clone, Debug)]
pub struct HostKeyRequest {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    /// True when a different key was already trusted for this host.
    pub changed: bool,
    pub known_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceIdentity {
    pub device_id: String,
    pub name: String,
    pub created_at: i64,
    /// Incremented on every vault write; peers use it to reject rollbacks.
    pub seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncTarget {
    /// Id of a saved server whose SFTP holds the exchanged files.
    pub server_id: String,
    pub remote_path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerState {
    pub last_seq: u64,
    pub last_written_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SyncTarget>,
    /// Highest seq seen per peer device — an older file is a rollback.
    #[serde(default)]
    pub peers: std::collections::BTreeMap<String, PeerState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SyncResult {
    /// Records that changed on this device as a result of the merge.
    pub pulled: usize,
    pub pushed: bool,
    pub peers: usize,
    pub rejected: Vec<String>,
    pub servers: usize,
}

/// What to do about a name that is already at the destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictPolicy {
    Replace,
    KeepBoth,
    Skip,
}

/// An entry a transfer acts on.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferTarget {
    pub path: String,
    pub is_directory: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferResult {
    pub saved: usize,
    pub skipped: usize,
}

/// Progress of one transfer: bytes so far, the total it was measured at, and the
/// file that is moving right now (relative to what was picked up).
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub transferred: u64,
    pub total: u64,
    pub current_file: String,
}

impl Progress {
    pub fn percent(&self) -> u8 {
        if self.total == 0 {
            return 100;
        }
        ((self.transferred as f64 / self.total as f64) * 100.0).round().min(100.0) as u8
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
