//! Drives the real window through egui frames with synthetic pointer input.

use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
use ownssh::core::Core;
use ownssh::events::Notifier;
use ownssh::ui::app::OwnSshApp;
use ownssh::ui::layout::{Dir, TabSpec};
use ownssh::vault::MemoryKeyStore;
use std::sync::Arc;

struct Harness {
    ctx: egui::Context,
    app: OwnSshApp,
    time: f64,
    _rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Harness {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (events, rx) = Notifier::new(Arc::new(|| {}));
        let (core, _) = Core::new(rt.handle().clone(), dir.path().to_path_buf(), Box::new(MemoryKeyStore::new()), events).unwrap();
        let ctx = egui::Context::default();
        let app = OwnSshApp::new(core, rx, None, &ctx);
        Harness { ctx, app, time: 0.0, _rt: rt, _dir: dir }
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.05;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        root.native_pixels_per_point = Some(1.0);
        // Where the window sits on the screen, for drags that leave it
        root.inner_rect = Some(Rect::from_min_size(Pos2::new(100.0, 100.0), egui::vec2(1280.0, 800.0)));
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| app.draw(ui));
        no_shared_ids(&out);
        out.textures_delta.clear();
    }

    fn mv(&mut self, x: f32, y: f32) {
        self.frame(vec![Event::PointerMoved(Pos2::new(x, y))]);
    }

    fn button(&mut self, x: f32, y: f32, pressed: bool) {
        self.frame(vec![Event::PointerButton { pos: Pos2::new(x, y), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
    }

    /// Press at `from`, move in steps, release at `to` — the way a hand does it.
    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.mv(from.0, from.1);
        self.mv(from.0, from.1);
        self.button(from.0, from.1, true);
        let steps = 12;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            self.mv(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        }
        self.mv(to.0, to.1);
        self.button(to.0, to.1, false);
        self.mv(to.0, to.1);
    }
}

/// egui writes a warning on the screen when two widgets have one id. They then share
/// their state too: the keyboard of two terminals, the place in two lists.
fn no_shared_ids(out: &egui::FullOutput) {
    for s in &out.shapes {
        if let egui::Shape::Text(t) = &s.shape {
            let text = t.galley.text();
            assert!(!text.contains(" use of "), "{text}");
        }
    }
}

fn two_panes(h: &mut Harness) -> (u64, u64, u64, u64) {
    let local = |_h: &mut Harness| TabSpec::Local(Some(ownssh::local_fs::to_display_path(&std::env::temp_dir())));
    let p1 = h.app.layout().active_pane;
    let a = local(h);
    let t1 = h.app.layout_mut().open_tab(p1, a);
    let b = local(h);
    let t2 = h.app.layout_mut().open_tab(p1, b);
    let c = local(h);
    let t3 = h.app.layout_mut().split_and_open(p1, Dir::H, c);
    let p2 = h.app.layout().active_pane;
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let _ = t3;
    (p1, p2, t1, t2)
}

#[test]
fn a_tab_dragged_onto_another_pane_moves_there() {
    let mut h = Harness::new();
    let (p1, p2, t1, t2) = two_panes(&mut h);
    assert_eq!(h.app.layout().leaf(p1).unwrap().tabs.len(), 2);
    assert_eq!(h.app.layout().leaf(p2).unwrap().tabs.len(), 1);

    // Tabs in the left pane start right of the sidebar; the right pane begins mid-window
    // Second tab of the left pane is at x ≈ 237 + 180 + 90
    h.drag((237.0 + 180.0 + 60.0, 16.0), (1100.0, 16.0));

    let left: Vec<_> = h.app.layout().leaf(p1).unwrap().tabs.iter().map(|t| t.id).collect();
    let right: Vec<_> = h.app.layout().leaf(p2).unwrap().tabs.iter().map(|t| t.id).collect();
    assert_eq!(left, [t1], "left pane should keep only the first tab");
    assert!(right.contains(&t2), "the dragged tab should have landed in the right pane: {right:?}");
}

#[test]
fn a_tab_dropped_on_the_body_of_another_pane_moves_there() {
    let mut h = Harness::new();
    let (p1, p2, _t1, t2) = two_panes(&mut h);
    h.drag((237.0 + 180.0 + 60.0, 16.0), (1000.0, 400.0));
    let right: Vec<_> = h.app.layout().leaf(p2).unwrap().tabs.iter().map(|t| t.id).collect();
    assert!(right.contains(&t2), "dropping on the pane body should move the tab: {right:?}");
    assert_eq!(h.app.layout().leaf(p1).unwrap().tabs.len(), 1);
}

#[test]
fn a_tab_can_be_reordered_within_its_pane() {
    let mut h = Harness::new();
    let (p1, _p2, t1, t2) = two_panes(&mut h);
    // Drag the second tab to the left half of the first
    h.drag((237.0 + 180.0 + 60.0, 16.0), (237.0 + 20.0, 16.0));
    let order: Vec<_> = h.app.layout().leaf(p1).unwrap().tabs.iter().map(|t| t.id).collect();
    assert_eq!(order, [t2, t1]);
}

// ---- Sidebar cards ----

use ownssh::types::{AuthType, ServerConfig};
use ownssh::ui::layout::TabKind;

fn add_server(h: &mut Harness, name: &str) -> String {
    let s = ServerConfig {
        id: format!("id-{name}"),
        name: name.into(),
        host: "203.0.113.10".into(),
        port: 22,
        username: "root".into(),
        auth_type: AuthType::Password,
        created_at: 1,
        updated_at: 1,
        ..Default::default()
    };
    h.app.add_server(&s);
    for _ in 0..3 {
        h.frame(vec![]);
    }
    s.id
}

fn card_rect(h: &Harness, id: &str) -> Rect {
    h.ctx.data(|d| d.get_temp::<Rect>(egui::Id::new(("card-rect", id)))).expect("card was drawn")
}

fn click(h: &mut Harness, p: Pos2) {
    h.mv(p.x, p.y);
    h.button(p.x, p.y, true);
    h.button(p.x, p.y, false);
    h.mv(p.x, p.y);
}

/// Hover the card first, as a hand does, then travel to one of its small buttons.
fn click_card_button(h: &mut Harness, id: &str, from_right: f32) {
    let card = card_rect(h, id);
    let inner = card.shrink2(egui::vec2(4.0, 2.0));
    h.mv(inner.center().x, inner.center().y);
    h.mv(inner.center().x, inner.center().y);
    let target = Pos2::new(inner.right() - from_right, inner.center().y);
    // A few steps along the way: the buttons must still be there at every one of them
    for i in 1..=6 {
        let t = i as f32 / 6.0;
        h.mv(inner.center().x + (target.x - inner.center().x) * t, target.y);
    }
    h.button(target.x, target.y, true);
    h.button(target.x, target.y, false);
    h.mv(target.x, target.y);
}

#[test]
fn the_edit_button_on_a_card_opens_the_form() {
    let mut h = Harness::new();
    let id = add_server(&mut h, "prod");
    click_card_button(&mut h, &id, 14.0);
    assert!(h.app.server_form_open(), "pencil did nothing");
    assert!(h.app.layout().root.tabs().is_empty(), "the card itself must not have opened a terminal");
}

#[test]
fn the_sftp_button_on_a_card_opens_an_sftp_tab() {
    let mut h = Harness::new();
    let id = add_server(&mut h, "prod");
    click_card_button(&mut h, &id, 38.0);
    let tabs = h.app.layout().root.tabs();
    assert_eq!(tabs.len(), 1, "no tab opened");
    assert_eq!(tabs[0].kind, TabKind::Sftp);
}

#[test]
fn clicking_the_card_opens_a_terminal_even_over_the_address_text() {
    let mut h = Harness::new();
    let id = add_server(&mut h, "prod");
    let card = card_rect(&h, &id);
    // The user@host line: used to be selectable text that swallowed the click
    click(&mut h, Pos2::new(card.left() + 90.0, card.center().y + 10.0));
    let tabs = h.app.layout().root.tabs();
    assert_eq!(tabs.len(), 1, "click on the address line did not connect");
    assert_eq!(tabs[0].kind, TabKind::Terminal);
}

// ---- Files dragged in from the OS, transfers in the background ----

impl Harness {
    /// A frame while the OS drags files over the window, the pointer at `(x, y)`.
    fn hover_files(&mut self, x: f32, y: f32) {
        self.time += 0.05;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            time: Some(self.time),
            events: vec![Event::PointerMoved(Pos2::new(x, y))],
            hovered_files: vec![egui::HoveredFile { path: Some("C:/tmp/a.txt".into()), ..Default::default() }],
            ..Default::default()
        };
        let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        root.native_pixels_per_point = Some(1.0);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| app.draw(ui));
        no_shared_ids(&out);
        out.textures_delta.clear();
    }
}

