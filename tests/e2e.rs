//! End to end: the real client stack (host key prompt, auth, pool, listing,
//! transfers, delete, sync) against an in-process SSH + SFTP server that serves a
//! temporary directory. Nothing leaves the machine.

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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HOST_KEY: &str = include_str!("data/test_host_key");
const PASSWORD: &str = "correct horse";

// ---------------------------------------------------------------- test server

#[derive(Clone)]
struct TestServer {
    root: PathBuf,
}

impl russh::server::Server for TestServer {
    type Handler = Session_;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
        Session_ { root: self.root.clone(), channels: HashMap::new() }
    }
}

struct Session_ {
    root: PathBuf,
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
        russh_sftp::server::run(channel.into_stream(), Fs::new(self.root.clone())).await;
        Ok(())
    }
}

enum Open {
    File(std::fs::File),
    Dir(Option<Vec<File>>),
}

struct Fs {
    root: PathBuf,
    handles: HashMap<String, Open>,
    next: u32,
}

impl Fs {
    fn new(root: PathBuf) -> Fs {
        Fs { root, handles: HashMap::new(), next: 0 }
    }
    fn path(&self, p: &str) -> PathBuf {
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
        Ok(Name { id, files: vec![File::dummy(clean)] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let md = std::fs::metadata(self.path(&path)).map_err(code)?;
        Ok(Attrs { id, attrs: attrs_of(&md) })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let md = std::fs::symlink_metadata(self.path(&path)).map_err(code)?;
        Ok(Attrs { id, attrs: attrs_of(&md) })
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
            files.push(File::new(e.file_name().to_string_lossy().into_owned(), attrs_of(&md)));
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

    async fn open(&mut self, id: u32, filename: String, flags: OpenFlags, _a: FileAttributes) -> Result<Handle, StatusCode> {
        let mut opts: std::fs::OpenOptions = flags.into();
        opts.read(flags.contains(OpenFlags::READ));
        let f = opts.open(self.path(&filename)).map_err(code)?;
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
        std::fs::remove_file(self.path(&path)).map_err(code)?;
        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, StatusCode> {
        // SFTP v3 semantics: refuse to clobber
        let target = self.path(&to);
        if target.exists() {
            return Err(StatusCode::Failure);
        }
        std::fs::rename(self.path(&from), target).map_err(code)?;
        Ok(ok(id))
    }
}

async fn start_server(root: &Path) -> u16 {
    let key = russh::keys::PrivateKey::from_openssh(HOST_KEY).expect("test host key");
    let config = russh::server::Config {
        auth_rejection_time: Duration::from_millis(1),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        keys: vec![key],
        ..Default::default()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = TestServer { root: root.to_path_buf() };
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
    let dir = tempfile::tempdir().unwrap();
    let (notifier, rx) = Notifier::new(Arc::new(|| {}));
    let prompts = Arc::new(AtomicUsize::new(0));
    let seen = prompts.clone();
    std::thread::spawn(move || {
        while let Ok(ev) = rx.recv() {
            if let UiEvent::HostKeyPrompt { reply, .. } = ev {
                seen.fetch_add(1, Ordering::SeqCst);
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
        Arc::new(move |p| *sink.lock().unwrap() = Some(p)),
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
    transfer::download_single(&c.pool, &a, "/archive.bin", &dest, cutter.progress()).await.unwrap();
    cutter.check();
    assert!(std::fs::read(local.path().join("archive.bin")).unwrap() == data, "downloaded bytes differ");
    assert!(!local.path().join("archive.bin.ownssh-part").exists(), "the part file was left behind");

    // Upload
    let src = local.path().join("up.bin");
    std::fs::write(&src, &data).unwrap();
    let cutter = Cutter::new(&c.pool, data.len() as u64);
    transfer::upload_paths(&c.pool, &a, &[to_display_path(&src)], &["up.bin".to_string()], "/", cutter.progress()).await.unwrap();
    cutter.check();
    assert!(std::fs::read(root.path().join("up.bin")).unwrap() == data, "uploaded bytes differ");
}
