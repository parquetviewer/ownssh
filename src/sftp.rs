//! Pooled SFTP connections: one SSH connection per (host, port, user,
//! credentials), reused across operations and closed after a period of
//! inactivity. Terminal sessions are NOT pooled — they own their connection.
//!
//! Also the single-operation helpers (list, mkdir, delete, rename …) that the
//! file panes and the sync engine are built from.

use crate::known_hosts::KnownHosts;
use crate::ssh::{self, Connection};
use crate::types::{AuthType, FileEntry, ServerConfig};
use anyhow::{Context, Result, anyhow};
use russh_sftp::client::{Config as SftpConfig, SftpSession};
use russh_sftp::protocol::OpenFlags;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub type Sftp = Arc<SftpSession>;

const IDLE: Duration = Duration::from_secs(30);
const CHUNK: usize = 256 * 1024;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;

struct Entry {
    conn: Connection,
    sftp: Sftp,
    refs: AtomicUsize,
    last_used: Mutex<Instant>,
}

impl Entry {
    fn dead(&self) -> bool {
        self.conn.handle.is_closed()
    }
}

type Slot = Arc<tokio::sync::Mutex<Option<Arc<Entry>>>>;

pub struct SftpPool {
    hosts: Arc<KnownHosts>,
    slots: Mutex<HashMap<String, Slot>>,
}

struct Lease {
    entry: Arc<Entry>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.entry.refs.fetch_sub(1, Ordering::SeqCst);
        *self.entry.last_used.lock().unwrap() = Instant::now();
    }
}

fn pool_key(server: &ServerConfig) -> String {
    let secret = match server.auth_type {
        AuthType::Password => server.password.clone().unwrap_or_default(),
        AuthType::Key => format!(
            "{}:{}",
            server.private_key_path.clone().unwrap_or_default(),
            server.passphrase.clone().unwrap_or_default()
        ),
    };
    // Credentials only participate as a hash so that changing them yields a new
    // connection instead of silently reusing one authenticated with the old ones.
    let fingerprint = &hex::encode(Sha256::digest(secret.as_bytes()))[..16];
    format!("{}|{}|{}|{:?}|{}", server.host, server.port, server.username, server.auth_type, fingerprint)
}

pub async fn open_sftp(conn: &Connection) -> Result<Sftp> {
    let channel = conn.handle.channel_open_session().await.context("could not open a channel for SFTP")?;
    channel.request_subsystem(true, "sftp").await.context("the server refused the SFTP subsystem")?;
    let cfg = SftpConfig {
        max_concurrent_reads: 32,
        max_concurrent_writes: 32,
        request_timeout_secs: 30,
        ..Default::default()
    };
    let sftp = SftpSession::new_with_config(channel.into_stream(), cfg)
        .await
        .map_err(|e| anyhow!("SFTP handshake failed: {e}"))?;
    Ok(Arc::new(sftp))
}

fn looks_like_dropped_connection(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}").to_lowercase();
    ["closed", "reset", "broken pipe", "not connected", "timeout", "timed out", "channel", "eof", "disconnect"]
        .iter()
        .any(|p| msg.contains(p))
}

