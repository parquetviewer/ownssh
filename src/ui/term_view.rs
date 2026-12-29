//! Draws a `TerminalSession` and turns keyboard and mouse input into bytes for
//! the remote shell.

use super::box_draw::draw_special;
use super::theme::*;
use super::widgets::footer;
use crate::core::Core;
use crate::terminal::{SharedTerm, TermStatus, TerminalSession};
use crate::types::{AuthType, ServerConfig, TerminalSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Event, EventFilter, FontId, Key, Modifiers, MouseWheelUnit, PointerButton,
    Pos2, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FONT_SIZE: f32 = 13.0;
const LINE_HEIGHT: f32 = 1.35;
const PAD: f32 = 8.0;

const ANSI16: [Color32; 16] = [
    Color32::from_rgb(0x15, 0x16, 0x1e),
    Color32::from_rgb(0xf7, 0x76, 0x8e),
    Color32::from_rgb(0x9e, 0xce, 0x6a),
    Color32::from_rgb(0xe0, 0xaf, 0x68),
    Color32::from_rgb(0x7a, 0xa2, 0xf7),
    Color32::from_rgb(0xbb, 0x9a, 0xf7),
    Color32::from_rgb(0x7d, 0xcf, 0xff),
    Color32::from_rgb(0xa9, 0xb1, 0xd6),
    Color32::from_rgb(0x41, 0x48, 0x68),
    Color32::from_rgb(0xf7, 0x76, 0x8e),
    Color32::from_rgb(0x9e, 0xce, 0x6a),
    Color32::from_rgb(0xe0, 0xaf, 0x68),
    Color32::from_rgb(0x7a, 0xa2, 0xf7),
    Color32::from_rgb(0xbb, 0x9a, 0xf7),
    Color32::from_rgb(0x7d, 0xcf, 0xff),
    Color32::from_rgb(0xc0, 0xca, 0xf5),
];
const FG: Color32 = Color32::from_rgb(0xc8, 0xd3, 0xf5);
const CURSOR: Color32 = Color32::from_rgb(0x7a, 0xa2, 0xf7);

pub fn ansi256(i: u8) -> Color32 {
    match i {
        0..=15 => ANSI16[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

fn dim(c: Color32) -> Color32 {
    Color32::from_rgb((c.r() as f32 * 0.66) as u8, (c.g() as f32 * 0.66) as u8, (c.b() as f32 * 0.66) as u8)
}

fn rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn named(n: NamedColor) -> Color32 {
    use NamedColor::*;
    match n {
        Foreground | BrightForeground | Cursor => FG,
        DimForeground => dim(FG),
        Background => TERM_BG,
        DimBlack => dim(ANSI16[0]),
        DimRed => dim(ANSI16[1]),
        DimGreen => dim(ANSI16[2]),
        DimYellow => dim(ANSI16[3]),
        DimBlue => dim(ANSI16[4]),
        DimMagenta => dim(ANSI16[5]),
        DimCyan => dim(ANSI16[6]),
        DimWhite => dim(ANSI16[7]),
        other => ANSI16[(other as usize).min(15)],
    }
}

/// An ANSI colour as the screen shows it, honouring palette changes the remote asked for.
fn resolve(
    color: AnsiColor,
    palette: &alacritty_terminal::term::color::Colors,
    bold_bright: bool,
    is_fg: bool,
) -> Color32 {
    match color {
        AnsiColor::Spec(c) => rgb(c),
        AnsiColor::Named(n) => {
            // Bold text in a basic colour is drawn in its bright variant, as xterm does
            let n = if bold_bright && is_fg && (n as usize) < 8 { NamedColor::from_u8(n as u8 + 8) } else { n };
            palette[n as usize].map(rgb).unwrap_or_else(|| named(n))
        }
        AnsiColor::Indexed(i) => palette[i as usize].map(rgb).unwrap_or_else(|| ansi256(i)),
    }
}

trait FromU8 {
    fn from_u8(v: u8) -> NamedColor;
}
impl FromU8 for NamedColor {
    fn from_u8(v: u8) -> NamedColor {
        use NamedColor::*;
        [Black, Red, Green, Yellow, Blue, Magenta, Cyan, White, BrightBlack, BrightRed, BrightGreen, BrightYellow, BrightBlue, BrightMagenta, BrightCyan, BrightWhite]
            [(v as usize).min(15)]
    }
}

// ---- Keyboard ----

fn modifier_param(m: Modifiers) -> u8 {
    1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8
}

/// The bytes a key press sends, or None for keys that only produce text events.
pub fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let csi = |final_byte: char, num: Option<u8>| -> Vec<u8> {
        let p = modifier_param(m);
        match (num, p) {
            (None, 1) => format!("\x1b[{final_byte}").into_bytes(),
            (None, p) => format!("\x1b[1;{p}{final_byte}").into_bytes(),
            (Some(n), 1) => format!("\x1b[{n}{final_byte}").into_bytes(),
            (Some(n), p) => format!("\x1b[{n};{p}{final_byte}").into_bytes(),
        }
    };
    let arrow = |c: char| -> Vec<u8> {
        if app_cursor && modifier_param(m) == 1 { format!("\x1bO{c}").into_bytes() } else { csi(c, None) }
    };

    Some(match key {
        Key::Enter => vec![b'\r'],
        Key::Backspace => if m.ctrl { vec![0x08] } else if m.alt { vec![0x1b, 0x7f] } else { vec![0x7f] },
        Key::Tab => if m.shift { b"\x1b[Z".to_vec() } else { vec![b'\t'] },
        Key::Escape => vec![0x1b],
        Key::ArrowUp => arrow('A'),
        Key::ArrowDown => arrow('B'),
        Key::ArrowRight => arrow('C'),
        Key::ArrowLeft => arrow('D'),
        Key::Home => if app_cursor && modifier_param(m) == 1 { b"\x1bOH".to_vec() } else { csi('H', None) },
        Key::End => if app_cursor && modifier_param(m) == 1 { b"\x1bOF".to_vec() } else { csi('F', None) },
        Key::PageUp => csi('~', Some(5)),
        Key::PageDown => csi('~', Some(6)),
        Key::Insert => csi('~', Some(2)),
        Key::Delete => csi('~', Some(3)),
        Key::F1 => if modifier_param(m) == 1 { b"\x1bOP".to_vec() } else { csi('P', None) },
        Key::F2 => if modifier_param(m) == 1 { b"\x1bOQ".to_vec() } else { csi('Q', None) },
        Key::F3 => if modifier_param(m) == 1 { b"\x1bOR".to_vec() } else { csi('R', None) },
        Key::F4 => if modifier_param(m) == 1 { b"\x1bOS".to_vec() } else { csi('S', None) },
        Key::F5 => csi('~', Some(15)),
        Key::F6 => csi('~', Some(17)),
        Key::F7 => csi('~', Some(18)),
        Key::F8 => csi('~', Some(19)),
        Key::F9 => csi('~', Some(20)),
        Key::F10 => csi('~', Some(21)),
        Key::F11 => csi('~', Some(23)),
        Key::F12 => csi('~', Some(24)),
        Key::Space if m.ctrl => vec![0],
        Key::OpenBracket if m.ctrl => vec![0x1b],
        Key::Backslash if m.ctrl => vec![0x1c],
        Key::CloseBracket if m.ctrl => vec![0x1d],
        Key::Minus if m.ctrl => vec![0x1f],
        _ => {
            let name = key.symbol_or_name();
            let mut chars = name.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            if !c.is_ascii_alphanumeric() {
                return None;
            }
            if m.ctrl && c.is_ascii_alphabetic() {
                // Ctrl+letter is a control code, with Alt as an ESC prefix
                let code = c.to_ascii_uppercase() as u8 & 0x1f;
                return Some(if m.alt { vec![0x1b, code] } else { vec![code] });
            }
            if m.alt {
                let c = if m.shift { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
                return Some(vec![0x1b, c as u8]);
            }
            return None;
        }
    })
}

// ---- Mouse reporting ----

fn mouse_report(mode: TermMode, button: u8, col: usize, row: usize, pressed: bool, m: Modifiers) -> Option<Vec<u8>> {
    let mut b = button;
    if m.shift {
        b += 4;
    }
    if m.alt {
        b += 8;
    }
    if m.ctrl {
        b += 16;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        Some(format!("\x1b[<{b};{};{}{end}", col + 1, row + 1).into_bytes())
    } else {
        // X10 encoding cannot address cells past 223 and has no per-button release
        if col >= 223 || row >= 223 {
            return None;
        }
        let b = if pressed { b } else { 3 };
        Some(vec![0x1b, b'[', b'M', 32 + b, 33 + col as u8, 33 + row as u8])
    }
}

// ---- The view ----

pub struct TerminalView {
    core: Arc<Core>,
    server: ServerConfig,
    session: Option<TerminalSession>,
    wake: Arc<dyn Fn() + Send + Sync>,
    password: String,
    drag_button: Option<u8>,
    selecting: bool,
    last_press: Option<(Instant, Point, u8)>,
    last_report: Option<(usize, usize)>,
    wheel_acc: f32,
}

#[derive(Clone, Copy)]
struct Metrics {
    cell: Vec2,
    origin: Pos2,
    cols: usize,
    rows: usize,
}

impl Metrics {
    fn cell_at(&self, pos: Pos2) -> (usize, usize, Side) {
        let rel = pos - self.origin;
        let col = (rel.x / self.cell.x).floor().max(0.0) as usize;
        let row = (rel.y / self.cell.y).floor().max(0.0) as usize;
        let side = if (rel.x / self.cell.x).fract() < 0.5 { Side::Left } else { Side::Right };
        (col.min(self.cols.saturating_sub(1)), row.min(self.rows.saturating_sub(1)), side)
    }
}

impl TerminalView {
    pub fn new(core: Arc<Core>, server: ServerConfig, ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        TerminalView {
            core,
            server,
            session: None,
            wake: Arc::new(move || ctx.request_repaint()),
            password: String::new(),
            drag_button: None,
            selecting: false,
            last_press: None,
            last_report: None,
            wheel_acc: 0.0,
        }
    }

    /// A view over a session that already exists (previews).
    pub fn with_session(core: Arc<Core>, server: ServerConfig, ctx: &egui::Context, session: TerminalSession) -> Self {
        let mut view = Self::new(core, server, ctx);
        view.session = Some(session);
        view
    }

    /// The text selected with the mouse, if any.
    pub fn selected_text(&self) -> Option<String> {
        self.session.as_ref()?.term.lock().unwrap().selection_to_string().filter(|s| !s.is_empty())
    }

    /// Replaces the server config (an edit took effect) without dropping a live session.
    pub fn set_server(&mut self, server: ServerConfig) {
        self.server = server;
    }

    fn start(&mut self, size: TerminalSize, password: Option<String>) {
        let mut server = self.server.clone();
        if let Some(p) = password {
            server.auth_type = AuthType::Password;
            server.password = Some(p);
        }
        self.session = Some(TerminalSession::start(&self.core, server, size, self.wake.clone()));
    }

    pub fn show(&mut self, ui: &mut egui::Ui, active: bool, allow_autofocus: bool) {
        let rect = ui.available_rect_before_wrap();
        let id = ui.scope_id().with("terminal");
        let response = ui.interact(rect, id, Sense::click_and_drag());
        ui.painter().rect_filled(rect, CornerRadius::ZERO, TERM_BG);

        let font = FontId::monospace(FONT_SIZE);
        let cell_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M')).max(1.0);
        let cell = Vec2::new(cell_w, (FONT_SIZE * LINE_HEIGHT).round());
        // A session that ended after printing something says so in a bar below its text
        let ended = self
            .session
            .as_ref()
            .is_some_and(|s| matches!(s.status(), TermStatus::Closed | TermStatus::Failed { .. }) && s.has_output());
        let whole = rect;
        let rect = if ended { rect.with_max_y((rect.bottom() - ENDED_BAR_H).max(rect.top())) } else { rect };
        let inner = rect.shrink2(Vec2::new(PAD, 4.0));
        let cols = (inner.width() / cell.x).floor().max(2.0) as usize;
        let rows = (inner.height() / cell.y).floor().max(2.0) as usize;
        let size = TerminalSize { cols: cols as u16, rows: rows as u16 };
        let metrics = Metrics { cell, origin: inner.min, cols, rows };

        // Measured before connecting: the pty gets the right size from the first byte
        if self.session.is_none() {
            self.start(size, None);
        }
        let session = self.session.as_ref().unwrap();
        if ended {
            session.resize_ended(size);
        } else {
            session.resize(size);
        }

        let status = session.status();
        if !active || !allow_autofocus {
            // Typing goes where the accent is, or into the dialog on top. Holding on to
            // the keyboard would send it, Enter included, to a shell nobody is looking at.
            response.surrender_focus();
        } else if response.clicked() || response.drag_started() || !ui.memory(|m| m.focused().is_some()) {
            response.request_focus();
        }
        let focused = response.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
        }

        let term = session.term.clone();
        // What a finished session printed can still be scrolled, selected and copied
        if ended || matches!(status, TermStatus::Connected) {
            self.handle_input(ui, &response, &metrics, &term, focused);
        }
        self.paint(ui, rect, &term, &metrics, &font, focused);

        match status {
            TermStatus::Connected => {}
            other if ended => self.ended_bar(ui, whole.with_min_y(rect.bottom()), other, size),
            other => self.overlay(ui, rect, other, size),
        }
    }

    fn handle_input(&mut self, ui: &egui::Ui, response: &egui::Response, mt: &Metrics, term: &SharedTerm, focused: bool) {
        let Some(session) = self.session.as_ref() else { return };
        let events = ui.input(|i| i.events.clone());
        let mut mode = *term.lock().unwrap().mode();
        if session.status() != TermStatus::Connected {
            // Nobody is left to take the mouse, whatever the last program asked for
            mode -= TermMode::MOUSE_MODE | TermMode::ALTERNATE_SCROLL;
        }
        let hovered = response.hovered() || self.selecting || self.drag_button.is_some();
        let area = response.rect;

        // The last key pressed with Alt, and whether it has been sent
        let mut alt_key: Option<(Key, bool)> = None;
        for (i, event) in events.iter().cloned().enumerate() {
            match event {
                Event::Key { key, pressed: true, modifiers, repeat: _, .. } if focused => {
                    // App shortcut (open the companion view) is handled by the app; the
                    // shell must never see it as a plain Ctrl+E.
                    if modifiers.command && modifiers.shift && key == Key::E {
                        continue;
                    }
                    // Clipboard: Ctrl+Shift+C copies, plain Ctrl+C still sends SIGINT
                    if key == Key::C && modifiers.shift && (modifiers.ctrl || modifiers.mac_cmd) {
                        if let Some(text) = term.lock().unwrap().selection_to_string() {
                            ui.ctx().copy_text(text);
                        }
                        continue;
                    }
                    if key == Key::C && modifiers.mac_cmd {
                        if let Some(text) = term.lock().unwrap().selection_to_string() {
                            ui.ctx().copy_text(text);
                        }
                        continue;
                    }
                    // Ctrl+Shift+V is not a paste command to egui (only Ctrl+V is, and it arrives as
                    // Event::Paste), so it comes as a plain key press and the clipboard is read here.
                    if key == Key::V && modifiers.ctrl && modifiers.shift {
                        if let Some(text) = clipboard_text() {
                            term.lock().unwrap().scroll_display(Scroll::Bottom);
                            session.input(paste_bytes(&text, mode.contains(TermMode::BRACKETED_PASTE)));
                        }
                        continue;
                    }
                    if key == Key::V && modifiers.mac_cmd {
                        continue; // arrives as Event::Paste
                    }
                    let mut bytes = key_bytes(key, modifiers, mode.contains(TermMode::APP_CURSOR));
                    if modifiers.alt {
                        // On many Mac layouts Option is how @ [ ] { } | \ ~ are typed at all
                        if matches!(events.get(i + 1), Some(Event::Text(t)) if types_a_symbol(t)) {
                            bytes = None;
                        }
                        alt_key = Some((key, bytes.is_some()));
                    }
                    if let Some(bytes) = bytes {
                        term.lock().unwrap().scroll_display(Scroll::Bottom);
                        session.input(bytes);
                    }
                }
                // egui turns Ctrl+C / Ctrl+X into Copy / Cut events and sends no key press
                // for them, so the shell would never get its interrupt. Plain Ctrl+C is
                // SIGINT; Ctrl+Shift+C (and Cmd+C on a Mac) is the clipboard.
                Event::Copy | Event::Cut if focused => {
                    let m = ui.input(|i| i.modifiers);
                    let is_cut = matches!(event, Event::Cut);
                    if m.ctrl && !m.shift && !m.mac_cmd && !insert_is_down() {
                        term.lock().unwrap().scroll_display(Scroll::Bottom);
                        session.input(vec![if is_cut { 0x18 } else { 0x03 }]);
                    } else if !is_cut {
                        if let Some(text) = term.lock().unwrap().selection_to_string() {
                            ui.ctx().copy_text(text);
                        }
                    }
                }
                Event::Text(text) if focused => {
                    let bytes = if ui.input(|i| i.modifiers.alt) {
                        match alt_key.take() {
                            // Alt+letter went out as a key event with an ESC prefix; the
                            // text that comes with it must not be sent a second time.
                            Some((_, true)) => continue,
                            key => alt_text(key.map(|(k, _)| k), &text),
                        }
                    } else {
                        text.into_bytes()
                    };
                    term.lock().unwrap().scroll_display(Scroll::Bottom);
                    session.input(bytes);
                }
                // Pasted through the terminal rather than written raw to the session.
                // When the remote shell asked for bracketed paste the text is wrapped,
                // which is what makes it drop a multi-line block onto the prompt as one
                // block to run with Enter. Sent raw, every line runs the moment it arrives.
                Event::Paste(text) if focused => {
                    let bytes = paste_bytes(&text, mode.contains(TermMode::BRACKETED_PASTE));
                    term.lock().unwrap().scroll_display(Scroll::Bottom);
                    session.input(bytes);
                }
                Event::MouseWheel { unit, delta, modifiers, .. } if hovered => {
                    let lines = match unit {
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Point => delta.y / mt.cell.y,
                        MouseWheelUnit::Page => delta.y * mt.rows as f32,
                    };
                    self.wheel_acc += lines;
                    let whole = self.wheel_acc.trunc() as i32;
                    if whole == 0 {
                        continue;
                    }
                    self.wheel_acc -= whole as f32;
                    let pos = ui.input(|i| i.pointer.latest_pos()).unwrap_or(area.center());
                    let (col, row, _) = mt.cell_at(pos);
                    if mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift {
                        let button = if whole > 0 { 64 } else { 65 };
                        for _ in 0..whole.abs() {
                            if let Some(b) = mouse_report(mode, button, col, row, true, modifiers) {
                                session.input(b);
                            }
                        }
                    } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
                        let seq: &[u8] = match (whole > 0, mode.contains(TermMode::APP_CURSOR)) {
                            (true, true) => b"\x1bOA",
                            (true, false) => b"\x1b[A",
                            (false, true) => b"\x1bOB",
                            (false, false) => b"\x1b[B",
                        };
                        for _ in 0..whole.abs() {
                            session.input(seq);
                        }
                    } else {
                        term.lock().unwrap().scroll_display(Scroll::Delta(whole));
                    }
                }
                Event::PointerButton { pos, button, pressed, modifiers } => {
                    if pressed && !press_is_ours(response, pos) {
                        continue;
                    }
                    let (col, row, side) = mt.cell_at(pos);
                    let reporting = mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift;
                    let code = match button {
                        PointerButton::Primary => 0,
                        PointerButton::Middle => 1,
                        PointerButton::Secondary => 2,
                        _ => continue,
                    };
                    // A release belongs to whatever its press started. Shift, or the
                    // program's wish for the mouse, may have changed in between.
                    let reported = if pressed { reporting } else { self.drag_button == Some(code) };
                    if reported {
                        self.drag_button = pressed.then_some(code);
                        if let Some(b) = mouse_report(mode, code, col, row, pressed, modifiers) {
                            session.input(b);
                        }
                        continue;
                    }
                    if button != PointerButton::Primary || (!pressed && !self.selecting) {
                        continue;
                    }
                    let mut t = term.lock().unwrap();
                    let display_offset = t.grid().display_offset() as i32;
                    let point = Point::new(Line(row as i32 - display_offset), Column(col));
                    if pressed {
                        let now = Instant::now();
                        let count = match self.last_press {
                            Some((at, p, n)) if now.duration_since(at) < Duration::from_millis(400) && p == point => (n % 3) + 1,
                            _ => 1,
                        };
                        self.last_press = Some((now, point, count));
                        let ty = match count {
                            2 => SelectionType::Semantic,
                            3 => SelectionType::Lines,
                            _ if modifiers.alt => SelectionType::Block,
                            _ => SelectionType::Simple,
                        };
                        t.selection = Some(Selection::new(ty, point, side));
                        self.selecting = true;
                    } else {
                        self.selecting = false;
                        // A click without a drag is not a selection
                        if let Some(sel) = &t.selection {
                            if sel.is_empty() {
                                t.selection = None;
                            }
                        }
                    }
                }
                Event::PointerMoved(pos) => {
                    let (col, row, side) = mt.cell_at(pos);
                    if let Some(code) = self.drag_button {
                        if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) && self.last_report != Some((col, row)) {
                            self.last_report = Some((col, row));
                            if let Some(b) = mouse_report(mode, code + 32, col, row, true, Modifiers::NONE) {
                                session.input(b);
                            }
                        }
                    } else if self.selecting {
                        let mut t = term.lock().unwrap();
                        let display_offset = t.grid().display_offset() as i32;
                        let point = Point::new(Line(row as i32 - display_offset), Column(col));
                        if let Some(sel) = &mut t.selection {
                            sel.update(point, side);
                        }
                        // Dragging past an edge scrolls the history under the selection
                        let top = mt.origin.y;
                        let bottom = mt.origin.y + mt.rows as f32 * mt.cell.y;
                        if pos.y < top {
                            t.scroll_display(Scroll::Delta(1));
                        } else if pos.y > bottom {
                            t.scroll_display(Scroll::Delta(-1));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn paint(&mut self, ui: &mut egui::Ui, rect: Rect, term: &SharedTerm, mt: &Metrics, font: &FontId, focused: bool) {
        struct Cell {
            col: usize,
            row: usize,
            ch: char,
            extra: Vec<char>,
            fg: Color32,
            bg: Option<Color32>,
            flags: Flags,
            selected: bool,
        }

        let (cells, cursor, show_cursor, scroll_info) = {
            let t = term.lock().unwrap();
            let content = t.renderable_content();
            let offset = content.display_offset as i32;
            let selection = content.selection;
            let mut cells = Vec::with_capacity(mt.cols * mt.rows);
            for indexed in content.display_iter {
                let row = indexed.point.line.0 + offset;
                if row < 0 || row as usize >= mt.rows || indexed.point.column.0 >= mt.cols {
                    continue;
                }
                let c = indexed.cell;
                if c.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let bold = c.flags.contains(Flags::BOLD);
                let mut fg = resolve(c.fg, content.colors, bold, true);
                let mut bg = resolve(c.bg, content.colors, false, false);
                if c.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if c.flags.contains(Flags::DIM) {
                    fg = dim(fg);
                }
                let default_bg = matches!(c.bg, AnsiColor::Named(NamedColor::Background)) && !c.flags.contains(Flags::INVERSE);
                cells.push(Cell {
                    col: indexed.point.column.0,
                    row: row as usize,
                    ch: if c.flags.contains(Flags::HIDDEN) { ' ' } else { c.c },
                    extra: c.zerowidth().map(|z| z.to_vec()).unwrap_or_default(),
                    fg,
                    bg: if default_bg { None } else { Some(bg) },
                    flags: c.flags,
                    selected: selection.is_some_and(|s| s.contains(indexed.point)),
                });
            }
            let cursor_row = content.cursor.point.line.0 + offset;
            let history = t.total_lines().saturating_sub(t.screen_lines());
            (
                cells,
                (content.cursor.point.column.0, cursor_row, content.cursor.shape),
                t.mode().contains(TermMode::SHOW_CURSOR) && content.display_offset == 0,
                (history, content.display_offset),
            )
        };

        let painter = ui.painter_at(rect);
        let origin = mt.origin;
        let at = |col: usize, row: usize| Pos2::new(origin.x + col as f32 * mt.cell.x, origin.y + row as f32 * mt.cell.y);

        // Backgrounds, merged along the row
        let mut i = 0;
        while i < cells.len() {
            let c = &cells[i];
            let wide = c.flags.contains(Flags::WIDE_CHAR);
            let width = if wide { 2 } else { 1 };
            let paint_bg = c.bg;
            if let Some(bg) = paint_bg {
                let r = Rect::from_min_size(at(c.col, c.row), Vec2::new(mt.cell.x * width as f32, mt.cell.y));
                painter.rect_filled(r, CornerRadius::ZERO, bg);
            }
            if c.selected {
                let r = Rect::from_min_size(at(c.col, c.row), Vec2::new(mt.cell.x * width as f32, mt.cell.y));
                painter.rect_filled(r, CornerRadius::ZERO, with_alpha(ACCENT, 72));
            }
            i += 1;
        }

        // Text. Runs of plain ASCII with one style are laid out as a single galley; anything
        // else is placed glyph by glyph on the grid, so a character that comes from another
        // font — with another advance — cannot push the rest of the row off the columns.
        let bold_offset = Vec2::new(0.6, 0.0);
        let underlined = Flags::UNDERLINE | Flags::DOUBLE_UNDERLINE | Flags::UNDERCURL;
        let style_of = |c: &Cell| (c.fg, c.flags & (Flags::BOLD | underlined | Flags::STRIKEOUT));
        let draw_run = |start_col: usize, row: usize, text: &str, c: &Cell| {
            let trimmed = text.trim_end();
            if trimmed.is_empty() {
                return;
            }
            let pos = at(start_col, row);
            let galley = painter.layout_no_wrap(trimmed.to_string(), font.clone(), c.fg);
            let y = pos.y + (mt.cell.y - galley.size().y) / 2.0;
            painter.galley(Pos2::new(pos.x, y), galley.clone(), c.fg);
            if c.flags.contains(Flags::BOLD) {
                painter.galley(Pos2::new(pos.x, y) + bold_offset, galley, c.fg);
            }
        };

        let mut run = String::new();
        let mut run_start = 0usize;
        let mut run_row = usize::MAX;
        let mut run_last: Option<usize> = None;
        for (i, c) in cells.iter().enumerate() {
            let width = if c.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            let simple = c.extra.is_empty() && (' '..='~').contains(&c.ch);

            // A run ends at a new row, a gap, or a change of style
            let continues = simple
                && run_last.is_some_and(|l| {
                    let p = &cells[l];
                    p.row == c.row && p.col + 1 == c.col && style_of(p) == style_of(c)
                });
            if !continues {
                if let Some(l) = run_last.take() {
                    draw_run(run_start, run_row, &run, &cells[l]);
                }
                run.clear();
            }
            if simple {
                if run_last.is_none() {
                    run_start = c.col;
                    run_row = c.row;
                }
                run.push(c.ch);
                run_last = Some(i);
            } else if c.ch != ' ' {
                let rect = Rect::from_min_size(at(c.col, c.row), Vec2::new(mt.cell.x * width as f32, mt.cell.y));
                if !draw_special(&painter, rect, c.ch, c.fg) {
                    let mut text = String::from(c.ch);
                    text.extend(c.extra.iter());
                    let galley = painter.layout_no_wrap(text, font.clone(), c.fg);
                    let pos = Pos2::new(
                        rect.left() + (rect.width() - galley.size().x).max(0.0) / 2.0,
                        rect.top() + (mt.cell.y - galley.size().y) / 2.0,
                    );
                    painter.galley(pos, galley.clone(), c.fg);
                    if c.flags.contains(Flags::BOLD) {
                        painter.galley(pos + bold_offset, galley, c.fg);
                    }
                }
            }

            if c.flags.intersects(underlined) {
                let y = at(0, c.row).y + mt.cell.y - 2.0;
                painter.line_segment([Pos2::new(at(c.col, c.row).x, y), Pos2::new(at(c.col + width, c.row).x, y)], Stroke::new(1.0, c.fg));
            }
            if c.flags.contains(Flags::STRIKEOUT) {
                let y = at(0, c.row).y + mt.cell.y / 2.0;
                painter.line_segment([Pos2::new(at(c.col, c.row).x, y), Pos2::new(at(c.col + width, c.row).x, y)], Stroke::new(1.0, c.fg));
            }
        }
        if let Some(l) = run_last.take() {
            draw_run(run_start, run_row, &run, &cells[l]);
        }

        // Cursor
        if show_cursor && cursor.1 >= 0 && (cursor.1 as usize) < mt.rows {
            let blink_on = {
                let t = ui.input(|i| i.time);
                (t % 1.06) < 0.53
            };
            if focused {
                ui.ctx().request_repaint_after(Duration::from_millis(530));
            }
            let pos = at(cursor.0, cursor.1 as usize);
            let block = Rect::from_min_size(pos, mt.cell);
            if !focused {
                painter.rect_stroke(block, CornerRadius::ZERO, Stroke::new(1.0, CURSOR), StrokeKind::Inside);
            } else if blink_on {
                use alacritty_terminal::vte::ansi::CursorShape;
                match cursor.2 {
                    CursorShape::Block => {
                        painter.rect_filled(block, CornerRadius::ZERO, with_alpha(CURSOR, 200));
                        if let Some(cell) = cells.iter().find(|c| c.col == cursor.0 && c.row == cursor.1 as usize) {
                            if cell.ch != ' ' {
                                painter.text(pos, Align2::LEFT_TOP, cell.ch, font.clone(), TERM_BG);
                            }
                        }
                    }
                    CursorShape::Underline => {
                        painter.rect_filled(Rect::from_min_size(pos + Vec2::new(0.0, mt.cell.y - 2.0), Vec2::new(mt.cell.x, 2.0)), CornerRadius::ZERO, CURSOR);
                    }
                    CursorShape::HollowBlock => {
                        painter.rect_stroke(block, CornerRadius::ZERO, Stroke::new(1.0, CURSOR), StrokeKind::Inside);
                    }
                    _ => {
                        painter.rect_filled(Rect::from_min_size(pos, Vec2::new(2.0, mt.cell.y)), CornerRadius::ZERO, CURSOR);
                    }
                }
            }
        }

        // A thin scroll indicator while looking at history
        let (history, offset) = scroll_info;
        if history > 0 && offset > 0 {
            let total = (history + mt.rows) as f32;
            let h = (rect.height() * mt.rows as f32 / total).max(18.0);
            let y = rect.top() + (rect.height() - h) * (1.0 - offset as f32 / history as f32);
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(rect.right() - 5.0, y), Vec2::new(3.0, h)),
                CornerRadius::same(2),
                with_alpha(TEXT_MID, 120),
            );
        }
    }

    /// Under the text of a session that ended: what happened, and the way back.
    fn ended_bar(&mut self, ui: &mut egui::Ui, bar: Rect, status: TermStatus, size: TerminalSize) {
        ui.painter().rect_filled(bar, CornerRadius::ZERO, BG3);
        ui.painter().hline(bar.x_range(), bar.top() + 0.5, Stroke::new(1.0, BORDER));
        let mut again = false;
        ui.scope_builder(UiBuilder::new().max_rect(bar.shrink2(Vec2::new(12.0, 8.0))), |ui| {
            footer(ui, |ui| {
                again = ui.button("Reconnect").clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let text = match &status {
                        TermStatus::Failed { message, .. } => egui::RichText::new(format!("Connection lost: {message}")).color(RED),
                        _ => egui::RichText::new("Session closed").color(TEXT_MID),
                    };
                    ui.add(egui::Label::new(text).truncate());
                });
            });
        });
        if again {
            self.start(size, None);
        }
    }

    fn overlay(&mut self, ui: &mut egui::Ui, rect: Rect, status: TermStatus, size: TerminalSize) {
        let card = Rect::from_center_size(rect.center(), Vec2::new(380.0_f32.min(rect.width() - 24.0), 0.0));
        let proxy = self.session.as_ref().and_then(|s| s.proxy.lock().unwrap().clone());
        let mut restart: Option<Option<String>> = None;

        ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_max(card.min - Vec2::new(0.0, 80.0), card.max + Vec2::new(0.0, 80.0))), |ui| {
            ui.vertical_centered(|ui| match &status {
                TermStatus::Connecting => {
                    ui.add_space(60.0);
                    ui.spinner();
                    ui.label(egui::RichText::new(format!("Connecting to {}…", self.server.host)).color(TEXT_MID));
                    if let Some(p) = &proxy {
                        ui.label(egui::RichText::new(format!("via proxy {p}")).color(TEXT_DIM).size(FONT_META));
                    }
                }
                TermStatus::Closed => {
                    ui.add_space(60.0);
                    ui.label(egui::RichText::new("Session closed").color(TEXT_MID));
                    if ui.button("Reconnect").clicked() {
                        restart = Some(None);
                    }
                }
                TermStatus::Failed { message, auth, host_key } => {
                    ui.add_space(30.0);
                    ui.label(egui::RichText::new(if *host_key { "Host key not trusted" } else if *auth { "Authentication failed" } else { "Connection failed" }).color(RED).strong());
                    ui.label(egui::RichText::new(message).color(TEXT_MID).size(FONT_META));
                    if let Some(p) = &proxy {
                        ui.label(egui::RichText::new(format!("via proxy {p}")).color(TEXT_DIM).size(FONT_META));
                    }
                    ui.add_space(8.0);
                    if *auth {
                        ui.label(egui::RichText::new("Try a password:").color(TEXT_DIM).size(FONT_META));
                        let edit = ui.add(egui::TextEdit::singleline(&mut self.password).password(true).desired_width(220.0));
                        let go = ui.button("Retry with password").clicked()
                            || (edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                        if go && !self.password.is_empty() {
                            restart = Some(Some(std::mem::take(&mut self.password)));
                        }
                    } else if ui.button("Retry").clicked() {
                        restart = Some(None);
                    }
                }
                TermStatus::Connected => {}
            });
        });

        if let Some(password) = restart {
            self.start(size, password);
        }
    }
}

/// The bar under the text of a session that ended.
const ENDED_BAR_H: f32 = 44.0;

/// Whether a button pressed at `pos` is the terminal's to act on. Being inside
/// its rectangle is not enough: the events are read raw, so a press on something
/// drawn over the terminal — a transfer card, a menu, a dialog — arrives here
/// too, and dragging that thing would select the text underneath.
fn press_is_ours(response: &egui::Response, pos: Pos2) -> bool {
    response.rect.contains(pos) && response.contains_pointer()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Modifiers {
        Modifiers::NONE
    }

    /// A terminal filling the window with a card over part of it, put on screen
    /// the way the transfer cards are: would a press at `at` be the terminal's?
    fn press_reaches_the_terminal(at: Pos2) -> bool {
        let ctx = egui::Context::default();
        let mut ours = false;
        // The first frame only lays things out; hits are tested against it afterwards
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                events: vec![Event::PointerMoved(at)],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let response = ui.interact(ui.max_rect(), ui.id().with("terminal"), Sense::click_and_drag());
                egui::Area::new(egui::Id::new("card"))
                    .current_pos(Pos2::new(500.0, 400.0))
                    .movable(true)
                    .order(egui::Order::Foreground)
                    .show(ui.ctx(), |ui| {
                        ui.allocate_space(Vec2::new(200.0, 100.0));
                    });
                ours = press_is_ours(&response, at);
            });
            out.textures_delta.clear();
        }
        ours
    }

    #[test]
    fn a_press_on_a_card_over_the_terminal_is_not_the_terminals() {
        assert!(press_reaches_the_terminal(Pos2::new(100.0, 100.0)));
        // On the card: dragging it must not select the text underneath
        assert!(!press_reaches_the_terminal(Pos2::new(600.0, 450.0)));
        // Right beside it the terminal is itself again
        assert!(press_reaches_the_terminal(Pos2::new(480.0, 450.0)));
    }

    #[test]
    fn plain_keys() {
        assert_eq!(key_bytes(Key::Enter, none(), false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(Key::Backspace, none(), false), Some(vec![0x7f]));
        assert_eq!(key_bytes(Key::Tab, Modifiers::SHIFT, false), Some(b"\x1b[Z".to_vec()));
        assert_eq!(key_bytes(Key::A, none(), false), None, "printable keys arrive as text");
    }

    #[test]
    fn arrows_follow_the_cursor_mode() {
        assert_eq!(key_bytes(Key::ArrowUp, none(), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(Key::ArrowUp, none(), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(key_bytes(Key::ArrowRight, Modifiers::CTRL, true), Some(b"\x1b[1;5C".to_vec()));
    }

    #[test]
    fn control_and_alt_letters() {
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL, false), Some(vec![3]));
        assert_eq!(key_bytes(Key::D, Modifiers::CTRL, false), Some(vec![4]));
        assert_eq!(key_bytes(Key::B, Modifiers::ALT, false), Some(vec![0x1b, b'b']));
        assert_eq!(key_bytes(Key::Space, Modifiers::CTRL, false), Some(vec![0]));
    }

    #[test]
    fn function_and_editing_keys() {
        assert_eq!(key_bytes(Key::F1, none(), false), Some(b"\x1bOP".to_vec()));
        assert_eq!(key_bytes(Key::F5, none(), false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(key_bytes(Key::Delete, none(), false), Some(b"\x1b[3~".to_vec()));
        assert_eq!(key_bytes(Key::PageUp, none(), false), Some(b"\x1b[5~".to_vec()));
    }

    #[test]
    fn colour_cube() {
        assert_eq!(ansi256(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(ansi256(196), Color32::from_rgb(255, 0, 0));
        assert_eq!(ansi256(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(ansi256(232), Color32::from_rgb(8, 8, 8));
    }

    #[test]
    fn mouse_reports() {
        let sgr = TermMode::SGR_MOUSE;
        assert_eq!(mouse_report(sgr, 0, 4, 2, true, none()), Some(b"\x1b[<0;5;3M".to_vec()));
        assert_eq!(mouse_report(sgr, 0, 4, 2, false, none()), Some(b"\x1b[<0;5;3m".to_vec()));
        assert_eq!(mouse_report(TermMode::NONE, 0, 0, 0, true, none()), Some(vec![0x1b, b'[', b'M', 32, 33, 33]));
        assert_eq!(mouse_report(TermMode::NONE, 0, 300, 0, true, none()), None);
    }
}

/// What a paste sends: line breaks become CR, and when the remote shell asked for bracketed
/// paste the block is wrapped so it lands on the prompt instead of running line by line.
///
/// Wrapped text carries no control characters. Copied from a web page it can hold an
/// `ESC [201~` nobody saw, which would end the paste early and run the rest of it.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let mut body = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        body.retain(|c| !c.is_control() || c == '\r' || c == '\t');
    }
    if bracketed { format!("\x1b[200~{body}\x1b[201~").into_bytes() } else { body.into_bytes() }
}

/// Text typed with Option that is a symbol of its own (`@` on a German Mac), as opposed
/// to the ornament that comes with a letter (`∫` for Option+B), which means Alt+B.
fn types_a_symbol(text: &str) -> bool {
    cfg!(target_os = "macos") && text.chars().all(|c| c.is_ascii_graphic()) && !text.is_empty()
}

/// What a key typed with Alt sends when it has no code of its own: Alt+. and the like.
fn alt_text(key: Option<Key>, text: &str) -> Vec<u8> {
    if types_a_symbol(text) {
        return text.as_bytes().to_vec();
    }
    // Option+. gives ≥ on a Mac; what is meant is the key
    let typed = match key.map(|k| k.symbol_or_name()) {
        Some(k) if cfg!(target_os = "macos") && k.len() == 1 => k,
        _ => text,
    };
    [b"\x1b", typed.as_bytes()].concat()
}

/// Whether a copy was asked for with Ctrl+Insert, which arrives as the very same event
/// as Ctrl+C — and that one has to interrupt.
#[cfg(windows)]
fn insert_is_down() -> bool {
    const VK_INSERT: i32 = 0x2D;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetKeyState(key: i32) -> i16;
    }
    // SAFETY: only reads the state of a key
    unsafe { GetKeyState(VK_INSERT) < 0 }
}

#[cfg(not(windows))]
fn insert_is_down() -> bool {
    false
}

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok().filter(|t| !t.is_empty())
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    #[test]
    fn paste_is_normalised_and_wrapped_on_request() {
        assert_eq!(paste_bytes("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(paste_bytes("ls\npwd", true), b"\x1b[200~ls\rpwd\x1b[201~");
    }

    #[test]
    fn a_paste_cannot_end_itself_early() {
        let hidden = "echo hi\x1b[201~\nrm -rf x\n\x03";
        assert_eq!(paste_bytes(hidden, true), b"\x1b[200~echo hi[201~\rrm -rf x\r\x1b[201~");
        assert_eq!(paste_bytes("a\tb — ж", true), "\x1b[200~a\tb — ж\x1b[201~".as_bytes());
    }

    #[test]
    fn alt_with_a_symbol_is_sent() {
        if !cfg!(target_os = "macos") {
            assert_eq!(alt_text(Some(Key::Period), "."), b"\x1b.");
        } else {
            assert_eq!(alt_text(Some(Key::Period), "≥"), b"\x1b.");
            assert_eq!(alt_text(Some(Key::L), "@"), b"@");
        }
    }
}
