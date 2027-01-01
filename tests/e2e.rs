//! End to end: the real client stack (host key prompt, auth, pool, listing,
//! transfers, delete, sync) against an in-process SSH + SFTP server that serves a
//! temporary directory. Nothing leaves the machine.

use ownssh::cancel::{Cancel, Cancelled};
use ownssh::events::{Notifier, UiEvent};
use ownssh::known_hosts::KnownHosts;
use ownssh::local_fs::{self, ProgressFn, to_display_path};
use ownssh::sftp::SftpPool;
use ownssh::transfer;
use ownssh::types::{AuthType, ConflictPolicy, ServerConfig, TransferTarget};
use ownssh::vault::{MemoryKeyStore, Vault};
use russh::server::{Auth, Msg, Server as _, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HOST_KEY: &str = include_str!("data/test_host_key");
const PASSWORD: &str = "correct horse";

// ---------------------------------------------------------------- test server

/// What a real server has and a folder on the machine running the tests may not.
#[derive(Default)]
struct Quirks {
    /// Unix modes, by path on disk.
    modes: Mutex<HashMap<PathBuf, u32>>,
    /// Remote paths that are not a name this machine can hold, and the file behind each.
    aliases: Mutex<HashMap<String, PathBuf>>,
    /// Links, by remote path, and the remote path each leads to.
    links: Mutex<HashMap<String, String>>,
    /// Files can be written to, but no new ones made.
    no_new_files: AtomicBool,
}

#[derive(Clone)]
struct TestServer {
    root: PathBuf,
    quirks: Arc<Quirks>,
}

impl russh::server::Server for TestServer {
    type Handler = Session_;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
        Session_ { root: self.root.clone(), quirks: self.quirks.clone(), channels: HashMap::new() }
    }
}

struct Session_ {
    root: PathBuf,
    quirks: Arc<Quirks>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl russh::server::Handler for Session_ {
    type Error = anyhow::Error;

    async fn auth_password(&mut self, _user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if password == PASSWORD { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: russh::server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        if name != "sftp" {
            session.channel_failure(id)?;
            return Ok(());
        }
        let channel = self.channels.remove(&id).unwrap();
        session.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), Fs::new(self.root.clone(), self.quirks.clone())).await;
        Ok(())
    }
}

enum Open {
    File(std::fs::File),
    Dir(Option<Vec<File>>),
}

struct Fs {
    root: PathBuf,
    quirks: Arc<Quirks>,
    handles: HashMap<String, Open>,
    next: u32,
}

impl Fs {
    fn new(root: PathBuf, quirks: Arc<Quirks>) -> Fs {
        Fs { root, quirks, handles: HashMap::new(), next: 0 }
    }
    /// `attrs_of`, with the mode this path was given.
    fn attrs(&self, path: &Path, md: &std::fs::Metadata) -> FileAttributes {
        let mut a = attrs_of(md);
        if let Some(mode) = self.quirks.modes.lock().unwrap().get(path) {
            a.permissions = Some(*mode);
        }
        a
    }
    fn set_mode(&self, path: PathBuf, mode: Option<u32>) {
        if let Some(mode) = mode {
            self.quirks.modes.lock().unwrap().insert(path, 0o100000 | mode);
        }
    }
    fn path(&self, p: &str) -> PathBuf {
        if let Some(to) = self.quirks.links.lock().unwrap().get(p) {
            return self.root.join(to.trim_start_matches('/'));
        }
        if let Some(real) = self.quirks.aliases.lock().unwrap().get(p) {
            return real.clone();
        }
        let p = p.trim_start_matches('.').trim_start_matches('/');
        self.root.join(p)
    }
    fn handle(&mut self, open: Open) -> String {
        self.next += 1;
        let h = format!("h{}", self.next);
        self.handles.insert(h.clone(), open);
        h
    }
}

fn attrs_of(md: &std::fs::Metadata) -> FileAttributes {
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as u32);
    FileAttributes {
        size: Some(md.len()),
        permissions: Some(if md.is_dir() { 0o040755 } else { 0o100644 }),
        mtime,
        atime: mtime,
        ..Default::default()
    }
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en".into() }
}