impl SftpPool {
    pub fn new(hosts: Arc<KnownHosts>) -> Arc<SftpPool> {
        let pool = Arc::new(SftpPool { hosts, slots: Mutex::new(HashMap::new()) });
        let weak = Arc::downgrade(&pool);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let Some(pool) = weak.upgrade() else { break };
                pool.reap().await;
            }
        });
        pool
    }

    /// Closes connections nobody has used for a while, and ones the server dropped.
    async fn reap(&self) {
        let slots: Vec<(String, Slot)> = self.slots.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (key, slot) in slots {
            let Ok(mut guard) = slot.try_lock() else { continue };
            let stale = match guard.as_ref() {
                Some(e) => {
                    e.dead()
                        || (e.refs.load(Ordering::SeqCst) == 0 && e.last_used.lock().unwrap().elapsed() > IDLE)
                }
                None => true,
            };
            if stale {
                if let Some(e) = guard.take() {
                    tokio::spawn(async move { e.conn.close().await });
                }
                self.slots.lock().unwrap().remove(&key);
            }
        }
    }

    async fn acquire(&self, server: &ServerConfig) -> Result<Lease> {
        let key = pool_key(server);
        let slot = self.slots.lock().unwrap().entry(key).or_default().clone();

        // Held while connecting, so two panes asking for the same server at once
        // share one connection (and one host key prompt) instead of racing.
        let mut guard = slot.lock().await;
        if let Some(entry) = guard.as_ref() {
            if !entry.dead() {
                entry.refs.fetch_add(1, Ordering::SeqCst);
                return Ok(Lease { entry: entry.clone() });
            }
        }

        let conn = ssh::connect(server, self.hosts.clone()).await?;
        let sftp = match open_sftp(&conn).await {
            Ok(s) => s,
            Err(e) => {
                conn.close().await;
                return Err(e);
            }
        };
        let entry = Arc::new(Entry { conn, sftp, refs: AtomicUsize::new(1), last_used: Mutex::new(Instant::now()) });
        *guard = Some(entry.clone());
        Ok(Lease { entry })
    }

    async fn evict(&self, server: &ServerConfig, entry: &Arc<Entry>) {
        let slot = self.slots.lock().unwrap().get(&pool_key(server)).cloned();
        if let Some(slot) = slot {
            let mut guard = slot.lock().await;
            if guard.as_ref().is_some_and(|e| Arc::ptr_eq(e, entry)) {
                *guard = None;
            }
        }
        entry.conn.close().await;
    }

    /// Runs `f` with a pooled SFTP handle. A pooled connection that the server has
    /// silently dropped is evicted and the operation retried once on a fresh one.
    pub async fn with_sftp<T, F, Fut>(&self, server: &ServerConfig, f: F) -> Result<T>
    where
        F: Fn(Sftp) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let mut attempt = 0;
        loop {
            let lease = self.acquire(server).await?;
            match f(lease.entry.sftp.clone()).await {
                Ok(v) => return Ok(v),
                Err(err) => {
                    let dropped = lease.entry.dead() || looks_like_dropped_connection(&err);
                    if attempt == 0 && dropped {
                        attempt += 1;
                        self.evict(server, &lease.entry).await;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    pub async fn close_all(&self) {
        let slots: Vec<Slot> = self.slots.lock().unwrap().drain().map(|(_, v)| v).collect();
        for slot in slots {
            if let Some(e) = slot.lock().await.take() {
                e.conn.close().await;
            }
        }
    }

    // ---- Single operations ----

    pub async fn home_dir(&self, server: &ServerConfig) -> Result<String> {
        self.with_sftp(server, |s| async move { Ok(s.canonicalize(".").await?) }).await
    }

    pub async fn list(&self, server: &ServerConfig, path: &str) -> Result<Vec<FileEntry>> {
        let path = path.to_string();
        self.with_sftp(server, move |s| {
            let path = path.clone();
            async move { list_dir(&s, &path).await }
        })
        .await
    }

    /// Existence check — false for "missing" and for any failure to find out.
    pub async fn exists(&self, server: &ServerConfig, path: &str) -> bool {
        let path = path.to_string();
        self.with_sftp(server, move |s| {
            let path = path.clone();
            async move { Ok(s.metadata(path).await.is_ok()) }
        })
        .await
        .unwrap_or(false)
    }

    pub async fn mkdir(&self, server: &ServerConfig, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_sftp(server, move |s| {
            let path = path.clone();
            async move { Ok(s.create_dir(path).await?) }
        })
        .await
    }

    /// Deletes a file, or a directory with everything inside it.
    pub async fn delete(&self, server: &ServerConfig, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_sftp(server, move |s| {
            let path = path.clone();
            async move { remove_entry(&s, &path).await }
        })
        .await
    }

    pub async fn rename(&self, server: &ServerConfig, from: &str, to: &str) -> Result<()> {
        let (from, to) = (from.to_string(), to.to_string());
        self.with_sftp(server, move |s| {
            let (from, to) = (from.clone(), to.clone());
            async move { Ok(s.rename(from, to).await?) }
        })
        .await
    }

    /// Rename that overwrites an existing target.
    pub async fn replace(&self, server: &ServerConfig, from: &str, to: &str) -> Result<()> {
        let (from, to) = (from.to_string(), to.to_string());
        self.with_sftp(server, move |s| {
            let (from, to) = (from.clone(), to.clone());
            async move { replace_file(&s, &from, &to).await }
        })
        .await
    }

    pub async fn file_stat(&self, server: &ServerConfig, path: &str) -> Option<(u64, i64)> {
        let path = path.to_string();
        self.with_sftp(server, move |s| {
            let path = path.clone();
            async move { Ok(s.metadata(path).await.ok().map(|m| (m.len(), m.mtime.unwrap_or(0) as i64))) }
        })
        .await
        .ok()
        .flatten()
    }
}

// ---- Operations on an open session ----

pub fn entry_from(name: String, attrs: &russh_sftp::protocol::FileAttributes) -> FileEntry {
    let mode = attrs.permissions.unwrap_or(0);
    FileEntry {
        name,
        mode,
        size: attrs.size.unwrap_or(0),
        mtime: attrs.mtime.unwrap_or(0) as i64,
        is_dir: mode & S_IFMT == S_IFDIR,
        is_symlink: mode & S_IFMT == S_IFLNK,
    }
}

pub fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

pub async fn list_dir(sftp: &SftpSession, path: &str) -> Result<Vec<FileEntry>> {
    let mut entries = Vec::new();
    for item in sftp.read_dir(path.to_string()).await? {
        entries.push(entry_from(item.file_name(), &item.metadata()));
    }
    // A link shows what it points at, the way a local listing does — otherwise a
    // link to a folder could not be opened. A broken one still earns a row.
    for entry in entries.iter_mut().filter(|e| e.is_symlink) {
        let full = join_remote(path, &entry.name);
        if let Ok(target) = sftp.metadata(full).await {
            entry.is_dir = target.is_dir();
            entry.size = target.len();
        }
    }
    sort_entries(&mut entries);
    Ok(entries)
}

pub fn join_remote(dir: &str, name: &str) -> String {
    format!("{}/{}", if dir == "/" { "" } else { dir.trim_end_matches('/') }, name)
}

pub fn remote_dirname(p: &str) -> String {
    match p.rfind('/') {
        Some(i) if i > 0 => p[..i].to_string(),
        _ => "/".to_string(),
    }
}

pub fn remote_base(p: &str) -> String {
    p.split('/').filter(|s| !s.is_empty()).last().unwrap_or(p).to_string()
}

pub async fn remove_entry(sftp: &SftpSession, path: &str) -> Result<()> {
    // symlink_metadata, not metadata: a link to a directory must be unlinked, not walked into
    let meta = sftp.symlink_metadata(path.to_string()).await?;
    if !meta.is_dir() {
        return Ok(sftp.remove_file(path.to_string()).await?);
    }
    // Iterative post-order walk: children first, then the directory itself
    let mut stack = vec![(path.to_string(), false)];
    while let Some((dir, visited)) = stack.pop() {
        if visited {
            sftp.remove_dir(dir).await?;
            continue;
        }
        stack.push((dir.clone(), true));
        for item in sftp.read_dir(dir.clone()).await? {
            let full = join_remote(&dir, &item.file_name());
            if item.metadata().is_dir() {
                stack.push((full, false));
            } else {
                sftp.remove_file(full).await?;
            }
        }
    }
    Ok(())
}

/// SFTP v3 rename refuses to clobber, so fall back to unlink + rename.
pub async fn replace_file(sftp: &SftpSession, from: &str, to: &str) -> Result<()> {
    if sftp.rename(from.to_string(), to.to_string()).await.is_ok() {
        return Ok(());
    }
    let _ = sftp.remove_file(to.to_string()).await;
    Ok(sftp.rename(from.to_string(), to.to_string()).await?)
}

/// mkdir that treats "it is already a directory" as success, and nothing else.
pub async fn ensure_remote_dir(sftp: &SftpSession, path: &str) -> Result<()> {
    match sftp.create_dir(path.to_string()).await {
        Ok(()) => Ok(()),
        Err(err) => match sftp.metadata(path.to_string()).await {
            Ok(m) if m.is_dir() => Ok(()),
            _ => Err(err.into()),
        },
    }
}

/// mkdir -p, tolerating directories that already exist.
pub async fn ensure_remote_path(sftp: &SftpSession, dir: &str) -> Result<()> {
    let mut current = if dir.starts_with('/') { String::new() } else { ".".to_string() };
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        current = if current.is_empty() { format!("/{part}") } else { format!("{current}/{part}") };
        if sftp.metadata(current.clone()).await.is_ok_and(|m| m.is_dir()) {
            continue;
        }
        sftp.create_dir(current.clone()).await?;
    }
    Ok(())
}

/// Creates or replaces a file with `data`. (`SftpSession::write` opens with WRITE
/// only — no CREATE, no TRUNCATE — so it cannot make a new file.)
pub async fn write_bytes(sftp: &SftpSession, path: &str, data: &[u8]) -> Result<()> {
    let mut file = sftp
        .open_with_flags(path.to_string(), OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE)
        .await
        .with_context(|| format!("cannot create {path}"))?;
    let written = file.write_all(data).await;
    let closed = file.shutdown().await;
    written?;
    closed?;
    Ok(())
}

// ---- Byte movers ----

pub async fn download_file(
    sftp: &SftpSession,
    from: &str,
    to: &std::path::Path,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut remote = sftp.open(from.to_string()).await.with_context(|| format!("cannot open {from}"))?;
    if let Some(parent) = to.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut local = tokio::fs::File::create(to).await.with_context(|| format!("cannot write {}", to.display()))?;

    let result: Result<()> = async {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = remote.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            local.write_all(&buf[..n]).await?;
            on_bytes(n as u64);
        }
        local.flush().await?;
        Ok(())
    }
    .await;

    let _ = remote.shutdown().await;
    if result.is_err() {
        drop(local);
        let _ = tokio::fs::remove_file(to).await;
    }
    result
}

pub async fn upload_file(
    sftp: &SftpSession,
    from: &std::path::Path,
    to: &str,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut local = tokio::fs::File::open(from).await.with_context(|| format!("cannot read {}", from.display()))?;
    let mut remote = sftp
        .open_with_flags(to.to_string(), OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE)
        .await
        .with_context(|| format!("cannot create {to}"))?;

    let result: Result<()> = async {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = local.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            remote.write_all(&buf[..n]).await?;
            on_bytes(n as u64);
        }
        Ok(())
    }
    .await;

    // `shutdown` rather than drop: the bytes are only on the far side once the
    // handle is closed, and a failure to close is a failure to transfer.
    let closed = remote.shutdown().await;
    result?;
    closed?;
    Ok(())
}