#[test]
fn files_held_over_a_background_file_tab_open_it() {
    let mut h = Harness::new();
    let (p1, _p2, t1, t2) = two_panes(&mut h);
    let active = |h: &Harness| h.app.layout().leaf(p1).unwrap().active;
    assert_eq!(active(&h), Some(t2));
    // Just passing over it does nothing yet
    h.hover_files(237.0 + 60.0, 16.0);
    h.hover_files(237.0 + 60.0, 16.0);
    assert_eq!(active(&h), Some(t2), "the tab must not flip the moment files cross it");
    for _ in 0..10 {
        h.hover_files(237.0 + 60.0, 16.0);
    }
    assert_eq!(active(&h), Some(t1), "holding files over the tab should open it");
}

#[test]
fn transfers_of_a_pane_not_on_screen_show_in_the_corner() {
    use ownssh::types::TransferResult;
    use ownssh::ui::transfers::{Direction, Hub, Status};
    let mut h = Harness::new();
    let toast = |h: &Harness| h.ctx.memory(|m| m.area_rect(egui::Id::new("transfer-toasts")));
    h.frame(vec![]);
    assert!(toast(&h).is_none());

    let hub = Hub::of(&h.ctx);
    // Owned by a pane that is not on screen (here: no such pane at all, as after closing it)
    let id = hub.begin(424242, None, Direction::Up, "backup.tar".into(), None);
    h.frame(vec![]);
    h.frame(vec![]); // the first frame only measures the card
    let r = toast(&h).expect("a card for the running upload");
    assert!(r.right() > 1200.0 && r.bottom() > 700.0, "should sit in the bottom-right corner: {r:?}");

    hub.finish(id, Ok(TransferResult { saved: 1, skipped: 0 }));
    h.frame(vec![]);
    assert_eq!(hub.rows(None)[0].status, Status::Done);
    assert!(toast(&h).is_some(), "the finished upload stays up to show its check mark");
}

