//! The server list: search, cards, and the buttons that open things.

use super::theme::*;
use super::widgets::*;
use super::server_order::ServerOrder;
use crate::types::ServerConfig;
use eframe::egui::{self, Align, FontId, Layout, PointerButton, RichText, Sense, Vec2};

/// Dragged from the list onto a pane to open a terminal there.
#[derive(Clone)]
pub struct ServerDrag {
    pub server_id: String,
}

pub enum SidebarAction {
    OpenTerminal(String),
    OpenSftp(String),
    Edit(String),
    Delete(String),
    NewServer,
    OpenLocal,
    OpenSync,
    OpenSettings,
    TogglePin(String),
}

#[derive(Default)]
pub struct SidebarState {
    pub search: String,
    /// The server of the tab in front, marked in the list.
    pub current: Option<String>,
}

/// Search that guesses what you mean: an IP, user@host, :port, or plain text.
pub fn smart_filter<'a>(servers: &'a [ServerConfig], query: &str) -> Vec<&'a ServerConfig> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return servers.iter().collect();
    }
    if q.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return servers.iter().filter(|s| s.host.contains(&q)).collect();
    }
    if let Some((user, host)) = q.split_once('@') {
        return servers
            .iter()
            .filter(|s| s.username.to_lowercase().contains(user) && s.host.to_lowercase().contains(host))
            .collect();
    }
    if let Some(port) = q.strip_prefix(':') {
        return servers.iter().filter(|s| s.port.to_string().contains(port)).collect();
    }
    servers
        .iter()
        .filter(|s| {
            s.name.to_lowercase().contains(&q)
                || s.host.to_lowercase().contains(&q)
                || s.group.as_deref().unwrap_or("").to_lowercase().contains(&q)
                || s.username.to_lowercase().contains(&q)
        })
        .collect()
}

fn search_hint(query: &str) -> Option<&'static str> {
    let q = query.trim();
    if q.is_empty() {
        None
    } else if q.chars().all(|c| c.is_ascii_digit() || c == '.') {
        Some("searching by IP")
    } else if q.contains('@') {
        Some("searching by user@host")
    } else if q.starts_with(':') {
        Some("searching by port")
    } else {
        Some("searching by name")
    }
}

/// Wider than this the list turns into a grid of tiles, as in the Electron build.
const GRID_FROM: f32 = 380.0;

/// A line of text with the part matching `query` picked out, painted rather than
/// added as a label: a label can be selected with the mouse, and then it takes
/// the click that was meant for the card.
fn paint_highlighted(painter: &egui::Painter, pos: egui::Pos2, text: &str, query: &str, base: egui::Color32, size: f32) {
    let q = query.trim().to_lowercase();
    let lower = text.to_lowercase();
    let font = FontId::proportional(size);
    let fmt = |color| egui::TextFormat { font_id: font.clone(), color, ..Default::default() };
    let mut job = egui::text::LayoutJob::default();
    match (q.is_empty(), lower.find(&q)) {
        (false, Some(i)) if text.is_char_boundary(i) && text.is_char_boundary(i + q.len()) => {
            job.append(&text[..i], 0.0, fmt(base));
            job.append(
                &text[i..i + q.len()],
                0.0,
                egui::TextFormat { font_id: font.clone(), color: ACCENT, background: with_alpha(ACCENT, 50), ..Default::default() },
            );
            job.append(&text[i + q.len()..], 0.0, fmt(base));
        }
        _ => job.append(text, 0.0, fmt(base)),
    }
    let galley = painter.layout_job(job);
    painter.galley(pos, galley, base);
}

