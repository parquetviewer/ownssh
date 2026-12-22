//! One file pane, two filesystems. Everything the view does that is not about
//! pixels goes through `Fs`, so the same component drives an SFTP directory on a
//! server and a folder on this machine.

use super::theme::*;
use super::widgets::*;
use super::transfers::{Direction, Hub, Status};
use crate::core::Core;
use crate::file_watcher::upload_file_atomic;
use crate::local_fs::{self, ProgressFn};
use crate::sftp::{join_remote, remote_dirname};
use crate::transfer;
use crate::types::{
    ConflictPolicy, FileEntry, Progress, ServerConfig, TransferResult, TransferTarget, is_never_transferred,
    never_transferred_note,
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, DragAndDrop, FontId, Key, Layout, PointerButton, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, Vec2,
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// How long a running row may say nothing before it is offered a ✕. Generous on
/// purpose: one enormous file only reports on the whole percent, so a slow link
/// can genuinely be quiet for a while — and the ✕ only hides a row, so offering
/// it to a transfer that turns out to be alive costs nothing.
const STALL: Duration = Duration::from_secs(30);

/// The transfer list under the files: a header line, then rows of this height,
/// at most this many on screen before the rest scroll.
const TRANSFER_HEAD_H: f32 = 26.0;
const TRANSFER_ROW_H: f32 = 44.0;
const TRANSFER_ROWS_SHOWN: usize = 3;

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub enum Backend {
    Remote(ServerConfig),
    Local { start: Option<String> },
}

/// What is being dragged between panes. The payload cannot travel as text: a pane
/// has to know what is coming while the pointer is still moving over it.
#[derive(Clone)]
pub struct PaneDrag {
    /// The pane the drag started from — dropping onto itself is a no-op.
    pub origin: u64,
    pub origin_dir: String,
    /// The server behind a remote source, None for a local one.
    pub server: Option<ServerConfig>,
    pub targets: Vec<TransferTarget>,
}

/// Backend operations, uniform across the two sides.
#[derive(Clone)]
struct Fs {
    core: Arc<Core>,
    backend: Backend,
}

impl Fs {
    fn is_local(&self) -> bool {
        matches!(self.backend, Backend::Local { .. })
    }

    fn join(&self, dir: &str, name: &str) -> String {
        if self.is_local() { local_fs::join_local(dir, name) } else { join_remote(dir, name) }
    }

    fn parent(&self, dir: &str) -> Option<String> {
        if self.is_local() {
            local_fs::parent_local(dir)
        } else if dir == "/" || dir.is_empty() {
            None
        } else {
            Some(remote_dirname(dir.trim_end_matches('/')))
        }
    }

    async fn home(&self) -> anyhow::Result<String> {
        match &self.backend {
            Backend::Remote(s) => self.core.pool.home_dir(s).await,
            Backend::Local { start } => Ok(start.clone().unwrap_or_else(local_fs::home_dir)),
        }
    }

    async fn list(&self, dir: &str) -> anyhow::Result<Vec<FileEntry>> {
        match &self.backend {
            Backend::Remote(s) => self.core.pool.list(s, dir).await,
            Backend::Local { .. } => {
                let dir = dir.to_string();
                tokio::task::spawn_blocking(move || local_fs::list(&dir)).await?
            }
        }
    }

    async fn mkdir(&self, path: &str) -> anyhow::Result<()> {
        match &self.backend {
            Backend::Remote(s) => self.core.pool.mkdir(s, path).await,
            Backend::Local { .. } => local_fs::mkdir(path),
        }
    }

    async fn remove(&self, path: &str) -> anyhow::Result<()> {
        match &self.backend {
            Backend::Remote(s) => self.core.pool.delete(s, path).await,
            Backend::Local { .. } => {
                let path = path.to_string();
                tokio::task::spawn_blocking(move || local_fs::delete(&path)).await?
            }
        }
    }

    async fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        match &self.backend {
            Backend::Remote(s) => self.core.pool.rename(s, from, to).await,
            Backend::Local { .. } => local_fs::rename(from, to),
        }
    }
}

fn format_size(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b < K {
        format!("{bytes} B")
    } else if b < K * K {
        format!("{:.1} KB", b / K)
    } else if b < K * K * K {
        format!("{:.1} MB", b / K / K)
    } else {
        format!("{:.1} GB", b / K / K / K)
    }
}

fn format_date(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn base_name(p: &str) -> String {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p).to_string()
}