// ---- Selecting several files with Shift and Ctrl ----

impl Harness {
    /// A click at `(x, y)` with `modifiers` held from before the press until after the
    /// release. egui-winit reports held keys as an event, and egui keeps them until the next one.
    fn click_with(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        let pos = Pos2::new(x, y);
        let press = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        self.frame(vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(pos)]);
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]);
        // Past the double-click window, so the next click is a click of its own
        self.time += 1.0;
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }
}

/// One local file tab on a folder of five files, listed. Returns the tab, the y of
/// the first row, and the names in the order the rows show them.
fn folder_of_five(h: &mut Harness, dir: &std::path::Path) -> (u64, Vec<f32>, Vec<String>) {
    for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
        std::fs::write(dir.join(name), name).unwrap();
    }
    let pane = h.app.layout().active_pane;
    let tab = h.app.layout_mut().open_tab(pane, TabSpec::Local(Some(ownssh::local_fs::to_display_path(dir))));
    for _ in 0..200 {
        h.frame(vec![]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if h.app.file_pane(tab).is_some_and(|p| p.current_dir().is_some()) {
            break;
        }
    }
    for _ in 0..3 {
        h.frame(vec![]);
    }
    // Plain clicks down the list find each row: where it starts, and which file it shows
    let selected = |h: &Harness| h.app.file_pane(tab).unwrap().selected_names();
    let mut bands: Vec<(String, f32, f32)> = Vec::new();
    for y in (40..500).step_by(3) {
        let y = y as f32;
        h.click_with(700.0, y, Modifiers::NONE);
        let now = selected(h).concat();
        if now.is_empty() || bands.last().is_some_and(|b| b.0 == now) {
            if let Some(b) = bands.last_mut().filter(|b| b.0 == now) {
                b.2 = y;
            }
            continue;
        }
        bands.push((now, y, y));
        if bands.len() == 5 {
            break;
        }
    }
    assert_eq!(bands.len(), 5, "rows found: {bands:?}");
    let ys = bands.iter().map(|b| b.1 + 6.0).collect();
    let order = bands.into_iter().map(|b| b.0).collect();
    (tab, ys, order)
}