fn card(ui: &mut egui::Ui, rect: egui::Rect, s: &ServerConfig, pinned: bool, current: bool, search: &str, actions: &mut Vec<SidebarAction>) {
    let resp = ui.interact(rect, egui::Id::new(("server-card", &s.id)), Sense::click_and_drag());
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(("card-rect", &s.id)), rect));
    // By pointer position, not by the card's own hover: once the pointer is over one of the
    // little buttons the card stops being "hovered", and the buttons would vanish under it.
    let hovered = ui.rect_contains_pointer(rect);
    let inner = rect.shrink2(Vec2::new(4.0, 2.0));
    if current || hovered {
        ui.painter().rect_filled(inner, R_CONTROL, if current { SURFACE } else { BG3 });
    }
    let color = server_color(s.color.as_deref());
    let icon = s.icon.clone().unwrap_or_else(|| icon_for(&s.id).to_string());
    // The tag tells servers apart by colour, the glyph by shape; only the tag is loud
    paint_tag(ui.painter(), egui::pos2(inner.left() + 12.0, inner.center().y), color);
    let glyph = egui::Rect::from_center_size(egui::pos2(inner.left() + 34.0, inner.center().y), Vec2::splat(18.0));
    paint_glyph(ui.painter(), glyph, &icon, TEXT_MID);

    let buttons_w = if hovered { 56.0 } else if pinned { 24.0 } else { 6.0 };
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(glyph.right() + 9.0, inner.top()),
        egui::pos2(inner.right() - buttons_w, inner.bottom()),
    );
    let painter = ui.painter().with_clip_rect(text_rect);
    // The usual port says nothing, unless ports are what is being searched for
    let port = s.port != 22 || search.trim_start().starts_with(':');
    let detail = if port { format!("{}@{}:{}", s.username, s.host, s.port) } else { format!("{}@{}", s.username, s.host) };
    paint_highlighted(&painter, egui::pos2(text_rect.left(), inner.center().y - 17.0), &s.name, search, TEXT, FONT_BODY);
    paint_highlighted(&painter, egui::pos2(text_rect.left(), inner.center().y + 1.0), &detail, search, TEXT_DIM, FONT_META);

    if pinned && !hovered {
        let mark = egui::Rect::from_center_size(egui::pos2(inner.right() - 12.0, inner.center().y), Vec2::splat(14.0));
        paint_icon(ui.painter(), mark, Icon::Pin, TEXT_DIM);
    }

    // SFTP and Edit sit on the card; they are laid over it, so a click on them is theirs
    let mut on_button = false;
    if hovered {
        let sftp = egui::Rect::from_center_size(egui::pos2(inner.right() - 38.0, inner.center().y), Vec2::splat(22.0));
        let edit = egui::Rect::from_center_size(egui::pos2(inner.right() - 14.0, inner.center().y), Vec2::splat(22.0));
        for (r, glyph, tip, id) in [(sftp, Icon::Folder, "SFTP", 0u8), (edit, Icon::Edit, "Edit", 1u8)] {
            let b = ui.interact(r, egui::Id::new(("server-card-btn", &s.id, id)), Sense::click());
            on_button |= b.hovered();
            if b.hovered() {
                ui.painter().rect_filled(r, R_SMALL, SURFACE2);
            }
            paint_icon(ui.painter(), r.shrink(5.0), glyph, if b.hovered() { TEXT } else { TEXT_MID });
            if b.on_hover_text(tip).clicked() {
                actions.push(if id == 0 { SidebarAction::OpenSftp(s.id.clone()) } else { SidebarAction::Edit(s.id.clone()) });
                on_button = true;
            }
        }
    }

    // Each click of a double click counts as one; the second must not open another session
    let again = resp.double_clicked() || resp.triple_clicked();
    if resp.clicked_by(PointerButton::Primary) && !again && !on_button {
        actions.push(SidebarAction::OpenTerminal(s.id.clone()));
    }
    if resp.drag_started() {
        resp.dnd_set_drag_payload(ServerDrag { server_id: s.id.clone() });
    }
    resp.context_menu(|ui| {
        if ui.button("Open Terminal").clicked() {
            actions.push(SidebarAction::OpenTerminal(s.id.clone()));
            ui.close();
        }
        if ui.button("Open SFTP").clicked() {
            actions.push(SidebarAction::OpenSftp(s.id.clone()));
            ui.close();
        }
        if ui.button("Edit").clicked() {
            actions.push(SidebarAction::Edit(s.id.clone()));
            ui.close();
        }
        if ui.button(if pinned { "Unpin" } else { "Pin to top" }).clicked() {
            actions.push(SidebarAction::TogglePin(s.id.clone()));
            ui.close();
        }
        ui.separator();
        if ui.add(egui::Button::new(RichText::new("Delete").color(RED))).clicked() {
            actions.push(SidebarAction::Delete(s.id.clone()));
            ui.close();
        }
    });
}

