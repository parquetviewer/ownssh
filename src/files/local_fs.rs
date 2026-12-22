//! The local side of a file pane. Mirrors the SFTP operations so one view can
//! drive either, and speaks the same `FileEntry` shape back.
//!
//! Paths cross this boundary in forward slashes on every platform — the UI
//! splits and joins them the same way for both panes, and only this file knows
//! that `C:/Users/me` has to become `C:\Users\me` before the OS sees it. The
//! OS itself accepts either separator on Windows; it is the text the user reads,
//! and the string comparisons the UI makes, that have to stay consistent.

use crate::sftp::sort_entries;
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
    names.iter().filter(|n| exists(&join_local(dir, n))).cloned().collect()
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

pub fn rename(from: &str, to: &str) -> Result<()> {
    Ok(fs::rename(native(from), native(to))?)
}

pub fn open_with_os(p: &str) -> Result<()> {
    open::that(native(p)).with_context(|| format!("cannot open {p}"))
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
        let hr = rx.await.context("the Open with dialog went away")?;
        // Closing the dialog without a choice is not an error
        const CANCELLED: i32 = 0x8007_04C7_u32 as i32;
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
fn windows_open_with(path: &Path) -> i32 {
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct OpenAsInfo {
        file: *const u16,
        class: *const u16,
        flags: u32,
    }
    const OAIF_ALLOW_REGISTRATION: u32 = 0x1;
    const OAIF_EXEC: u32 = 0x4;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHOpenWithDialog(hwnd: *mut std::ffi::c_void, info: *const OpenAsInfo) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut std::ffi::c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let info = OpenAsInfo { file: wide.as_ptr(), class: std::ptr::null(), flags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call, and
    // COM is initialised on this thread for the call's duration only.
    unsafe {
        let init = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let hr = SHOpenWithDialog(std::ptr::null_mut(), &info);
        if init >= 0 {
            CoUninitialize();
        }
        hr
    }
}

/// `report.txt` beside an existing one becomes `report (2).txt`.
pub fn unique_name(dir: &str, name: &str) -> String {
    let is_dir = is_directory(&join_local(dir, name));
    next_free_name(name, is_dir, |candidate| exists(&join_local(dir, candidate)))
}

// ---- Local → local copy (files dropped from the OS onto a local pane) ----

#[derive(Clone, Debug)]
pub struct CopyJob {
    pub from: PathBuf,
    pub to: PathBuf,
    pub size: u64,
}

/// Every file under `source`, with the destination each one is headed for.
/// An empty directory has no files to carry it, so it is created up front.
fn plan_copy(source: &Path, dest: &Path, out: &mut Vec<CopyJob>) -> Result<()> {
    let md = fs::metadata(source)?;
    if !md.is_dir() {
        out.push(CopyJob { from: source.to_path_buf(), to: dest.to_path_buf(), size: md.len() });
        return Ok(());
    }
    let before = out.len();
    for item in fs::read_dir(source)? {
        let item = item?;
        let name = item.file_name();
        if item.file_type()?.is_dir() && is_never_transferred(&name.to_string_lossy()) {
            continue;
        }
        plan_copy(&item.path(), &dest.join(&name), out)?;
    }
    if out.len() == before {
        fs::create_dir_all(dest)?;
    }
    Ok(())
}

pub type ProgressFn = std::sync::Arc<dyn Fn(Progress) + Send + Sync>;

pub async fn copy_into(
    sources: &[String],
    dest_dir: &str,
    names: &[String],
    on_progress: ProgressFn,
) -> Result<()> {
    let base = native(dest_dir);
    let mut jobs = Vec::new();
    for (src, name) in sources.iter().zip(names) {
        plan_copy(&native(src), &base.join(name), &mut jobs)?;
    }

    let total: u64 = jobs.iter().map(|j| j.size).sum();
    let mut transferred = 0u64;

    for job in &jobs {
        let label = to_display_path(job.to.strip_prefix(&base).unwrap_or(&job.to));
        if let Some(parent) = job.to.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut input = tokio::fs::File::open(&job.from).await?;
        let mut output = tokio::fs::File::create(&job.to).await?;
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
        assert_eq!(unique_name(&d, "report.txt"), "report (2).txt");
        assert_eq!(unique_name(&d, "my.backup"), "my.backup (2)");
        assert_eq!(unique_name(&d, "fresh.txt"), "fresh.txt");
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