#[test]
fn shift_click_selects_a_range_and_ctrl_click_adds_to_it() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let (tab, ys, order) = folder_of_five(&mut h, dir.path());
    assert_eq!(order.len(), 5, "{order:?}");
    let selected = |h: &Harness| h.app.file_pane(tab).unwrap().selected_names();
    let row = |i: usize| ys[i];
    let names = |rows: &[usize]| {
        let mut v: Vec<String> = rows.iter().map(|&i| order[i].clone()).collect();
        v.sort();
        v
    };

    h.click_with(700.0, row(1), Modifiers::NONE);
    assert_eq!(selected(&h), names(&[1]));

    h.click_with(700.0, row(3), Modifiers::SHIFT);
    assert_eq!(selected(&h), names(&[1, 2, 3]), "Shift+click should select the range");

    h.click_with(700.0, row(0), Modifiers::COMMAND);
    assert_eq!(selected(&h), names(&[0, 1, 2, 3]), "Ctrl+click should add a file");

    h.click_with(700.0, row(2), Modifiers::COMMAND);
    assert_eq!(selected(&h), names(&[0, 1, 3]), "Ctrl+click on a selected file should drop it");
}


#[test]
fn the_corner_card_can_be_moved_and_resized() {
    use ownssh::ui::transfers::{Direction, Hub};
    let mut h = Harness::new();
    let toast = |h: &Harness| h.ctx.memory(|m| m.area_rect(egui::Id::new("transfer-toasts"))).expect("the card");
    let hub = Hub::of(&h.ctx);
    for name in ["one.tar", "two.tar", "three.tar"] {
        hub.begin(424242, None, Direction::Down, name.into(), None);
    }
    h.frame(vec![]);
    h.frame(vec![]);
    let start = toast(&h);

    // Dragged by its body to the middle of the window
    let from = start.center();
    h.drag((from.x, from.y), (from.x - 500.0, from.y - 300.0));
    h.frame(vec![]);
    let moved = toast(&h);
    assert!((moved.center().x - (from.x - 500.0)).abs() < 20.0, "{start:?} -> {moved:?}");
    assert!((moved.center().y - (from.y - 300.0)).abs() < 20.0, "{start:?} -> {moved:?}");

    // The grip in its top-left corner makes it wider
    let grip = moved.left_top() + egui::vec2(6.0, 6.0);
    h.drag((grip.x, grip.y), (grip.x - 120.0, grip.y));
    h.frame(vec![]);
    let wider = toast(&h);
    assert!(wider.width() > moved.width() + 100.0, "{moved:?} -> {wider:?}");
    assert!((wider.right() - moved.right()).abs() < 2.0, "the right edge stays put: {moved:?} -> {wider:?}");
}

#[test]
fn a_tab_pulled_out_of_the_window_gets_one_of_its_own_at_once() {
    let mut h = Harness::new();
    let (p1, _p2, t1, t2) = two_panes(&mut h);
    let tab = (237.0 + 180.0 + 60.0, 16.0);
    h.mv(tab.0, tab.1);
    h.button(tab.0, tab.1, true);
    for i in 1..=8 {
        h.mv(tab.0 - (tab.0 + 80.0) * i as f32 / 8.0, 16.0 + 30.0 * i as f32);
    }
    h.mv(-80.0, 300.0);
    h.frame(vec![]);
    // Still held, and already in a window of its own
    let windows = h.app.window_layouts();
    assert_eq!(windows.len(), 1, "a window as soon as the tab leaves");
    assert_eq!(windows[0].root.tabs().iter().map(|t| t.id).collect::<Vec<_>>(), [t2]);
    let left: Vec<_> = h.app.layout().leaf(p1).unwrap().tabs.iter().map(|t| t.id).collect();
    assert_eq!(left, [t1]);
    assert!(h.app.file_pane(t2).is_some(), "its content went with it");

    // Let go out there: it stays
    h.button(-80.0, 300.0, false);
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.app.window_layouts().len(), 1);

    // Let go inside the window, nowhere in particular: nothing tears off
    h.drag((237.0 + 60.0, 16.0), (600.0, 500.0));
    h.frame(vec![]);
    assert_eq!(h.app.window_layouts().len(), 1);
    assert_eq!(h.app.layout().leaf(p1).unwrap().tabs.len(), 1);
}