pub fn show(ui: &mut egui::Ui, state: &mut SidebarState, servers: &[ServerConfig], order: &ServerOrder, actions: &mut Vec<SidebarAction>) {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 12)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
            paint_mark(ui.painter(), r);
            // Buttons first, from the right; the name takes what is left and is cut
            // short rather than run under them when the sidebar is narrow
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if icon_button(ui, Icon::Plus, "Add server").clicked() {
                    actions.push(SidebarAction::NewServer);
                }
                if icon_button(ui, Icon::Folder, "Open a local folder").clicked() {
                    actions.push(SidebarAction::OpenLocal);
                }
                if icon_button(ui, Icon::Sync, "Sync between devices").clicked() {
                    actions.push(SidebarAction::OpenSync);
                }
                if icon_button(ui, Icon::Gear, "Settings").clicked() {
                    actions.push(SidebarAction::OpenSettings);
                }
                ui.add_space(8.0);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new("OwnSSH").color(TEXT)).truncate());
                });
            });
        });
        ui.add_space(8.0);
        ui.add(egui::TextEdit::singleline(&mut state.search).hint_text("Search").desired_width(f32::INFINITY));
    });

    let mut filtered = smart_filter(servers, &state.search);
    order.sort(&mut filtered);
    let pinned = order.pinned_count(&filtered);
    if let Some(hint) = search_hint(&state.search) {
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(RichText::new(format!("{hint} · {} result{}", filtered.len(), if filtered.len() == 1 { "" } else { "s" })).size(FONT_META).color(TEXT_DIM));
        });
    }

    let current = |s: &ServerConfig| state.current.as_deref() == Some(s.id.as_str());
    let grid = ui.available_width() >= GRID_FROM;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if servers.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("No servers yet.\nClick + to add one.").color(TEXT_DIM)));
        } else if filtered.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(format!("No results for “{}”", state.search)).color(TEXT_DIM)));
        }

        // Rows carry their own gap, so nothing between two of them is dead to clicks
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        let (top, rest) = filtered.split_at(pinned);
        for (group, is_pinned) in [(top, true), (rest, false)] {
            if !is_pinned && !top.is_empty() && !rest.is_empty() {
                // Between the pinned servers and the rest
                let (line, _) = ui.allocate_exact_size(Vec2::new(width, 9.0), Sense::hover());
                ui.painter().hline(line.x_range().shrink(14.0), line.center().y, egui::Stroke::new(1.0, BORDER));
            }
            if grid {
                let columns = ((width - 12.0) / 190.0).floor().max(2.0) as usize;
                let card_w = (width - 12.0) / columns as f32;
                for row in group.chunks(columns) {
                    let (strip, _) = ui.allocate_exact_size(Vec2::new(width, 60.0), Sense::hover());
                    for (i, s) in row.iter().enumerate() {
                        let r = egui::Rect::from_min_size(egui::pos2(strip.left() + 6.0 + i as f32 * card_w, strip.top()), Vec2::new(card_w, 60.0));
                        card(ui, r, s, is_pinned, current(s), &state.search, actions);
                    }
                }
            } else {
                for s in group {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::hover());
                    card(ui, rect, s, is_pinned, current(s), &state.search, actions);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(name: &str, host: &str, user: &str, port: u16) -> ServerConfig {
        ServerConfig { id: name.into(), name: name.into(), host: host.into(), username: user.into(), port, ..Default::default() }
    }

    fn names(list: Vec<&ServerConfig>) -> Vec<&str> {
        list.into_iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn search_understands_what_you_type() {
        let all = vec![
            server("prod", "10.0.0.5", "deploy", 22),
            server("staging", "stage.example.com", "root", 2222),
            server("db", "10.0.1.9", "root", 22),
        ];
        assert_eq!(names(smart_filter(&all, "")), ["prod", "staging", "db"]);
        assert_eq!(names(smart_filter(&all, "10.0.1")), ["db"]);
        assert_eq!(names(smart_filter(&all, "root@stage")), ["staging"]);
        assert_eq!(names(smart_filter(&all, ":2222")), ["staging"]);
        assert_eq!(names(smart_filter(&all, "PRO")), ["prod"]);
        assert_eq!(names(smart_filter(&all, "deploy")), ["prod"]);
        assert!(smart_filter(&all, "nope").is_empty());
    }

    #[test]
    fn hints_name_the_search_mode() {
        assert_eq!(search_hint(""), None);
        assert_eq!(search_hint("1.2"), Some("searching by IP"));
        assert_eq!(search_hint("a@b"), Some("searching by user@host"));
        assert_eq!(search_hint(":22"), Some("searching by port"));
        assert_eq!(search_hint("web"), Some("searching by name"));
    }
}
