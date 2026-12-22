//! What the app keeps on disk: the encrypted vault, its encryption, the backup of
//! its root key, and crash-safe file replacement.

pub mod crypto;
pub mod durable;
pub mod key_backup;
pub mod vault;