#[test]
fn a_tab_pulled_out_and_brought_back_returns() {
    let mut h = Harness::new();
    let (p1, _p2, _t1, t2) = two_panes(&mut h);
    let tab = (237.0 + 180.0 + 60.0, 16.0);
    h.mv(tab.0, tab.1);
    h.button(tab.0, tab.1, true);
    for x in [300.0, 100.0, -40.0, -80.0] {
        h.mv(x, 200.0);
    }
    h.frame(vec![]);
    assert_eq!(h.app.window_layouts().len(), 1);
    // Back over the window it came from, then let go
    for x in [100.0, 300.0, 500.0] {
        h.mv(x, 300.0);
    }
    h.button(500.0, 300.0, false);
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.app.window_layouts().len(), 0, "the new window closes");
    assert!(h.app.layout().root.tabs().iter().any(|t| t.id == t2), "the tab is back");
    let _ = p1;
}

#[test]
fn open_in_a_new_window_moves_the_tab_out() {
    let mut h = Harness::new();
    let (_p1, _p2, t1, t2) = two_panes(&mut h);
    h.app.open_in_window(t2);
    h.frame(vec![]);
    let windows = h.app.window_layouts();
    assert_eq!(windows.len(), 1, "a window of its own");
    assert_eq!(windows[0].root.tabs().iter().map(|t| t.id).collect::<Vec<_>>(), [t2]);
    let main: Vec<u64> = h.app.layout().root.tabs().iter().map(|t| t.id).collect();
    assert!(main.contains(&t1) && !main.contains(&t2), "and gone from the main one");
}

#[test]
fn dragging_the_transfer_card_over_a_terminal_selects_nothing() {
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    h.app.load_demo(&ctx);
    for _ in 0..4 {
        h.frame(vec![]);
    }
    let tab = h.app.layout().root.tabs().iter().find(|t| !t.server_id.is_empty()).expect("the demo terminal").id;
    let toast = |h: &Harness| h.ctx.memory(|m| m.area_rect(egui::Id::new("transfer-toasts"))).expect("the card");

    // Put the card over the terminal, then drag it about there
    let from = toast(&h).center();
    h.drag((from.x, from.y), (450.0, 250.0));
    h.frame(vec![]);
    let over = toast(&h).center();
    assert!((over.x - 450.0).abs() < 60.0, "the card is over the terminal: {over:?}");
    h.drag((over.x, over.y), (over.x - 60.0, over.y - 90.0));
    h.drag((over.x - 60.0, over.y - 90.0), (over.x + 40.0, over.y + 60.0));
    assert_eq!(h.app.terminal_selection(tab), None);

    // The terminal itself still selects
    h.drag((250.0, 50.0), (420.0, 70.0));
    assert!(h.app.terminal_selection(tab).is_some(), "dragging over the text selects it");
}

// ---- The form for a new server ----

impl Harness {
    fn enter(&mut self) {
        let key = |pressed| Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        self.frame(vec![key(true)]);
        self.frame(vec![key(false)]);
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())]);
        self.frame(vec![]);
    }
}

#[test]
fn enter_creates_the_server_once_the_form_is_filled_in() {
    let mut h = Harness::new();
    h.app.new_server();
    h.frame(vec![]);
    h.frame(vec![]);

    // With fields still empty Enter goes to the next one of them
    h.enter();
    assert!(h.app.server_form_open());
    h.type_text("box");
    h.enter();
    assert!(h.app.server_form_open() && h.app.servers().is_empty());
    h.type_text("127.0.0.1");
    h.enter();

    assert!(!h.app.server_form_open(), "Enter closes the filled in form");
    let saved: Vec<_> = h.app.servers().iter().map(|s| (s.name.as_str(), s.host.as_str(), s.username.as_str())).collect();
    assert_eq!(saved, [("box", "127.0.0.1", "root")]);
    assert!(h.app.layout().root.tabs().is_empty(), "creating alone does not connect");
}

