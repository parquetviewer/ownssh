//! The application window: sidebar on the left, the split tree of panes on the
//! right, and whatever modal is open on top.

use super::dialogs::{FormResult, HostKeyPrompt, ServerForm, SettingsDialog, SettingsOutcome, SyncOutcome, SyncSettings};
use super::edits::Edits;
use super::file_pane::{self, Backend, FilePane, PaneDrag};
use super::layout::{Dir, Id, Layout, Leaf, Node, Tab, TabKind, TabSpec};
use super::server_order::ServerOrder;
use super::sidebar::{self, ServerDrag, SidebarAction, SidebarState};
use super::term_view::TerminalView;
use super::theme::*;
use super::widgets::*;
use super::transfers::{self, Direction, Hub, Status, Transfer};
use super::window_sizes::{self, WindowSizes};
use crate::core::Core;
use crate::events::UiEvent;
use crate::types::ServerConfig;
use eframe::egui::{
    self, Align, Align2, CornerRadius, CursorIcon, DragAndDrop, FontId, Key, Layout as EguiLayout, PointerButton, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, UiBuilder, Vec2,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

const TAB_BAR_H: f32 = 36.0;
/// Corner transfer cards: default size and limits (width, height of the list).
const TOAST_DEFAULT_SIZE: Vec2 = Vec2::new(300.0, 150.0);
const TOAST_MIN_SIZE: Vec2 = Vec2::new(220.0, 40.0);
const TOAST_MAX_SIZE: Vec2 = Vec2::new(640.0, 600.0);
/// The line between two panes; it is grabbed from `GUTTER_GRAB` to either side.
const GUTTER: f32 = 1.0;
const GUTTER_GRAB: f32 = 3.0;
/// How long files have to be held over a tab before it opens under them.
const TAB_DWELL: f64 = 0.35;

enum Content {
    Term(TerminalView),
    Files(FilePane),
}

/// A tab being dragged, by id and by the pane it started in.
#[derive(Clone)]
struct TabDrag {
    tab: Id,
    from: Id,
}

enum Action {
    SetActivePane(Id),
    SetActiveTab(Id, Id),
    CloseTab(Id, Id),
    CloseOtherTabs(Id, Id),
    SplitPane(Id, Dir),
    ClosePane(Id),
    SetRatio(Id, f32),
    MoveTab { tab: Id, from: Id, to: Id, index: Option<usize> },
    OpenServerTab { pane: Id, server_id: String, kind: TabKind },
    Companion { pane: Id, server_id: String, kind: TabKind, split: Option<Dir> },
    OpenLocal { pane: Id, split: Option<Dir> },
    /// Files from another pane let go over a file tab's header.
    DropOnTab { pane: Id, tab: Id, drag: Arc<PaneDrag> },
    /// A tab pulled out of the window it is dragged in (`from`: a torn-off window,
    /// or the main one), at this point of the screen if known.
    Tear { tab: Id, at: Option<Pos2>, from: Option<u64> },
    /// "Open in a new window" from the tab menu: the tab moves to a window of its own.
    PopOut(Id),
    /// The button let go after a tear.
    EndTear { tab: Id, window: u64, at: Option<Pos2> },
    /// Files let go outside the window they were dragged in.
    DropFilesAt { drag: Arc<PaneDrag>, at: Option<Pos2>, from: Option<u64> },
    CloseWindow(u64),
    /// A new pane beside `pane`, opening `spec`.
    SplitOpen { pane: Id, dir: Dir, spec: TabSpec },
}

/// A window a tab was dragged out into, as in a browser: its own tabs and splits,
/// no sidebar.
struct TabWindow {
    id: u64,
    layout: Layout,
    /// Under what its size is remembered (see `window_sizes`).
    key: String,
    /// The size it opens with.
    size: Vec2,
    /// Where it opens: under the pointer that let the tab go.
    pos: Option<Pos2>,
}

/// Where the pointer holds a tab's header, so a torn-off window appears with its
/// title bar under the pointer, much like the tab was.
const TEAR_GRAB: Vec2 = Vec2::new(80.0, 16.0);

/// A tab being pulled out: its new window follows the pointer of the window the
/// drag started in (`source`, None: the main one) until the button is let go.
#[derive(Clone, Copy)]
struct Tearing {
    tab: Id,
    window: u64,
    source: Option<u64>,
    /// Where the pointer holds the window, from its top left corner.
    grab: Vec2,
}

/// Width of a minimize, maximize or close button in a torn-off window's tab bar.
const WINDOW_BUTTON_W: f32 = 42.0;
/// How far from a frameless window's edge the pointer resizes it.
const RESIZE_EDGE: f32 = 5.0;

/// The window being drawn when it is a torn-off one: it has no title bar, so the
/// tab bar along its top edge moves it and carries its buttons.
#[derive(Clone, Copy)]
struct Chrome {
    window: u64,
    rect: Rect,
    maximized: bool,
}

fn window_viewport(id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("tab-window", id))
}

/// Torn-off windows remember their size by what they show: a server, or this machine.
fn size_key(tab: &Tab) -> String {
    match tab.kind {
        TabKind::Local => "local".into(),
        _ => format!("server:{}", tab.server_id),
    }
}

enum Picked {
    Local { pane: Id, split: Option<Dir>, path: String },
}

pub struct OwnSshApp {
    core: Arc<Core>,
    events: Receiver<UiEvent>,
    servers: Vec<ServerConfig>,
    layout: Layout,
    contents: HashMap<Id, Content>,
    /// Windows tabs were dragged out into.
    windows: Vec<TabWindow>,
    next_window: u64,
    /// Where on the screen each of the app's windows is (None: the main one), as of
    /// the last frame — to tell which one a tab was let go over.
    window_rects: Vec<(Option<u64>, Rect)>,
    sizes: WindowSizes,
    /// Pinned servers and when each was last opened: the order of the list.
    order: ServerOrder,
    icon: Option<Arc<egui::IconData>>,
    tearing: Option<Tearing>,
    /// While a torn-off window is carried over another of the app's windows: the one
    /// carried, and the one it would join if let go now (None: the main one).
    joining: Option<(u64, Option<u64>)>,
    chrome: Option<Chrome>,
    sidebar: SidebarState,
    form: Option<ServerForm>,
    sync: Option<SyncSettings>,
    settings: Option<SettingsDialog>,
    host_keys: VecDeque<HostKeyPrompt>,
    confirm_delete: Option<ServerConfig>,
    /// Asked to quit with edits that were not uploaded; true once told to go ahead.
    quitting: Option<bool>,
    picked_tx: Sender<Picked>,
    picked_rx: Receiver<Picked>,
    startup_error: Option<String>,
    actions: Vec<Action>,
    /// Every tab header drawn this frame, for drops that land on one.
    tab_hits: Vec<(Rect, Id, Id)>,
    /// The file tab that something being dragged is held over, and since when.
    drag_hover: Option<(Id, f64)>,
    drag_hover_seen: Option<(Id, f64)>,
    /// Size of the corner transfer cards: their width, and how tall a card's list may
    /// grow before it scrolls. Changed with the grip on the cards' top-left corner.
    toast_size: Vec2,
    /// Developer aid: `OWNSSH_SCREENSHOT=file.png` saves the first settled frame and exits.
    screenshot: Option<(std::path::PathBuf, u32)>,
}

impl OwnSshApp {
    pub fn new(core: Arc<Core>, events: Receiver<UiEvent>, startup_error: Option<String>, ctx: &egui::Context) -> Self {
        theme::apply_theme(ctx);
        let servers = core.vault.servers().unwrap_or_default();
        let (picked_tx, picked_rx) = channel();
        let sizes = WindowSizes::load(core.vault.dir());
        let order = ServerOrder::load(core.vault.dir());
        OwnSshApp {
            core,
            events,
            servers,
            layout: Layout::new(),
            contents: HashMap::new(),
            windows: vec![],
            next_window: 0,
            window_rects: vec![],
            sizes,
            order,
            icon: None,
            tearing: None,
            joining: None,
            chrome: None,
            sidebar: SidebarState::default(),
            form: None,
            sync: None,
            settings: None,
            host_keys: VecDeque::new(),
            confirm_delete: None,
            quitting: None,
            picked_tx,
            picked_rx,
            startup_error,
            actions: vec![],
            tab_hits: vec![],
            drag_hover: None,
            drag_hover_seen: None,
            toast_size: TOAST_DEFAULT_SIZE,
            screenshot: std::env::var_os("OWNSSH_SCREENSHOT").map(|p| (p.into(), 0)),
        }
    }