fn error_text(e: &anyhow::Error) -> String {
    format!("{e:#}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Name,
    Size,
    Mtime,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Policy(ConflictPolicy),
    Cancel,
}

struct ConflictPrompt {
    conflicting: Vec<String>,
    total: usize,
    /// Only a destination this app names itself can rename around a clash.
    keep_both: bool,
    then: Box<dyn FnOnce(&mut FilePane, Choice)>,
}

struct Notice {
    local_path: PathBuf,
    remote_path: String,
    server: ServerConfig,
    uploading: bool,
}

enum Msg {
    Listed { epoch: u64, path: String, result: Result<Vec<FileEntry>, String> },
    Home(String),
    OpDone { refresh: Option<String>, error: Option<String> },
    /// The row itself was already settled in the hub; this is for the folder view.
    TransferDone { ok: bool, direction: Direction },
    Clashes(u64, Vec<String>),
    Roots(Vec<String>),
    PickedSave { remote: String, local: String },
    PickedDir(Vec<TransferTarget>, String),
    PickedUploads(Vec<String>),
    NoticeUploaded(PathBuf, Result<(), String>),
}

pub struct FilePane {
    pub uid: u64,
    core: Arc<Core>,
    fs: Fs,
    ctx: egui::Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,

    current: Option<String>,
    path_input: String,
    entries: Vec<FileEntry>,
    loading: bool,
    error: String,
    generation: u64,

    selected: BTreeSet<String>,
    anchor: Option<String>,
    sort: (SortCol, bool),

    new_dir: Option<String>,
    rename: Option<(String, String)>,
    pending_delete: Option<Vec<String>>,
    deleting: bool,

    /// Transfer rows live in the window-wide hub, so they outlive this pane being hidden or closed.
    hub: Hub,
    conflicts: VecDeque<ConflictPrompt>,
    checks: HashMap<u64, Box<dyn FnOnce(&mut FilePane, Vec<String>)>>,
    notices: Vec<Notice>,
    roots: Vec<String>,
    next_token: u64,
    /// A drag from another pane is over one of this pane's folder rows.
    drop_row_hovered: bool,
    /// The transfer list shows only its header line.
    transfers_folded: bool,
    /// Where the list was last drawn — the app asks which pane an OS drop landed on.
    pub last_rect: Rect,
}

impl FilePane {
    pub fn new(core: Arc<Core>, backend: Backend, ctx: &egui::Context) -> FilePane {
        let (tx, rx) = channel();
        let mut pane = FilePane {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            fs: Fs { core: core.clone(), backend },
            core,
            ctx: ctx.clone(),
            tx,
            rx,
            current: None,
            path_input: String::new(),
            entries: vec![],
            loading: true,
            error: String::new(),
            generation: 0,
            selected: BTreeSet::new(),
            anchor: None,
            sort: (SortCol::Name, true),
            new_dir: None,
            rename: None,
            pending_delete: None,
            deleting: false,
            hub: Hub::of(ctx),
            conflicts: VecDeque::new(),
            checks: HashMap::new(),
            notices: vec![],
            roots: vec![],
            next_token: 1,
            drop_row_hovered: false,
            transfers_folded: false,
            last_rect: Rect::NOTHING,
        };
        pane.start();
        pane
    }

    pub fn set_server(&mut self, server: ServerConfig) {
        if let Backend::Remote(s) = &mut self.fs.backend {
            *s = server;
        }
    }

    pub fn server(&self) -> Option<&ServerConfig> {
        match &self.fs.backend {
            Backend::Remote(s) => Some(s),
            Backend::Local { .. } => None,
        }
    }

    /// Names of the selected entries, sorted.
    pub fn selected_names(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    /// The folder on screen, once listed.
    pub fn current_dir(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub fn is_local(&self) -> bool {
        self.fs.is_local()
    }

    fn spawn<F>(&self, fut: F)
    where
        F: std::future::Future<Output = Msg> + Send + 'static,
    {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.core.rt.spawn(async move {
            let msg = fut.await;
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn start(&mut self) {
        if self.is_local() {
            let ctx = self.ctx.clone();
            let tx = self.tx.clone();
            self.core.rt.spawn_blocking(move || {
                let _ = tx.send(Msg::Roots(local_fs::roots()));
                ctx.request_repaint();
            });
        }
        // A server's start directory applies to the SFTP pane as well as the shell
        if let Some(dir) = self.server().and_then(|s| s.initial_dir()).map(str::to_string) {
            self.load_dir(dir);
            return;
        }
        let fs = self.fs.clone();
        self.spawn(async move { Msg::Home(fs.home().await.unwrap_or_else(|_| "/".into())) });
    }

    pub fn load_dir(&mut self, path: String) {
        self.loading = true;
        self.error.clear();
        self.generation += 1;
        let epoch = self.generation;
        let fs = self.fs.clone();
        self.spawn(async move {
            let result = fs.list(&path).await.map_err(|e| error_text(&e));
            Msg::Listed { epoch, path, result }
        });
    }

    fn refresh_if_still_here(&mut self, path: &str) {
        if self.current.as_deref() == Some(path) {
            self.load_dir(path.to_string());
        }
    }

    // ---- Messages from background work ----

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Listed { epoch, path, result } => {
                    if epoch != self.generation {
                        continue; // a newer listing was asked for
                    }
                    self.loading = false;
                    match result {
                        Ok(entries) => {
                            // A refresh of the same folder (after a transfer, a delete) keeps
                            // what is still there selected; another folder starts afresh
                            if self.current.as_deref() == Some(path.as_str()) {
                                self.selected.retain(|n| entries.iter().any(|e| &e.name == n));
                                if self.anchor.as_ref().is_some_and(|a| !self.selected.contains(a)) {
                                    self.anchor = None;
                                }
                            } else {
                                self.selected.clear();
                                self.anchor = None;
                            }
                            self.entries = entries;
                            self.path_input = path.clone();
                            self.current = Some(path);
                        }
                        Err(e) => self.error = e,
                    }
                }
                Msg::Home(home) => self.load_dir(home),
                Msg::OpDone { refresh, error } => {
                    self.deleting = false;
                    if let Some(e) = error {
                        self.error = e;
                    }
                    if let Some(dir) = refresh {
                        self.refresh_if_still_here(&dir);
                    }
                }
                Msg::TransferDone { ok, direction } => {
                    // Whatever arrived or left may have changed what this folder holds
                    if ok && direction != Direction::Down {
                        if let Some(c) = self.current.clone() {
                            self.load_dir(c);
                        }
                    }
                }
                Msg::Clashes(token, names) => {
                    if let Some(then) = self.checks.remove(&token) {
                        then(self, names);
                    }
                }
                Msg::Roots(roots) => self.roots = roots,
                Msg::PickedSave { remote, local } => self.download_single(remote, local),
                Msg::PickedDir(targets, dir) => self.download_into(targets, dir),
                Msg::PickedUploads(paths) => self.upload_local_paths(paths),
                Msg::NoticeUploaded(local, result) => {
                    if let Some(n) = self.notices.iter_mut().find(|n| n.local_path == local) {
                        n.uploading = false;
                    }
                    match result {
                        Ok(()) => self.notices.retain(|n| n.local_path != local),
                        Err(e) => self.error = format!("Could not upload the changes — {e}"),
                    }
                }
            }
        }
        // Finished rows leave a few seconds after they stop moving
        if self.hub.prune() {
            self.ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    // ---- Transfers ----

    fn begin_transfer(&mut self, server: Option<ServerConfig>, direction: Direction, label: String, detail: Option<String>) -> u64 {
        self.hub.begin(self.uid, server, direction, label, detail)
    }

    fn progress_fn(&self, id: u64) -> ProgressFn {
        let (hub, ctx) = (self.hub.clone(), self.ctx.clone());
        let last = std::sync::Mutex::new((Instant::now() - Duration::from_secs(1), 255u8, String::new()));
        Arc::new(move |p: Progress| {
            // Throttled: a tree can hold thousands of small files that each want to
            // announce themselves, so an update goes out only once the whole percent
            // moves or the previous name has had a moment on screen.
            let mut l = last.lock().unwrap();
            let pct = p.percent();
            if pct == l.1 && (p.current_file == l.2 || l.0.elapsed() < Duration::from_millis(120)) {
                return;
            }
            *l = (Instant::now(), pct, p.current_file.clone());
            hub.progress(id, p);
            ctx.request_repaint();
        })
    }

    /// Runs a transfer future with progress reporting and a row on screen. The row
    /// is settled from the task itself, so it ends right even if this pane is
    /// hidden or closed by then.
    fn run_transfer<F, Fut>(&mut self, server: Option<ServerConfig>, direction: Direction, label: String, detail: Option<String>, make: F) -> u64
    where
        F: FnOnce(ProgressFn) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<TransferResult>> + Send + 'static,
    {
        let id = self.begin_transfer(server, direction, label, detail);
        let fut = make(self.progress_fn(id));
        let hub = self.hub.clone();
        self.spawn(async move {
            let result = fut.await.map_err(|e| error_text(&e));
            let ok = result.is_ok();
            hub.finish(id, result);
            Msg::TransferDone { ok, direction }
        });
        id
    }

    /// Asks which of `names` already exist in `dir` on `side`, then continues.
    fn check_clashes(&mut self, dest: &Backend, dir: String, names: Vec<String>, then: impl FnOnce(&mut FilePane, Vec<String>) + 'static) {
        let token = self.next_token;
        self.next_token += 1;
        self.checks.insert(token, Box::new(then));
        match dest {
            Backend::Local { .. } => {
                let clashes = local_fs::conflicts(&dir, &names);
                let _ = self.tx.send(Msg::Clashes(token, clashes));
                self.ctx.request_repaint();
            }
            Backend::Remote(server) => {
                // One listing rather than a stat per name — a selection of thirty would
                // otherwise be thirty round trips before anything starts moving.
                let (core, server) = (self.core.clone(), server.clone());
                self.spawn(async move {
                    let present: std::collections::HashSet<String> = core
                        .pool
                        .list(&server, &dir)
                        .await
                        .map(|l| l.into_iter().map(|e| e.name).collect())
                        .unwrap_or_default();
                    Msg::Clashes(token, names.into_iter().filter(|n| present.contains(n)).collect())
                });
            }
        }
    }

    /// Asks once for the whole set, or goes straight ahead with Replace when nothing clashes.
    fn resolve_conflicts(
        &mut self,
        dest: &Backend,
        dir: String,
        names: Vec<String>,
        keep_both: bool,
        then: impl FnOnce(&mut FilePane, ConflictPolicy) + 'static,
    ) {
        let total = names.len();
        self.check_clashes(dest, dir, names, move |pane, clashes| {
            if clashes.is_empty() {
                then(pane, ConflictPolicy::Replace);
                return;
            }
            // Queued: transfers arrive whenever they arrive, so two of them can need
            // asking at once — a single slot would let the second replace the first.
            pane.conflicts.push_back(ConflictPrompt {
                conflicting: clashes,
                total,
                keep_both,
                then: Box::new(move |pane, choice| {
                    if let Choice::Policy(p) = choice {
                        then(pane, p);
                    }
                }),
            });
        });
    }

    fn selected_targets(&self) -> Vec<TransferTarget> {
        let Some(cur) = &self.current else { return vec![] };
        self.sorted()
            .iter()
            .filter(|e| self.selected.contains(&e.name))
            .map(|e| TransferTarget { path: self.fs.join(cur, &e.name), is_directory: e.is_dir })
            .collect()
    }

    /// Splits off what is never transferred, so the user hears why before any dialog opens.
    fn split_refused(targets: Vec<TransferTarget>) -> (Vec<TransferTarget>, Vec<String>) {
        let (mut moving, mut refused) = (vec![], vec![]);
        for t in targets {
            if is_never_transferred(&base_name(&t.path)) {
                refused.push(base_name(&t.path));
            } else {
                moving.push(t);
            }
        }
        (moving, refused)
    }

    fn download_selected(&mut self) {
        let Some(server) = self.server().cloned() else { return };
        let (targets, refused) = Self::split_refused(self.selected_targets());
        self.error = if refused.is_empty() { String::new() } else { never_transferred_note(&refused) };
        if targets.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let _ = server;
        // A lone file gets Save as, so it can be renamed on the way out. Anything else
        // — a folder, or a selection — asks once for a destination.
        if targets.len() == 1 && !targets[0].is_directory {
            let remote = targets[0].path.clone();
            let name = base_name(&remote);
            self.core.rt.spawn(async move {
                if let Some(file) = rfd::AsyncFileDialog::new().set_file_name(&name).save_file().await {
                    let _ = tx.send(Msg::PickedSave { remote, local: local_fs::to_display_path(file.path()) });
                    ctx.request_repaint();
                }
            });
        } else {
            let title = format!("Save {} item{} to…", targets.len(), if targets.len() > 1 { "s" } else { "" });
            self.core.rt.spawn(async move {
                if let Some(dir) = rfd::AsyncFileDialog::new().set_title(&title).pick_folder().await {
                    let _ = tx.send(Msg::PickedDir(targets, local_fs::to_display_path(dir.path())));
                    ctx.request_repaint();
                }
            });
        }
    }

    fn download_single(&mut self, remote: String, local: String) {
        let Some(server) = self.server().cloned() else { return };
        let (core, label) = (self.core.clone(), base_name(&remote));
        self.run_transfer(Some(server.clone()), Direction::Down, label, None, move |progress| async move {
            transfer::download_single(&core.pool, &server, &remote, &local, progress).await
        });
    }

    /// The destination is known; ask about clashes once, then fetch.
    fn download_into(&mut self, targets: Vec<TransferTarget>, dir: String) {
        let names: Vec<String> = targets.iter().map(|t| base_name(&t.path)).collect();
        let dest = Backend::Local { start: None };
        self.resolve_conflicts(&dest, dir.clone(), names, true, move |pane, policy| {
            let Some(server) = pane.server().cloned() else { return };
            pane.download_with_policy(server, targets, dir, policy);
        });
    }

    fn download_with_policy(&mut self, server: ServerConfig, targets: Vec<TransferTarget>, dir: String, policy: ConflictPolicy) {
        let label = if targets.len() == 1 { base_name(&targets[0].path) } else { format!("{} items", targets.len()) };
        let detail = Some(format!("→ {}", base_name(&dir)));
        let core = self.core.clone();
        self.run_transfer(Some(server.clone()), Direction::Down, label, detail, move |progress| async move {
            transfer::download_to(&core.pool, &server, &targets, &dir, policy, progress).await
        });
    }

    fn upload_button(&mut self) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.core.rt.spawn(async move {
            if let Some(files) = rfd::AsyncFileDialog::new().pick_files().await {
                let paths = files.iter().map(|f| local_fs::to_display_path(f.path())).collect();
                let _ = tx.send(Msg::PickedUploads(paths));
                ctx.request_repaint();
            }
        });
    }

    /// Files from this machine into the folder this remote pane shows.
    pub fn upload_local_paths(&mut self, paths: Vec<String>) {
        let (Some(server), Some(dir)) = (self.server().cloned(), self.current.clone()) else { return };
        let names: Vec<String> = paths.iter().map(|p| local_fs::base_local(p)).collect();
        let dest = Backend::Remote(server.clone());
        self.resolve_conflicts(&dest, dir.clone(), names.clone(), true, move |pane, policy| {
            pane.upload_with_policy(server, paths, names, dir, policy);
        });
    }

    fn upload_with_policy(&mut self, server: ServerConfig, paths: Vec<String>, names: Vec<String>, dir: String, policy: ConflictPolicy) {
        let core = self.core.clone();
        let label = if paths.len() == 1 { names[0].clone() } else { format!("{} items", paths.len()) };
        let detail = Some("Uploading…".to_string());
        self.run_transfer(Some(server.clone()), Direction::Up, label, detail, move |progress| async move {
            let (mut kept, mut kept_names, mut skipped) = (vec![], vec![], 0);
            // One listing decides every name, so two arrivals wanting "(2)" see each other
            let mut taken: std::collections::HashSet<String> =
                core.pool.list(&server, &dir).await.map(|l| l.into_iter().map(|e| e.name).collect()).unwrap_or_default();
            for (path, name) in paths.iter().zip(&names) {
                let is_dir = local_fs::is_directory(path);
                let mut final_name = name.clone();
                if taken.contains(name) {
                    match policy {
                        ConflictPolicy::Skip => {
                            skipped += 1;
                            continue;
                        }
                        ConflictPolicy::KeepBoth => {
                            final_name = crate::unique_name::next_free_name(name, is_dir, |c| taken.contains(c));
                        }
                        ConflictPolicy::Replace => {}
                    }
                }
                taken.insert(final_name.clone());
                kept.push(path.clone());
                kept_names.push(final_name);
            }
            if kept.is_empty() {
                return Ok(TransferResult { saved: 0, skipped });
            }
            transfer::upload_paths(&core.pool, &server, &kept, &kept_names, &dir, progress).await?;
            Ok(TransferResult { saved: kept.len(), skipped })
        });
    }

    /// OS files dropped onto this pane.
    pub fn os_drop(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        match self.fs.backend.clone() {
            Backend::Remote(_) => self.upload_local_paths(paths),
            Backend::Local { .. } => {
                let Some(dir) = self.current.clone() else { return };
                let names: Vec<String> = paths.iter().map(|p| local_fs::base_local(p)).collect();
                let dest = self.fs.backend.clone();
                self.resolve_conflicts(&dest, dir.clone(), names, true, move |pane, policy| {
                    let label = if paths.len() == 1 { base_name(&paths[0]) } else { format!("{} items", paths.len()) };
                    pane.run_transfer(None, Direction::Across, label, Some("Copying…".into()), move |progress| async move {
                        transfer::copy_into_local(&dir, &paths, policy, progress).await
                    });
                });
            }
        }
    }

    /// A drag from another pane was let go over this one (or a folder in it).
    fn accept_drag(&mut self, drag: &PaneDrag, into: Option<String>) {
        let Some(dest_dir) = into.or_else(|| self.current.clone()) else { return };
        if drag.origin == self.uid && self.current.as_deref() == Some(dest_dir.as_str()) {
            return;
        }

        // Dropping entries back into the folder they came from, or a folder inside
        // its own tree, is refused rather than left to overwrite itself.
        let same_place = match (&drag.server, self.server()) {
            (None, None) => true,
            (Some(a), Some(b)) => a.id == b.id,
            _ => false,
        };
        if same_place {
            if dest_dir == drag.origin_dir {
                self.error = "That is the folder these items are already in".into();
                return;
            }
            if drag.targets.iter().any(|t| t.is_directory && (dest_dir == t.path || dest_dir.starts_with(&format!("{}/", t.path.trim_end_matches('/'))))) {
                self.error = "A folder cannot be copied into itself".into();
                return;
            }
        }

        let (targets, refused) = Self::split_refused(drag.targets.clone());
        self.error = if refused.is_empty() { String::new() } else { never_transferred_note(&refused) };
        if targets.is_empty() {
            return;
        }
        let names: Vec<String> = targets.iter().map(|t| base_name(&t.path)).collect();
        let dest = self.fs.backend.clone();

        match (drag.server.clone(), dest.clone()) {
            // Remote → local folder: nothing was fetched until this drop
            (Some(source), Backend::Local { .. }) => {
                self.resolve_conflicts(&dest, dest_dir.clone(), names, true, move |pane, policy| {
                    pane.download_with_policy(source, targets, dest_dir, policy);
                });
            }
            // Remote → remote: relayed through this machine
            (Some(source), Backend::Remote(target_server)) => {
                self.resolve_conflicts(&dest, dest_dir.clone(), names, true, move |pane, policy| {
                    let core = pane.core.clone();
                    let label = if targets.len() == 1 { base_name(&targets[0].path) } else { format!("{} items", targets.len()) };
                    let detail = Some(format!("→ {}", target_server.name));
                    pane.run_transfer(Some(target_server.clone()), Direction::Across, label, detail, move |progress| async move {
                        transfer::copy_remote(&core.pool, &source, &targets, &target_server, &dest_dir, policy, progress).await
                    });
                });
            }
            // Local → remote: an upload
            (None, Backend::Remote(server)) => {
                let paths: Vec<String> = targets.iter().map(|t| t.path.clone()).collect();
                self.resolve_conflicts(&dest, dest_dir.clone(), names.clone(), true, move |pane, policy| {
                    pane.upload_with_policy(server, paths, names, dest_dir, policy);
                });
            }
            // Local → local: a plain copy
            (None, Backend::Local { .. }) => {
                let paths: Vec<String> = targets.iter().map(|t| t.path.clone()).collect();
                self.resolve_conflicts(&dest, dest_dir.clone(), names, true, move |pane, policy| {
                    let label = if paths.len() == 1 { base_name(&paths[0]) } else { format!("{} items", paths.len()) };
                    pane.run_transfer(None, Direction::Across, label, Some("Copying…".into()), move |progress| async move {
                        transfer::copy_into_local(&dest_dir, &paths, policy, progress).await
                    });
                });
            }
        }
    }

    // ---- File operations ----

    /// Opens a file in its default program, or — `choose` — in one the user picks.
    fn open_entry(&mut self, entry: &FileEntry, choose: bool) {
        let Some(cur) = self.current.clone() else { return };
        let full = self.fs.join(&cur, &entry.name);
        if entry.is_dir {
            self.load_dir(full);
            return;
        }
        match self.fs.backend.clone() {
            Backend::Local { .. } if choose => {
                self.spawn(async move {
                    let r = local_fs::open_with_chooser(&local_fs::native(&full)).await;
                    Msg::OpDone { refresh: None, error: r.err().map(|e| error_text(&e)) }
                });
            }
            Backend::Local { .. } => {
                if let Err(e) = local_fs::open_with_os(&full) {
                    self.error = error_text(&e);
                }
            }
            Backend::Remote(server) => {
                // Opening a remote file is a download first, so it gets a row like one
                let id = self.begin_transfer(Some(server.clone()), Direction::Down, entry.name.clone(), Some("Opening…".into()));
                let progress = self.progress_fn(id);
                let (core, hub) = (self.core.clone(), self.hub.clone());
                self.spawn(async move {
                    let result: anyhow::Result<()> = async {
                        // Still watched for saves either way, whichever program edits it
                        let local = core.watcher.open_remote_file(&core.pool, &server, &full, Some(progress)).await?;
                        if choose {
                            local_fs::open_with_chooser(&local).await?;
                        } else {
                            open::that(&local)?;
                        }
                        Ok(())
                    }
                    .await;
                    let ok = result.is_ok();
                    hub.finish(id, result.map(|()| TransferResult { saved: 1, skipped: 0 }).map_err(|e| error_text(&e)));
                    Msg::TransferDone { ok, direction: Direction::Down }
                });
            }
        }
    }

    fn do_delete(&mut self, names: Vec<String>) {
        let Some(dir) = self.current.clone() else { return };
        self.deleting = true;
        let fs = self.fs.clone();
        self.spawn(async move {
            let mut failed = vec![];
            for name in &names {
                if let Err(e) = fs.remove(&fs.join(&dir, name)).await {
                    failed.push(format!("{name}: {}", error_text(&e)));
                }
            }
            Msg::OpDone {
                refresh: Some(dir),
                error: (!failed.is_empty()).then(|| format!("Could not delete — {}", failed.join("; "))),
            }
        });
        self.selected.clear();
    }

    fn do_mkdir(&mut self, name: String) {
        let Some(dir) = self.current.clone() else { return };
        let fs = self.fs.clone();
        self.spawn(async move {
            let r = fs.mkdir(&fs.join(&dir, &name)).await;
            Msg::OpDone { refresh: Some(dir), error: r.err().map(|e| error_text(&e)) }
        });
    }

    fn do_rename(&mut self, from: String, to: String) {
        let Some(dir) = self.current.clone() else { return };
        let fs = self.fs.clone();
        self.spawn(async move {
            let r = fs.rename(&fs.join(&dir, &from), &fs.join(&dir, &to)).await;
            Msg::OpDone { refresh: Some(dir), error: r.err().map(|e| error_text(&e)) }
        });
    }

    /// A file opened from this server was saved locally.
    pub fn push_notice(&mut self, local_path: PathBuf, remote_path: String, server: ServerConfig) {
        if self.server().map(|s| s.id.as_str()) != Some(server.id.as_str()) {
            return;
        }
        if self.notices.iter().any(|n| n.local_path == local_path) {
            return;
        }
        self.notices.push(Notice { local_path, remote_path, server, uploading: false });
    }

    fn upload_notice(&mut self, index: usize) {
        let Some(n) = self.notices.get_mut(index) else { return };
        n.uploading = true;
        let (core, server, local, remote) = (self.core.clone(), n.server.clone(), n.local_path.clone(), n.remote_path.clone());
        self.spawn(async move {
            let r = upload_file_atomic(&core.pool, &server, &local, &remote).await;
            Msg::NoticeUploaded(local, r.map_err(|e| error_text(&e)))
        });
    }

    // ---- Sorting and selection ----

    fn sorted(&self) -> Vec<FileEntry> {
        let (col, asc) = self.sort;
        let mut v = self.entries.clone();
        v.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                let ord = match col {
                    SortCol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    SortCol::Size => a.size.cmp(&b.size),
                    SortCol::Mtime => a.mtime.cmp(&b.mtime),
                };
                if asc { ord } else { ord.reverse() }
            })
        });
        v
    }

    fn select_entry(&mut self, name: &str, ctrl: bool, shift: bool, sorted: &[FileEntry]) {
        if shift {
            if let Some(anchor) = &self.anchor {
                let a = sorted.iter().position(|e| &e.name == anchor);
                let b = sorted.iter().position(|e| e.name == name);
                if let (Some(a), Some(b)) = (a, b) {
                    let (lo, hi) = (a.min(b), a.max(b));
                    // A range replaces the selection, unless Ctrl keeps what was there
                    if !ctrl {
                        self.selected.clear();
                    }
                    self.selected.extend(sorted[lo..=hi].iter().map(|e| e.name.clone()));
                    return;
                }
            }
        }
        if ctrl {
            if !self.selected.remove(name) {
                self.selected.insert(name.to_string());
            }
        } else {
            self.selected.clear();
            self.selected.insert(name.to_string());
        }
        self.anchor = Some(name.to_string());
    }

    /// What a click did to the selection, in the log — a report that Shift or Ctrl
    /// clicks do nothing can then be checked against what the app actually saw.
    fn log_click(&self, name: &str, ctrl: bool, shift: bool) {
        if ctrl || shift || self.selected.len() > 1 {
            crate::log_info!(
                "[files] click on {name:?} (ctrl {ctrl}, shift {shift}): {} selected",
                self.selected.len()
            );
        }
    }

    // ---- Drawing ----

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.drain();
        let rect = ui.available_rect_before_wrap();
        self.last_rect = rect;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, BG);

        self.notice_bar(ui);
        self.toolbar(ui);
        if !self.error.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(&self.error).color(RED).size(FONT_META));
                if icon_button(ui, Icon::Close, "Hide").clicked() {
                    self.error.clear();
                }
            });
        }

        // The transfer list sits under the table: a header line, and below it at most
        // a few rows (the rest scroll), so the files keep most of the pane
        let rows = self.hub.rows(Some(self.uid));
        let transfers_height = match rows.len() {
            0 => 0.0,
            _ if self.transfers_folded => TRANSFER_HEAD_H,
            n => TRANSFER_HEAD_H + n.min(TRANSFER_ROWS_SHOWN) as f32 * TRANSFER_ROW_H + 4.0,
        };
        let list_rect = Rect::from_min_max(
            ui.cursor().min,
            Pos2::new(rect.right(), (rect.bottom() - transfers_height).max(ui.cursor().min.y + 60.0)),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list_rect).layout(Layout::top_down(Align::Min)));
        self.table(&mut child, list_rect);
        ui.advance_cursor_after_rect(list_rect);

        if !rows.is_empty() {
            let area = Rect::from_min_max(Pos2::new(rect.left(), list_rect.bottom()), rect.right_bottom());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Min)));
            child.set_clip_rect(area.intersect(ui.clip_rect()));
            self.transfers_view(&mut child, area, &rows);
        }
        self.drop_overlay(ui, rect);
        self.dialogs(ui.ctx());
    }

    /// Files dragged over the pane dim it and say what letting go will do.
    fn drop_overlay(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        let pointer = super::pointer_pos(&ctx);
        let over = pointer.is_some_and(|p| rect.contains(p) && ui.clip_rect().contains(p));
        let os = super::os_files_hovering(&ctx);
        // A drag from another pane counts too, unless it is aimed at a folder row
        let pane_drag = DragAndDrop::payload::<PaneDrag>(&ctx).filter(|d| d.origin != self.uid);
        let on_folder_row = pane_drag.is_some() && self.drop_row_hovered;
        let active = over && self.current.is_some() && (os || (pane_drag.is_some() && !on_folder_row));
        if os {
            // Nothing arrives from the OS while it drags, so frames have to be asked for
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        let t = ctx.animate_bool_with_time(egui::Id::new(("drop-overlay", self.uid)), active, 0.16);
        if t <= 0.0 {
            return;
        }

        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha((180.0 * t) as u8));
        let frame = rect.shrink(12.0);
        let accent = with_alpha(ACCENT, (230.0 * t) as u8);
        painter.rect_filled(frame, CornerRadius::ZERO, with_alpha(ACCENT, (18.0 * t) as u8));
        dashed_rect(&painter, frame, Stroke::new(1.5, accent));

        let c = frame.center() + Vec2::new(0.0, (1.0 - t) * 10.0);
        let badge = Rect::from_center_size(c - Vec2::new(0.0, 34.0), Vec2::splat(56.0));
        let (icon, title) = match (&pane_drag, self.server()) {
            (Some(d), None) if d.server.is_some() => (Icon::Download, "Drop to download"),
            (_, Some(_)) => (Icon::Upload, "Drop files to upload"),
            _ => (Icon::Copy, "Drop files to copy here"),
        };
        paint_icon(&painter, badge.shrink(14.0), icon, with_alpha(ACCENT_HI, (255.0 * t) as u8));
        painter.text(
            c + Vec2::new(0.0, 4.0),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(FONT_TITLE),
            with_alpha(TEXT, (255.0 * t) as u8),
        );
        let place = match self.server() {
            Some(s) => format!("{}  ·  {}", s.name, self.current.as_deref().unwrap_or("")),
            None => self.current.clone().unwrap_or_default(),
        };
        painter.text(
            c + Vec2::new(0.0, 28.0),
            Align2::CENTER_CENTER,
            place,
            FontId::monospace(FONT_META),
            with_alpha(TEXT_MID, (255.0 * t) as u8),
        );
    }

    /// A drag from another pane, let go over this pane's tab rather than its body.
    pub fn drop_pane_drag(&mut self, drag: &PaneDrag) {
        self.accept_drag(drag, None);
    }

    fn notice_bar(&mut self, ui: &mut egui::Ui) {
        let mut upload = None;
        let mut dismiss = None;
        for (i, n) in self.notices.iter().enumerate() {
            egui::Frame::new().fill(BG3).inner_margin(egui::Margin::symmetric(12, 4)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} was changed locally", base_name(&n.remote_path))).color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Dismiss").clicked() {
                            dismiss = Some(i);
                        }
                        let label = if n.uploading { "Uploading…" } else { "Upload changes" };
                        if ui.add_enabled(!n.uploading, egui::Button::new(label)).clicked() {
                            upload = Some(i);
                        }
                    });
                });
            });
        }
        if let Some(i) = upload {
            self.upload_notice(i);
        }
        if let Some(i) = dismiss {
            let n = self.notices.remove(i);
            self.core.watcher.stop_watching(&n.local_path);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let remote = !self.is_local();
        egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let can_up = self.current.as_deref().and_then(|c| self.fs.parent(c)).is_some();
                if icon_button_ex(ui, Icon::Up, "Parent folder", can_up, TEXT_MID).clicked() && can_up {
                    if let Some(up) = self.current.as_deref().and_then(|c| self.fs.parent(c)) {
                        self.load_dir(up);
                    }
                }
                if icon_button(ui, Icon::Refresh, "Refresh").clicked() {
                    if let Some(c) = self.current.clone() {
                        self.load_dir(c);
                    }
                }

                if !self.roots.is_empty() && self.roots.len() > 1 {
                    let cur_root = self.current.as_deref().map(|c| c.chars().take(3).collect::<String>()).unwrap_or_default();
                    egui::ComboBox::from_id_salt(("drive", self.uid)).selected_text(cur_root).width(54.0).show_ui(ui, |ui| {
                        for root in self.roots.clone() {
                            if ui.selectable_label(false, &root).clicked() {
                                self.load_dir(root);
                            }
                        }
                    });
                }

                let buttons_w = if remote { 4.0 * 32.0 } else { 2.0 * 32.0 };
                let edit = ui.add_sized(
                    [(ui.available_width() - buttons_w).max(80.0), 28.0],
                    egui::TextEdit::singleline(&mut self.path_input).font(FontId::monospace(FONT_META)).vertical_align(Align::Center),
                );
                if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let p = self.path_input.trim().to_string();
                    if !p.is_empty() {
                        self.load_dir(p);
                    }
                }

                if icon_button(ui, Icon::Plus, "New folder").clicked() {
                    self.new_dir = Some(String::new());
                }
                if remote {
                    let any = !self.selected.is_empty();
                    if icon_button_ex(ui, Icon::Download, "Download selection", any, TEXT_MID).clicked() {
                        self.download_selected();
                    }
                    if icon_button(ui, Icon::Upload, "Upload files").clicked() {
                        self.upload_button();
                    }
                }
                if icon_button_ex(ui, Icon::Trash, "Delete selection", !self.selected.is_empty(), TEXT_MID).clicked() {
                    self.pending_delete = Some(self.selected.iter().cloned().collect());
                }
            });

            if self.new_dir.is_some() {
                let mut commit = None;
                let mut cancel = false;
                ui.horizontal(|ui| {
                    let name = self.new_dir.as_mut().unwrap();
                    let edit = ui.add(egui::TextEdit::singleline(name).hint_text("New folder name").desired_width(220.0));
                    edit.request_focus();
                    if ui.input(|i| i.key_pressed(Key::Enter)) && !name.trim().is_empty() {
                        commit = Some(name.trim().to_string());
                    }
                    if ui.button("Create").clicked() && !name.trim().is_empty() {
                        commit = Some(name.trim().to_string());
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel = true;
                    }
                });
                if let Some(name) = commit {
                    self.new_dir = None;
                    self.do_mkdir(name);
                } else if cancel {
                    self.new_dir = None;
                }
            }
        });
    }

    fn table(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let sorted = self.sorted();
        let row_h = 24.0;
        let name_w = (rect.width() - 232.0).max(120.0);

        // Header
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (label, col, width) in [("Name", SortCol::Name, name_w), ("Size", SortCol::Size, 80.0), ("Modified", SortCol::Mtime, 152.0)] {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click());
                let sorted_by = self.sort.0 == col;
                let color = if sorted_by || resp.hovered() { TEXT } else { TEXT_DIM };
                // Over its column: sizes line up on the right, so does their heading
                let (at, align) = if col == SortCol::Size {
                    (r.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER)
                } else {
                    (r.left_center() + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER)
                };
                let text = ui.painter().text(at, align, label, FontId::proportional(FONT_META), color);
                if sorted_by {
                    let x = if col == SortCol::Size { text.left() - 10.0 } else { text.right() + 10.0 };
                    let arrow = Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::splat(10.0));
                    paint_icon(ui.painter(), arrow, if self.sort.1 { Icon::Up } else { Icon::Down }, TEXT_MID);
                }
                if resp.clicked() {
                    self.sort = if self.sort.0 == col { (col, !self.sort.1) } else { (col, true) };
                }
            }
        });
        ui.painter().hline(rect.x_range(), ui.cursor().top(), Stroke::new(1.0, BORDER));

        let body = Rect::from_min_max(ui.cursor().min, rect.max);
        let body_resp = ui.interact(body, ui.scope_id().with(("body", self.uid)), Sense::click());
        let mut open_entry: Option<FileEntry> = None;
        let mut open_with: Option<FileEntry> = None;
        let mut drop_target: Option<(Option<String>, PaneDrag)> = None;
        let mut start_rename: Option<String> = None;
        let mut want_delete = false;
        let mut commit_rename: Option<(String, String)> = None;
        let mut cancel_rename = false;
        self.drop_row_hovered = false;

        if sorted.is_empty() && !self.loading && self.current.is_some() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("This folder is empty").color(TEXT_DIM)));
        }
        if self.loading && self.entries.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| ui.spinner());
        }

        // Rows touch: a run of selected files is one band, not stripes with gaps
        ui.spacing_mut().item_spacing.y = 0.0;
        let pitch = row_h + 4.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, pitch, sorted.len(), |ui, range| {
            for idx in range {
                let entry = &sorted[idx];
                let (band, resp) = ui.allocate_exact_size(Vec2::new(rect.width(), pitch), Sense::click_and_drag());
                // What is drawn in the row keeps to its middle; the band takes clicks and colour
                let r = band.shrink2(Vec2::new(0.0, 2.0));
                let selected = self.selected.contains(&entry.name);
                let hover_drop = entry.is_dir
                    && resp.dnd_hover_payload::<PaneDrag>().is_some_and(|d| d.origin != self.uid || self.current.as_deref() != Some(&d.origin_dir));
                self.drop_row_hovered |= hover_drop;
                if selected {
                    ui.painter().rect_filled(band, CornerRadius::ZERO, with_alpha(ACCENT, 36));
                } else if hover_drop {
                    ui.painter().rect_filled(band, CornerRadius::ZERO, with_alpha(ACCENT, 72));
                } else if resp.hovered() {
                    ui.painter().rect_filled(band, CornerRadius::ZERO, BG3);
                }

                paint_entry_icon(ui.painter(), Rect::from_min_size(r.min + Vec2::new(12.0, 5.0), Vec2::splat(14.0)), entry.is_dir);

                let renaming = self.rename.as_ref().is_some_and(|(n, _)| n == &entry.name);
                let name_rect = Rect::from_min_size(r.min + Vec2::new(36.0, 0.0), Vec2::new(name_w - 40.0, row_h));
                if renaming {
                    let (_, text) = self.rename.as_mut().unwrap();
                    let edit = ui.put(name_rect.shrink2(Vec2::new(0.0, 2.0)), egui::TextEdit::singleline(text));
                    edit.request_focus();
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        commit_rename = Some((entry.name.clone(), text.trim().to_string()));
                    } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel_rename = true;
                    }
                } else {
                    let color = TEXT;
                    let galley = ui.painter().layout_no_wrap(entry.name.clone(), FontId::proportional(FONT_BODY), color);
                    let clip = ui.painter().with_clip_rect(name_rect);
                    clip.galley(Pos2::new(name_rect.left(), r.center().y - galley.size().y / 2.0), galley, color);
                }
                if !entry.is_dir {
                    ui.painter().text(
                        Pos2::new(r.left() + name_w + 80.0 - 10.0, r.center().y),
                        Align2::RIGHT_CENTER,
                        format_size(entry.size),
                        FontId::monospace(FONT_META),
                        TEXT_MID,
                    );
                }
                ui.painter().text(
                    Pos2::new(r.left() + name_w + 80.0 + 12.0, r.center().y),
                    Align2::LEFT_CENTER,
                    format_date(entry.mtime),
                    FontId::monospace(FONT_META),
                    TEXT_DIM,
                );

                // Click, range, toggle
                if resp.clicked() && !renaming {
                    let m = ui.input(|i| i.modifiers);
                    self.select_entry(&entry.name, m.command || m.ctrl, m.shift, &sorted);
                    self.log_click(&entry.name, m.command || m.ctrl, m.shift);
                }
                // Two quick Ctrl or Shift clicks are a selection, not an "open"
                let picking = ui.input(|i| i.modifiers.command || i.modifiers.ctrl || i.modifiers.shift);
                if resp.double_clicked() && !renaming && !picking {
                    open_entry = Some(entry.clone());
                }
                if resp.secondary_clicked() && !self.selected.contains(&entry.name) {
                    self.selected.clear();
                    self.selected.insert(entry.name.clone());
                    self.anchor = Some(entry.name.clone());
                }

                // Starts a drag carrying what is selected
                if resp.drag_started_by(PointerButton::Primary) && !renaming {
                    if !self.selected.contains(&entry.name) {
                        self.selected.clear();
                        self.selected.insert(entry.name.clone());
                    }
                    let targets = self.selected_targets();
                    if let Some(cur) = self.current.clone() {
                        resp.dnd_set_drag_payload(PaneDrag { origin: self.uid, origin_dir: cur, server: self.server().cloned(), targets });
                    }
                }
                if entry.is_dir {
                    if let Some(drag) = super::take_drop::<PaneDrag>(&resp) {
                        let into = self.current.as_deref().map(|c| self.fs.join(c, &entry.name));
                        drop_target = Some((into, (*drag).clone()));
                    }
                }

                resp.context_menu(|ui| {
                    if ui.button("Open").clicked() {
                        open_entry = Some(entry.clone());
                        ui.close();
                    }
                    if !entry.is_dir && ui.button("Open with…").clicked() {
                        open_with = Some(entry.clone());
                        ui.close();
                    }
                    if !self.is_local() {
                        if ui.button("Download…").clicked() {
                            self.download_selected();
                            ui.close();
                        }
                    }
                    if ui.button("Rename").clicked() {
                        start_rename = Some(entry.name.clone());
                        ui.close();
                    }
                    ui.separator();
                    if ui.add(egui::Button::new(RichText::new("Delete").color(RED))).clicked() {
                        want_delete = true;
                        ui.close();
                    }
                });
            }
        });

        // Dropped on the pane itself rather than on a folder row
        if let Some(drag) = super::take_drop::<PaneDrag>(&body_resp) {
            if drop_target.is_none() {
                drop_target = Some((None, (*drag).clone()));
            }
        }

        body_resp.context_menu(|ui| {
            if ui.button("New folder").clicked() {
                self.new_dir = Some(String::new());
                ui.close();
            }
            if !self.is_local() && ui.button("Upload files…").clicked() {
                self.upload_button();
                ui.close();
            }
            if ui.button("Refresh").clicked() {
                if let Some(c) = self.current.clone() {
                    self.load_dir(c);
                }
                ui.close();
            }
        });

        // Keyboard, while the pointer is over this pane and no text field has focus
        if ui.rect_contains_pointer(rect) && !ui.ctx().egui_wants_keyboard_input() {
            let (del, f2, all, back, enter) = ui.input(|i| {
                (
                    i.key_pressed(Key::Delete),
                    i.key_pressed(Key::F2),
                    i.key_pressed(Key::A) && i.modifiers.command,
                    i.key_pressed(Key::Backspace),
                    i.key_pressed(Key::Enter),
                )
            });
            if del && !self.selected.is_empty() {
                want_delete = true;
            }
            if f2 && self.selected.len() == 1 {
                start_rename = self.selected.iter().next().cloned();
            }
            if all {
                self.selected = sorted.iter().map(|e| e.name.clone()).collect();
            }
            if back {
                if let Some(up) = self.current.as_deref().and_then(|c| self.fs.parent(c)) {
                    self.load_dir(up);
                }
            }
            if enter && self.selected.len() == 1 {
                open_entry = sorted.iter().find(|e| self.selected.contains(&e.name)).cloned();
            }
        }

        if let Some(name) = start_rename {
            self.rename = Some((name.clone(), name));
        }
        if let Some((from, to)) = commit_rename {
            self.rename = None;
            if !to.is_empty() && to != from {
                self.do_rename(from, to);
            }
        } else if cancel_rename {
            self.rename = None;
        }
        if want_delete && !self.selected.is_empty() {
            self.pending_delete = Some(self.selected.iter().cloned().collect());
        }
        if let Some(entry) = open_entry {
            self.open_entry(&entry, false);
        }
        if let Some(entry) = open_with {
            self.open_entry(&entry, true);
        }
        if let Some((into, drag)) = drop_target {
            self.accept_drag(&drag, into);
        }
    }

    /// The pane's transfers in `area`: a header that folds the list away, then one
    /// fixed-height row per transfer, scrolling past `TRANSFER_ROWS_SHOWN`.
    fn transfers_view(&mut self, ui: &mut egui::Ui, area: Rect, rows: &[super::transfers::Transfer]) {
        let mut hide = vec![];

        // Header: what is going on overall; a click folds or unfolds the rows
        let head = Rect::from_min_size(area.min, Vec2::new(area.width(), TRANSFER_HEAD_H));
        let head_resp = ui.allocate_rect(head, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let p = ui.painter();
        p.rect_filled(head, CornerRadius::ZERO, BG2);
        p.hline(head.x_range(), head.top(), Stroke::new(1.0, BORDER));
        let chevron = Rect::from_center_size(Pos2::new(head.left() + 14.0, head.center().y), Vec2::splat(8.0));
        let tri = if self.transfers_folded {
            vec![chevron.left_top(), chevron.left_bottom(), chevron.right_center()]
        } else {
            vec![chevron.left_top(), chevron.right_top(), chevron.center_bottom()]
        };
        p.add(egui::Shape::convex_polygon(tri, TEXT_MID, Stroke::NONE));
        let running: Vec<_> = rows.iter().filter(|t| t.status == Status::Running).collect();
        let failed = rows.iter().filter(|t| t.status == Status::Error).count();
        let summary = if !running.is_empty() {
            let (done, total) = running.iter().fold((0u64, 0u64), |(d, t), r| (d + r.progress.transferred, t + r.progress.total));
            let pct = if total > 0 { format!(" · {}%", (done as f64 * 100.0 / total as f64).round() as u64) } else { String::new() };
            format!("{} running{pct}", running.len())
        } else if failed > 0 {
            format!("{failed} failed")
        } else {
            "done".to_string()
        };
        let title = p.text(Pos2::new(head.left() + 26.0, head.center().y), Align2::LEFT_CENTER, format!("Transfers {}", rows.len()), FontId::proportional(FONT_META), TEXT);
        p.text(
            Pos2::new(title.right() + 8.0, head.center().y),
            Align2::LEFT_CENTER,
            summary,
            FontId::proportional(FONT_META),
            if failed > 0 && running.is_empty() { RED } else { TEXT_DIM },
        );
        // Finished rows can be cleared in one go (the button sits over the header,
        // so a click on it does not also fold the list)
        let finished: Vec<u64> = rows.iter().filter(|t| t.status != Status::Running).map(|t| t.id).collect();
        if !finished.is_empty() {
            let r = Rect::from_min_size(Pos2::new(head.right() - 58.0, head.top() + 3.0), Vec2::new(50.0, TRANSFER_HEAD_H - 6.0));
            if ui.put(r, egui::Button::new(RichText::new("Clear").size(FONT_META)).small()).on_hover_text("Hide finished transfers").clicked() {
                hide.extend(finished);
            }
        }
        if head_resp.clicked() {
            self.transfers_folded = !self.transfers_folded;
        }

        if !self.transfers_folded {
            let list = Rect::from_min_max(Pos2::new(area.left(), head.bottom()), area.right_bottom());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).layout(Layout::top_down(Align::Min)));
            child.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .id_salt(("transfers", self.uid))
                .auto_shrink(false)
                .max_height(list.height())
                .show_rows(&mut child, TRANSFER_ROW_H, rows.len(), |ui, range| {
                    for t in &rows[range] {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), TRANSFER_ROW_H), Sense::hover());
                        if self.transfer_row(ui, r, t) {
                            hide.push(t.id);
                        }
                    }
                });
        }
        for id in hide {
            self.hub.dismiss(id);
        }
    }

    /// One transfer: name and size on top, a thin bar, then the file it is on (or
    /// what went wrong). Returns true when its × was clicked.
    fn transfer_row(&self, ui: &mut egui::Ui, r: Rect, t: &super::transfers::Transfer) -> bool {
        let stalled = t.status == Status::Running && t.updated.elapsed() > STALL;
        let (icon, color) = match (t.status, t.direction) {
            (Status::Error, _) => (Icon::Warn, RED),
            (Status::Done, _) => (Icon::Check, GREEN),
            (Status::Skipped, _) => (Icon::Check, TEXT_DIM),
            (_, Direction::Up) => (Icon::Upload, TEXT_MID),
            (_, Direction::Down) => (Icon::Download, TEXT_MID),
            (_, Direction::Across) => (Icon::Swap, TEXT_MID),
        };
        let left = r.left() + 32.0;
        let line1 = r.top() + 11.0;
        let p = ui.painter();
        paint_icon(p, Rect::from_min_size(Pos2::new(r.left() + 10.0, line1 - 7.0), Vec2::splat(14.0)), icon, color);

        // Right side first, so the name knows how much room is left
        let mut right = r.right() - 10.0;
        let mut dismissed = false;
        if t.status != Status::Running || stalled {
            let b = Rect::from_min_size(Pos2::new(right - 18.0, line1 - 9.0), Vec2::splat(18.0));
            let x = ui.interact(b, ui.id().with(("hide", t.id)), Sense::click());
            paint_icon(ui.painter(), b.shrink(4.0), Icon::Close, if x.hovered() { TEXT } else { TEXT_DIM });
            dismissed = x.on_hover_text("Hide").clicked();
            right -= 24.0;
        }
        let side = match t.status {
            Status::Running if t.progress.total > 0 => {
                format!("{} / {}", format_size(t.progress.transferred), format_size(t.progress.total))
            }
            Status::Running => String::new(),
            Status::Done => match t.direction {
                Direction::Up => "uploaded",
                Direction::Down => "downloaded",
                Direction::Across => "copied",
            }
            .to_string(),
            Status::Skipped => "skipped".to_string(),
            Status::Error => "failed".to_string(),
        };
        let p = ui.painter();
        let side_w = if side.is_empty() {
            0.0
        } else {
            p.text(Pos2::new(right, line1), Align2::RIGHT_CENTER, side, FontId::proportional(FONT_META), if t.status == Status::Error { RED } else { TEXT_DIM })
                .width()
        };
        let name_clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(left, r.top()), Pos2::new(right - side_w - 10.0, r.bottom())).intersect(ui.clip_rect()));
        let name = name_clip.text(Pos2::new(left, line1), Align2::LEFT_CENTER, &t.label, FontId::proportional(FONT_BODY), TEXT);
        if let Some(d) = &t.detail {
            name_clip.text(Pos2::new(name.right() + 8.0, line1), Align2::LEFT_CENTER, d, FontId::proportional(FONT_META), TEXT_DIM);
        }

        // The bar, then one line under it
        let bar = Rect::from_min_max(Pos2::new(left, r.top() + 21.0), Pos2::new(r.right() - 10.0, r.top() + 25.0));
        let (fill, below, below_color) = match t.status {
            Status::Running => (
                t.progress.percent() as f32 / 100.0,
                if stalled { "No news for a while — still waiting".to_string() } else { t.progress.current_file.clone() },
                if stalled { YELLOW } else { TEXT_DIM },
            ),
            Status::Error => (0.0, t.error.clone().unwrap_or_default(), RED),
            _ => (1.0, String::new(), TEXT_DIM),
        };
        paint_bar(p, bar, fill, if t.status == Status::Running { ACCENT } else { TEXT_DIM });
        if !below.is_empty() {
            let clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(left, r.top()), Pos2::new(r.right() - 10.0, r.bottom())).intersect(ui.clip_rect()));
            clip.text(Pos2::new(left, r.top() + 35.0), Align2::LEFT_CENTER, below, FontId::proportional(FONT_META), below_color);
        }
        dismissed
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        // Delete confirmation
        if let Some(names) = self.pending_delete.clone() {
            let mut answer = None;
            Dialog::new("Delete", 340.0).id(egui::Id::new(("delete", self.uid))).show(ctx, |ui| {
                    ui.label(format!("Delete {} item{}?", names.len(), if names.len() == 1 { "" } else { "s" }));
                    for n in names.iter().take(6) {
                        ui.label(RichText::new(n).monospace().color(TEXT_MID));
                    }
                    if names.len() > 6 {
                        ui.label(RichText::new(format!("…and {} more", names.len() - 6)).color(TEXT_DIM));
                    }
                    ui.label(RichText::new("Folders are deleted with everything inside. This cannot be undone.").color(TEXT_DIM).size(FONT_META));
                    ui.add_space(16.0);
                    footer(ui, |ui| {
                        if ui.add(danger("Delete")).clicked() {
                            answer = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            answer = Some(false);
                        }
                    });
                });
            match answer {
                Some(true) => {
                    self.pending_delete = None;
                    self.do_delete(names);
                }
                Some(false) => self.pending_delete = None,
                None => {}
            }
        }

        // The oldest unanswered conflict question
        if !self.conflicts.is_empty() {
            let mut choice = None;
            {
                let prompt = &self.conflicts[0];
                Dialog::new("Already there", 380.0).id(egui::Id::new(("conflict", self.uid))).show(ctx, |ui| {
                        ui.label(format!("{} of {} items are already in that folder", prompt.conflicting.len(), prompt.total));
                        for n in prompt.conflicting.iter().take(6) {
                            ui.label(RichText::new(n).monospace().color(TEXT_MID));
                        }
                        if prompt.conflicting.len() > 6 {
                            ui.label(RichText::new(format!("…and {} more", prompt.conflicting.len() - 6)).color(TEXT_DIM));
                        }
                        ui.add_space(16.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(prompt.keep_both, egui::Button::new("Keep both")).clicked() {
                                choice = Some(Choice::Policy(ConflictPolicy::KeepBoth));
                            }
                            if ui.button("Replace").clicked() {
                                choice = Some(Choice::Policy(ConflictPolicy::Replace));
                            }
                            if ui.button("Skip those").clicked() {
                                choice = Some(Choice::Policy(ConflictPolicy::Skip));
                            }
                            if ui.button("Cancel").clicked() {
                                choice = Some(Choice::Cancel);
                            }
                        });
                    });
            }
            if let Some(c) = choice {
                let prompt = self.conflicts.pop_front().unwrap();
                (prompt.then)(self, c);
            }
        }

        // A drag in flight shows what it carries next to the pointer
        if let (Some(drag), Some(pos)) = (DragAndDrop::payload::<PaneDrag>(ctx), ctx.pointer_latest_pos()) {
            if drag.origin == self.uid {
                let text = if drag.targets.len() == 1 { base_name(&drag.targets[0].path) } else { format!("{} items", drag.targets.len()) };
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag-label")));
                let galley = painter.layout_no_wrap(text, FontId::proportional(FONT_META), TEXT);
                let r = Rect::from_min_size(pos + Vec2::new(14.0, 14.0), galley.size() + Vec2::new(16.0, 8.0));
                painter.rect_filled(r, R_CONTROL, SURFACE);
                painter.rect_stroke(r, R_CONTROL, Stroke::new(1.0, SURFACE2), StrokeKind::Inside);
                painter.galley(r.min + Vec2::new(8.0, 4.0), galley, TEXT);
            }
        }
    }
}

