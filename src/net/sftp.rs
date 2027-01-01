//! Pooled SFTP connections: one SSH connection per (host, port, user,
//! credentials), reused across operations and closed after a period of
//! inactivity. Terminal sessions are NOT pooled — they own their connection.
//!
//! Also the single-operation helpers (list, mkdir, delete, rename …) that the
//! file panes and the sync engine are built from.

use crate::known_hosts::KnownHosts;
use crate::ssh::{self, Connection, SshError};
use crate::types::{AuthType, FileEntry, ServerConfig};
use anyhow::{Context, Result, anyhow};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::{Config as SftpConfig, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::io::SeekFrom;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub type Sftp = Arc<SftpSession>;

const IDLE: Duration = Duration::from_secs(30);
const CHUNK: usize = 256 * 1024;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;

/// A directory. Not `FileAttributes::is_dir`: that one looks for the directory bit
/// alone, which sockets and block devices have as well — so a folder with a socket in
/// it could be neither downloaded nor deleted.
pub fn is_dir(attrs: &FileAttributes) -> bool {
    attrs.permissions.unwrap_or(0) & S_IFMT == S_IFDIR
}

/// A socket, a pipe or a device: something with a name but no contents to copy.
pub fn is_special(attrs: &FileAttributes) -> bool {
    // A server that does not say what a thing is most likely means a file
    !matches!(attrs.permissions.unwrap_or(0) & S_IFMT, 0 | S_IFREG | S_IFDIR | S_IFLNK)
}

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
    // The server answered, so the link is fine, whatever the answer says
    if let Some(SftpError::Status(s)) = err.downcast_ref::<SftpError>() {
        return matches!(s.status_code, StatusCode::NoConnection | StatusCode::ConnectionLost);
    }
    if err.downcast_ref::<SshError>().is_some_and(|e| e.unreachable) {
        return true;
    }
    // The cause alone: what is wrapped around it names the file, and a file called
    // `channels.db` is not a channel that closed
    let msg = err.root_cause().to_string().to_lowercase();
    ["closed", "reset", "broken pipe", "not connected", "timeout", "timed out", "channel", "eof", "disconnect"]
        .iter()
        .any(|p| msg.contains(p))
}

/// A failure that waiting and trying again could fix — the link, not the login.
fn looks_transient(err: &anyhow::Error) -> bool {
    // Asked first: the OS words its errors in the user's language, so no list of
    // English words recognises "connection refused" everywhere
    if err.downcast_ref::<SshError>().is_some_and(|e| e.unreachable) {
        return true;
    }
    let msg = format!("{err:#}").to_lowercase();
    if ["auth", "password", "passphrase", "host key", "permission denied"].iter().any(|p| msg.contains(p)) {
        return false;
    }
    looks_like_dropped_connection(err)
        || ["refused", "unreachable", "network", "connect", "resolve", "no route", "aborted"].iter().any(|p| msg.contains(p))
}

/// How long a transfer waits before each reconnect after the link drops, in
/// seconds — about two minutes in all before it gives up.
const RECONNECT_WAITS: [u64; 10] = [1, 2, 3, 5, 8, 10, 15, 20, 25, 30];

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
        // One slow answer is not a dead link: while someone else is still using the
        // connection (a big transfer, typically), it is only taken out of the pool and
        // goes away with its last user, instead of being cut from under them.
        if entry.dead() || entry.refs.load(Ordering::SeqCst) <= 1 {
            entry.conn.close().await;
        }
    }

    /// Like `with_sftp`, for transfers: when the link drops it waits, reconnects
    /// and runs `f` again — several times, with growing pauses — telling
    /// `on_retry(attempt, of)` before each wait. `f` is expected to pick up where
    /// the last run stopped rather than start over (see `Resume`).
    pub async fn with_sftp_resilient<T, F, Fut, R>(&self, server: &ServerConfig, on_retry: R, f: F) -> Result<T>
    where
        F: Fn(Sftp) -> Fut,
        Fut: Future<Output = Result<T>>,
        R: Fn(usize, usize),
    {
        let mut attempt = 0;
        loop {
            let err = match self.acquire(server).await {
                Ok(lease) => match f(lease.entry.sftp.clone()).await {
                    Ok(v) => return Ok(v),
                    Err(err) if lease.entry.dead() || looks_like_dropped_connection(&err) => {
                        self.evict(server, &lease.entry).await;
                        err
                    }
                    Err(err) => return Err(err),
                },
                Err(err) if looks_transient(&err) => err,
                Err(err) => return Err(err),
            };
            if attempt >= RECONNECT_WAITS.len() {
                return Err(err.context("the connection kept dropping"));
            }
            on_retry(attempt + 1, RECONNECT_WAITS.len());
            tokio::time::sleep(Duration::from_secs(RECONNECT_WAITS[attempt])).await;
            attempt += 1;
        }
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

    /// `path` with a leading `~` turned into the home folder on that server.
    pub async fn expand_home(&self, server: &ServerConfig, path: &str) -> Result<String> {
        let path = path.to_string();
        self.with_sftp(server, move |s| {
            let path = path.clone();
            async move { expand_remote_home(&s, &path).await }
        })
        .await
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
            entry.is_dir = is_dir(&target);
            entry.size = target.len();
        }
    }
    sort_entries(&mut entries);
    Ok(entries)
}