    /// Developer preview, `OWNSSH_DEMO=1`: fills the window with sample content so the
    /// look can be checked (and screenshotted) without a server to connect to.
    pub fn load_demo(&mut self, ctx: &egui::Context) {
        // `OWNSSH_DIALOG=connect|sync|settings|proxy|form|delete|closed` opens that window over the demo
        match std::env::var("OWNSSH_DIALOG").as_deref() {
            Ok("connect") => self.sync = Some(SyncSettings::connect_device(&self.core, true)),
            Ok("sync") => self.sync = Some(SyncSettings::new(&self.core)),
            Ok("form") => self.form = Some(ServerForm::new(None)),
            Ok("settings") => self.settings = Some(SettingsDialog::new()),
            Ok("proxy") => self.settings = Some(SettingsDialog::demo_tested()),
            _ => {}
        }
        use crate::terminal::TerminalSession;
        use crate::types::{AuthType, TerminalSize, now_ms};
        for (i, (name, host, color, icon)) in [
            ("production", "203.0.113.10", "#f7768e", "shield"),
            ("staging", "stage.example.com", "#e0af68", "cloud"),
            ("database", "10.0.1.9", "#7dcfff", "database"),
            ("build box", "ci.internal", "#9ece6a", "bolt"),
        ]
        .into_iter()
        .enumerate()
        {
            let _ = self.core.vault.save_server(&ServerConfig {
                id: format!("demo-{i}"),
                name: name.into(),
                host: host.into(),
                port: 22,
                username: if i == 2 { "postgres" } else { "root" }.into(),
                auth_type: AuthType::Password,
                color: Some(color.into()),
                icon: Some(icon.into()),
                created_at: now_ms() + i as i64,
                updated_at: now_ms(),
                ..Default::default()
            });
        }
        self.reload_servers();
        if std::env::var("OWNSSH_DIALOG").as_deref() == Ok("delete") {
            self.confirm_delete = self.server("demo-1");
        }
        let server = self.server("demo-0").unwrap();

        let session = TerminalSession::detached(TerminalSize { cols: 100, rows: 30 }, {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        });
        let mut text = String::new();
        text.push_str("\x1b[1;32mroot@production\x1b[0m:\x1b[1;34m~\x1b[0m# uname -a\r\n");
        text.push_str("Linux production 6.8.0-45-generic #45-Ubuntu SMP x86_64 GNU/Linux\r\n");
        text.push_str("\x1b[1;32mroot@production\x1b[0m:\x1b[1;34m~\x1b[0m# ls --color\r\n");
        text.push_str("\x1b[1;34mbackups\x1b[0m  \x1b[1;34mlogs\x1b[0m  \x1b[0;32mdeploy.sh\x1b[0m  \x1b[1;36mcurrent\x1b[0m -> releases/2026-11-07  README.md  \x1b[4mnotes.txt\x1b[0m\r\n");
        text.push_str("\x1b[1;32mroot@production\x1b[0m:\x1b[1;34m~\x1b[0m# \x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[33myellow\x1b[0m \x1b[34mblue\x1b[0m \x1b[35mmagenta\x1b[0m \x1b[36mcyan\x1b[0m \x1b[90mdim\x1b[0m \x1b[7minverse\x1b[0m\r\n");
        text.push_str("Юникод: привет, мир ✓ — 日本語 — ┌──────┬──────┐\r\n");
        text.push_str("                  │ box  │ draw │\r\n                  └──────┴──────┘\r\n");
        for i in (0..48).step_by(3) {
            text.push_str(&format!("\x1b[48;5;{}m  \x1b[48;5;{}m  \x1b[48;5;{}m  \x1b[0m", 16 + i * 4, 17 + i * 4, 18 + i * 4));
        }
        text.push_str("\r\n\x1b[1;32mroot@production\x1b[0m:\x1b[1;34m~\x1b[0m# ");
        session.feed(text.as_bytes());
        if std::env::var("OWNSSH_DIALOG").as_deref() == Ok("closed") {
            // Enough of it to fill the screen, down to the bar
            session.feed((1..60).map(|i| format!("line {i}\r\n")).collect::<String>().as_bytes());
            session.feed(b"root@production:~# ");
            session.end();
        }

        let pane = self.layout.active_pane;
        let tab = self.layout.open_tab(pane, TabSpec::Terminal(server.id.clone()));
        self.contents.insert(tab, Content::Term(TerminalView::with_session(self.core.clone(), server.clone(), ctx, session)));
        let dir = std::env::current_dir().map(|p| crate::local_fs::to_display_path(&p)).unwrap_or_else(|_| "/".into());
        self.layout.split_and_open(pane, Dir::H, TabSpec::Local(Some(dir)));

        // Transfers of a tab that is not on screen, to show the corner cards
        let hub = Hub::of(ctx);
        let progress = |transferred, total| crate::types::Progress { transferred, total, current_file: String::new() };
        let a = hub.begin(0, Some(server.clone()), Direction::Up, "site-backup-2026-11.tar.gz".into(), None);
        hub.progress(a, progress(640 << 20, 1024 << 20));
        let b = hub.begin(0, Some(server.clone()), Direction::Up, "nginx.conf".into(), None);
        hub.finish(b, Ok(crate::types::TransferResult { saved: 1, skipped: 0 }));
        let db = self.server("demo-2").unwrap();
        let c = hub.begin(0, Some(db), Direction::Down, "dump.sql".into(), None);
        hub.finish(c, Ok(crate::types::TransferResult { saved: 1, skipped: 0 }));
    }

    fn reload_servers(&mut self) {
        self.servers = self.core.vault.servers().unwrap_or_default();
        // An edit takes effect at once for panes that are already open
        let tabs: Vec<Tab> = self.layouts().flat_map(|l| l.root.tabs()).cloned().collect();
        for tab in &tabs {
            let Some(server) = self.servers.iter().find(|s| s.id == tab.server_id).cloned() else { continue };
            match self.contents.get_mut(&tab.id) {
                Some(Content::Term(t)) => t.set_server(server),
                Some(Content::Files(f)) => f.set_server(server),
                None => {}
            }
        }
    }

    fn server(&self, id: &str) -> Option<ServerConfig> {
        self.servers.iter().find(|s| s.id == id).cloned()
    }

