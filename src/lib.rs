//! OwnSSH — SSH & SFTP client with an end-to-end encrypted, self-hosted server vault.
//!
//! The library holds everything that is not pixels; `main.rs` and `ui` draw it.
//!
//! - `net` — SSH, SFTP, the proxy, host keys, transfers
//! - `storage` — the encrypted vault and its keys
//! - `devices` — pairing and syncing devices
//! - `files` — local folders and watched files
//! - `terminal` — a terminal tab's session
//! - `ui` — the window

pub mod applog;
pub mod cancel;
pub mod core;
pub mod devices;
pub mod events;
pub mod files;
pub mod instance;
pub mod net;
pub mod storage;
pub mod terminal;
pub mod types;
pub mod ui;

// The modules by their short names, as the rest of the code and the tests use them
pub use devices::{lan_pair, pairing, sync, sync_model};
pub use files::{file_watcher, local_fs, unique_name};
pub use net::{known_hosts, proxy, sftp, ssh, transfer};
pub use storage::{crypto, durable, key_backup, vault};
pub use terminal::stream_filter;
