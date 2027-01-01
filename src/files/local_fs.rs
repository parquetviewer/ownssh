//! The local side of a file pane. Mirrors the SFTP operations so one view can
//! drive either, and speaks the same `FileEntry` shape back.
//!
//! Paths cross this boundary in forward slashes on every platform — the UI
//! splits and joins them the same way for both panes, and only this file knows
//! that `C:/Users/me` has to become `C:\Users\me` before the OS sees it. The
//! OS itself accepts either separator on Windows; it is the text the user reads,
//! and the string comparisons the UI makes, that have to stay consistent.

use crate::cancel::Cancel;
use crate::sftp::{part_path, sort_entries};
use crate::types::{FileEntry, Progress, is_never_transferred};
use crate::unique_name::next_free_name;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---- Path shape ----

pub fn to_display_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Back to whatever this OS calls a path.
pub fn native(p: &str) -> PathBuf {
    PathBuf::from(p)
}

pub fn join_local(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), name)
}

/// The directory above, or None at the root.
pub fn parent_local(dir: &str) -> Option<String> {
    let trimmed = dir.trim_end_matches('/');
    let cut = trimmed.rfind('/')?;
    let head = &trimmed[..cut];
    if head.is_empty() {
        return Some("/".into());
    }
    // C:/Users goes up to C:/ — a bare `C:` means "wherever that drive last
    // was" to Windows, which is not a directory anyone asked for.
    if head.len() == 2 && head.ends_with(':') {
        return Some(format!("{head}/"));
    }
    Some(head.to_string())
}

pub fn base_local(p: &str) -> String {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p).to_string()
}

/// `name`, as sent by a server, turned into one this machine can hold a file under.
/// Servers allow names that mean something else here: on Windows `log-12:30.txt`
/// would write into a hidden stream of a file called `log-12`, and a backslash
/// would leave the folder the file was meant for.
pub fn safe_name(name: &str) -> String {
    let refused = |c: char| c == '/' || c == '\0' || (cfg!(windows) && (c < ' ' || r#"\:*?"<>|"#.contains(c)));
    let mut safe: String = name.chars().map(|c| if refused(c) { '_' } else { c }).collect();
    if safe.is_empty() || safe == "." || safe == ".." {
        return "_".into();
    }
    if cfg!(windows) {
        // Windows drops these from the end of a name, so `a.` would land on `a`
        if safe.ends_with(['.', ' ']) {
            safe.pop();
            safe.push('_');
        }
        let stem = safe.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n != "0" && n.chars().all(|c| c.is_ascii_digit()));
        if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
            safe.insert(0, '_');
        }
    }
    safe
}

/// Names handed out in one local folder during one transfer. Two arrivals must not
/// land on each other: a server can hold `Readme` and `README` side by side, while
/// Windows and macOS take them for one file.
#[derive(Default)]
pub struct Claimed(std::collections::HashSet<String>);

impl Claimed {
    fn key(name: &str) -> String {
        if cfg!(any(windows, target_os = "macos")) { name.to_lowercase() } else { name.to_string() }
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains(&Self::key(name))
    }

    pub fn add(&mut self, name: &str) {
        self.0.insert(Self::key(name));
    }

    /// The name an entry called `name` on the server gets in a folder being filled.
    pub fn claim(&mut self, name: &str, is_directory: bool) -> String {
        let name = next_free_name(&safe_name(name), is_directory, |c| self.has(c));
        self.add(&name);
        name
    }
}

/// Files and folders that transfers are writing at this moment, as the user will see
/// them — a download has no file under its own name until it is complete.
static ARRIVING: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Holds places in `ARRIVING` for as long as the transfer runs.
pub struct Arriving(Vec<String>);

impl Arriving {
    pub fn new<'a>(paths: impl Iterator<Item = &'a String>) -> Arriving {
        let keys: Vec<String> = paths.map(|p| Claimed::key(p)).collect();
        ARRIVING.lock().unwrap().extend(keys.iter().cloned());
        Arriving(keys)
    }
}