    fn pump_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                UiEvent::HostKeyPrompt { request, reply } => {
                    // Parallel connections to one host were already coalesced into one prompt
                    self.host_keys.push_back(HostKeyPrompt { request, reply: Some(reply) });
                    ctx.request_repaint();
                }
                UiEvent::ServersChanged => self.reload_servers(),
                UiEvent::FileChanged { local_path, remote_path, server } => {
                    // Sent with the login of today, should it have changed since the file was opened
                    let server = self.server(&server.id).unwrap_or(server);
                    Edits::of(ctx).saved(local_path, remote_path, server);
                }
            }
        }
        while let Ok(Picked::Local { pane, split, path }) = self.picked_rx.try_recv() {
            let pane = if self.layout_with_pane(pane).is_some() { pane } else { self.layout.active_pane };
            self.with_pane(pane, |l| match split {
                Some(dir) => {
                    l.split_and_open(pane, dir, TabSpec::Local(Some(path)));
                }
                None => {
                    l.open_tab(pane, TabSpec::Local(Some(path)));
                }
            });
        }
    }

    /// Tab content lives here, outside the pane tree, so splitting, closing a pane or
    /// moving a tab never drops a terminal and kills its SSH session.
    fn sync_contents(&mut self, ctx: &egui::Context) {
        let live: Vec<Tab> = self.layouts().flat_map(|l| l.root.tabs()).cloned().collect();
        self.contents.retain(|id, _| live.iter().any(|t| t.id == *id));
        for tab in live {
            if self.contents.contains_key(&tab.id) {
                continue;
            }
            let content = match tab.kind {
                TabKind::Terminal => self.server(&tab.server_id).map(|s| Content::Term(TerminalView::new(self.core.clone(), s, ctx))),
                TabKind::Sftp => self
                    .server(&tab.server_id)
                    .map(|s| Content::Files(FilePane::new(self.core.clone(), Backend::Remote(s), ctx))),
                TabKind::Local => Some(Content::Files(FilePane::new(self.core.clone(), Backend::Local { start: tab.local_path.clone() }, ctx))),
            };
            if let Some(c) = content {
                self.contents.insert(tab.id, c);
            }
        }
    }

    fn pick_local_folder(&self, ctx: &egui::Context, pane: Id, split: Option<Dir>) {
        let (tx, ctx) = (self.picked_tx.clone(), ctx.clone());
        self.core.rt.spawn(async move {
            if let Some(dir) = rfd::AsyncFileDialog::new().set_title("Open a local folder").pick_folder().await {
                let _ = tx.send(Picked::Local { pane, split, path: crate::local_fs::to_display_path(dir.path()) });
                ctx.request_repaint();
            }
        });
    }

    fn apply_actions(&mut self, ctx: &egui::Context) {
        for action in std::mem::take(&mut self.actions) {
            match action {
                Action::SetActivePane(p) => {
                    if let Some(l) = self.layout_with_pane(p) {
                        l.active_pane = p;
                    }
                }
                Action::SetActiveTab(p, t) => self.with_pane(p, |l| l.set_active_tab(p, t)),
                Action::CloseTab(p, t) => self.with_pane(p, |l| l.close_tab(p, t)),
                Action::CloseOtherTabs(p, t) => self.with_pane(p, |l| l.close_other_tabs(p, t)),
                Action::SplitPane(p, d) => self.with_pane(p, |l| l.split_pane(p, d)),
                Action::ClosePane(p) => self.with_pane(p, |l| l.close_pane(p)),
                Action::SetRatio(id, r) => {
                    self.layout.set_ratio(id, r);
                    for w in &mut self.windows {
                        w.layout.set_ratio(id, r);
                    }
                }
                Action::MoveTab { tab, from, to, index } => {
                    let same = self.layout_with_pane(from).is_some_and(|l| l.leaf(to).is_some());
                    if same {
                        self.with_pane(from, |l| l.move_tab(tab, from, to, index));
                    } else if self.layout_with_pane(to).is_some() {
                        // From one window to another
                        if let Some(t) = self.layout_with_pane(from).and_then(|l| l.take_tab(tab)) {
                            self.with_pane(to, |l| l.insert_tab(to, t, index));
                        }
                    }
                }
                Action::OpenServerTab { pane, server_id, kind } => {
                    self.order.opened(&server_id);
                    let spec = match kind {
                        TabKind::Sftp => TabSpec::Sftp(server_id),
                        _ => TabSpec::Terminal(server_id),
                    };
                    self.with_pane(pane, |l| {
                        l.open_tab(pane, spec);
                    });
                }
                Action::Companion { pane, server_id, kind, split } => {
                    let spec = if kind == TabKind::Sftp { TabSpec::Sftp(server_id) } else { TabSpec::Terminal(server_id) };
                    self.with_pane(pane, |l| match split {
                        Some(dir) => {
                            l.split_and_open(pane, dir, spec);
                        }
                        None => {
                            l.open_tab(pane, spec);
                        }
                    });
                }
                Action::OpenLocal { pane, split } => self.pick_local_folder(ctx, pane, split),
                Action::DropOnTab { pane, tab, drag } => {
                    self.with_pane(pane, |l| l.set_active_tab(pane, tab));
                    if let Some(Content::Files(f)) = self.contents.get_mut(&tab) {
                        f.drop_pane_drag(&drag);
                    }
                }
                Action::Tear { tab, at, from } => self.tear(tab, at, from),
                Action::PopOut(tab) => {
                    // Beside where the pointer was, a little down and right, so it is seen to come from there
                    let at = ctx.input(|i| Some(i.viewport().inner_rect?.min + i.pointer.latest_pos()?.to_vec2()));
                    if let Some(id) = self.new_window(tab, at.map(|p| p + Vec2::new(40.0, 20.0))) {
                        ctx.send_viewport_cmd_to(window_viewport(id), egui::ViewportCommand::Focus);
                    }
                }
                Action::EndTear { tab, window, at } => self.end_tear(ctx, tab, window, at),
                Action::DropFilesAt { drag, at, from } => self.drop_files_at(&drag, at, from),
                Action::SplitOpen { pane, dir, spec } => self.with_pane(pane, |l| {
                    l.split_and_open(pane, dir, spec);
                }),
                Action::CloseWindow(id) => {
                    // As in a browser: closing the window closes its tabs
                    self.windows.retain(|w| w.id != id);
                }
            }
        }
        // A window whose last tab went elsewhere or was closed goes away
        self.windows.retain(|w| !w.layout.is_empty());
        let open: Vec<u64> = self.windows.iter().map(|w| w.id).collect();
        self.window_rects.retain(|(w, _)| w.is_none_or(|id| open.contains(&id)));
    }

    /// The layout — the main window's or a torn-off one's — that has this pane.
    fn layout_with_pane(&mut self, pane: Id) -> Option<&mut Layout> {
        if self.layout.leaf(pane).is_some() {
            return Some(&mut self.layout);
        }
        self.windows.iter_mut().map(|w| &mut w.layout).find(|l| l.leaf(pane).is_some())
    }

    fn with_pane(&mut self, pane: Id, f: impl FnOnce(&mut Layout)) {
        if let Some(l) = self.layout_with_pane(pane) {
            f(l);
        }
    }

    /// Every layout: the main window's first, then each torn-off window's.
    fn layouts(&self) -> impl Iterator<Item = &Layout> {
        std::iter::once(&self.layout).chain(self.windows.iter().map(|w| &w.layout))
    }

    fn is_active_pane(&self, pane: Id) -> bool {
        self.layouts().any(|l| l.active_pane == pane && l.leaf(pane).is_some())
    }

    /// A tab pulled out of the window it was dragged in, the button still held: it
    /// gets a window of its own at once, which then follows the pointer until the
    /// button is let go (see `drag_out`). `at` is the pointer on the screen, if the
    /// platform says where windows are.
    fn tear(&mut self, tab: Id, at: Option<Pos2>, from: Option<u64>) {
        if let Some(id) = self.new_window(tab, at) {
            crate::log_info!("tab {tab} pulled out into a window of its own");
            self.tearing = Some(Tearing { tab, window: id, source: from, grab: TEAR_GRAB });
        }
    }

    /// Moves a tab out of its window into a new one of its own, with its title bar
    /// under `at` if given. Returns the new window.
    fn new_window(&mut self, tab: Id, at: Option<Pos2>) -> Option<u64> {
        let taken = self.layout_of_tab_mut(tab).and_then(|l| l.take_tab(tab))?;
        let key = size_key(&taken);
        let size = Vec2::from(self.sizes.get_or(&key, window_sizes::TAB_DEFAULT));
        self.next_window += 1;
        let id = self.next_window;
        self.windows.push(TabWindow { id, layout: Layout::with_tab(taken), key, size, pos: at.map(|p| p - TEAR_GRAB) });
        Some(id)
    }

    /// The app window under a point on the screen, other than `carried`: where a
    /// carried window's tab goes if let go there. None outside every window.
    fn join_target(&self, at: Pos2, carried: u64) -> Option<Option<u64>> {
        self.window_rects.iter().rev().find(|(w, r)| *w != Some(carried) && r.contains(at)).map(|(w, _)| *w)
    }

    /// While a window is carried over another: that one is outlined, and the carried
    /// one says what letting go will do — before it is done, not after.
    fn join_hint(&self, ctx: &egui::Context, window: Option<u64>) {
        let Some((carried, target)) = self.joining else { return };
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("join-hint")));
        if window == target {
            painter.rect_filled(rect, CornerRadius::ZERO, with_alpha(ACCENT, 22));
            painter.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
        } else if window == Some(carried) {
            painter.rect_filled(rect, CornerRadius::ZERO, with_alpha(BG, 150));
            painter.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
            let text = "Let go to add this tab to that window";
            let galley = painter.layout_no_wrap(text.into(), egui::FontId::proportional(FONT_BODY), TEXT);
            let card = Rect::from_center_size(rect.center(), galley.size() + Vec2::new(36.0, 22.0));
            painter.rect_filled(card, R_CARD, BG3);
            painter.rect_stroke(card, R_CARD, Stroke::new(1.0, SURFACE2), StrokeKind::Inside);
            painter.galley(card.center() - galley.size() / 2.0, galley, TEXT);
        }
    }

    /// The button let go after a tear. Over another of the app's windows — the one it
    /// came from included — the tab joins that window and its new one closes; anywhere
    /// else the new window stays where it is.
    fn end_tear(&mut self, ctx: &egui::Context, tab: Id, window: u64, at: Option<Pos2>) {
        let target = at.and_then(|p| self.join_target(p, window));
        let Some(target) = target else {
            ctx.send_viewport_cmd_to(window_viewport(window), egui::ViewportCommand::Focus);
            return;
        };
        let Some(taken) = self.windows.iter_mut().find(|w| w.id == window).and_then(|w| w.layout.take_tab(tab)) else { return };
        let layout = match target {
            None => Some(&mut self.layout),
            Some(id) => self.windows.iter_mut().find(|w| w.id == id).map(|w| &mut w.layout),
        };
        if let Some(l) = layout {
            let pane = l.active_pane;
            l.insert_tab(pane, taken, None);
            ctx.send_viewport_cmd_to(target.map(window_viewport).unwrap_or(egui::ViewportId::ROOT), egui::ViewportCommand::Focus);
        }
    }

    /// Files dragged out of a file pane and let go over another window of the app:
    /// the file pane under that point takes them, as a drop inside one window would.
    fn drop_files_at(&mut self, drag: &PaneDrag, at: Option<Pos2>, from: Option<u64>) {
        let Some(at) = at else { return };
        let Some(&(target, rect)) = self.window_rects.iter().rev().find(|(w, r)| *w != from && r.contains(at)) else { return };
        let local = at - rect.min.to_vec2();
        let layout = match target {
            None => &self.layout,
            Some(id) => match self.windows.iter().find(|w| w.id == id) {
                Some(w) => &w.layout,
                None => return,
            },
        };
        let shown: Vec<Id> = layout.root.leaves().into_iter().filter_map(|l| l.active).collect();
        let hit = shown.into_iter().find(|id| matches!(self.contents.get(id), Some(Content::Files(f)) if f.last_rect.contains(local)));
        if let Some(Content::Files(f)) = hit.and_then(|id| self.contents.get_mut(&id)) {
            f.drop_pane_drag(drag);
        }
    }

    fn layout_of_tab_mut(&mut self, tab: Id) -> Option<&mut Layout> {
        if self.layout.pane_of(tab).is_some() {
            return Some(&mut self.layout);
        }
        self.windows.iter_mut().map(|w| &mut w.layout).find(|l| l.pane_of(tab).is_some())
    }

    // ---- Panes ----

    fn draw_node(&mut self, ui: &mut egui::Ui, node: &Node, rect: Rect) {
        match node {
            Node::Leaf(leaf) => self.draw_leaf(ui, leaf, rect),
            Node::Split(split) => {
                let (a, b, gutter) = match split.dir {
                    Dir::H => {
                        let x = rect.left() + rect.width() * split.ratio;
                        (
                            Rect::from_min_max(rect.min, Pos2::new(x - GUTTER / 2.0, rect.bottom())),
                            Rect::from_min_max(Pos2::new(x + GUTTER / 2.0, rect.top()), rect.max),
                            Rect::from_min_max(Pos2::new(x - GUTTER / 2.0, rect.top()), Pos2::new(x + GUTTER / 2.0, rect.bottom())),
                        )
                    }
                    Dir::V => {
                        let y = rect.top() + rect.height() * split.ratio;
                        (
                            Rect::from_min_max(rect.min, Pos2::new(rect.right(), y - GUTTER / 2.0)),
                            Rect::from_min_max(Pos2::new(rect.left(), y + GUTTER / 2.0), rect.max),
                            Rect::from_min_max(Pos2::new(rect.left(), y - GUTTER / 2.0), Pos2::new(rect.right(), y + GUTTER / 2.0)),
                        )
                    }
                };
                self.draw_node(ui, &split.first, a);
                self.draw_node(ui, &split.second, b);

                ui.painter().rect_filled(gutter, CornerRadius::ZERO, BORDER);
                let grab = gutter.expand2(if split.dir == Dir::H { Vec2::new(GUTTER_GRAB, 0.0) } else { Vec2::new(0.0, GUTTER_GRAB) });
                let resp = ui.interact(grab, egui::Id::new(("gutter", split.id)), Sense::drag());
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(if split.dir == Dir::H { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical });
                    ui.painter().rect_filled(gutter.expand2(if split.dir == Dir::H { Vec2::new(1.0, 0.0) } else { Vec2::new(0.0, 1.0) }), CornerRadius::ZERO, ACCENT);
                }
                if resp.dragged() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let ratio = match split.dir {
                            Dir::H => (p.x - rect.left()) / rect.width(),
                            Dir::V => (p.y - rect.top()) / rect.height(),
                        };
                        self.actions.push(Action::SetRatio(split.id, ratio));
                    }
                }
            }
        }
    }

    fn draw_leaf(&mut self, ui: &mut egui::Ui, leaf: &Leaf, rect: Rect) {
        let active_pane = self.is_active_pane(leaf.id);
        let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TAB_BAR_H));
        let body = Rect::from_min_max(Pos2::new(rect.left(), bar.bottom()), rect.max);

        // Any press inside the pane makes it the active one
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(rect) && !active_pane {
            self.actions.push(Action::SetActivePane(leaf.id));
        }

        self.tab_bar(ui, leaf, bar, active_pane);

        // Body
        let dialog_open = self.dialog_open();
        let active_tab = leaf.tabs.iter().find(|t| Some(t.id) == leaf.active);
        // The salt matters: without it what is in one pane has the same ids as what is in
        // the next. Two terminals side by side would both have the keyboard, and every
        // command typed into one would run on both servers.
        let body_ui = UiBuilder::new().id_salt(("pane-body", leaf.id, leaf.active)).max_rect(body);
        let mut child = ui.new_child(body_ui.layout(EguiLayout::top_down(Align::Min)));
        child.set_clip_rect(body.intersect(ui.clip_rect()));
        match active_tab {
            Some(tab) => match self.contents.get_mut(&tab.id) {
                Some(Content::Term(t)) => {
                    t.show(&mut child, active_pane, !dialog_open);
                }
                Some(Content::Files(f)) => f.show(&mut child),
                None => {
                    child.centered_and_justified(|ui| ui.label(RichText::new("This server was removed").color(TEXT_DIM)));
                }
            },
            None => {
                child.painter().rect_filled(body, CornerRadius::ZERO, BG);
                child.painter().text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    "Pick a server on the left\nor drop one here",
                    FontId::proportional(FONT_BODY),
                    TEXT_DIM,
                );
            }
        }

        // A server dragged out of the sidebar opens in the pane it is let go over
        let drop_zone = ui.interact(body, egui::Id::new(("pane-drop", leaf.id)), Sense::hover());
        if let Some(drag) = drop_zone.dnd_hover_payload::<ServerDrag>() {
            ui.painter().rect_stroke(body.shrink(2.0), R_CONTROL, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            let _ = drag;
        }
        // A tab let go over the body of another pane lands at the end of its tabs
        // Read from the drag itself and the pointer, not from a widget under the pointer: the
        // pane content sits there and would swallow the hover.
        if let Some(drag) = DragAndDrop::payload::<TabDrag>(ui.ctx()) {
            if drag.from != leaf.id && ui.input(|i| i.pointer.latest_pos()).is_some_and(|p| body.contains(p)) {
                ui.painter().rect_filled(body, CornerRadius::ZERO, with_alpha(ACCENT, 28));
                ui.painter().rect_stroke(body.shrink(2.0), R_CONTROL, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
                if ui.input(|i| i.pointer.any_released()) {
                    DragAndDrop::clear_payload(ui.ctx());
                    self.actions.push(Action::MoveTab { tab: drag.tab, from: drag.from, to: leaf.id, index: None });
                }
            }
        }
        if let Some(drag) = super::take_drop::<ServerDrag>(&drop_zone) {
            self.actions.push(Action::OpenServerTab { pane: leaf.id, server_id: drag.server_id.clone(), kind: TabKind::Terminal });
        }
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui, leaf: &Leaf, bar: Rect, active_pane: bool) {
        ui.painter().rect_filled(bar, CornerRadius::ZERO, BG2);
        // Under the tabs, so the one in front can break it and join its pane
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, BORDER));
        let pointer = super::pointer_pos(ui.ctx());
        // Files on the way — from the OS or from another pane — open a file tab they are held over
        let carrying = super::os_files_hovering(ui.ctx()) || DragAndDrop::has_payload_of_type::<PaneDrag>(ui.ctx());
        let now = ui.input(|i| i.time);
        // In a torn-off window the bar along the top edge is its title bar: free room
        // moves the window, and the one in the top-right corner has its buttons
        let chrome = self.chrome.filter(|c| bar.top() <= c.rect.top() + 0.5);
        let controls_w = if chrome.is_some_and(|c| bar.right() >= c.rect.right() - 0.5) { 3.0 * WINDOW_BUTTON_W } else { 0.0 };
        let buttons_w = 3.0 * 28.0 + 8.0 + controls_w;
        let strip = Rect::from_min_max(bar.min, Pos2::new(bar.right() - buttons_w, bar.bottom()));
        // However many there are, they stay in their own strip: past its end lie the
        // pane's buttons and then the next pane, which would get the clicks
        let tab_w = (strip.width() / leaf.tabs.len().max(1) as f32).clamp(1.0, 180.0);
        let roomy = tab_w >= 80.0;

        let mut rects = vec![];
        for (i, tab) in leaf.tabs.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(strip.left() + i as f32 * tab_w, strip.top()), Vec2::new(tab_w, TAB_BAR_H));
            rects.push(r);
            let server = self.server(&tab.server_id);
            let is_active = Some(tab.id) == leaf.active;
            let color = if tab.kind == TabKind::Local { TEXT_DIM } else { server_color(server.as_ref().and_then(|s| s.color.as_deref())) };

            let resp = ui.interact(r, egui::Id::new(("tab", tab.id)), Sense::click_and_drag());
            self.tab_hits.push((r, leaf.id, tab.id));
            let drop_target = carrying && tab.kind != TabKind::Terminal && pointer.is_some_and(|p| r.contains(p));
            if is_active {
                ui.painter().rect_filled(r, CornerRadius::ZERO, BG);
                // The accent marks the tab typing goes to; in other panes the front tab is only lit
                ui.painter().hline(r.x_range(), r.top() + 1.0, Stroke::new(2.0, if active_pane { ACCENT } else { SURFACE2 }));
            } else if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::ZERO, BG3);
            }
            ui.painter().vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, BORDER));
            if drop_target {
                let since = match self.drag_hover {
                    Some((id, at)) if id == tab.id => at,
                    _ => now,
                };
                self.drag_hover_seen = Some((tab.id, since));
                ui.painter().rect_filled(r, CornerRadius::ZERO, with_alpha(ACCENT, 34));
                ui.painter().rect_stroke(r.shrink(1.0), R_SMALL, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
                if !is_active {
                    // A short wait, so sweeping across the tab bar does not flip through every tab
                    let left = TAB_DWELL - (now - since);
                    if left <= 0.0 {
                        self.actions.push(Action::SetActiveTab(leaf.id, tab.id));
                    } else {
                        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.01)));
                    }
                }
                // Let go right on the tab: straight into the folder it shows
                if DragAndDrop::has_payload_of_type::<PaneDrag>(ui.ctx()) && ui.input(|i| i.pointer.any_released()) {
                    if let Some(drag) = DragAndDrop::take_payload::<PaneDrag>(ui.ctx()) {
                        self.actions.push(Action::DropOnTab { pane: leaf.id, tab: tab.id, drag });
                    }
                }
            }
            if tab_w >= 24.0 {
                paint_tag(ui.painter(), Pos2::new(r.left() + (tab_w / 2.0).min(16.0), r.center().y), color);
            }

            let label = self.tab_label(tab);
            let text_end = if roomy { 64.0 } else { 4.0 };
            let text_clip = ui.painter().with_clip_rect(Rect::from_min_max(r.min + Vec2::new(28.0, 0.0), r.max - Vec2::new(text_end, 0.0)));
            text_clip.text(
                Pos2::new(r.left() + 28.0, r.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(FONT_BODY),
                if is_active { TEXT } else { TEXT_MID },
            );
            // A narrow tab is all handle; it closes from its menu or with the middle button
            if roomy {
                ui.painter().text(
                    Pos2::new(r.right() - 30.0, r.center().y),
                    Align2::RIGHT_CENTER,
                    tab.kind.label(),
                    FontId::proportional(FONT_META),
                    TEXT_DIM,
                );

                let close = Rect::from_center_size(Pos2::new(r.right() - 16.0, r.center().y), Vec2::splat(20.0));
                let close_resp = ui.interact(close, egui::Id::new(("tab-close", tab.id)), Sense::click());
                if resp.hovered() || is_active {
                    if close_resp.hovered() {
                        ui.painter().rect_filled(close, R_SMALL, SURFACE2);
                    }
                    paint_icon(ui.painter(), close.shrink(5.0), Icon::Close, if close_resp.hovered() { TEXT } else { TEXT_DIM });
                }
                if close_resp.clicked() {
                    self.actions.push(Action::CloseTab(leaf.id, tab.id));
                    continue;
                }
            }
            if resp.clicked() || resp.middle_clicked() {
                if resp.middle_clicked() {
                    self.actions.push(Action::CloseTab(leaf.id, tab.id));
                } else {
                    self.actions.push(Action::SetActiveTab(leaf.id, tab.id));
                }
            }
            if resp.drag_started_by(PointerButton::Primary) {
                // The only tab of a torn-off window: dragging it carries the whole
                // window, which joins another window of the app if let go over it
                let alone = chrome.filter(|c| self.windows.iter().any(|w| w.id == c.window && w.layout.root.tabs().len() == 1));
                if let Some(c) = alone {
                    let grab = ui.input(|i| i.pointer.press_origin()).unwrap_or(Pos2::ZERO).to_vec2();
                    self.tearing = Some(Tearing { tab: tab.id, window: c.window, source: Some(c.window), grab });
                } else {
                    resp.dnd_set_drag_payload(TabDrag { tab: tab.id, from: leaf.id });
                }
            }

            resp.context_menu(|ui| self.tab_menu(ui, leaf, tab));
        }

        // Dropping a tab over the strip: left half of a tab means "before it", right half "after it"
        if let Some(drag) = DragAndDrop::payload::<TabDrag>(ui.ctx()) {
            if let Some(p) = ui.input(|i| i.pointer.latest_pos()).filter(|p| bar.contains(*p)) {
                let index = rects.iter().position(|r| p.x < r.center().x).unwrap_or(rects.len());
                let x = rects.get(index).map(|r| r.left()).or_else(|| rects.last().map(|r| r.right())).unwrap_or(strip.left());
                ui.painter().vline(x, bar.y_range(), Stroke::new(2.0, ACCENT));
                if ui.input(|i| i.pointer.any_released()) {
                    DragAndDrop::clear_payload(ui.ctx());
                    self.actions.push(Action::MoveTab { tab: drag.tab, from: drag.from, to: leaf.id, index: Some(index) });
                }
            }
        }

        if let Some(c) = chrome {
            // What is left of the strip after the tabs
            let tabs_end = rects.last().map(|r| r.right()).unwrap_or(strip.left());
            let free = Rect::from_min_max(Pos2::new(tabs_end, bar.top()), Pos2::new(bar.right() - buttons_w, bar.bottom()));
            if free.width() > 0.0 {
                let resp = ui.interact(free, egui::Id::new(("window-drag", c.window, leaf.id)), Sense::click_and_drag());
                if resp.double_clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!c.maximized));
                } else if resp.drag_started_by(PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
            if controls_w > 0.0 {
                self.window_buttons(ui, c, Rect::from_min_max(Pos2::new(bar.right() - controls_w, bar.top()), bar.max));
            }
        }

        // Pane buttons
        let mut x = bar.right() - 4.0 - controls_w;
        for (glyph, tip, act) in [(Icon::Close, "Close pane", 2), (Icon::SplitV, "Split down", 1), (Icon::SplitH, "Split right", 0)] {
            let r = Rect::from_center_size(Pos2::new(x - 14.0, bar.center().y), Vec2::splat(28.0));
            x -= 28.0;
            let resp = ui.interact(r, egui::Id::new(("pane-btn", leaf.id, act)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, R_CONTROL, SURFACE);
            }
            paint_icon(ui.painter(), r.shrink(6.0), glyph, if resp.hovered() { TEXT } else { TEXT_DIM });
            if resp.on_hover_text(tip).clicked() {
                self.actions.push(match act {
                    0 => Action::SplitPane(leaf.id, Dir::H),
                    1 => Action::SplitPane(leaf.id, Dir::V),
                    _ => Action::ClosePane(leaf.id),
                });
            }
        }
    }

    /// Minimize, maximize (or restore) and close, for a window without a title bar.
    fn window_buttons(&mut self, ui: &mut egui::Ui, c: Chrome, area: Rect) {
        for (i, what) in ["min", "max", "close"].into_iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(area.left() + i as f32 * WINDOW_BUTTON_W, area.top()), Vec2::new(WINDOW_BUTTON_W, area.height()));
            let resp = ui.interact(r, egui::Id::new(("window-btn", c.window, i)), Sense::click());
            let close = what == "close";
            if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::ZERO, if close { egui::Color32::from_rgb(196, 43, 28) } else { SURFACE2 });
            }
            let color = if resp.hovered() && close { egui::Color32::WHITE } else { TEXT_MID };
            let stroke = Stroke::new(1.0, color);
            let ctr = r.center();
            let p = ui.painter();
            match what {
                "min" => {
                    p.hline((ctr.x - 5.0)..=(ctr.x + 5.0), ctr.y, stroke);
                }
                "max" if c.maximized => {
                    p.rect_stroke(Rect::from_center_size(ctr + Vec2::new(-1.5, 1.5), Vec2::splat(8.0)), CornerRadius::ZERO, stroke, StrokeKind::Middle);
                    p.line_segment([ctr + Vec2::new(0.5, -4.5), ctr + Vec2::new(5.5, -4.5)], stroke);
                    p.line_segment([ctr + Vec2::new(5.5, -4.5), ctr + Vec2::new(5.5, 0.5)], stroke);
                }
                "max" => {
                    p.rect_stroke(Rect::from_center_size(ctr, Vec2::splat(10.0)), CornerRadius::ZERO, stroke, StrokeKind::Middle);
                }
                _ => {
                    p.line_segment([ctr + Vec2::new(-5.0, -5.0), ctr + Vec2::new(5.0, 5.0)], stroke);
                    p.line_segment([ctr + Vec2::new(5.0, -5.0), ctr + Vec2::new(-5.0, 5.0)], stroke);
                }
            }
            if resp.clicked() {
                match what {
                    "min" => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    "max" => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!c.maximized)),
                    _ => self.actions.push(Action::CloseWindow(c.window)),
                }
            }
        }
    }

    fn tab_menu(&mut self, ui: &mut egui::Ui, leaf: &Leaf, tab: &Tab) {
        let shortcut = if cfg!(target_os = "macos") { "⌘⇧E" } else { "Ctrl+Shift+E" };
        if tab.kind != TabKind::Local {
            let (companion, label) = if tab.kind == TabKind::Terminal { (TabKind::Sftp, "SFTP") } else { (TabKind::Terminal, "Terminal") };
            let go = |ui: &mut egui::Ui, text: String, split: Option<Dir>, actions: &mut Vec<Action>| {
                if ui.button(text).clicked() {
                    actions.push(Action::Companion { pane: leaf.id, server_id: tab.server_id.clone(), kind: companion, split });
                    ui.close();
                }
            };
            go(ui, format!("Open {label} (this pane)"), None, &mut self.actions);
            go(ui, format!("Open {label} → split right    {shortcut}"), Some(Dir::H), &mut self.actions);
            go(ui, format!("Open {label} ↓ split down"), Some(Dir::V), &mut self.actions);
            ui.separator();
        }
        // A folder tab: the folder it shows, once more beside it
        if tab.kind == TabKind::Local {
            let here = match self.contents.get(&tab.id) {
                Some(Content::Files(f)) => f.current_dir().map(str::to_string),
                _ => None,
            }
            .or_else(|| tab.local_path.clone());
            for (text, dir) in [("Open this folder → split right", Dir::H), ("Open this folder ↓ split down", Dir::V)] {
                if ui.button(text).clicked() {
                    self.actions.push(Action::SplitOpen { pane: leaf.id, dir, spec: TabSpec::Local(here.clone()) });
                    ui.close();
                }
            }
            ui.separator();
        }
        if ui.button("Open a local folder (this pane)").clicked() {
            self.actions.push(Action::OpenLocal { pane: leaf.id, split: None });
            ui.close();
        }
        if ui.button("Open a local folder → split right").clicked() {
            self.actions.push(Action::OpenLocal { pane: leaf.id, split: Some(Dir::H) });
            ui.close();
        }
        // Not for the only tab of a window of its own: it already is one
        let alone = self.windows.iter().any(|w| w.layout.pane_of(tab.id).is_some() && w.layout.root.tabs().len() == 1);
        if !alone && ui.button("Open in a new window").clicked() {
            self.actions.push(Action::PopOut(tab.id));
            ui.close();
        }
        if leaf.tabs.len() > 1 && ui.button("Close other tabs").clicked() {
            self.actions.push(Action::CloseOtherTabs(leaf.id, tab.id));
            ui.close();
        }
        ui.separator();
        if ui.add(egui::Button::new(RichText::new("Close tab"))).clicked() {
            self.actions.push(Action::CloseTab(leaf.id, tab.id));
            ui.close();
        }
    }

    // ---- Per-frame handling ----

    /// Something is asked or edited on top of the panes, and typing belongs to it.
    fn dialog_open(&self) -> bool {
        self.form.is_some()
            || self.sync.is_some()
            || self.settings.is_some()
            || !self.host_keys.is_empty()
            || self.confirm_delete.is_some()
            || self.startup_error.is_some()
            || self.quitting == Some(false)
            || self.visible_files().any(FilePane::is_asking)
    }

    /// The file panes on screen, in any window.
    fn visible_files(&self) -> impl Iterator<Item = &FilePane> {
        self.layouts().flat_map(|l| l.root.leaves()).filter_map(|leaf| match self.contents.get(&leaf.active?) {
            Some(Content::Files(f)) => Some(f),
            _ => None,
        })
    }

    /// Edited files of servers no file pane on screen belongs to: the offer to send
    /// them back has to be somewhere.
    fn stray_edits(&mut self, ui: &mut egui::Ui) {
        let edits = Edits::of(ui.ctx());
        let shown: Vec<String> = self.visible_files().filter_map(|f| f.server()).map(|s| s.id.clone()).collect();
        let stray = |e: &super::edits::Edit| !shown.contains(&e.server.id);
        if edits.list().iter().any(stray) {
            egui::Panel::top("stray-edits").frame(egui::Frame::new().fill(BG3)).show(ui, |ui| edits.show(ui, &self.core, stray));
        }
    }

    /// Closing the window with edits that never reached their server asks first.
    fn hold_quit(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.quitting != Some(true) && !Edits::of(ctx).list().is_empty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.quitting = Some(false);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Ctrl/Cmd+Shift+E — open the companion view of the active tab to the right
        let pressed = ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::E));
        if !pressed || self.dialog_open() {
            return;
        }
        let Some(tab) = self.layout.active_tab().cloned() else { return };
        if tab.kind == TabKind::Local || self.server(&tab.server_id).is_none() {
            return;
        }
        let kind = if tab.kind == TabKind::Terminal { TabKind::Sftp } else { TabKind::Terminal };
        self.actions.push(Action::Companion { pane: self.layout.active_pane, server_id: tab.server_id, kind, split: Some(Dir::H) });
    }

    /// OS files dropped on a window (`None`: the main one) go to the pane under the
    /// pointer. `ctx` input is that window's.
    fn handle_os_drops(&mut self, ctx: &egui::Context, window: Option<u64>) {
        let (dropped, pos) = ctx.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        if dropped.is_empty() {
            return;
        }
        let paths = file_pane::os_paths(&dropped);
        let pos = super::pointer_pos(ctx).or(pos).unwrap_or(Pos2::ZERO);
        // Let go on a file tab's header: that tab opens and takes them
        if let Some(&(_, pane, tab)) = self.tab_hits.iter().find(|(r, ..)| r.contains(pos)) {
            if let Some(Content::Files(f)) = self.contents.get_mut(&tab) {
                f.os_drop(paths);
                self.with_pane(pane, |l| l.set_active_tab(pane, tab));
                return;
            }
        }
        let layout = match window {
            None => &self.layout,
            Some(id) => match self.windows.iter().find(|w| w.id == id) {
                Some(w) => &w.layout,
                None => return,
            },
        };
        let active = layout.active_tab().map(|t| t.id);
        let target = layout
            .root
            .leaves()
            .into_iter()
            .filter_map(|l| l.active)
            .find(|id| matches!(self.contents.get(id), Some(Content::Files(f)) if f.last_rect.contains(pos)))
            .or(active);
        if let Some(Content::Files(f)) = target.and_then(|id| self.contents.get_mut(&id)) {
            f.os_drop(paths);
        }
    }

    fn handle_sidebar(&mut self, ctx: &egui::Context, actions: Vec<SidebarAction>) {
        let pane = self.layout.active_pane;
        for a in actions {
            match a {
                SidebarAction::OpenTerminal(id) => self.actions.push(Action::OpenServerTab { pane, server_id: id, kind: TabKind::Terminal }),
                SidebarAction::OpenSftp(id) => self.actions.push(Action::OpenServerTab { pane, server_id: id, kind: TabKind::Sftp }),
                SidebarAction::Edit(id) => self.form = Some(ServerForm::new(self.server(&id))),
                SidebarAction::Delete(id) => self.confirm_delete = self.server(&id),
                SidebarAction::NewServer => self.new_server(),
                SidebarAction::OpenLocal => self.actions.push(Action::OpenLocal { pane, split: None }),
                SidebarAction::OpenSync => self.sync = Some(SyncSettings::new(&self.core)),
                SidebarAction::OpenSettings => self.settings = Some(SettingsDialog::new()),
                SidebarAction::TogglePin(id) => self.order.toggle_pin(&id),
            }
        }
        let _ = ctx;
    }

    fn modals(&mut self, ctx: &egui::Context) {
        if let Some(form) = &mut self.form {
            let result = form.show(ctx, &self.servers);
            let connect = matches!(result, FormResult::SaveAndConnect(_));
            match result {
                FormResult::Open => {}
                FormResult::Cancel => self.form = None,
                FormResult::Save(server) | FormResult::SaveAndConnect(server) => {
                    match self.core.vault.save_server(&server) {
                        Ok(_) => {
                            self.form = None;
                            if connect {
                                let pane = self.layout.active_pane;
                                self.actions.push(Action::OpenServerTab { pane, server_id: server.id.clone(), kind: TabKind::Terminal });
                            }
                        }
                        // The form stays, with everything that was typed into it
                        Err(e) => self.startup_error = Some(format!("Could not save the server: {e:#}")),
                    }
                    self.reload_servers();
                    self.core.schedule_sync(2000);
                }
            }
        }

        // Settings stay open, hidden, while sync opened from them is on screen, so
        // Back returns to them as they were left
        if let (Some(settings), None) = (&mut self.settings, &self.sync) {
            match settings.show(ctx, &self.core) {
                SettingsOutcome::Open => {}
                SettingsOutcome::Close => self.settings = None,
                SettingsOutcome::OpenSync => {
                    let mut sync = SyncSettings::new(&self.core);
                    sync.from_settings = true;
                    self.sync = Some(sync);
                }
                SettingsOutcome::ConnectDevice => self.sync = Some(SyncSettings::connect_device(&self.core, true)),
            }
        }

        if let Some(sync) = &mut self.sync {
            match sync.show(ctx, &self.core, &self.servers) {
                SyncOutcome::Open => {}
                SyncOutcome::Close => {
                    self.sync = None;
                    self.settings = None;
                }
                SyncOutcome::Back => self.sync = None,
                SyncOutcome::ServersChanged => self.reload_servers(),
            }
        }

        if let Some(server) = self.confirm_delete.clone() {
            let mut answer = None;
            Dialog::new("Delete server", 340.0).show(ctx, |ui| {
                    ui.label(format!("Delete “{}”?", server.name));
                    ui.label(RichText::new("It will disappear from your other devices at the next sync").color(TEXT_DIM).size(FONT_META));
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
                    self.confirm_delete = None;
                    if let Err(e) = self.core.vault.delete_server(&server.id) {
                        self.startup_error = Some(format!("Could not delete the server: {e:#}"));
                    }
                    self.reload_servers();
                    self.core.schedule_sync(2000);
                }
                Some(false) => self.confirm_delete = None,
                None => {}
            }
        }

        if self.quitting == Some(false) {
            let left = Edits::of(ctx).list();
            // The last of them went out while the question was on screen
            let mut answer = left.is_empty().then_some(false);
            Dialog::new("Changes not uploaded", 420.0).show(ctx, |ui| {
                ui.label(if left.len() == 1 { "This file was changed here and not sent back:" } else { "These files were changed here and not sent back:" });
                for e in left.iter().take(6) {
                    ui.add(egui::Label::new(RichText::new(format!("{} on {}", e.remote, e.server.name)).monospace().color(TEXT_MID)).truncate());
                }
                if left.len() > 6 {
                    ui.label(RichText::new(format!("…and {} more", left.len() - 6)).color(TEXT_DIM));
                }
                ui.label(
                    RichText::new(format!("If you quit now, the changed copies stay in {}", crate::file_watcher::temp_dir().display())).color(TEXT_DIM).size(FONT_META),
                );
                ui.add_space(16.0);
                footer(ui, |ui| {
                    if ui.add(primary("Go back")).clicked() {
                        answer = Some(false);
                    }
                    if ui.button("Quit anyway").clicked() {
                        answer = Some(true);
                    }
                });
            });
            match answer {
                Some(true) => {
                    self.quitting = Some(true);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(false) => self.quitting = None,
                None => {}
            }
        }

        // Host key decisions block their connection until answered. One nobody waits for
        // any more — the connection gave up — has nothing left to decide.
        self.host_keys.retain(|p| p.is_awaited());
        if let Some(prompt) = self.host_keys.front_mut() {
            if prompt.show(ctx) {
                self.host_keys.pop_front();
            }
        }

        if let Some(msg) = self.startup_error.clone() {
            let mut close = false;
            Dialog::new("OwnSSH", 460.0).title_color(RED).show(ctx, |ui| {
                    ui.label(msg);
                    ui.label(
                        RichText::new(format!("The encrypted vault lives in:\n{}", self.core.vault.dir().display())).color(TEXT_DIM).size(FONT_META),
                    );
                    ui.add_space(16.0);
                    footer(ui, |ui| close = ui.add(primary("OK")).clicked());
                });
            if close {
                self.startup_error = None;
            }
        }
    }
}

