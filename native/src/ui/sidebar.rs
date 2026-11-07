//! The server list: search, cards, and the buttons that open things.

use super::theme::*;
use crate::types::ServerConfig;
use eframe::egui::{self, Align, CornerRadius, FontId, Layout, PointerButton, RichText, Sense, Stroke, StrokeKind, Vec2};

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
}

#[derive(Default)]
pub struct SidebarState {
    pub search: String,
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

/// Draws `text` with the part matching `query` picked out.
fn highlighted(ui: &mut egui::Ui, text: &str, query: &str, base: egui::Color32, size: f32) {
    let q = query.trim().to_lowercase();
    let lower = text.to_lowercase();
    let mut job = egui::text::LayoutJob::default();
    let font = FontId::proportional(size);
    match (q.is_empty(), lower.find(&q)) {
        (false, Some(i)) if text.is_char_boundary(i) && text.is_char_boundary(i + q.len()) => {
            job.append(&text[..i], 0.0, egui::TextFormat { font_id: font.clone(), color: base, ..Default::default() });
            job.append(
                &text[i..i + q.len()],
                0.0,
                egui::TextFormat { font_id: font.clone(), color: ACCENT, background: with_alpha(ACCENT, 50), ..Default::default() },
            );
            job.append(&text[i + q.len()..], 0.0, egui::TextFormat { font_id: font, color: base, ..Default::default() });
        }
        _ => job.append(text, 0.0, egui::TextFormat { font_id: font, color: base, ..Default::default() }),
    }
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.add(egui::Label::new(job).truncate());
}

pub fn show(ui: &mut egui::Ui, state: &mut SidebarState, servers: &[ServerConfig], actions: &mut Vec<SidebarAction>) {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(7), ACCENT);
            paint_icon(ui.painter(), r.shrink(5.0), Icon::Terminal, BG);
            ui.label(RichText::new("OwnSSH").strong().size(15.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Icon::Plus, "Add server").clicked() {
                    actions.push(SidebarAction::NewServer);
                }
                if icon_button(ui, Icon::Folder, "Open a local folder").clicked() {
                    actions.push(SidebarAction::OpenLocal);
                }
                if icon_button(ui, Icon::Sync, "Sync between devices").clicked() {
                    actions.push(SidebarAction::OpenSync);
                }
            });
        });
        ui.add_space(6.0);
        ui.add(egui::TextEdit::singleline(&mut state.search).hint_text("Search servers…").desired_width(f32::INFINITY));
    });

    let filtered = smart_filter(servers, &state.search);
    if let Some(hint) = search_hint(&state.search) {
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(RichText::new(format!("{hint} · {} result{}", filtered.len(), if filtered.len() == 1 { "" } else { "s" })).size(10.0).color(TEXT_DIM));
        });
    }

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if servers.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("No servers yet.\nClick ＋ to add one.").color(TEXT_DIM)));
        } else if filtered.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(format!("No results for “{}”", state.search)).color(TEXT_DIM)));
        }

        for s in filtered {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::click_and_drag());
            let inner = rect.shrink2(Vec2::new(6.0, 2.0));
            if resp.hovered() {
                ui.painter().rect_filled(inner, CornerRadius::same(8), with_alpha(SURFACE, 200));
            }
            let color = server_color(s.color.as_deref());
            let icon = s.icon.clone().unwrap_or_else(|| icon_for(&s.id).to_string());
            let badge = egui::Rect::from_min_size(inner.min + Vec2::new(8.0, 7.0), Vec2::splat(28.0));
            paint_server_badge(ui.painter(), badge, &icon, color);

            let text_rect = egui::Rect::from_min_max(inner.min + Vec2::new(44.0, 4.0), inner.max - Vec2::new(if resp.hovered() { 62.0 } else { 8.0 }, 4.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                highlighted(ui, &s.name, &state.search, TEXT, 13.0);
                highlighted(ui, &format!("{}@{}:{}", s.username, s.host, s.port), &state.search, TEXT_DIM, 11.0);
            });

            if resp.hovered() {
                let sftp = egui::Rect::from_center_size(egui::pos2(inner.right() - 44.0, inner.center().y), Vec2::splat(22.0));
                let edit = egui::Rect::from_center_size(egui::pos2(inner.right() - 18.0, inner.center().y), Vec2::splat(22.0));
                for (r, glyph, tip, act) in [(sftp, Icon::Folder, "SFTP", 0), (edit, Icon::Edit, "Edit", 1)] {
                    let b = ui.interact(r, resp.id.with(act), Sense::click());
                    if b.hovered() {
                        ui.painter().rect_filled(r, CornerRadius::same(5), SURFACE2);
                    }
                    paint_icon(ui.painter(), r.shrink(5.0), glyph, TEXT_MID);
                    if b.on_hover_text(tip).clicked() {
                        actions.push(if act == 0 { SidebarAction::OpenSftp(s.id.clone()) } else { SidebarAction::Edit(s.id.clone()) });
                    }
                }
            }

            // The two little buttons sit on top of the card; a click on them is not a click on it
            let on_buttons = resp.hover_pos().is_some_and(|p| p.x > inner.right() - 62.0);
            if resp.clicked_by(PointerButton::Primary) && !on_buttons {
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
                ui.separator();
                if ui.add(egui::Button::new(RichText::new("Delete").color(RED))).clicked() {
                    actions.push(SidebarAction::Delete(s.id.clone()));
                    ui.close();
                }
            });
        }
    });
    let _ = (Stroke::NONE, StrokeKind::Inside);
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