#[test]
fn create_and_connect_opens_a_terminal_on_the_new_server() {
    let mut h = Harness::new();
    h.app.new_server();
    h.frame(vec![]);
    h.frame(vec![]);
    let button = |h: &Harness| h.ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("create-and-connect"))).expect("the button").center();

    // Nothing to connect to yet
    let at = button(&h);
    click(&mut h, at);
    assert!(h.app.server_form_open());

    h.enter();
    h.type_text("box");
    h.enter();
    h.type_text("127.0.0.1");
    let at = button(&h);
    click(&mut h, at);
    h.frame(vec![]);

    assert!(!h.app.server_form_open());
    let id = h.app.servers()[0].id.clone();
    let tabs: Vec<_> = h.app.layout().root.tabs().iter().map(|t| (t.server_id.clone(), t.kind)).collect();
    assert_eq!(tabs, [(id, ownssh::ui::layout::TabKind::Terminal)]);
}

// ---- Questions and names being typed in a file pane ----

impl Harness {
    fn key(&mut self, key: egui::Key) {
        let press = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]);
    }

    /// Frames until the background has caught up with what was asked of it.
    fn settle(&mut self) {
        for _ in 0..30 {
            self.frame(vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Clicks through the middle of the screen until `done`, the way to a dialog's button.
    fn find_button(&mut self, xs: std::ops::Range<i32>, ys: std::ops::Range<i32>, done: impl Fn(&Harness) -> bool) -> bool {
        for y in ys.step_by(8) {
            for x in xs.clone().step_by(20) {
                self.click_with(x as f32, y as f32, Modifiers::NONE);
                if done(self) {
                    return true;
                }
            }
        }
        false
    }
}

#[test]
fn a_name_field_lets_go_of_the_keyboard() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let (_tab, ys, order) = folder_of_five(&mut h, dir.path());
    h.click_with(700.0, ys[0], Modifiers::NONE);
    h.key(egui::Key::F2);
    h.frame(vec![]);
    h.frame(vec![]);
    // Changed their mind: another row, then keys meant for something else
    h.click_with(700.0, ys[3], Modifiers::NONE);
    h.type_text("ls");
    h.enter();
    h.settle();
    assert!(dir.path().join(&order[0]).exists(), "typing elsewhere renamed the file");

    // And it still renames when that is what is wanted
    h.click_with(700.0, ys[1], Modifiers::NONE);
    h.key(egui::Key::F2);
    h.frame(vec![]);
    h.frame(vec![]);
    h.type_text("2");
    h.enter();
    h.settle();
    assert!(!dir.path().join(&order[1]).exists(), "Enter in the field should rename");
}

#[test]
fn a_question_about_deleting_blocks_the_pane_behind_it() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let (tab, ys, order) = folder_of_five(&mut h, dir.path());
    std::fs::create_dir(dir.path().join("inner")).unwrap();
    h.click_with(700.0, ys[2], Modifiers::NONE);
    h.key(egui::Key::Delete);
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.app.file_pane(tab).unwrap().is_asking());

    // Neither a click beside the dialog nor a key reaches the list
    h.click_with(400.0, ys[0], Modifiers::NONE);
    assert_eq!(h.app.file_pane(tab).unwrap().selected_names(), [order[2].clone()]);
    let before = h.app.file_pane(tab).unwrap().current_dir().map(str::to_string);
    h.key(egui::Key::Backspace);
    h.settle();
    assert_eq!(h.app.file_pane(tab).unwrap().current_dir().map(str::to_string), before, "went up a folder under the question");

    // The dialog is still in front and still answers
    let id = egui::Id::new(("delete", h.app.file_pane(tab).unwrap().uid));
    let r = h.ctx.memory(|m| m.area_rect(id)).expect("the dialog");
    let gone = |h: &Harness| !h.app.file_pane(tab).unwrap().is_asking();
    // From the left, so Cancel comes before Delete
    let found = h.find_button(r.left() as i32 + 10..r.right() as i32 - 10, r.bottom() as i32 - 44..r.bottom() as i32 - 20, gone);
    assert!(found, "no button answered in {r:?}");
    h.settle();
    assert!(dir.path().join(&order[2]).exists());
}