mod theme {
    pub fn apply_theme(ctx: &eframe::egui::Context) {
        super::super::theme::apply(ctx);
    }
}

impl eframe::App for OwnSshApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Terminals first, so their sessions say goodbye before the runtime goes
        self.contents.clear();
        self.sizes.save_if_settled(true);
        self.core.shutdown();
    }
}

impl OwnSshApp {
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn layout_mut(&mut self) -> &mut Layout {
        &mut self.layout
    }

    /// The text selected in the terminal of `tab`, if it is one.
    pub fn terminal_selection(&self, tab: Id) -> Option<String> {
        match self.contents.get(&tab)? {
            Content::Term(t) => t.selected_text(),
            Content::Files(_) => None,
        }
    }

    /// Shows `session` in a terminal tab instead of connecting to its server (tests).
    pub fn attach_session(&mut self, tab: Id, session: crate::terminal::TerminalSession, ctx: &egui::Context) {
        let server = self.layout.root.tabs().iter().find(|t| t.id == tab).and_then(|t| self.server(&t.server_id)).unwrap_or_default();
        self.contents.insert(tab, Content::Term(TerminalView::with_session(self.core.clone(), server, ctx, session)));
    }

    /// The file pane shown by a tab, if it is one.
    pub fn file_pane(&self, tab: Id) -> Option<&FilePane> {
        match self.contents.get(&tab)? {
            Content::Files(p) => Some(p),
            Content::Term(_) => None,
        }
    }