impl Drop for Arriving {
    fn drop(&mut self) {
        let mut all = ARRIVING.lock().unwrap();
        for key in &self.0 {
            all.remove(key);
        }
    }
}

/// Another transfer is writing `path` right now.
pub fn is_arriving(path: &str) -> bool {
    ARRIVING.lock().unwrap().contains(&Claimed::key(path))
}

/// Both paths lead to one file or folder that exists.
fn is_same(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// `dir` is `folder` itself or somewhere inside it.
pub fn is_inside(dir: &str, folder: &str) -> bool {
    matches!((fs::canonicalize(native(dir)), fs::canonicalize(native(folder))), (Ok(d), Ok(f)) if d.starts_with(&f))
}

// ---- Reading ----

pub fn home_dir() -> String {
    to_display_path(&crate::ssh::home_dir())
}

/// Drive roots on Windows, `/` everywhere else.
pub fn roots() -> Vec<String> {
    if !cfg!(windows) {
        return vec!["/".into()];
    }
    (b'A'..=b'Z')
        .map(|l| format!("{}:/", l as char))
        .filter(|root| Path::new(root).exists())
        .collect()
}

fn entry_of(name: String, md: &fs::Metadata, is_symlink: bool) -> FileEntry {
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode()
    };
    #[cfg(not(unix))]
    let mode = if md.is_dir() { 0o040755 } else { 0o100644 };
    FileEntry { name, mode, size: md.len(), mtime, is_dir: md.is_dir(), is_symlink }
}

pub fn list(dir: &str) -> Result<Vec<FileEntry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(native(dir)).with_context(|| format!("cannot read {dir}"))? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        let is_symlink = item.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        // metadata follows links: a link shows what it points at, the way the
        // remote listing does. A broken one still earns a row rather than vanishing.
        let md = match fs::metadata(item.path()) {
            Ok(md) => md,
            Err(_) => match fs::symlink_metadata(item.path()) {
                Ok(md) => md,
                Err(_) => continue,
            },
        };
        entries.push(entry_of(name, &md, is_symlink));
    }
    sort_entries(&mut entries);
    Ok(entries)
}

pub fn exists(p: &str) -> bool {
    native(p).exists()
}

pub fn is_directory(p: &str) -> bool {
    native(p).is_dir()
}

/// Which of `names` are already in `dir` — the conflict check before a drop.
pub fn conflicts(dir: &str, names: &[String]) -> Vec<String> {
    let taken = |n: &str| {
        let path = join_local(dir, &safe_name(n));
        exists(&path) || is_arriving(&path)
    };
    names.iter().filter(|n| taken(n)).cloned().collect()
}

// ---- Writing ----

pub fn mkdir(p: &str) -> Result<()> {
    Ok(fs::create_dir_all(native(p))?)
}

pub fn delete(p: &str) -> Result<()> {
    // A link is unlinked, never followed — deleting a shortcut to a folder must
    // not take the folder with it. Matches remove_entry() on the remote side.
    let target = native(p);
    let md = fs::symlink_metadata(&target)?;
    if md.is_dir() {
        fs::remove_dir_all(&target)?;
    } else if md.file_type().is_symlink() && fs::metadata(&target).map(|m| m.is_dir()).unwrap_or(false) {
        // A directory link on Windows is removed like a directory, without recursion
        fs::remove_dir(&target).or_else(|_| fs::remove_file(&target))?;
    } else {
        fs::remove_file(&target)?;
    }
    Ok(())
}

/// Refuses to take the place of something else, as a server does. The OS would
/// replace it without a word. Changing only the case of a name is still a rename.
pub fn rename(from: &str, to: &str) -> Result<()> {
    let (source, target) = (native(from), native(to));
    if fs::symlink_metadata(&target).is_ok() && !is_same(&source, &target) {
        anyhow::bail!("{} already exists", base_local(to));
    }
    Ok(fs::rename(source, target)?)
}