/// A dashed outline, the usual "drop here" frame.
fn dashed_rect(painter: &egui::Painter, r: Rect, stroke: Stroke) {
    let (dash, gap) = (9.0, 6.0);
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for w in corners.windows(2) {
        painter.extend(egui::Shape::dashed_line(&[w[0], w[1]], stroke, dash, gap));
    }
}

fn paint_entry_icon(painter: &egui::Painter, r: Rect, is_dir: bool) {
    if is_dir {
        let body = Rect::from_min_max(r.min + Vec2::new(0.0, r.height() * 0.25), r.max);
        painter.rect_filled(body, CornerRadius::same(2), TEXT_MID);
        painter.rect_filled(
            Rect::from_min_size(r.min, Vec2::new(r.width() * 0.45, r.height() * 0.3)),
            CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 },
            TEXT_MID,
        );
    } else {
        let page = Rect::from_min_max(r.min + Vec2::new(r.width() * 0.15, 0.0), r.max - Vec2::new(r.width() * 0.15, 0.0));
        painter.rect_stroke(page, CornerRadius::same(2), Stroke::new(1.2, TEXT_DIM), StrokeKind::Inside);
        for i in 0..3 {
            let y = page.top() + page.height() * (0.35 + i as f32 * 0.2);
            painter.line_segment([Pos2::new(page.left() + 2.5, y), Pos2::new(page.right() - 2.5, y)], Stroke::new(1.0, TEXT_DIM));
        }
    }
}

pub fn os_paths(files: &[egui::DroppedFileHandle]) -> Vec<String> {
    files.iter().map(|f| local_fs::to_display_path(f.path())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn never_transferred_targets_are_refused_with_a_reason() {
        let t = |p: &str| TransferTarget { path: p.into(), is_directory: true };
        let (moving, refused) = FilePane::split_refused(vec![t("/a/node_modules"), t("/a/src"), t("/b/.venv")]);
        assert_eq!(moving.len(), 1);
        assert_eq!(refused, ["node_modules", ".venv"]);
    }

    #[test]
    fn base_names() {
        assert_eq!(base_name("/a/b/c"), "c");
        assert_eq!(base_name("C:/x/y/"), "y");
    }
}