    pub fn servers(&self) -> &[ServerConfig] {
        &self.servers
    }

    /// Opens the form for a new server, as "+" does.
    pub fn new_server(&mut self) {
        self.form = Some(ServerForm::new(None));
    }

    pub fn server_form_open(&self) -> bool {
        self.form.is_some()
    }

    /// Saves a server, as the form would.
    pub fn add_server(&mut self, server: &ServerConfig) {
        let _ = self.core.vault.save_server(server);
        self.reload_servers();
    }

    /// One frame of the whole window.
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.pump_events(&ctx);
        self.sync_contents(&ctx);
        // Those not on screen too: what they started waits for answers as well
        for c in self.contents.values_mut() {
            if let Content::Files(f) = c {
                f.tick();
            }
        }
        self.hold_quit(&ctx);
        self.handle_shortcuts(&ctx);
        self.tab_hits.clear();
        self.drag_hover_seen = None;
        if super::os_files_hovering(&ctx) {
            // No input arrives while the OS drags files over the window; keep looking
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }

        let mut side_actions = vec![];
        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(std::env::var("OWNSSH_SIDEBAR").ok().and_then(|v| v.parse().ok()).unwrap_or(236.0))
            .size_range(190.0..=720.0)
            .frame(egui::Frame::new().fill(BG2).stroke(Stroke::new(1.0, BORDER)))
            .show(ui, |ui| {
                self.sidebar.current = self.layout.active_server();
                sidebar::show(ui, &mut self.sidebar, &self.servers, &self.order, &mut side_actions);
            });
        self.handle_sidebar(&ctx, side_actions);
        self.stray_edits(ui);

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let root = self.layout.root.clone();
            self.draw_node(ui, &root, rect);
        });

        self.handle_os_drops(&ctx, None);
        self.drag_out(&ctx, None);
        self.note_window(&ctx, None);
        self.join_hint(&ctx, None);
        self.draw_windows(&ctx);
        self.drag_hover = self.drag_hover_seen.take();
        self.transfer_toasts(&ctx);
        self.modals(&ctx);
        self.apply_actions(&ctx);
        self.sizes.save_if_settled(false);
        if self.sizes.pending() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        self.take_screenshot(&ctx);
    }

    /// The window icon, for windows tabs are dragged out into.
    pub fn set_icon(&mut self, icon: egui::IconData) {
        self.icon = Some(Arc::new(icon));
    }

    /// What "Open in a new window" in the tab menu does, for tests.
    pub fn open_in_window(&mut self, tab: u64) {
        self.actions.push(Action::PopOut(tab));
    }

    /// The layouts of the windows tabs were dragged out into.
    pub fn window_layouts(&self) -> Vec<&Layout> {
        self.windows.iter().map(|w| &w.layout).collect()
    }

    /// Each torn-off window: a native window of its own, drawn in the same frame as
    /// the main one, showing its split tree of tabs. It has no title bar: the tab bar
    /// along its top moves it and holds its minimize, maximize and close buttons.
    fn draw_windows(&mut self, ctx: &egui::Context) {
        let ids: Vec<u64> = self.windows.iter().map(|w| w.id).collect();
        for id in ids {
            let Some(w) = self.windows.iter().find(|w| w.id == id) else { continue };
            let title = match w.layout.active_tab() {
                Some(t) => format!("{} — OwnSSH", self.tab_label(t)),
                None => "OwnSSH".into(),
            };
            let size = w.size;
            let mut builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size(size)
                .with_min_inner_size(window_sizes::TAB_MIN)
                .with_decorations(false)
                .with_resizable(true)
                // Not activated while it is being pulled out: the window the drag
                // started in keeps the mouse until the button is let go
                .with_active(false)
                .with_drag_and_drop(true);
            if let Some(p) = w.pos {
                builder = builder.with_position(p);
            }
            if let Some(icon) = &self.icon {
                builder = builder.with_icon(icon.clone());
            }
            ctx.show_viewport_immediate(window_viewport(id), builder, |ui, class| {
                let vctx = ui.ctx().clone();
                if vctx.input(|i| i.viewport().close_requested()) {
                    self.actions.push(Action::CloseWindow(id));
                }
                self.tab_hits.clear();
                let native = class != egui::ViewportClass::EmbeddedWindow;
                let rect = if native {
                    ui.available_rect_before_wrap()
                } else {
                    // No native windows (tests): an egui window inside the main one
                    ui.allocate_exact_size(size * 0.5, Sense::hover()).0
                };
                let maximized = vctx.input(|i| i.viewport().maximized == Some(true));
                self.chrome = native.then_some(Chrome { window: id, rect, maximized });
                ui.painter().rect_filled(rect, CornerRadius::ZERO, BG);
                if let Some(root) = self.windows.iter().find(|w| w.id == id).map(|w| w.layout.root.clone()) {
                    self.draw_node(ui, &root, rect);
                }
                self.chrome = None;
                if native && !maximized {
                    ui.painter().rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, BORDER), StrokeKind::Inside);
                    resize_edges(ui, rect);
                }
                self.handle_os_drops(&vctx, Some(id));
                self.drag_out(&vctx, Some(id));
                self.note_window(&vctx, Some(id));
                self.join_hint(&vctx, Some(id));
            });
        }
    }

    /// What is dragged past the edge of this window (`None`: the main one), which
    /// alone gets the pointer while the button is held:
    /// - a tab gets a window of its own as soon as it leaves, which then follows the
    ///   pointer until the button is let go;
    /// - files let go there go to the app window under that point, if any.
    fn drag_out(&mut self, ctx: &egui::Context, window: Option<u64>) {
        let (down, released, pos, inner) =
            ctx.input(|i| (i.pointer.primary_down(), i.pointer.any_released(), i.pointer.latest_pos(), i.viewport().inner_rect));
        let global = |p: Pos2| inner.map(|r| r.min + p.to_vec2());

        if let Some(t) = self.tearing.filter(|t| t.source == window) {
            // A window carried by its own tab moves under the pointer: ask the screen
            let at = if t.source == Some(t.window) { super::screen_pointer(ctx) } else { pos.and_then(global) };
            if down {
                if let Some(at) = at {
                    ctx.send_viewport_cmd_to(window_viewport(t.window), egui::ViewportCommand::OuterPosition(at - t.grab));
                    self.joining = self.join_target(at, t.window).map(|target| (t.window, target));
                }
                ctx.request_repaint();
            } else {
                self.tearing = None;
                self.joining = None;
                self.actions.push(Action::EndTear { tab: t.tab, window: t.window, at });
            }
            return;
        }

        let Some(pos) = pos else { return };
        if ctx.content_rect().contains(pos) {
            return;
        }
        if released {
            if let Some(drag) = DragAndDrop::payload::<PaneDrag>(ctx) {
                DragAndDrop::clear_payload(ctx);
                self.actions.push(Action::DropFilesAt { drag, at: global(pos), from: window });
                return;
            }
        }
        let Some(drag) = DragAndDrop::payload::<TabDrag>(ctx) else { return };
        if !down && !released {
            return;
        }
        // Only the window the drag started in has the pointer
        let mine = match window {
            None => self.layout.pane_of(drag.tab).is_some(),
            Some(id) => self.windows.iter().any(|w| w.id == id && w.layout.pane_of(drag.tab).is_some()),
        };
        if !mine {
            return;
        }
        DragAndDrop::clear_payload(ctx);
        self.actions.push(Action::Tear { tab: drag.tab, at: global(pos), from: window });
    }

    /// Where the window is on the screen, and its size to remember — unless it is
    /// maximized, minimized or fullscreen, which say nothing about the size wanted.
    fn note_window(&mut self, ctx: &egui::Context, window: Option<u64>) {
        let (inner, odd) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.maximized == Some(true) || v.minimized == Some(true) || v.fullscreen == Some(true))
        });
        let Some(inner) = inner else { return };
        self.window_rects.retain(|(w, _)| *w != window);
        self.window_rects.push((window, inner));
        if odd {
            return;
        }
        let key = match window {
            None => window_sizes::MAIN.to_string(),
            Some(id) => match self.windows.iter().find(|w| w.id == id) {
                Some(w) => w.key.clone(),
                None => return,
            },
        };
        self.sizes.set(&key, [inner.width(), inner.height()]);
    }

    /// What a tab is called in its header and in its window's title.
    fn tab_label(&self, tab: &Tab) -> String {
        match tab.kind {
            TabKind::Local => tab
                .local_path
                .as_deref()
                .and_then(|p| p.trim_end_matches('/').rsplit('/').next())
                .filter(|s| !s.is_empty())
                .unwrap_or("This PC")
                .to_string(),
            _ => self.server(&tab.server_id).map(|s| s.name).unwrap_or_else(|| "?".into()),
        }
    }
}

