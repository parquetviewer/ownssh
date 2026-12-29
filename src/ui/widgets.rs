//! The pieces every screen is put together from: dialogs, buttons, field labels,
//! progress bars and the server's tag. See DESIGN.md for the values and the reasons.

use super::theme::*;
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Id, Layout, Pos2, Rect, RichText, Sense, Shape, Stroke, Vec2};

/// A window in the middle of the screen, with what is behind it dimmed.
pub struct Dialog {
    title: String,
    title_color: Color32,
    id: Id,
    width: f32,
    order: egui::Order,
}

impl Dialog {
    pub fn new(title: impl Into<String>, width: f32) -> Dialog {
        let title = title.into();
        Dialog { id: Id::new(("dialog", &title)), title, title_color: TEXT, width, order: egui::Order::Middle }
    }

    /// For dialogs several panes can have open at once.
    pub fn id(mut self, id: Id) -> Dialog {
        self.id = id;
        self
    }

    pub fn title_color(mut self, color: Color32) -> Dialog {
        self.title_color = color;
        self
    }

    /// Above everything else, other dialogs included.
    pub fn foreground(mut self) -> Dialog {
        self.order = egui::Order::Foreground;
        self
    }

    pub fn show(self, ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui)) {
        let screen = ctx.content_rect();
        // Takes the clicks that miss the dialog: what is dimmed must not answer them,
        // least of all change the folder a question about deleting was asked in
        let scrim = egui::Area::new(self.id.with("scrim")).order(self.order).fixed_pos(screen.min).show(ctx, |ui| {
            ui.painter().rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(120));
            ui.allocate_rect(screen, egui::Sense::click_and_drag());
        });
        // A click brings an area to the front; the dialog has to stay in front of its scrim
        ctx.set_sublayer(scrim.response.layer_id, egui::LayerId::new(self.order, self.id));
        egui::Window::new(&self.title)
            .id(self.id)
            .title_bar(false)
            .resizable(false)
            .order(self.order)
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(20)))
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(self.width);
                ui.label(RichText::new(&self.title).size(FONT_TITLE).color(self.title_color));
                ui.add_space(12.0);
                add(ui);
            });
    }
}

/// The one thing a screen is for. Off-white rather than coloured, so the accent
/// stays free to mean "selected" and "in progress".
pub fn primary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(BG)).fill(TEXT).stroke(Stroke::NONE)
}

/// For what cannot be undone.
pub fn danger(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(BG)).fill(RED).stroke(Stroke::NONE)
}

pub fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(FONT_META).color(TEXT_MID));
}

/// The heading of a group of settings inside a dialog.
pub fn section(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(TEXT));
}

/// A line that explains what is above it.
pub fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(FONT_META).color(TEXT_DIM));
}

/// Between one field and the next.
pub fn gap(ui: &mut egui::Ui) {
    ui.add_space(8.0);
}

/// Between groups of fields: a hairline with room around it.
pub fn divider(ui: &mut egui::Ui) {
    ui.add_space(12.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::ZERO, BORDER);
    ui.add_space(12.0);
}

/// A row of buttons laid out from the right, one line tall — `with_layout` alone
/// would take all the height left in the window and push the rest down.
pub fn footer<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let size = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), add).inner
}

/// How far along something is, `at` from 0 to 1.
pub fn paint_bar(painter: &egui::Painter, r: Rect, at: f32, color: Color32) {
    painter.rect_filled(r, CornerRadius::same(2), SURFACE2);
    if at > 0.0 {
        let done = Rect::from_min_size(r.min, Vec2::new(r.width() * at.clamp(0.0, 1.0), r.height()));
        painter.rect_filled(done, CornerRadius::same(2), color);
    }
}

/// The label on the cable: a small tag in the server's own colour. It is the same
/// in the list, on tabs and on transfers, so production is never taken for staging.
pub fn paint_tag(painter: &egui::Painter, center: Pos2, color: Color32) {
    let r = Rect::from_center_size(center, Vec2::new(8.0, 12.0));
    let cut = 2.5;
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(r.left() + cut, r.top()),
            Pos2::new(r.right() - cut, r.top()),
            Pos2::new(r.right(), r.top() + cut),
            r.right_bottom(),
            r.left_bottom(),
            Pos2::new(r.left(), r.top() + cut),
        ],
        color,
        Stroke::NONE,
    ));
    painter.circle_filled(Pos2::new(r.center().x, r.top() + 3.75), 1.4, BG2);
}

/// The app's mark: the prompt from its icon, on a flat tile.
pub fn paint_mark(painter: &egui::Painter, r: Rect) {
    painter.rect_filled(r, CornerRadius::same(6), ACCENT);
    let p = |x: f32, y: f32| r.min + Vec2::new(x, y) / 24.0 * r.width();
    let stroke = Stroke::new(r.width() / 24.0 * 2.0, ON_ACCENT);
    painter.add(Shape::line(vec![p(6.5, 7.5), p(11.5, 12.0), p(6.5, 16.5)], stroke));
    painter.line_segment([p(13.0, 16.5), p(17.5, 16.5)], stroke);
}