/// Opens `p` in its default program. A file no program is set up for gets the
/// "Open with" dialog on Windows, as it does when double-clicked in Explorer.
pub async fn open_with_default(p: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        // Starting a program can take a moment and may want COM: not on the caller's thread
        let path = p.to_path_buf();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(windows_open(&path));
        });
        match rx.await.context("opening the file was interrupted")? {
            Ok(()) => Ok(()),
            Err(e) if has_no_program(&e) => open_with_chooser(p).await,
            // The user said no to the administrator prompt
            Err(e) if e.raw_os_error() == Some(ERROR_CANCELLED) => Ok(()),
            Err(e) => Err(e).with_context(|| format!("cannot open {}", p.display())),
        }
    }
    #[cfg(not(windows))]
    {
        open::that(p).with_context(|| format!("cannot open {}", p.display()))
    }
}

#[cfg(windows)]
const ERROR_CANCELLED: i32 = 1223;

/// Windows has no program for this type of file, or the one it had is gone.
#[cfg(windows)]
fn has_no_program(e: &std::io::Error) -> bool {
    const ERROR_NO_ASSOCIATION: i32 = 1155;
    e.raw_os_error() == Some(ERROR_NO_ASSOCIATION)
}

/// What a double click does, except that a failure is returned and not shown.
#[cfg(windows)]
fn windows_open(path: &Path) -> std::io::Result<()> {
    use std::ffi::c_void;
    /// SHELLEXECUTEINFOW
    #[repr(C)]
    struct ShellExecuteInfo {
        size: u32,
        mask: u32,
        hwnd: *mut c_void,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        inst_app: *mut c_void,
        id_list: *mut c_void,
        class: *const u16,
        class_key: *mut c_void,
        hot_key: u32,
        icon_or_monitor: *mut c_void,
        process: *mut c_void,
    }
    // The thread ends right after the call, so the call has to finish its work first
    const SEE_MASK_NOASYNC: u32 = 0x100;
    const SEE_MASK_FLAG_NO_UI: u32 = 0x400;
    const SW_SHOWNORMAL: i32 = 1;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
    }
    let wide = shell_path(path)?;
    let mut info = ShellExecuteInfo {
        size: std::mem::size_of::<ShellExecuteInfo>() as u32,
        mask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: std::ptr::null_mut(),
        verb: std::ptr::null(),
        file: wide.as_ptr(),
        parameters: std::ptr::null(),
        directory: std::ptr::null(),
        show: SW_SHOWNORMAL,
        inst_app: std::ptr::null_mut(),
        id_list: std::ptr::null_mut(),
        class: std::ptr::null(),
        class_key: std::ptr::null_mut(),
        hot_key: 0,
        icon_or_monitor: std::ptr::null_mut(),
        process: std::ptr::null_mut(),
    };
    with_com(|| {
        // SAFETY: `info` is laid out as SHELLEXECUTEINFOW with its size filled in, and
        // `wide` is a NUL-terminated UTF-16 string that outlives the call.
        match unsafe { ShellExecuteExW(&mut info) } {
            0 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        }
    })
}

/// `path` the way the shell takes it: full, with backslashes, NUL-terminated.
#[cfg(windows)]
fn shell_path(path: &Path) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    Ok(std::path::absolute(path)?.as_os_str().encode_wide().chain(std::iter::once(0)).collect())
}

/// Runs `f` with COM initialised on this thread, for that long only.
#[cfg(windows)]
fn with_com<T>(f: impl FnOnce() -> T) -> T {
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut std::ffi::c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }
    // SAFETY: the reserved argument is null as required, and COM is released only
    // when this call is the one that got it.
    unsafe {
        let init = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let result = f();
        if init >= 0 {
            CoUninitialize();
        }
        result
    }
}