impl OwnSshApp {
    /// Transfers of file panes that are not on screen — a tab in the background, or
    /// one already closed — as cards in the bottom-right corner, one per server.
    fn transfer_toasts(&mut self, ctx: &egui::Context) {
        let hub = Hub::of(ctx);
        if hub.prune() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let on_screen: HashSet<u64> = self
            .layout
            .root
            .leaves()
            .into_iter()
            .filter_map(|l| l.active)
            .filter_map(|id| match self.contents.get(&id) {
                Some(Content::Files(f)) => Some(f.uid),
                _ => None,
            })
            .collect();
        let mut groups: Vec<(Option<ServerConfig>, Vec<Transfer>)> = vec![];
        for t in hub.rows(None).into_iter().filter(|t| !on_screen.contains(&t.owner)) {
            let key = t.server.as_ref().map(|s| s.id.clone());
            match groups.iter_mut().find(|(s, _)| s.as_ref().map(|s| s.id.clone()) == key) {
                Some((_, rows)) => rows.push(t),
                None => groups.push((t.server.clone(), vec![t])),
            }
        }
        if groups.is_empty() {
            return;
        }
        // Starts in the bottom-right corner; dragged anywhere on the window from there.
        // Pinned by that corner, so the grip that resizes it sits top-left.
        let corner = ctx.content_rect().right_bottom() - Vec2::splat(14.0);
        egui::Area::new(egui::Id::new("transfer-toasts"))
            .pivot(Align2::RIGHT_BOTTOM)
            .default_pos(corner)
            .movable(true)
            .constrain(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (server, rows) in groups {
                    self.toast_card(ui, &hub, server, rows);
                }
                self.toast_grip(ui);
            });
    }

    /// The grip in the cards' top-left corner: dragging it makes them wider and
    /// their lists taller, or narrower and shorter.
    fn toast_grip(&mut self, ui: &mut egui::Ui) {
        let top_left = ui.min_rect().left_top();
        let grip = Rect::from_min_size(top_left, Vec2::splat(16.0));
        let resp = ui
            .interact(grip, ui.id().with("toast-grip"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeNwSe)
            .on_hover_text("Drag to resize");
        if resp.dragged() {
            // The cards are pinned by their bottom-right corner: pulling this one up
            // and left grows them
            let d = resp.drag_delta();
            self.toast_size = (self.toast_size - d).clamp(TOAST_MIN_SIZE, TOAST_MAX_SIZE);
        }
        let color = if resp.hovered() || resp.dragged() { TEXT_MID } else { TEXT_DIM };
        let p = ui.painter();
        for i in 1..=3 {
            let o = 3.0 + i as f32 * 3.0;
            p.line_segment([top_left + Vec2::new(o, 3.0), top_left + Vec2::new(3.0, o)], Stroke::new(1.0, color));
        }
    }

    fn toast_card(&mut self, ui: &mut egui::Ui, hub: &Hub, server: Option<ServerConfig>, rows: Vec<Transfer>) {
        let running: Vec<&Transfer> = rows.iter().filter(|t| t.status == Status::Running).collect();
        let failed = rows.iter().filter(|t| t.status == Status::Error).count();
        let all_done = running.is_empty() && failed == 0;
        // The card fades away at the end of the finished rows' stay
        let fade = if all_done {
            let left = rows.iter().filter_map(|t| t.finished).map(|f| transfers::LINGER.saturating_sub(f.elapsed())).max().unwrap_or_default();
            (left.as_secs_f32() / 0.6).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let place = rows[0].place().to_string();
        let color = server.as_ref().map(|s| server_color(s.color.as_deref())).unwrap_or(TEXT_DIM);
        // Where these came from, if that tab is still open — clicking the card goes there
        let home = self.layouts().flat_map(|l| l.root.leaves()).find_map(|l| {
            l.tabs
                .iter()
                .find(|t| matches!(self.contents.get(&t.id), Some(Content::Files(f)) if f.uid == rows[0].owner))
                .map(|t| (l.id, t.id))
        });

        let card = ui.scope_builder(UiBuilder::new().id_salt(("toast", place.as_str())).sense(Sense::click()), |ui| {
            ui.multiply_opacity(fade);
            egui::Frame::new()
                .fill(BG3)
                .stroke(Stroke::new(1.0, SURFACE2))
                .corner_radius(R_CARD)
                .inner_margin(egui::Margin::same(16))
                .shadow(egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: egui::Color32::from_black_alpha(130) })
                .show(ui, |ui| {
                    ui.set_width(self.toast_size.x);
                    let mut dismiss_all = false;
                    ui.horizontal(|ui| {
                        let (tag, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
                        paint_tag(ui.painter(), tag.center(), color);
                        ui.with_layout(EguiLayout::right_to_left(Align::Center), |ui| {
                            if running.is_empty() && icon_button(ui, Icon::Close, "Dismiss").clicked() {
                                dismiss_all = true;
                            }
                            if !running.is_empty() {
                                let (done, total) =
                                    running.iter().fold((0u64, 0u64), |(d, t), r| (d + r.progress.transferred, t + r.progress.total));
                                let verb = if running.iter().all(|r| r.direction == Direction::Up) {
                                    "Uploading"
                                } else if running.iter().all(|r| r.direction == Direction::Down) {
                                    "Downloading"
                                } else {
                                    "Copying"
                                };
                                let pct = if total > 0 { format!(" {}%", (done as f64 * 100.0 / total as f64).round() as u64) } else { String::new() };
                                ui.label(RichText::new(format!("{verb}{pct}")).color(TEXT_MID).size(FONT_META));
                                if total == 0 {
                                    ui.spinner();
                                }
                            } else if failed > 0 {
                                ui.label(RichText::new("Failed").color(RED).size(FONT_META));
                            } else {
                                ui.label(RichText::new("Done").color(TEXT_MID).size(FONT_META));
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                paint_icon(ui.painter(), r, Icon::Check, GREEN);
                            }
                            ui.with_layout(EguiLayout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(RichText::new(&place).color(TEXT)).truncate());
                            });
                        });
                    });
                    ui.add_space(4.0);

                    // Every row, scrolling once the list is taller than the card allows
                    egui::ScrollArea::vertical()
                        .id_salt(("toast-rows", place.as_str()))
                        .max_height(self.toast_size.y)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                    for t in &rows {
                        ui.horizontal(|ui| {
                            let (icon, c) = match (t.status, t.direction) {
                                (Status::Error, _) => (Icon::Warn, RED),
                                (Status::Done, _) => (Icon::Check, GREEN),
                                (Status::Skipped, _) => (Icon::Check, TEXT_DIM),
                                (_, Direction::Up) => (Icon::Upload, TEXT_MID),
                                (_, Direction::Down) => (Icon::Download, TEXT_MID),
                                (_, Direction::Across) => (Icon::Swap, TEXT_MID),
                            };
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_icon(ui.painter(), ir, icon, c);
                            ui.with_layout(EguiLayout::right_to_left(Align::Center), |ui| {
                                match t.status {
                                    Status::Running if t.is_stopping() => {
                                        ui.label(RichText::new("cancelling…").color(TEXT_DIM).size(FONT_META));
                                    }
                                    Status::Running => {
                                        if icon_button(ui, Icon::Close, "Cancel").clicked() {
                                            hub.cancel(t.id);
                                        }
                                        if t.progress.total > 0 {
                                            ui.label(RichText::new(format!("{}%", t.progress.percent())).color(TEXT_MID).size(FONT_META));
                                        }
                                    }
                                    Status::Done => {
                                        let word = match t.direction {
                                            Direction::Up => "uploaded",
                                            Direction::Down => "downloaded",
                                            Direction::Across => "copied",
                                        };
                                        ui.label(RichText::new(word).color(TEXT_DIM).size(FONT_META));
                                    }
                                    Status::Skipped => {
                                        ui.label(RichText::new("skipped").color(TEXT_DIM).size(FONT_META));
                                    }
                                    Status::Error => {
                                        if icon_button(ui, Icon::Close, "Hide").clicked() {
                                            hub.dismiss(t.id);
                                        }
                                    }
                                }
                                ui.with_layout(EguiLayout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(&t.label).color(TEXT)).truncate());
                                });
                            });
                        });
                        match t.status {
                            Status::Running => {
                                let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
                                paint_bar(ui.painter(), bar, t.progress.percent() as f32 / 100.0, ACCENT);
                            }
                            Status::Error => {
                                ui.add(egui::Label::new(RichText::new(t.error.clone().unwrap_or_default()).color(RED).size(FONT_META)).truncate());
                            }
                            _ => {}
                        }
                    }
                        });
                    if dismiss_all {
                        for t in &rows {
                            hub.dismiss(t.id);
                        }
                    }
                });
        });
        if let Some((pane, tab)) = home {
            let resp = card.response.on_hover_cursor(CursorIcon::PointingHand);
            if resp.clicked() {
                self.actions.push(Action::SetActiveTab(pane, tab));
            }
        }
        if fade < 1.0 {
            ui.ctx().request_repaint();
        }
    }

    fn take_screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = &mut self.screenshot else { return };
        *frames += 1;
        ctx.request_repaint();
        if *frames == 45 {
            let path = path.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
                let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                let saved = image::save_buffer(&path, &bytes, image.size[0] as u32, image.size[1] as u32, image::ColorType::Rgba8);
                eprintln!("screenshot: {} ({})", path.display(), if saved.is_ok() { "saved" } else { "failed" });
                std::process::exit(if saved.is_ok() { 0 } else { 1 });
            })));
        }
    }
}