#[test]
fn a_failed_rename_says_so() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let (tab, ys, order) = folder_of_five(&mut h, dir.path());
    h.click_with(700.0, ys[0], Modifiers::NONE);
    h.key(egui::Key::F2);
    h.frame(vec![]);
    h.frame(vec![]);
    h.frame(vec![Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }]);
    h.type_text(&order[1]);
    h.enter();
    h.settle();
    let (a, b) = (dir.path().join(&order[0]), dir.path().join(&order[1]));
    assert_eq!(std::fs::read_to_string(a).unwrap(), order[0]);
    assert_eq!(std::fs::read_to_string(b).unwrap(), order[1], "the other file was replaced");
    let said = h.app.file_pane(tab).unwrap().error().to_string();
    assert!(said.contains("already exists"), "the reason was lost: {said:?}");
    // One line of it over the list, which stays where it can be used
    h.click_with(700.0, ys[3] + 30.0, Modifiers::NONE);
    assert!(!h.app.file_pane(tab).unwrap().selected_names().is_empty(), "the message pushed the files out");
}

#[test]
fn a_pane_that_could_not_open_its_folder_tries_again() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let late = dir.path().join("late");
    let pane = h.app.layout().active_pane;
    let tab = h.app.layout_mut().open_tab(pane, TabSpec::Local(Some(ownssh::local_fs::to_display_path(&late))));
    h.settle();
    assert_eq!(h.app.file_pane(tab).unwrap().current_dir(), None);
    std::fs::create_dir(&late).unwrap();
    // Refresh sits right of the up arrow, under the tab bar
    let open = |h: &Harness| h.app.file_pane(tab).unwrap().current_dir().is_some();
    h.find_button(250..330, 45..70, open);
    h.settle();
    assert!(open(&h), "Refresh did nothing");
}

#[test]
fn an_edit_is_on_offer_without_a_file_pane_of_its_server() {
    use ownssh::ui::edits::Edits;
    let mut h = Harness::new();
    let id = add_server(&mut h, "prod");
    let server = h.app.servers().iter().find(|s| s.id == id).unwrap().clone();
    h.frame(vec![]);
    let edits = Edits::of(&h.ctx);
    edits.saved("/nowhere/config.py".into(), "/srv/config.py".into(), server);
    h.frame(vec![]);
    h.frame(vec![]);
    let dismissed = |_: &Harness| edits.list().is_empty();
    assert!(h.find_button(1200..1275, 6..30, dismissed), "nothing on screen offers the edit");
}

#[test]
fn many_tabs_stay_in_their_own_pane() {
    let mut h = Harness::new();
    let (p1, p2, ..) = two_panes(&mut h);
    let spec = || TabSpec::Local(Some(ownssh::local_fs::to_display_path(&std::env::temp_dir())));
    for _ in 0..12 {
        h.app.layout_mut().open_tab(p1, spec());
    }
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let front = h.app.layout().leaf(p2).unwrap().active;
    let left = h.app.layout().leaf(p1).unwrap().active;
    // Along the empty part of the right pane's tab bar
    for x in [960.0, 1020.0, 1080.0, 1140.0] {
        h.click_with(x, 16.0, Modifiers::NONE);
    }
    assert_eq!(h.app.layout().leaf(p2).unwrap().active, front);
    assert_eq!(h.app.layout().leaf(p1).unwrap().active, left, "a tab of the left pane was under the right one");
}

// ---- Two of a kind side by side ----

/// A terminal tab that is connected to nothing, and what has been typed into it.
fn fake_terminal(h: &mut Harness, tab: u64) -> std::sync::Arc<std::sync::Mutex<String>> {
    let typed = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let far = typed.clone();
    let size = ownssh::types::TerminalSize { cols: 80, rows: 24 };
    let session = ownssh::terminal::TerminalSession::wired_to(size, std::sync::Arc::new(|| {}), move |bytes| {
        far.lock().unwrap().push_str(&String::from_utf8_lossy(&bytes));
    });
    let ctx = h.ctx.clone();
    h.app.attach_session(tab, session, &ctx);
    typed
}