fn code(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl russh_sftp::server::Handler for Fs {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _v: u32, _e: HashMap<String, String>) -> Result<Version, StatusCode> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let clean = if path == "." || path.is_empty() { "/".to_string() } else { path };
        let clean = self.quirks.links.lock().unwrap().get(&clean).cloned().unwrap_or(clean);
        Ok(Name { id, files: vec![File::dummy(clean)] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let real = self.path(&path);
        let md = std::fs::metadata(&real).map_err(code)?;
        Ok(Attrs { id, attrs: self.attrs(&real, &md) })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let real = self.path(&path);
        let md = std::fs::symlink_metadata(&real).map_err(code)?;
        let mut attrs = self.attrs(&real, &md);
        if self.quirks.links.lock().unwrap().contains_key(&path) {
            attrs.permissions = Some(0o120777);
        }
        Ok(Attrs { id, attrs })
    }

    async fn setstat(&mut self, id: u32, path: String, attrs: FileAttributes) -> Result<Status, StatusCode> {
        self.set_mode(self.path(&path), attrs.permissions);
        Ok(ok(id))
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
        match self.handles.get(&handle) {
            Some(Open::File(f)) => Ok(Attrs { id, attrs: attrs_of(&f.metadata().map_err(code)?) }),
            _ => Err(StatusCode::Failure),
        }
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        let dir = self.path(&path);
        let mut files = Vec::new();
        for e in std::fs::read_dir(&dir).map_err(code)? {
            let e = e.map_err(code)?;
            let md = e.metadata().map_err(code)?;
            files.push(File::new(e.file_name().to_string_lossy().into_owned(), self.attrs(&e.path(), &md)));
        }
        for (remote, real) in self.quirks.aliases.lock().unwrap().iter() {
            if let Some((parent, name)) = remote.split_once("//")
                && parent == path
            {
                let md = std::fs::metadata(real).map_err(code)?;
                files.push(File::new(name.to_string(), attrs_of(&md)));
            }
        }
        Ok(Handle { id, handle: self.handle(Open::Dir(Some(files))) })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusCode> {
        match self.handles.get_mut(&handle) {
            Some(Open::Dir(slot)) => match slot.take() {
                Some(files) => Ok(Name { id, files }),
                None => Err(StatusCode::Eof),
            },
            _ => Err(StatusCode::Failure),
        }
    }

    async fn open(&mut self, id: u32, filename: String, flags: OpenFlags, a: FileAttributes) -> Result<Handle, StatusCode> {
        let mut opts: std::fs::OpenOptions = flags.into();
        opts.read(flags.contains(OpenFlags::READ));
        let real = self.path(&filename);
        let is_new = !real.exists();
        if is_new && self.quirks.no_new_files.load(Ordering::SeqCst) {
            return Err(StatusCode::PermissionDenied);
        }
        let f = opts.open(&real).map_err(code)?;
        if is_new {
            self.set_mode(real, a.permissions);
        }
        Ok(Handle { id, handle: self.handle(Open::File(f)) })
    }

    async fn read(&mut self, id: u32, handle: String, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let Some(Open::File(f)) = self.handles.get_mut(&handle) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(code)?;
        let mut buf = vec![0u8; len as usize];
        let n = f.read(&mut buf).map_err(code)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(&mut self, id: u32, handle: String, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
        let Some(Open::File(f)) = self.handles.get_mut(&handle) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(code)?;
        f.write_all(&data).map_err(code)?;
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, StatusCode> {
        self.handles.remove(&handle);
        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: String, _a: FileAttributes) -> Result<Status, StatusCode> {
        std::fs::create_dir(self.path(&path)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists { StatusCode::Failure } else { code(e) }
        })?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        std::fs::remove_dir(self.path(&path)).map_err(code)?;
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        if self.quirks.links.lock().unwrap().remove(&path).is_none() {
            let real = self.path(&path);
            std::fs::remove_file(&real).map_err(code)?;
            self.quirks.modes.lock().unwrap().remove(&real);
        }
        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, StatusCode> {
        // SFTP v3 semantics: refuse to clobber
        let target = self.path(&to);
        if target.exists() {
            return Err(StatusCode::Failure);
        }
        let source = self.path(&from);
        std::fs::rename(&source, &target).map_err(code)?;
        let mut modes = self.quirks.modes.lock().unwrap();
        if let Some(mode) = modes.remove(&source) {
            modes.insert(target, mode);
        }
        Ok(ok(id))
    }
}

async fn start_server(root: &Path) -> u16 {
    start_quirky_server(root, Arc::default()).await
}

async fn start_quirky_server(root: &Path, quirks: Arc<Quirks>) -> u16 {
    let key = russh::keys::PrivateKey::from_openssh(HOST_KEY).expect("test host key");
    let config = russh::server::Config {
        auth_rejection_time: Duration::from_millis(1),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        keys: vec![key],
        ..Default::default()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = TestServer { root: root.to_path_buf(), quirks };
    tokio::spawn(async move {
        let _ = server.run_on_socket(Arc::new(config), &listener).await;
    });
    port
}

// ------------------------------------------------------------------- harness

struct Client {
    pool: Arc<SftpPool>,
    prompts: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

fn client(trust: bool) -> Client {
    client_that_thinks(trust, Duration::ZERO)
}

/// Answers the question about the host key after `pause`.
fn client_that_thinks(trust: bool, pause: Duration) -> Client {
    let dir = tempfile::tempdir().unwrap();
    let (notifier, rx) = Notifier::new(Arc::new(|| {}));
    let prompts = Arc::new(AtomicUsize::new(0));
    let seen = prompts.clone();
    std::thread::spawn(move || {
        while let Ok(ev) = rx.recv() {
            if let UiEvent::HostKeyPrompt { reply, .. } = ev {
                seen.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(pause);
                let _ = reply.send(trust);
            }
        }
    });
    let hosts = Arc::new(KnownHosts::load(dir.path().join("known_hosts.json"), notifier));
    Client { pool: SftpPool::new(hosts), prompts, _dir: dir }
}

fn server_cfg(port: u16, password: &str) -> ServerConfig {
    ServerConfig {
        id: format!("srv-{port}"),
        name: "test".into(),
        host: "127.0.0.1".into(),
        port,
        username: "tester".into(),
        auth_type: AuthType::Password,
        password: Some(password.into()),
        ..Default::default()
    }
}

fn quiet() -> ProgressFn {
    Arc::new(|_| {})
}

// --------------------------------------------------------------------- tests

#[tokio::test(flavor = "multi_thread")]
async fn connect_list_and_manage_files() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("docs")).unwrap();
    std::fs::write(root.path().join("a.txt"), "hello").unwrap();
    let port = start_server(root.path()).await;
    let c = client(true);
    let server = server_cfg(port, PASSWORD);

    // First contact asks once, then the pooled connection is reused silently
    let list = c.pool.list(&server, "/").await.unwrap();
    let shown: Vec<_> = list.iter().map(|e| (e.name.as_str(), e.is_dir, e.size)).collect();
    assert_eq!(shown, [("docs", true, 0), ("a.txt", false, 5)]);
    c.pool.list(&server, "/docs").await.unwrap();
    assert_eq!(c.prompts.load(Ordering::SeqCst), 1);
    assert_eq!(c.pool.home_dir(&server).await.unwrap(), "/");

    c.pool.mkdir(&server, "/docs/new").await.unwrap();
    assert!(root.path().join("docs/new").is_dir());
    c.pool.rename(&server, "/a.txt", "/b.txt").await.unwrap();
    assert!(root.path().join("b.txt").exists() && !root.path().join("a.txt").exists());
    assert!(c.pool.exists(&server, "/b.txt").await);
    assert!(!c.pool.exists(&server, "/a.txt").await);

    // replace overwrites, plain rename refuses
    std::fs::write(root.path().join("c.txt"), "newer").unwrap();
    assert!(c.pool.rename(&server, "/c.txt", "/b.txt").await.is_err());
    c.pool.replace(&server, "/c.txt", "/b.txt").await.unwrap();
    assert_eq!(std::fs::read_to_string(root.path().join("b.txt")).unwrap(), "newer");

    // Recursive delete
    std::fs::create_dir_all(root.path().join("tree/x/y")).unwrap();
    std::fs::write(root.path().join("tree/x/y/f"), "1").unwrap();
    std::fs::write(root.path().join("tree/g"), "2").unwrap();
    c.pool.delete(&server, "/tree").await.unwrap();
    assert!(!root.path().join("tree").exists());

    // Missing paths are errors the UI can show
    assert!(c.pool.list(&server, "/nope").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_an_auth_error_and_untrusted_host_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let port = start_server(root.path()).await;

    let c = client(true);
    let err = c.pool.list(&server_cfg(port, "wrong"), "/").await.unwrap_err();
    let ssh = err.downcast_ref::<ownssh::ssh::SshError>().expect("typed error");
    assert_eq!(ssh.kind, ownssh::ssh::ErrorKind::Auth, "{ssh}");

    let c = client(false);
    let err = c.pool.list(&server_cfg(port, PASSWORD), "/").await.unwrap_err();
    let ssh = err.downcast_ref::<ownssh::ssh::SshError>().expect("typed error");
    assert_eq!(ssh.kind, ownssh::ssh::ErrorKind::HostKey, "{ssh}");
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_download_and_server_to_server_copy() {
    let root = tempfile::tempdir().unwrap();
    let other_root = tempfile::tempdir().unwrap();
    let (port, other_port) = (start_server(root.path()).await, start_server(other_root.path()).await);
    let c = client(true);
    let (a, b) = (server_cfg(port, PASSWORD), server_cfg(other_port, PASSWORD));

    // A project with build junk at two depths and an empty folder
    let local = tempfile::tempdir().unwrap();
    let proj = local.path().join("proj");
    std::fs::create_dir_all(proj.join("src/__pycache__")).unwrap();
    std::fs::create_dir_all(proj.join("node_modules/dep")).unwrap();
    std::fs::create_dir_all(proj.join("empty")).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(proj.join("big.bin"), &big).unwrap();
    std::fs::write(proj.join("src/app.py"), "print('hi')").unwrap();
    std::fs::write(proj.join("src/__pycache__/app.pyc"), "junk").unwrap();
    std::fs::write(proj.join("node_modules/dep/i.js"), "junk").unwrap();

    let last = Arc::new(Mutex::new(None));
    let sink = last.clone();
    transfer::upload_paths(
        &c.pool,
        &a,
        &[to_display_path(&proj)],
        &["proj".to_string()],
        "/",
        &[],
        Arc::new(move |p| *sink.lock().unwrap() = Some(p)),
        &Cancel::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(root.path().join("proj/big.bin")).unwrap(), big);
    assert!(root.path().join("proj/src/app.py").exists());
    assert!(root.path().join("proj/empty").is_dir());
    assert!(!root.path().join("proj/node_modules").exists());
    assert!(!root.path().join("proj/src/__pycache__").exists());
    let p = last.lock().unwrap().clone().unwrap();
    assert_eq!(p.transferred, p.total);
    assert_eq!(p.total, big.len() as u64 + 11);

    // Download the folder back into a fresh local directory
    let dest = tempfile::tempdir().unwrap();
    let res = transfer::download_to(
        &c.pool,
        &a,
        &[TransferTarget { path: "/proj".into(), is_directory: true }],
        &to_display_path(dest.path()),
        ConflictPolicy::Replace,
        quiet(),
        &Cancel::default(),
    )
    .await
    .unwrap();
    assert_eq!((res.saved, res.skipped), (1, 0));
    assert_eq!(std::fs::read(dest.path().join("proj/big.bin")).unwrap(), big);
    assert!(dest.path().join("proj/empty").is_dir());

    // Picking build junk on its own is turned away, not sent
    std::fs::create_dir(root.path().join("node_modules")).unwrap();
    let res = transfer::download_to(
        &c.pool,
        &a,
        &[TransferTarget { path: "/node_modules".into(), is_directory: true }],
        &to_display_path(dest.path()),
        ConflictPolicy::Replace,
        quiet(),
        &Cancel::default(),
    )
    .await
    .unwrap();
    assert_eq!((res.saved, res.skipped), (0, 1));
    assert!(!dest.path().join("node_modules").exists());

    // Keep both names the arrival around what is already there
    let res = transfer::download_to(
        &c.pool,
        &a,
        &[TransferTarget { path: "/proj".into(), is_directory: true }],
        &to_display_path(dest.path()),
        ConflictPolicy::KeepBoth,
        quiet(),
        &Cancel::default(),
    )
    .await
    .unwrap();
    assert_eq!(res.saved, 1);
    assert!(dest.path().join("proj (2)/src/app.py").exists());

    // Server to server, relayed; "Keep both" against what the target already holds
    std::fs::create_dir(other_root.path().join("proj")).unwrap();
    let res = transfer::copy_remote(
        &c.pool,
        &a,
        &[TransferTarget { path: "/proj".into(), is_directory: true }],
        &b,
        "/",
        ConflictPolicy::KeepBoth,
        quiet(),
        &Cancel::default(),
    )
    .await
    .unwrap();
    assert_eq!((res.saved, res.skipped), (1, 0));
    assert_eq!(std::fs::read(other_root.path().join("proj (2)/big.bin")).unwrap(), big);
    assert!(other_root.path().join("proj (2)/empty").is_dir());
    assert!(!other_root.path().join("proj (2)/node_modules").exists());

    let res = transfer::copy_remote(
        &c.pool,
        &a,
        &[TransferTarget { path: "/proj".into(), is_directory: true }],
        &b,
        "/",
        ConflictPolicy::Skip,
        quiet(),
        &Cancel::default(),
    )
    .await
    .unwrap();
    assert_eq!((res.saved, res.skipped), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_sync_through_a_server() {
    let root = tempfile::tempdir().unwrap();
    let port = start_server(root.path()).await;
    let c = client(true);

    // Device A: knows the sync server and one more
    let dir_a = tempfile::tempdir().unwrap();
    let a = Vault::new(dir_a.path().to_path_buf(), Box::new(MemoryKeyStore::new()));
    a.init().unwrap();
    let mut sync_server = server_cfg(port, PASSWORD);
    sync_server.created_at = 1;
    a.save_server(&sync_server).unwrap();
    let mut prod = server_cfg(1, "pw");
    prod.id = "prod".into();
    prod.name = "prod".into();
    prod.created_at = 2;
    a.save_server(&prod).unwrap();
    a.update_sync_state(|s| {
        s.target = Some(ownssh::types::SyncTarget { server_id: sync_server.id.clone(), remote_path: "~/.ownssh-sync".into() })
    })
    .unwrap();

    let r = ownssh::sync::run_sync(&a, &c.pool).await.unwrap();
    assert!(r.pushed);
    assert_eq!(r.servers, 2);
    // Home is "/" on the test server, so "~/.ownssh-sync" resolves under it
    let files: Vec<_> = std::fs::read_dir(root.path().join(".ownssh-sync")).unwrap().collect();
    assert_eq!(files.len(), 1);
    let on_disk = std::fs::read(files[0].as_ref().unwrap().path()).unwrap();
    assert!(!String::from_utf8_lossy(&on_disk).contains("prod"), "the host must only see ciphertext");

    // Device B adopts A's key (the pairing flow), points at the same server, and pulls
    let dir_b = tempfile::tempdir().unwrap();
    let b = Vault::new(dir_b.path().to_path_buf(), Box::new(MemoryKeyStore::new()));
    b.init().unwrap();
    let code = a.pairing_code().unwrap();
    b.adopt_root_key(&ownssh::pairing::decode_pairing(&code).unwrap().srk).unwrap();
    b.save_server(&sync_server).unwrap();
    b.update_sync_state(|s| s.target = a.sync_state().unwrap().target).unwrap();

    let r = ownssh::sync::run_sync(&b, &c.pool).await.unwrap();
    assert_eq!(r.peers, 1);
    assert!(r.rejected.is_empty(), "{:?}", r.rejected);
    let names: Vec<_> = b.servers().unwrap().into_iter().map(|s| s.name).collect();
    assert!(names.contains(&"prod".to_string()), "{names:?}");

    // Deleting on B reaches A as a tombstone
    b.delete_server("prod").unwrap();
    ownssh::sync::run_sync(&b, &c.pool).await.unwrap();
    ownssh::sync::run_sync(&a, &c.pool).await.unwrap();
    assert!(a.servers().unwrap().iter().all(|s| s.id != "prod"));

    // A file from a device that holds another key is rejected, not merged
    let dir_c = tempfile::tempdir().unwrap();
    let stranger = Vault::new(dir_c.path().to_path_buf(), Box::new(MemoryKeyStore::new()));
    stranger.init().unwrap();
    stranger.save_server(&sync_server).unwrap();
    stranger.update_sync_state(|s| s.target = a.sync_state().unwrap().target).unwrap();
    ownssh::sync::run_sync(&stranger, &c.pool).await.unwrap();
    let r = ownssh::sync::run_sync(&a, &c.pool).await.unwrap();
    assert_eq!(r.rejected.len(), 1, "{:?}", r.rejected);
}

#[tokio::test(flavor = "multi_thread")]
async fn drag_drop_style_local_copy_helpers_agree_with_disk() {
    // local_fs and transfer share the naming rules; a quick cross-check on real files
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("x.txt"), "1").unwrap();
    let dir = to_display_path(d.path());
    assert_eq!(local_fs::conflicts(&dir, &["x.txt".into(), "y.txt".into()]), ["x.txt"]);
}

/// Cuts the pooled connection once a transfer is a third of the way through, and
/// records how far progress fell back afterwards and whether it said it reconnected.
struct Cutter {
    pool: Arc<SftpPool>,
    cut_at: u64,
    cut: Arc<Mutex<Option<u64>>>,
    lowest_after: Arc<Mutex<u64>>,
    reconnecting: Arc<Mutex<bool>>,
}

impl Cutter {
    fn new(pool: &Arc<SftpPool>, total: u64) -> Cutter {
        Cutter {
            pool: pool.clone(),
            cut_at: total / 3,
            cut: Default::default(),
            lowest_after: Arc::new(Mutex::new(u64::MAX)),
            reconnecting: Default::default(),
        }
    }

    fn progress(&self) -> ProgressFn {
        let (pool, cut_at, cut, lowest, reconnecting) =
            (self.pool.clone(), self.cut_at, self.cut.clone(), self.lowest_after.clone(), self.reconnecting.clone());
        Arc::new(move |p| {
            if p.current_file.contains("reconnecting") {
                *reconnecting.lock().unwrap() = true;
                return;
            }
            let mut c = cut.lock().unwrap();
            match *c {
                None if p.transferred >= cut_at => {
                    *c = Some(p.transferred);
                    let pool = pool.clone();
                    tokio::spawn(async move { pool.close_all().await });
                }
                Some(_) => {
                    let mut l = lowest.lock().unwrap();
                    *l = (*l).min(p.transferred);
                }
                None => {}
            }
        })
    }

    fn check(&self) {
        let cut = self.cut.lock().unwrap().expect("the connection was never cut");
        assert!(*self.reconnecting.lock().unwrap(), "the row never said it was reconnecting");
        let lowest = *self.lowest_after.lock().unwrap();
        // It may redo what was in flight when the link went, never start over
        assert!(lowest + 16 * 1024 * 1024 >= cut, "started over: cut at {cut}, then fell back to {lowest}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_connection_resumes_instead_of_starting_over() {
    let root = tempfile::tempdir().unwrap();
    let port = start_server(root.path()).await;
    let c = client(true);
    let a = server_cfg(port, PASSWORD);
    let data: Vec<u8> = (0..40_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();

    // Download
    std::fs::write(root.path().join("archive.bin"), &data).unwrap();
    let local = tempfile::tempdir().unwrap();
    let dest = to_display_path(&local.path().join("archive.bin"));
    let cutter = Cutter::new(&c.pool, data.len() as u64);
    transfer::download_single(&c.pool, &a, "/archive.bin", &dest, cutter.progress(), &Cancel::default()).await.unwrap();
    cutter.check();
    assert!(std::fs::read(local.path().join("archive.bin")).unwrap() == data, "downloaded bytes differ");
    assert!(!local.path().join("archive.bin.ownssh-part").exists(), "the part file was left behind");

    // Upload
    let src = local.path().join("up.bin");
    std::fs::write(&src, &data).unwrap();
    let cutter = Cutter::new(&c.pool, data.len() as u64);
    transfer::upload_paths(&c.pool, &a, &[to_display_path(&src)], &["up.bin".to_string()], "/", &[], cutter.progress(), &Cancel::default()).await.unwrap();
    cutter.check();
    assert!(std::fs::read(root.path().join("up.bin")).unwrap() == data, "uploaded bytes differ");
}

fn watcher() -> ownssh::file_watcher::FileWatcher {
    ownssh::file_watcher::FileWatcher::new(Notifier::new(Arc::new(|| {})).0)
}

#[tokio::test(flavor = "multi_thread")]
async fn files_of_one_name_are_opened_side_by_side() {
    let root = tempfile::tempdir().unwrap();
    for d in ["a", "b"] {
        std::fs::create_dir(root.path().join(d)).unwrap();
        std::fs::write(root.path().join(d).join("config.py"), d).unwrap();
    }
    let port = start_server(root.path()).await;
    let (c, w, s) = (client(true), watcher(), server_cfg(port, PASSWORD));

    let a = w.open_remote_file(&c.pool, &s, "/a/config.py", None, &Cancel::default()).await.unwrap();
    let b = w.open_remote_file(&c.pool, &s, "/b/config.py", None, &Cancel::default()).await.unwrap();
    assert_ne!(a, b, "saving one would send it over the other");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "a");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");
    assert_eq!(a.file_name().unwrap(), "config.py", "the editor shows the real name");
    w.cleanup_all();
    assert!(!a.exists() && !b.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_that_were_not_sent_survive_reopening_and_quitting() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("notes.txt"), "from the server").unwrap();
    let port = start_server(root.path()).await;
    let (c, w, s) = (client(true), watcher(), server_cfg(port, PASSWORD));

    let local = w.open_remote_file(&c.pool, &s, "/notes.txt", None, &Cancel::default()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::write(&local, "an hour of work").unwrap();
    w.open_remote_file(&c.pool, &s, "/notes.txt", None, &Cancel::default()).await.unwrap();
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "an hour of work", "opening it again threw the edit away");
    w.cleanup_all();
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "an hour of work", "quitting threw the edit away");
    std::fs::remove_file(&local).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sending_an_edit_back_keeps_mode_and_link() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("deploy.sh"), "old").unwrap();
    let quirks = Arc::new(Quirks::default());
    quirks.modes.lock().unwrap().insert(root.path().join("deploy.sh"), 0o100750);
    quirks.links.lock().unwrap().insert("/current.sh".into(), "/deploy.sh".into());
    let port = start_quirky_server(root.path(), quirks.clone()).await;
    let (c, s) = (client(true), server_cfg(port, PASSWORD));

    let edited = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(edited.path(), "new").unwrap();
    ownssh::file_watcher::upload_file_atomic(&c.pool, &s, edited.path(), "/current.sh").await.unwrap();

    assert_eq!(std::fs::read_to_string(root.path().join("deploy.sh")).unwrap(), "new");
    assert!(quirks.links.lock().unwrap().contains_key("/current.sh"), "the link was replaced by a file");
    let mode = quirks.modes.lock().unwrap().get(&root.path().join("deploy.sh")).copied();
    assert_eq!(mode.map(|m| m & 0o777), Some(0o750), "the script can no longer be run");
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1, "something was left behind");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_a_socket_and_odd_names_can_be_downloaded_and_deleted() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("main.py"), "code").unwrap();
    std::fs::write(app.join("rpc.sock"), "").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("odd"), "half past twelve").unwrap();
    let quirks = Arc::new(Quirks::default());
    quirks.modes.lock().unwrap().insert(app.join("rpc.sock"), 0o140755);
    for name in ["log-12:30.txt", "..\\..\\evil.txt"] {
        // Listed in /app, and asked for by the path the client puts together
        quirks.aliases.lock().unwrap().insert(format!("/app//{name}"), outside.path().join("odd"));
        quirks.aliases.lock().unwrap().insert(format!("/app/{name}"), outside.path().join("odd"));
    }
    let port = start_quirky_server(root.path(), quirks.clone()).await;
    let (c, s) = (client(true), server_cfg(port, PASSWORD));

    let base = tempfile::tempdir().unwrap();
    let dest = base.path().join("x/y");
    std::fs::create_dir_all(&dest).unwrap();
    let target = [TransferTarget { path: "/app".into(), is_directory: true }];
    let into = to_display_path(&dest);
    let go = Cancel::default();
    let done = transfer::download_to(&c.pool, &s, &target, &into, ConflictPolicy::Replace, quiet(), &go);
    tokio::time::timeout(Duration::from_secs(20), done).await.expect("stuck on the socket").unwrap();
    assert_eq!(std::fs::read_to_string(dest.join("app/main.py")).unwrap(), "code");
    assert!(!dest.join("app/rpc.sock").exists());
    if cfg!(windows) {
        assert_eq!(std::fs::read_to_string(dest.join("app/log-12_30.txt")).unwrap(), "half past twelve");
        assert!(dest.join("app/.._.._evil.txt").exists());
    }
    assert!(!base.path().join("x/evil.txt").exists(), "a file name led out of the folder");

    quirks.aliases.lock().unwrap().clear();
    c.pool.delete(&s, "/app").await.unwrap();
    assert!(!app.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_copied_onto_itself_keeps_its_contents() {
    // On this machine: dropped back into the folder it is in, and "Replace"
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("a.txt"), "precious").unwrap();
    std::fs::write(dir.path().join("sub/b.txt"), "too").unwrap();
    let here = to_display_path(dir.path());
    let dropped = ["a.txt", "sub"].map(|n| to_display_path(&dir.path().join(n)));
    transfer::copy_into_local(&here, &dropped, ConflictPolicy::Replace, quiet(), &Cancel::default()).await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "precious");
    assert_eq!(std::fs::read_to_string(dir.path().join("sub/b.txt")).unwrap(), "too");

    // On a server that is saved twice
    let port = start_server(dir.path()).await;
    let (c, one) = (client(true), server_cfg(port, PASSWORD));
    let two = ServerConfig { id: "the same one".into(), ..one.clone() };
    let target = [TransferTarget { path: "/a.txt".into(), is_directory: false }];
    transfer::copy_remote(&c.pool, &one, &target, &two, "/", ConflictPolicy::Replace, quiet(), &Cancel::default()).await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "precious");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_file_with_a_telling_name_fails_at_once() {
    let root = tempfile::tempdir().unwrap();
    let port = start_server(root.path()).await;
    let (c, w, s) = (client(true), watcher(), server_cfg(port, PASSWORD));
    // Read as a sign of a dropped connection, "channel" meant two minutes of retries
    let go = Cancel::default();
    let open = w.open_remote_file(&c.pool, &s, "/channels.db", None, &go);
    let result = tokio::time::timeout(Duration::from_secs(5), open).await.expect("kept trying");
    assert!(result.is_err());
}

/// The user reads the fingerprint for longer than a server gets to answer.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes 17 seconds"]
async fn thinking_about_the_host_key_is_not_a_timeout() {
    let root = tempfile::tempdir().unwrap();
    let port = start_server(root.path()).await;
    let c = client_that_thinks(true, Duration::from_secs(17));
    c.pool.list(&server_cfg(port, PASSWORD), "/").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn two_downloads_of_one_name_at_once_do_not_mix() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(one.path().join("backup.sql"), vec![1u8; 9_000_000]).unwrap();
    std::fs::write(two.path().join("backup.sql"), vec![2u8; 9_000_000]).unwrap();
    let c = client(true);
    let (a, b) = (server_cfg(start_server(one.path()).await, PASSWORD), server_cfg(start_server(two.path()).await, PASSWORD));
    let dest = tempfile::tempdir().unwrap();
    let into = to_display_path(dest.path());
    let target = [TransferTarget { path: "/backup.sql".into(), is_directory: false }];
    let go = Cancel::default();
    let (x, y) = tokio::join!(
        transfer::download_to(&c.pool, &a, &target, &into, ConflictPolicy::Replace, quiet(), &go),
        transfer::download_to(&c.pool, &b, &target, &into, ConflictPolicy::Replace, quiet(), &go),
    );
    x.unwrap();
    y.unwrap();
    let mut firsts = Vec::new();
    for name in ["backup.sql", "backup (2).sql"] {
        let data = std::fs::read(dest.path().join(name)).unwrap();
        assert!(data.len() == 9_000_000 && data.iter().all(|b| *b == data[0]), "{name} is a mix of both");
        firsts.push(data[0]);
    }
    firsts.sort();
    assert_eq!(firsts, [1, 2]);
    // Done and gone: the next one may replace it
    assert_eq!(local_fs::conflicts(&into, &["other.sql".into()]), Vec::<String>::new());
}

/// Worded by the OS in the user's language, so it has to be recognised without reading it.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_is_not_there_is_worth_another_try() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let c = client(true);
    let err = c.pool.list(&server_cfg(closed, PASSWORD), "/").await.unwrap_err();
    let ssh = err.downcast_ref::<ownssh::ssh::SshError>().expect("typed error");
    assert!(ssh.unreachable, "{ssh}");

    let root = tempfile::tempdir().unwrap();
    let port = start_server(root.path()).await;
    let err = c.pool.list(&server_cfg(port, "wrong"), "/").await.unwrap_err();
    assert!(!err.downcast_ref::<ownssh::ssh::SshError>().unwrap().unreachable, "a wrong password stays wrong");
}

/// Presses Cancel once `at` bytes have moved.
fn cancel_at(at: u64) -> (ProgressFn, Cancel) {
    let cancel = Cancel::default();
    let button = cancel.clone();
    let progress: ProgressFn = Arc::new(move |p| {
        if p.transferred >= at {
            button.cancel();
        }
    });
    (progress, cancel)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

const BIG: usize = 24_000_000;

#[track_caller]
fn assert_cancelled<T: std::fmt::Debug>(result: anyhow::Result<T>) {
    let e = result.expect_err("it ran to the end");
    assert!(e.is::<Cancelled>(), "{e:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_download_leaves_what_was_there() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("big.bin"), vec![7u8; BIG]).unwrap();
    let port = start_server(root.path()).await;
    let (c, s) = (client(true), server_cfg(port, PASSWORD));
    let here = tempfile::tempdir().unwrap();
    let dest = here.path().join("big.bin");
    std::fs::write(&dest, "the old one").unwrap();

    let (progress, cancel) = cancel_at(BIG as u64 / 3);
    assert_cancelled(transfer::download_single(&c.pool, &s, "/big.bin", &to_display_path(&dest), progress, &cancel).await);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "the old one");
    assert_eq!(names(here.path()), ["big.bin"], "a half-written file was left behind");

    // The same name is free again, on the same connection
    transfer::download_single(&c.pool, &s, "/big.bin", &to_display_path(&dest), quiet(), &Cancel::default()).await.unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), BIG as u64);
    assert_eq!(c.prompts.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_upload_leaves_what_was_there() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("big.bin"), "the old one").unwrap();
    let port = start_server(root.path()).await;
    let (c, s) = (client(true), server_cfg(port, PASSWORD));
    let here = tempfile::tempdir().unwrap();
    std::fs::write(here.path().join("big.bin"), vec![7u8; BIG]).unwrap();
    std::fs::create_dir(here.path().join("dir")).unwrap();
    std::fs::write(here.path().join("dir/new.bin"), vec![7u8; BIG]).unwrap();
    let path = |n: &str| [to_display_path(&here.path().join(n))];

    // Over a file that exists
    let (progress, cancel) = cancel_at(BIG as u64 / 3);
    assert_cancelled(transfer::upload_to(&c.pool, &s, &path("big.bin"), "/", ConflictPolicy::Replace, progress, &cancel).await);
    assert_eq!(names(root.path()), ["big.bin"], "a half-written file was left behind");
    assert_eq!(std::fs::read_to_string(root.path().join("big.bin")).unwrap(), "the old one");

    // A new one, in a new folder
    let (progress, cancel) = cancel_at(BIG as u64 / 3);
    assert_cancelled(transfer::upload_to(&c.pool, &s, &path("dir"), "/", ConflictPolicy::Replace, progress, &cancel).await);
    assert!(names(&root.path().join("dir")).is_empty(), "a half-written file was left behind");

    // From one server to another, over a file that exists
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("new.bin"), "the old one").unwrap();
    std::fs::write(root.path().join("new.bin"), vec![7u8; BIG]).unwrap();
    let to = server_cfg(start_server(other.path()).await, PASSWORD);
    let target = [TransferTarget { path: "/new.bin".into(), is_directory: false }];
    let (progress, cancel) = cancel_at(BIG as u64 / 3);
    assert_cancelled(transfer::copy_remote(&c.pool, &s, &target, &to, "/", ConflictPolicy::Replace, progress, &cancel).await);
    assert_eq!(names(other.path()), ["new.bin"], "a half-written file was left behind");
    assert_eq!(std::fs::read_to_string(other.path().join("new.bin")).unwrap(), "the old one");

    // And not cancelled, each of them arrives
    let go = Cancel::default();
    transfer::upload_to(&c.pool, &s, &path("big.bin"), "/", ConflictPolicy::Replace, quiet(), &go).await.unwrap();
    transfer::upload_to(&c.pool, &s, &path("dir"), "/", ConflictPolicy::Replace, quiet(), &go).await.unwrap();
    transfer::copy_remote(&c.pool, &s, &target, &to, "/", ConflictPolicy::Replace, quiet(), &go).await.unwrap();
    for f in [root.path().join("big.bin"), root.path().join("dir/new.bin"), other.path().join("new.bin")] {
        assert_eq!(std::fs::metadata(&f).unwrap().len(), BIG as u64, "{}", f.display());
    }
    assert_eq!((names(root.path()).len(), names(other.path()).len()), (3, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_over_a_file_keeps_its_mode_even_where_no_new_file_can_be_made() {
    let root = tempfile::tempdir().unwrap();
    let there = root.path().join("run.sh");
    std::fs::write(&there, "the old one, and longer").unwrap();
    let quirks = Arc::new(Quirks::default());
    quirks.modes.lock().unwrap().insert(there.clone(), 0o100750);
    let port = start_quirky_server(root.path(), quirks.clone()).await;
    let (c, s) = (client(true), server_cfg(port, PASSWORD));
    let here = tempfile::tempdir().unwrap();
    let source = here.path().join("run.sh");

    for (locked, text) in [(false, "one"), (true, "two")] {
        quirks.no_new_files.store(locked, Ordering::SeqCst);
        std::fs::write(&source, text).unwrap();
        transfer::upload_to(&c.pool, &s, &[to_display_path(&source)], "/", ConflictPolicy::Replace, quiet(), &Cancel::default()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&there).unwrap(), text);
        assert_eq!(quirks.modes.lock().unwrap().get(&there).map(|m| m & 0o777), Some(0o750));
        assert_eq!(names(root.path()), ["run.sh"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_copy_on_this_machine_leaves_what_was_there() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(from.path().join("big.bin"), vec![7u8; BIG]).unwrap();
    std::fs::write(to.path().join("big.bin"), "the old one").unwrap();
    let (source, dest) = ([to_display_path(&from.path().join("big.bin"))], to_display_path(to.path()));

    let (progress, cancel) = cancel_at(BIG as u64 / 3);
    assert_cancelled(transfer::copy_into_local(&dest, &source, ConflictPolicy::Replace, progress, &cancel).await);
    assert_eq!(names(to.path()), ["big.bin"], "a half-written file was left behind");
    assert_eq!(std::fs::read_to_string(to.path().join("big.bin")).unwrap(), "the old one");

    transfer::copy_into_local(&dest, &source, ConflictPolicy::Replace, quiet(), &Cancel::default()).await.unwrap();
    assert_eq!(std::fs::metadata(to.path().join("big.bin")).unwrap().len(), BIG as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_file_can_be_cancelled() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("inject"), "small").unwrap();
    let port = start_server(root.path()).await;
    let (c, w, s) = (client(true), watcher(), server_cfg(port, PASSWORD));
    let local = w.open_remote_file(&c.pool, &s, "/inject", None, &Cancel::default()).await.unwrap();

    std::fs::write(root.path().join("inject"), vec![7u8; BIG]).unwrap();
    let (progress, cancel) = cancel_at(BIG as u64 / 3);
    assert_cancelled(w.open_remote_file(&c.pool, &s, "/inject", Some(progress), &cancel).await);
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "small");
    assert_eq!(names(local.parent().unwrap()), ["inject"], "a half-written file was left behind");

    // The copy from before may be open in an editor: what is saved there still counts
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::write(&local, "an hour of work").unwrap();
    w.cleanup_all();
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "an hour of work");
    std::fs::remove_file(&local).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_says_nothing_does_not_hold_up_cancelling() {
    // Takes connections and never answers
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (c, w, s) = (client(true), watcher(), server_cfg(silent.local_addr().unwrap().port(), PASSWORD));
    let cancel = Cancel::default();
    let button = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        button.cancel();
    });
    let open = tokio::time::timeout(Duration::from_secs(3), w.open_remote_file(&c.pool, &s, "/a", None, &cancel));
    assert_cancelled(open.await.expect("still waiting for the server"));
}
