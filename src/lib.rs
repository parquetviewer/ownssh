//! OwnSSH — SSH & SFTP client with an end-to-end encrypted, self-hosted server vault.
//!
//! The library holds everything that is not pixels; `main.rs` and `ui` draw it.

pub mod applog;
pub mod core;
pub mod crypto;
pub mod durable;
pub mod events;
pub mod file_watcher;
pub mod instance;
pub mod key_backup;
pub mod known_hosts;
pub mod local_fs;
pub mod pairing;
pub mod proxy;
pub mod sftp;
pub mod ssh;
pub mod sync;
pub mod stream_filter;
pub mod sync_model;
pub mod terminal;
pub mod transfer;
pub mod types;
pub mod ui;
pub mod unique_name;
pub mod vault;