/// Copies between two sessions by relaying through this machine — SFTP has no
/// way to tell one host to hand bytes to another. Nothing touches the local disk.
pub async fn copy_between(
    source: &SftpSession,
    target: &SftpSession,
    from: &str,
    to: &str,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut read = source.open(from.to_string()).await.with_context(|| format!("cannot open {from}"))?;
    let mut write = target
        .open_with_flags(to.to_string(), OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE)
        .await
        .with_context(|| format!("cannot create {to}"))?;

    let result: Result<()> = async {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = read.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            write.write_all(&buf[..n]).await?;
            on_bytes(n as u64);
        }
        Ok(())
    }
    .await;

    let _ = read.shutdown().await;
    let closed = write.shutdown().await;
    result?;
    closed?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths() {
        assert_eq!(join_remote("/", "a"), "/a");
        assert_eq!(join_remote("/home/u", "a"), "/home/u/a");
        assert_eq!(join_remote("/home/u/", "a"), "/home/u/a");
        assert_eq!(remote_dirname("/a/b/c"), "/a/b");
        assert_eq!(remote_dirname("/a"), "/");
        assert_eq!(remote_base("/a/b/c/"), "c");
    }

    #[test]
    fn directories_sort_first_then_by_name() {
        let mk = |n: &str, d: bool| FileEntry { name: n.into(), is_dir: d, ..Default::default() };
        let mut v = vec![mk("b.txt", false), mk("Zed", true), mk("a.txt", false), mk("alpha", true)];
        sort_entries(&mut v);
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Zed", "a.txt", "b.txt"]);
    }
}
