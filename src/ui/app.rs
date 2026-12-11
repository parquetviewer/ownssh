//! The application window: sidebar on the left, the split tree of panes on the
//! right, and whatever modal is open on top.

use super::dialogs::{FormResult, HostKeyPrompt, ServerForm, SettingsDialog, SettingsOutcome, SyncOutcome, SyncSettings};
use super::file_pane::{self, Backend, FilePane, PaneDrag};
use super::layout::{Dir, Id, Layout, Leaf, Node, Tab, TabKind, TabSpec};
use super::sidebar::{self, ServerDrag, SidebarAction, SidebarState};
use super::term_view::TerminalView;
use super::theme::*;
use super::transfers::{self, Direction, Hub, Status, Transfer};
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

const TAB_BAR_H: f32 = 32.0;
/// Corner transfer cards: default size and limits (width, height of the list).
const TOAST_DEFAULT_SIZE: Vec2 = Vec2::new(300.0, 150.0);
const TOAST_MIN_SIZE: Vec2 = Vec2::new(220.0, 40.0);
const TOAST_MAX_SIZE: Vec2 = Vec2::new(640.0, 600.0);
const GUTTER: f32 = 5.0;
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
    sidebar: SidebarState,
    form: Option<ServerForm>,
    sync: Option<SyncSettings>,
    settings: Option<SettingsDialog>,
    host_keys: VecDeque<HostKeyPrompt>,
    confirm_delete: Option<ServerConfig>,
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
        OwnSshApp {
            core,
            events,
            servers,
            layout: Layout::new(),
            contents: HashMap::new(),
            sidebar: SidebarState::default(),
            form: None,
            sync: None,
            settings: None,
            host_keys: VecDeque::new(),
            confirm_delete: None,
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
        for tab in self.layout.root.tabs() {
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
                    for c in self.contents.values_mut() {
                        if let Content::Files(f) = c {
                            f.push_notice(local_path.clone(), remote_path.clone(), server.clone());
                        }
                    }
                }
            }
        }
        while let Ok(Picked::Local { pane, split, path }) = self.picked_rx.try_recv() {
            let pane = if self.layout.leaf(pane).is_some() { pane } else { self.layout.active_pane };
            match split {
                Some(dir) => {
                    self.layout.split_and_open(pane, dir, TabSpec::Local(Some(path)));
                }
                None => {
                    self.layout.open_tab(pane, TabSpec::Local(Some(path)));
                }
            }
        }
    }

    /// Tab content lives here, outside the pane tree, so splitting, closing a pane or
    /// moving a tab never drops a terminal and kills its SSH session.
    fn sync_contents(&mut self, ctx: &egui::Context) {
        let live: Vec<Tab> = self.layout.root.tabs().into_iter().cloned().collect();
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
                Action::SetActivePane(p) => self.layout.active_pane = p,
                Action::SetActiveTab(p, t) => self.layout.set_active_tab(p, t),
                Action::CloseTab(p, t) => self.layout.close_tab(p, t),
                Action::CloseOtherTabs(p, t) => self.layout.close_other_tabs(p, t),
                Action::SplitPane(p, d) => self.layout.split_pane(p, d),
                Action::ClosePane(p) => self.layout.close_pane(p),
                Action::SetRatio(id, r) => self.layout.set_ratio(id, r),
                Action::MoveTab { tab, from, to, index } => self.layout.move_tab(tab, from, to, index),
                Action::OpenServerTab { pane, server_id, kind } => {
                    let spec = match kind {
                        TabKind::Sftp => TabSpec::Sftp(server_id),
                        _ => TabSpec::Terminal(server_id),
                    };
                    self.layout.open_tab(pane, spec);
                }
                Action::Companion { pane, server_id, kind, split } => {
                    let spec = if kind == TabKind::Sftp { TabSpec::Sftp(server_id) } else { TabSpec::Terminal(server_id) };
                    match split {
                        Some(dir) => {
                            self.layout.split_and_open(pane, dir, spec);
                        }
                        None => {
                            self.layout.open_tab(pane, spec);
                        }
                    }
                }
                Action::OpenLocal { pane, split } => self.pick_local_folder(ctx, pane, split),
                Action::DropOnTab { pane, tab, drag } => {
                    self.layout.set_active_tab(pane, tab);
                    if let Some(Content::Files(f)) = self.contents.get_mut(&tab) {
                        f.drop_pane_drag(&drag);
                    }
                }
            }
        }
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

                let resp = ui.interact(gutter, egui::Id::new(("gutter", split.id)), Sense::drag());
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(if split.dir == Dir::H { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical });
                    ui.painter().rect_filled(gutter, CornerRadius::ZERO, with_alpha(ACCENT, 90));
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
        let active_pane = self.layout.active_pane == leaf.id;
        let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TAB_BAR_H));
        let body = Rect::from_min_max(Pos2::new(rect.left(), bar.bottom()), rect.max);

        // Any press inside the pane makes it the active one
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(rect) && !active_pane {
            self.actions.push(Action::SetActivePane(leaf.id));
        }

        self.tab_bar(ui, leaf, bar, active_pane);

        // Body
        let active_tab = leaf.tabs.iter().find(|t| Some(t.id) == leaf.active);
        let mut child = ui.new_child(UiBuilder::new().max_rect(body).layout(EguiLayout::top_down(Align::Min)));
        child.set_clip_rect(body.intersect(ui.clip_rect()));
        match active_tab {
            Some(tab) => match self.contents.get_mut(&tab.id) {
                Some(Content::Term(t)) => {
                    let dialog_open = self.form.is_some() || self.sync.is_some() || self.settings.is_some() || !self.host_keys.is_empty();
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
                    FontId::proportional(14.0),
                    TEXT_DIM,
                );
            }
        }

        // A server dragged out of the sidebar opens in the pane it is let go over
        let drop_zone = ui.interact(body, egui::Id::new(("pane-drop", leaf.id)), Sense::hover());
        if let Some(drag) = drop_zone.dnd_hover_payload::<ServerDrag>() {
            ui.painter().rect_stroke(body.shrink(2.0), CornerRadius::same(6), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            let _ = drag;
        }
        // A tab let go over the body of another pane lands at the end of its tabs
        // Read from the drag itself and the pointer, not from a widget under the pointer: the
        // pane content sits there and would swallow the hover.
        if let Some(drag) = DragAndDrop::payload::<TabDrag>(ui.ctx()) {
            if drag.from != leaf.id && ui.input(|i| i.pointer.latest_pos()).is_some_and(|p| body.contains(p)) {
                ui.painter().rect_filled(body, CornerRadius::ZERO, with_alpha(ACCENT, 28));
                ui.painter().rect_stroke(body.shrink(2.0), CornerRadius::same(6), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
                if ui.input(|i| i.pointer.any_released()) {
                    DragAndDrop::clear_payload(ui.ctx());
                    self.actions.push(Action::MoveTab { tab: drag.tab, from: drag.from, to: leaf.id, index: None });
                }
            }
        }
        if let Some(drag) = super::take_drop::<ServerDrag>(&drop_zone) {
            self.actions.push(Action::OpenServerTab { pane: leaf.id, server_id: drag.server_id.clone(), kind: TabKind::Terminal });
        }

        let stroke = if active_pane { Stroke::new(1.0, with_alpha(ACCENT, 140)) } else { Stroke::new(1.0, BORDER) };
        ui.painter().rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Inside);
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui, leaf: &Leaf, bar: Rect, active_pane: bool) {
        ui.painter().rect_filled(bar, CornerRadius::ZERO, if active_pane { BG3 } else { BG2 });
        let pointer = super::pointer_pos(ui.ctx());
        // Files on the way — from the OS or from another pane — open a file tab they are held over
        let carrying = super::os_files_hovering(ui.ctx()) || DragAndDrop::has_payload_of_type::<PaneDrag>(ui.ctx());
        let now = ui.input(|i| i.time);
        let buttons_w = 3.0 * 26.0 + 10.0;
        let strip = Rect::from_min_max(bar.min, Pos2::new(bar.right() - buttons_w, bar.bottom()));
        let tab_w = (180.0_f32).min((strip.width() / leaf.tabs.len().max(1) as f32).max(80.0));

        let mut rects = vec![];
        for (i, tab) in leaf.tabs.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(strip.left() + i as f32 * tab_w, strip.top()), Vec2::new(tab_w, TAB_BAR_H));
            rects.push(r);
            let server = self.server(&tab.server_id);
            let is_active = Some(tab.id) == leaf.active;
            let color = if tab.kind == TabKind::Local { TEXT_MID } else { server_color(server.as_ref().and_then(|s| s.color.as_deref())) };

            let resp = ui.interact(r, egui::Id::new(("tab", tab.id)), Sense::click_and_drag());
            self.tab_hits.push((r, leaf.id, tab.id));
            let drop_target = carrying && tab.kind != TabKind::Terminal && pointer.is_some_and(|p| r.contains(p));
            if is_active {
                ui.painter().rect_filled(r, CornerRadius::ZERO, BG);
                ui.painter().hline(r.x_range(), r.top() + 1.0, Stroke::new(2.0, color));
            } else if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::ZERO, with_alpha(SURFACE, 150));
            }
            if drop_target {
                let since = match self.drag_hover {
                    Some((id, at)) if id == tab.id => at,
                    _ => now,
                };
                self.drag_hover_seen = Some((tab.id, since));
                ui.painter().rect_filled(r, CornerRadius::ZERO, with_alpha(ACCENT, 34));
                ui.painter().rect_stroke(r.shrink(1.0), CornerRadius::same(3), Stroke::new(1.5, ACCENT), StrokeKind::Inside);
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
            ui.painter().circle_filled(Pos2::new(r.left() + 12.0, r.center().y), 3.5, color);

            let label = match tab.kind {
                TabKind::Local => tab.local_path.as_deref().and_then(|p| p.trim_end_matches('/').rsplit('/').next()).filter(|s| !s.is_empty()).unwrap_or("This PC").to_string(),
                _ => server.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| "?".into()),
            };
            let text_clip = ui.painter().with_clip_rect(Rect::from_min_max(r.min + Vec2::new(22.0, 0.0), r.max - Vec2::new(54.0, 0.0)));
            text_clip.text(
                Pos2::new(r.left() + 22.0, r.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.5),
                if is_active { TEXT } else { TEXT_MID },
            );
            ui.painter().text(
                Pos2::new(r.right() - 24.0, r.center().y),
                Align2::RIGHT_CENTER,
                tab.kind.label(),
                FontId::proportional(9.0),
                TEXT_DIM,
            );

            let close = Rect::from_center_size(Pos2::new(r.right() - 12.0, r.center().y), Vec2::splat(16.0));
            let close_resp = ui.interact(close, egui::Id::new(("tab-close", tab.id)), Sense::click());
            if resp.hovered() || is_active {
                if close_resp.hovered() {
                    ui.painter().rect_filled(close, CornerRadius::same(4), with_alpha(RED, 60));
                }
                ui.painter().text(close.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), if close_resp.hovered() { RED } else { TEXT_DIM });
            }
            if close_resp.clicked() {
                self.actions.push(Action::CloseTab(leaf.id, tab.id));
                continue;
            }
            if resp.clicked() || resp.middle_clicked() {
                if resp.middle_clicked() {
                    self.actions.push(Action::CloseTab(leaf.id, tab.id));
                } else {
                    self.actions.push(Action::SetActiveTab(leaf.id, tab.id));
                }
            }
            if resp.drag_started_by(PointerButton::Primary) {
                resp.dnd_set_drag_payload(TabDrag { tab: tab.id, from: leaf.id });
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

        // Pane buttons
        let mut x = bar.right() - 6.0;
        for (glyph, tip, act) in [(Icon::Close, "Close pane", 2), (Icon::SplitV, "Split down", 1), (Icon::SplitH, "Split right", 0)] {
            let r = Rect::from_center_size(Pos2::new(x - 13.0, bar.center().y), Vec2::splat(24.0));
            x -= 26.0;
            let resp = ui.interact(r, egui::Id::new(("pane-btn", leaf.id, act)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::same(5), if act == 2 { with_alpha(RED, 50) } else { SURFACE2 });
            }
            paint_icon(ui.painter(), r.shrink(6.0), glyph, if resp.hovered() && act == 2 { RED } else { TEXT_MID });
            if resp.on_hover_text(tip).clicked() {
                self.actions.push(match act {
                    0 => Action::SplitPane(leaf.id, Dir::H),
                    1 => Action::SplitPane(leaf.id, Dir::V),
                    _ => Action::ClosePane(leaf.id),
                });
            }
        }
        ui.painter().hline(bar.x_range(), bar.bottom(), Stroke::new(1.0, BORDER));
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
        if ui.button("Open a local folder (this pane)").clicked() {
            self.actions.push(Action::OpenLocal { pane: leaf.id, split: None });
            ui.close();
        }
        if ui.button("Open a local folder → split right").clicked() {
            self.actions.push(Action::OpenLocal { pane: leaf.id, split: Some(Dir::H) });
            ui.close();
        }
        if leaf.tabs.len() > 1 && ui.button("Close other tabs").clicked() {
            self.actions.push(Action::CloseOtherTabs(leaf.id, tab.id));
            ui.close();
        }
        ui.separator();
        if ui.add(egui::Button::new(RichText::new("× Close tab").color(RED))).clicked() {
            self.actions.push(Action::CloseTab(leaf.id, tab.id));
            ui.close();
        }
    }

    // ---- Per-frame handling ----

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Ctrl/Cmd+Shift+E — open the companion view of the active tab to the right
        let pressed = ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::E));
        if !pressed {
            return;
        }
        let Some(tab) = self.layout.active_tab().cloned() else { return };
        if tab.kind == TabKind::Local || self.server(&tab.server_id).is_none() {
            return;
        }
        let kind = if tab.kind == TabKind::Terminal { TabKind::Sftp } else { TabKind::Terminal };
        self.actions.push(Action::Companion { pane: self.layout.active_pane, server_id: tab.server_id, kind, split: Some(Dir::H) });
    }

    /// OS files dropped on the window go to the pane under the pointer.
    fn handle_os_drops(&mut self, ctx: &egui::Context) {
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
                self.layout.set_active_tab(pane, tab);
                return;
            }
        }
        let active = self.layout.active_tab().map(|t| t.id);
        let target = self
            .layout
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
                SidebarAction::NewServer => self.form = Some(ServerForm::new(None)),
                SidebarAction::OpenLocal => self.actions.push(Action::OpenLocal { pane, split: None }),
                SidebarAction::OpenSync => self.sync = Some(SyncSettings::new(&self.core)),
                SidebarAction::OpenSettings => self.settings = Some(SettingsDialog::new()),
            }
        }
        let _ = ctx;
    }

    fn modals(&mut self, ctx: &egui::Context) {
        if let Some(form) = &mut self.form {
            match form.show(ctx, &self.servers) {
                FormResult::Open => {}
                FormResult::Cancel => self.form = None,
                FormResult::Save(server) => {
                    self.form = None;
                    if let Err(e) = self.core.vault.save_server(&server) {
                        self.startup_error = Some(format!("Could not save the server: {e:#}"));
                    }
                    self.reload_servers();
                    self.core.schedule_sync(2000);
                }
            }
        }

        if let Some(settings) = &mut self.settings {
            if let SettingsOutcome::Close = settings.show(ctx, &self.core) {
                self.settings = None;
            }
        }

        if let Some(sync) = &mut self.sync {
            match sync.show(ctx, &self.core, &self.servers) {
                SyncOutcome::Open => {}
                SyncOutcome::Close => self.sync = None,
                SyncOutcome::ServersChanged => self.reload_servers(),
            }
        }

        if let Some(server) = self.confirm_delete.clone() {
            let mut answer = None;
            egui::Window::new("Delete server")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!("Delete “{}”?", server.name));
                    ui.label(RichText::new("It will disappear from your other devices at the next sync.").color(TEXT_DIM).size(11.5));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            answer = Some(false);
                        }
                        if ui.add(egui::Button::new(RichText::new("Delete").color(egui::Color32::WHITE)).fill(RED.gamma_multiply(0.7))).clicked() {
                            answer = Some(true);
                        }
                    });
                });
            match answer {
                Some(true) => {
                    self.confirm_delete = None;
                    let _ = self.core.vault.delete_server(&server.id);
                    self.reload_servers();
                    self.core.schedule_sync(2000);
                }
                Some(false) => self.confirm_delete = None,
                None => {}
            }
        }

        // Host key decisions block their connection until answered
        if let Some(prompt) = self.host_keys.front_mut() {
            if prompt.show(ctx) {
                self.host_keys.pop_front();
            }
        }

        if let Some(msg) = self.startup_error.clone() {
            let mut close = false;
            egui::Window::new(RichText::new("OwnSSH").color(RED).strong())
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_max_width(460.0);
                    ui.label(msg);
                    ui.label(
                        RichText::new(format!("The encrypted vault lives in:\n{}", self.core.vault.dir().display())).color(TEXT_DIM).size(11.5),
                    );
                    if ui.button("OK").clicked() {
                        close = true;
                    }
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
                sidebar::show(ui, &mut self.sidebar, &self.servers, &mut side_actions);
            });
        self.handle_sidebar(&ctx, side_actions);

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let root = self.layout.root.clone();
            self.draw_node(ui, &root, rect);
        });

        self.drag_hover = self.drag_hover_seen.take();
        self.handle_os_drops(&ctx);
        self.transfer_toasts(&ctx);
        self.modals(&ctx);
        self.apply_actions(&ctx);
        self.take_screenshot(&ctx);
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
        let color = server.as_ref().map(|s| server_color(s.color.as_deref())).unwrap_or(TEXT_MID);
        // Where these came from, if that tab is still open — clicking the card goes there
        let home = self.layout.root.leaves().into_iter().find_map(|l| {
            l.tabs
                .iter()
                .find(|t| matches!(self.contents.get(&t.id), Some(Content::Files(f)) if f.uid == rows[0].owner))
                .map(|t| (l.id, t.id))
        });

        let card = ui.scope_builder(UiBuilder::new().id_salt(("toast", place.as_str())).sense(Sense::click()), |ui| {
            ui.multiply_opacity(fade);
            egui::Frame::new()
                .fill(BG3)
                .stroke(Stroke::new(1.0, if all_done { with_alpha(GREEN, 120) } else { BORDER }))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .shadow(egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: egui::Color32::from_black_alpha(130) })
                .show(ui, |ui| {
                    ui.set_width(self.toast_size.x);
                    let mut dismiss_all = false;
                    ui.horizontal(|ui| {
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, color);
                        ui.with_layout(EguiLayout::right_to_left(Align::Center), |ui| {
                            if running.is_empty() && ui.small_button("×").on_hover_text("Dismiss").clicked() {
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
                                ui.label(RichText::new(format!("{verb}{pct}")).color(ACCENT).size(11.5));
                                ui.spinner();
                            } else if failed > 0 {
                                ui.label(RichText::new("Failed").color(RED).size(11.5));
                            } else {
                                ui.label(RichText::new("Done").color(GREEN).size(11.5));
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                paint_icon(ui.painter(), r, Icon::Check, GREEN);
                            }
                            ui.with_layout(EguiLayout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(RichText::new(&place).strong().color(TEXT)).truncate());
                            });
                        });
                    });
                    ui.add_space(2.0);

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
                                (_, Direction::Up) => (Icon::Upload, ACCENT),
                                (_, Direction::Down) => (Icon::Download, CYAN),
                                (_, Direction::Across) => (Icon::Swap, YELLOW),
                            };
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                            paint_icon(ui.painter(), ir, icon, c);
                            ui.with_layout(EguiLayout::right_to_left(Align::Center), |ui| {
                                match t.status {
                                    Status::Running if t.progress.total > 0 => {
                                        ui.label(RichText::new(format!("{}%", t.progress.percent())).color(TEXT_MID).size(11.0));
                                    }
                                    Status::Running => {}
                                    Status::Done => {
                                        let word = match t.direction {
                                            Direction::Up => "uploaded",
                                            Direction::Down => "downloaded",
                                            Direction::Across => "copied",
                                        };
                                        ui.label(RichText::new(word).color(GREEN).size(11.0));
                                    }
                                    Status::Skipped => {
                                        ui.label(RichText::new("skipped").color(TEXT_DIM).size(11.0));
                                    }
                                    Status::Error => {
                                        if ui.small_button("×").clicked() {
                                            hub.dismiss(t.id);
                                        }
                                    }
                                }
                                ui.with_layout(EguiLayout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(&t.label).color(TEXT).size(12.5)).truncate());
                                });
                            });
                        });
                        match t.status {
                            Status::Running => {
                                ui.add(egui::ProgressBar::new(t.progress.percent() as f32 / 100.0).desired_height(4.0).fill(color));
                            }
                            Status::Error => {
                                ui.add(egui::Label::new(RichText::new(t.error.clone().unwrap_or_default()).color(RED).size(11.0)).truncate());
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