pub fn join_remote(dir: &str, name: &str) -> String {
    format!("{}/{}", if dir == "/" { "" } else { dir.trim_end_matches('/') }, name)
}

/// `~` and `~/bots` as the shell would read them; SFTP itself takes a `~` for a name.
pub async fn expand_remote_home(sftp: &SftpSession, path: &str) -> Result<String> {
    if path != "~" && !path.starts_with("~/") {
        return Ok(path.to_string());
    }
    let home = sftp.canonicalize(".").await?;
    let rest = path[1..].trim_matches('/');
    Ok(if rest.is_empty() { home } else { join_remote(&home, rest) })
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
    if !is_dir(&meta) {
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
            if is_dir(&item.metadata()) {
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

/// The name a file arrives under when it replaces one on a server. The old one stays
/// whole until the new one is complete, so stopping halfway loses nothing.
pub struct StandIn {
    pub path: String,
    target: String,
    /// The file being replaced, None when there is none.
    original: Option<FileAttributes>,
}

impl StandIn {
    pub async fn new(sftp: &SftpSession, remote: &str) -> StandIn {
        // Behind a link it is the file that gets replaced, not the link
        let target = match sftp.symlink_metadata(remote.to_string()).await {
            Ok(m) if m.is_symlink() => sftp.canonicalize(remote.to_string()).await.unwrap_or_else(|_| remote.to_string()),
            _ => remote.to_string(),
        };
        let original = sftp.metadata(target.clone()).await.ok().filter(|m| !is_dir(m) && !is_special(m));
        StandIn { path: format!("{target}.ownssh-tmp"), target, original }
    }

    pub fn replaces_a_file(&self) -> bool {
        self.original.is_some()
    }

    fn mode(&self) -> Option<u32> {
        self.original.as_ref().and_then(|m| m.permissions).map(|p| p & 0o7777)
    }

    /// Made with the right permissions before anything is in it, so that a private file
    /// is not readable by others for the moment it takes to send.
    pub async fn create(&self, sftp: &SftpSession) -> Result<()> {
        let Some(mode) = self.mode() else { return Ok(()) };
        let attrs = FileAttributes { permissions: Some(mode & 0o777 | 0o200), ..FileAttributes::empty() };
        let mut f = sftp.open_with_flags_and_attributes(self.path.clone(), OpenFlags::CREATE | OpenFlags::WRITE, attrs).await?;
        let _ = f.shutdown().await;
        Ok(())
    }

    /// Moves it over the original, which keeps its permissions and owner: a script has
    /// to stay executable and a key private.
    pub async fn take_over(self, sftp: &SftpSession) -> Result<()> {
        // Not every server or user may do this, and the contents matter more. The owner
        // first: changing it can clear bits of the mode.
        if let Some(FileAttributes { uid: Some(uid), gid: Some(gid), .. }) = self.original {
            let owner = FileAttributes { uid: Some(uid), gid: Some(gid), ..FileAttributes::empty() };
            let _ = sftp.set_metadata(self.path.clone(), owner).await;
        }
        let mode = self.mode();
        if mode.is_some() {
            let _ = sftp.set_metadata(self.path.clone(), FileAttributes { permissions: mode, ..FileAttributes::empty() }).await;
        }
        replace_file(sftp, &self.path, &self.target).await
    }
}

/// mkdir that treats "it is already a directory" as success, and nothing else.
pub async fn ensure_remote_dir(sftp: &SftpSession, path: &str) -> Result<()> {
    match sftp.create_dir(path.to_string()).await {
        Ok(()) => Ok(()),
        Err(err) => match sftp.metadata(path.to_string()).await {
            Ok(m) if is_dir(&m) => Ok(()),
            _ => Err(err.into()),
        },
    }
}

/// mkdir -p, tolerating directories that already exist.
pub async fn ensure_remote_path(sftp: &SftpSession, dir: &str) -> Result<()> {
    let mut current = if dir.starts_with('/') { String::new() } else { ".".to_string() };
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        current = if current.is_empty() { format!("/{part}") } else { format!("{current}/{part}") };
        if sftp.metadata(current.clone()).await.is_ok_and(|m| is_dir(&m)) {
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

// Every mover can pick a file up where an earlier attempt left it. `resume.at` is
// how far that attempt got for certain (0 starts afresh), and the mover keeps it
// current as it goes, so whoever retries after a dropped connection knows where
// to start. Progress counts the resumed part once, up front.

/// How far one file of a transfer is known to have arrived. Shared between the
/// attempts of that transfer; reset to 0 when it moves on to the next file.
#[derive(Clone, Default)]
pub struct Resume(Arc<AtomicU64>);

impl Resume {
    pub fn at(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn set(&self, n: u64) {
        self.0.store(n, Ordering::SeqCst)
    }
}

/// Writes to a server are pipelined, so after a drop the file there can have holes
/// below its size. Every this many bytes the writes in flight are waited for, and
/// only offsets the server confirmed count as arrived.
const WRITE_CHECKPOINT: u64 = 8 * 1024 * 1024;

/// What a download is called until it is complete, so a half-arrived file never
/// sits under the real name.
pub fn part_path(to: &std::path::Path) -> std::path::PathBuf {
    let mut s = to.as_os_str().to_owned();
    s.push(".ownssh-part");
    s.into()
}

pub async fn download_file(
    sftp: &SftpSession,
    from: &str,
    to: &std::path::Path,
    resume: &Resume,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut remote = sftp.open(from.to_string()).await.with_context(|| format!("cannot open {from}"))?;
    if let Some(parent) = to.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let part = part_path(to);
    // Only what is really on disk counts, and never past the end of the source
    let on_disk = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let size = remote.metadata().await.ok().and_then(|m| m.size).unwrap_or(u64::MAX);
    let mut offset = resume.at().min(on_disk);
    if offset > size {
        offset = 0;
    }
    let mut local = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .open(&part)
        .await
        .with_context(|| format!("cannot write {}", part.display()))?;
    if offset > 0 {
        local.set_len(offset).await?;
        local.seek(SeekFrom::Start(offset)).await?;
        remote.seek(SeekFrom::Start(offset)).await?;
        on_bytes(offset);
    }
    resume.set(offset);

    let mut at = offset;
    let result: Result<()> = async {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = remote.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            local.write_all(&buf[..n]).await?;
            at += n as u64;
            resume.set(at);
            on_bytes(n as u64);
        }
        Ok(())
    }
    .await;

    // Closed for real either way: a retry reopens it, and the rename needs it shut
    let flushed = local.flush().await;
    drop(local.into_std().await);
    let _ = remote.shutdown().await;
    result?;
    flushed?;
    tokio::fs::rename(&part, to).await.with_context(|| format!("cannot write {}", to.display()))?;
    Ok(())
}

pub async fn upload_file(
    sftp: &SftpSession,
    from: &std::path::Path,
    to: &str,
    resume: &Resume,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut local = tokio::fs::File::open(from).await.with_context(|| format!("cannot read {}", from.display()))?;
    let len = local.metadata().await?.len();
    let mut offset = resume.at();
    if offset > 0 {
        // What the server holds has to reach at least as far as what it confirmed
        let there = sftp.metadata(to.to_string()).await.map(|m| m.len()).unwrap_or(0);
        if there < offset || offset > len {
            offset = 0;
        }
    }
    let flags = if offset > 0 { OpenFlags::WRITE } else { OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE };
    let mut remote = sftp.open_with_flags(to.to_string(), flags).await.with_context(|| format!("cannot create {to}"))?;
    if offset > 0 {
        local.seek(SeekFrom::Start(offset)).await?;
        remote.seek(SeekFrom::Start(offset)).await?;
        on_bytes(offset);
    }
    resume.set(offset);

    let result = pump_to_remote(&mut local, &mut remote, offset, resume, on_bytes).await;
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
    resume: &Resume,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut read = source.open(from.to_string()).await.with_context(|| format!("cannot open {from}"))?;
    let len = read.metadata().await.ok().and_then(|m| m.size).unwrap_or(u64::MAX);
    let mut offset = resume.at();
    if offset > 0 {
        let there = target.metadata(to.to_string()).await.map(|m| m.len()).unwrap_or(0);
        if there < offset || offset > len {
            offset = 0;
        }
    }
    let flags = if offset > 0 { OpenFlags::WRITE } else { OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE };
    let mut write = target.open_with_flags(to.to_string(), flags).await.with_context(|| format!("cannot create {to}"))?;
    if offset > 0 {
        read.seek(SeekFrom::Start(offset)).await?;
        write.seek(SeekFrom::Start(offset)).await?;
        on_bytes(offset);
    }
    resume.set(offset);

    let result = pump_to_remote(&mut read, &mut write, offset, resume, on_bytes).await;
    let _ = read.shutdown().await;
    let closed = write.shutdown().await;
    result?;
    closed?;
    Ok(())
}

/// Moves bytes into a file on a server, marking a checkpoint whenever the server
/// has confirmed everything up to it.
async fn pump_to_remote(
    from: &mut (impl tokio::io::AsyncRead + Unpin),
    to: &mut russh_sftp::client::fs::File,
    start: u64,
    resume: &Resume,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let mut buf = vec![0u8; CHUNK];
    let (mut at, mut checkpoint) = (start, start);
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n]).await?;
        at += n as u64;
        on_bytes(n as u64);
        if at - checkpoint >= WRITE_CHECKPOINT {
            to.flush().await?;
            checkpoint = at;
            resume.set(at);
        }
    }
    to.flush().await?;
    resume.set(at);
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
    fn only_a_directory_is_a_directory() {
        let of = |mode: u32| FileAttributes { permissions: Some(mode), ..FileAttributes::empty() };
        assert!(is_dir(&of(0o040755)) && !is_special(&of(0o040755)));
        assert!(!is_dir(&of(0o100644)) && !is_special(&of(0o100644)));
        assert!(!is_dir(&of(0o120777)) && !is_special(&of(0o120777)));
        // Socket, block device, character device, pipe
        for mode in [0o140755, 0o060660, 0o020666, 0o010644] {
            assert!(!is_dir(&of(mode)) && is_special(&of(mode)), "{mode:o}");
        }
        assert!(!is_special(&FileAttributes::empty()));
    }

    fn status(code: StatusCode) -> SftpError {
        SftpError::Status(russh_sftp::protocol::Status {
            id: 1,
            status_code: code,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    #[test]
    fn a_file_name_does_not_make_a_failure_look_like_a_dropped_link() {
        let missing = anyhow::Error::from(status(StatusCode::NoSuchFile)).context("cannot open /srv/channels/timeout.db");
        assert!(!looks_like_dropped_connection(&missing));
        let local = anyhow::Error::from(std::io::Error::other("denied")).context("cannot write C:/closed/reset.db");
        assert!(!looks_like_dropped_connection(&local));

        assert!(looks_like_dropped_connection(&anyhow::Error::from(status(StatusCode::ConnectionLost))));
        let timed_out = std::io::Error::from(SftpError::Timeout);
        assert!(looks_like_dropped_connection(&anyhow::Error::from(timed_out).context("cannot open /a")));
        assert!(looks_like_dropped_connection(&anyhow!("SFTP handshake failed: session closed")));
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