#[test]
fn what_is_typed_goes_to_one_terminal_only() {
    let mut h = Harness::new();
    let id = add_server(&mut h, "prod");
    let p1 = h.app.layout().active_pane;
    let t1 = h.app.layout_mut().open_tab(p1, TabSpec::Terminal(id.clone()));
    let left = fake_terminal(&mut h, t1);
    let t2 = h.app.layout_mut().split_and_open(p1, Dir::H, TabSpec::Terminal(id));
    let right = fake_terminal(&mut h, t2);
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let now = |h: &mut Harness| {
        h.settle();
        (left.lock().unwrap().clone(), right.lock().unwrap().clone())
    };

    h.click_with(450.0, 400.0, Modifiers::NONE);
    h.type_text("ls");
    h.enter();
    assert_eq!(now(&mut h), ("ls\r".into(), "".into()));
    h.click_with(1000.0, 400.0, Modifiers::NONE);
    h.type_text("pwd");
    assert_eq!(now(&mut h), ("ls\r".into(), "pwd".into()));

    // And to neither of them while there is a dialog on top
    h.app.new_server();
    h.frame(vec![]);
    h.type_text("secret");
    h.key(egui::Key::Tab);
    assert_eq!(now(&mut h), ("ls\r".into(), "pwd".into()));
}

#[test]
fn scrolling_one_list_leaves_the_other_where_it_is() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    for i in 0..200 {
        std::fs::write(dir.path().join(format!("{i:03}")), "").unwrap();
    }
    let spec = || TabSpec::Local(Some(ownssh::local_fs::to_display_path(dir.path())));
    let p1 = h.app.layout().active_pane;
    let t1 = h.app.layout_mut().open_tab(p1, spec());
    let t2 = h.app.layout_mut().split_and_open(p1, Dir::H, spec());
    h.settle();
    let row = |h: &mut Harness, x: f32, tab: u64| {
        h.click_with(x, 300.0, Modifiers::NONE);
        h.app.file_pane(tab).unwrap().selected_names().concat()
    };
    let (left, right) = (row(&mut h, 450.0, t1), row(&mut h, 1000.0, t2));
    assert!(!left.is_empty() && left == right, "{left:?} {right:?}");

    h.mv(450.0, 300.0);
    let turn = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -600.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    h.frame(vec![turn]);
    h.settle();
    assert_ne!(row(&mut h, 450.0, t1), left, "the list did not scroll");
    assert_eq!(row(&mut h, 1000.0, t2), right, "the other list scrolled along");
}

// ---- Stopping a transfer ----

#[test]
fn the_cross_of_a_running_transfer_stops_it() {
    use ownssh::ui::transfers::{Direction, Hub};
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let (tab, ..) = folder_of_five(&mut h, dir.path());
    let hub = Hub::of(&h.ctx);

    // In the pane that started it: one row at the bottom of the window
    let uid = h.app.file_pane(tab).unwrap().uid;
    let shown = hub.begin(uid, None, Direction::Down, "inject".into(), Some("Opening…".into()));
    h.frame(vec![]);
    h.click_with(1280.0 - 19.0, 800.0 - 4.0 - 44.0 + 11.0, Modifiers::NONE);
    assert!(hub.cancel_of(shown).is_cancelled(), "the click did not stop it");
    assert!(hub.rows(None)[0].is_stopping(), "the row stays until the task has ended");
    hub.finish(shown, Err("Cancelled".into()));
    h.frame(vec![]);
    assert!(hub.rows(None).is_empty());

    // In the corner card, when that pane is not on screen
    let [a, b] = ["one.tar", "two.tar"].map(|n| hub.begin(424242, None, Direction::Up, n.into(), None));
    h.frame(vec![]);
    h.frame(vec![]);
    let card = h.ctx.memory(|m| m.area_rect(egui::Id::new("transfer-toasts"))).expect("the card");
    // The cross of the last row: inside the margin, above the bar
    let mut y = card.bottom() - 16.0;
    while y > card.top() && !hub.cancel_of(b).is_cancelled() {
        h.click_with(card.right() - 16.0 - 10.0, y, Modifiers::NONE);
        y -= 6.0;
    }
    assert!(hub.cancel_of(b).is_cancelled(), "no cross in the card");
    assert!(!hub.cancel_of(a).is_cancelled(), "the other one goes on");
}