/// Lets the user pick the program that opens `p`, instead of the default one.
/// On Windows that is the system "How do you want to open this file?" dialog;
/// elsewhere there is no such dialog to call, so an application is picked from disk.
pub async fn open_with_chooser(p: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        // The dialog is modal and wants COM, so it gets a thread of its own
        let path = p.to_path_buf();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(windows_open_with(&path));
        });
        let hr = rx.await.context("the Open with dialog went away")??;
        // Closing the dialog without a choice is not an error
        const CANCELLED: i32 = (0x8007_0000 | ERROR_CANCELLED as u32) as i32;
        if hr < 0 && hr != CANCELLED {
            anyhow::bail!("cannot open {} (error 0x{:08X})", p.display(), hr as u32);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let mut dialog = rfd::AsyncFileDialog::new().set_title("Open with…");
        if cfg!(target_os = "macos") {
            dialog = dialog.set_directory("/Applications");
        }
        let Some(app) = dialog.pick_file().await else { return Ok(()) };
        open::with(p, app.path().to_string_lossy().as_ref()).with_context(|| format!("cannot open {}", p.display()))
    }
}

/// The system "How do you want to open this file?" dialog. Returns its HRESULT.
#[cfg(windows)]
fn windows_open_with(path: &Path) -> std::io::Result<i32> {
    #[repr(C)]
    struct OpenAsInfo {
        file: *const u16,
        class: *const u16,
        flags: u32,
    }
    const OAIF_ALLOW_REGISTRATION: u32 = 0x1;
    const OAIF_EXEC: u32 = 0x4;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHOpenWithDialog(hwnd: *mut std::ffi::c_void, info: *const OpenAsInfo) -> i32;
    }
    let wide = shell_path(path)?;
    let info = OpenAsInfo { file: wide.as_ptr(), class: std::ptr::null(), flags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
    Ok(with_com(|| unsafe { SHOpenWithDialog(std::ptr::null_mut(), &info) }))
}

/// `report.txt` beside an existing one, or one that arrived a moment ago, becomes
/// `report (2).txt`.
pub fn unique_name(dir: &str, name: &str, is_directory: bool, claimed: &Claimed) -> String {
    next_free_name(name, is_directory, |c| {
        let path = join_local(dir, c);
        claimed.has(c) || exists(&path) || is_arriving(&path)
    })
}

/// What a walk over a local tree comes across: `path`, and where it sits under the
/// source it started from (empty for the source itself).
pub struct Found {
    pub path: PathBuf,
    pub inside: Vec<String>,
    pub is_dir: bool,
    pub size: u64,
}

/// Everything under `source` that a transfer carries, folders before what is in them.
///
/// Build junk is left behind at every level. A link is carried as what it points at,
/// except one that leads nowhere, which has nothing to carry, and one that leads back
/// up its own tree, which would never end.
pub fn walk(source: &Path) -> Result<Vec<Found>> {
    fn step(path: &Path, inside: &[String], above: &[PathBuf], out: &mut Vec<Found>) -> Result<()> {
        let md = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        out.push(Found { path: path.to_path_buf(), inside: inside.to_vec(), is_dir: md.is_dir(), size: md.len() });
        if !md.is_dir() {
            return Ok(());
        }
        let mut above = above.to_vec();
        above.push(fs::canonicalize(path)?);
        for item in fs::read_dir(path).with_context(|| format!("cannot read {}", path.display()))? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            let is_link = item.file_type()?.is_symlink();
            let is_dir = match fs::metadata(item.path()) {
                Ok(md) => md.is_dir(),
                Err(_) if is_link => continue,
                Err(e) => return Err(e).with_context(|| format!("cannot read {}", item.path().display())),
            };
            if is_dir && is_never_transferred(&name) {
                continue;
            }
            if is_dir && is_link && fs::canonicalize(item.path()).is_ok_and(|real| above.contains(&real)) {
                continue;
            }
            let mut inside = inside.to_vec();
            inside.push(name);
            step(&item.path(), &inside, &above, out)?;
        }
        Ok(())
    }
    let mut out = Vec::new();
    step(source, &[], &[], &mut out)?;
    Ok(out)
}

// ---- Local → local copy (files dropped from the OS onto a local pane) ----

pub type ProgressFn = std::sync::Arc<dyn Fn(Progress) + Send + Sync>;