/// Edges and corners of a window without a frame: dragging them resizes it.
fn resize_edges(ui: &egui::Ui, rect: Rect) {
    use egui::{ResizeDirection as D, ViewportCommand};
    let e = RESIZE_EDGE;
    let (l, r, t, b) = (rect.left(), rect.right(), rect.top(), rect.bottom());
    let zones = [
        (Rect::from_min_max(Pos2::new(l, t), Pos2::new(l + e * 2.0, t + e * 2.0)), D::NorthWest, CursorIcon::ResizeNwSe),
        (Rect::from_min_max(Pos2::new(r - e * 2.0, b - e * 2.0), Pos2::new(r, b)), D::SouthEast, CursorIcon::ResizeNwSe),
        (Rect::from_min_max(Pos2::new(r - e * 2.0, t), Pos2::new(r, t + e * 2.0)), D::NorthEast, CursorIcon::ResizeNeSw),
        (Rect::from_min_max(Pos2::new(l, b - e * 2.0), Pos2::new(l + e * 2.0, b)), D::SouthWest, CursorIcon::ResizeNeSw),
        (Rect::from_min_max(Pos2::new(l, t), Pos2::new(r, t + e)), D::North, CursorIcon::ResizeVertical),
        (Rect::from_min_max(Pos2::new(l, b - e), Pos2::new(r, b)), D::South, CursorIcon::ResizeVertical),
        (Rect::from_min_max(Pos2::new(l, t), Pos2::new(l + e, b)), D::West, CursorIcon::ResizeHorizontal),
        (Rect::from_min_max(Pos2::new(r - e, t), Pos2::new(r, b)), D::East, CursorIcon::ResizeHorizontal),
    ];
    for (i, (zone, dir, cursor)) in zones.into_iter().enumerate() {
        let resp = ui.interact(zone, ui.id().with(("resize-edge", i)), Sense::drag()).on_hover_cursor(cursor);
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }
}