pub async fn copy_into(
    sources: &[String],
    dest_dir: &str,
    names: &[String],
    on_progress: ProgressFn,
    cancel: &Cancel,
) -> Result<()> {
    let base = native(dest_dir);
    let mut found = Vec::new();
    for (src, name) in sources.iter().zip(names) {
        for item in walk(&native(src))? {
            let to = item.inside.iter().fold(base.join(name), |p, part| p.join(part));
            found.push((item, to));
        }
    }

    let total: u64 = found.iter().filter(|(f, _)| !f.is_dir).map(|(f, _)| f.size).sum();
    let mut transferred = 0u64;

    for (item, to) in &found {
        if item.is_dir {
            tokio::fs::create_dir_all(to).await?;
            continue;
        }
        // Dropped back where it came from: writing it over itself would empty it first
        if is_same(&item.path, to) {
            transferred += item.size;
            continue;
        }
        let label = to_display_path(to.strip_prefix(&base).unwrap_or(to));
        // Under another name until it is complete: what it replaces stays whole if the
        // copy is stopped
        let part = part_path(to);
        let copied = cancel
            .or(async {
                let mut input = tokio::fs::File::open(&item.path).await.with_context(|| format!("cannot read {}", item.path.display()))?;
                let mut output = tokio::fs::File::create(&part).await.with_context(|| format!("cannot write {}", part.display()))?;
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    let n = input.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    output.write_all(&buf[..n]).await?;
                    transferred += n as u64;
                    on_progress(Progress { transferred, total, current_file: label.clone() });
                }
                output.flush().await?;
                // A script stays one that can be run
                #[cfg(unix)]
                output.set_permissions(input.metadata().await?.permissions()).await?;
                // Closed for real: the rename needs it shut
                drop(output.into_std().await);
                tokio::fs::rename(&part, to).await.with_context(|| format!("cannot write {}", to.display()))
            })
            .await;
        if copied.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
            return copied;
        }
    }
    on_progress(Progress { transferred: total, total, current_file: String::new() });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_stops_at_the_root() {
        assert_eq!(parent_local("/home/me"), Some("/home".into()));
        assert_eq!(parent_local("/home"), Some("/".into()));
        assert_eq!(parent_local("/"), None);
        assert_eq!(parent_local("C:/Users"), Some("C:/".into()));
        assert_eq!(parent_local("C:/Users/me"), Some("C:/Users".into()));
        assert_eq!(parent_local("C:/"), None);
    }

    #[test]
    fn join_handles_drive_roots() {
        assert_eq!(join_local("C:/", "x"), "C:/x");
        assert_eq!(join_local("/home/me", "x"), "/home/me/x");
        assert_eq!(join_local("/", "x"), "/x");
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_file_is_a_plain_error_and_not_a_missing_program() {
        let dir = tempfile::tempdir().unwrap();
        let e = windows_open(&dir.path().join("gone.txt")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        assert!(!has_no_program(&e));
        assert!(has_no_program(&std::io::Error::from_raw_os_error(1155)));
    }

    #[cfg(windows)]
    #[test]
    fn the_shell_gets_backslashes() {
        let wide = shell_path(Path::new("C:/some dir/data.db")).unwrap();
        assert_eq!(String::from_utf16(&wide).unwrap(), "C:\\some dir\\data.db\0");
    }

    #[test]
    fn names_from_a_server_stay_in_their_folder() {
        assert_eq!(safe_name("report.txt"), "report.txt");
        assert_eq!(safe_name(".env"), ".env");
        assert_eq!(safe_name(".."), "_");
        assert_eq!(safe_name("../../evil"), ".._.._evil");
        if cfg!(windows) {
            assert_eq!(safe_name("log-12:30.txt"), "log-12_30.txt");
            assert_eq!(safe_name("..\\..\\evil"), ".._.._evil");
            assert_eq!(safe_name("what?."), "what__");
            assert_eq!(safe_name("aux.log"), "_aux.log");
            assert_eq!(safe_name("com1"), "_com1");
            assert_eq!(safe_name("company.txt"), "company.txt");
        }
        let mut claimed = Claimed::default();
        assert_eq!(claimed.claim("README", false), "README");
        let second = claimed.claim("readme", false);
        assert_eq!(second, if cfg!(any(windows, target_os = "macos")) { "readme (2)" } else { "readme" });
    }

    #[test]
    fn renaming_does_not_replace_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| to_display_path(&dir.path().join(n));
        fs::write(at("a.txt"), "a").unwrap();
        fs::write(at("b.txt"), "b").unwrap();
        assert!(rename(&at("a.txt"), &at("b.txt")).is_err());
        assert_eq!(fs::read_to_string(at("b.txt")).unwrap(), "b");
        rename(&at("a.txt"), &at("A.txt")).unwrap();
        rename(&at("A.txt"), &at("c.txt")).unwrap();
        assert_eq!(fs::read_to_string(at("c.txt")).unwrap(), "a");
    }

    /// `link` leads to the folder `to`. On Windows a junction, which needs no rights.
    fn link_dir(to: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    #[test]
    fn a_walk_survives_links_that_lead_back_or_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let (tree, other) = (dir.path().join("tree"), dir.path().join("other"));
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::write(tree.join("sub/f.txt"), "f").unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("o.txt"), "o").unwrap();
        fs::create_dir(dir.path().join("gone")).unwrap();
        link_dir(&tree, &tree.join("sub").join("back"));
        link_dir(&other, &tree.join("other"));
        link_dir(&dir.path().join("gone"), &tree.join("broken"));
        fs::remove_dir(dir.path().join("gone")).unwrap();

        let mut found: Vec<String> = walk(&tree).unwrap().into_iter().map(|f| f.inside.join("/")).collect();
        found.sort();
        assert_eq!(found, ["", "other", "other/o.txt", "sub", "sub/f.txt"]);
    }

    #[test]
    fn list_sorts_folders_first() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b.txt"), "12345").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("a.txt"), "").unwrap();
        let entries = list(&to_display_path(dir.path())).unwrap();
        let names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, [("sub", true), ("a.txt", false), ("b.txt", false)]);
        assert_eq!(entries[2].size, 5);
    }

    #[test]
    fn unique_name_numbers_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let d = to_display_path(dir.path());
        fs::write(dir.path().join("report.txt"), "").unwrap();
        fs::create_dir(dir.path().join("my.backup")).unwrap();
        assert_eq!(unique_name(&d, "report.txt", false, &Claimed::default()), "report (2).txt");
        assert_eq!(unique_name(&d, "my.backup", true, &Claimed::default()), "my.backup (2)");
        assert_eq!(unique_name(&d, "fresh.txt", false, &Claimed::default()), "fresh.txt");
    }

    #[tokio::test]
    async fn copy_skips_build_junk_and_reports_progress() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        fs::create_dir_all(src.path().join("proj/node_modules/dep")).unwrap();
        fs::write(src.path().join("proj/node_modules/dep/index.js"), "junk").unwrap();
        fs::create_dir_all(src.path().join("proj/empty")).unwrap();
        fs::write(src.path().join("proj/main.py"), "print(1)").unwrap();

        let last = std::sync::Arc::new(std::sync::Mutex::new(None));
        let sink = last.clone();
        copy_into(
            &[to_display_path(&src.path().join("proj"))],
            &to_display_path(dst.path()),
            &["proj (2)".to_string()],
            std::sync::Arc::new(move |p| *sink.lock().unwrap() = Some(p)),
            &Cancel::default(),
        )
        .await
        .unwrap();

        assert!(dst.path().join("proj (2)/main.py").exists());
        assert!(dst.path().join("proj (2)/empty").is_dir());
        assert!(!dst.path().join("proj (2)/node_modules").exists());
        let p = last.lock().unwrap().clone().unwrap();
        assert_eq!((p.transferred, p.total), (8, 8));
    }
}
