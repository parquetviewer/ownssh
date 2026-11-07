//! Colours, fonts and the small vector glyphs — the look of the Electron build
//! (a Tokyo-Night-like dark theme), expressed as egui styling.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Pos2, Rect, Stroke, StrokeKind, Vec2,
    epaint::PathShape,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x16, 0x17, 0x1f);
pub const BG2: Color32 = Color32::from_rgb(0x12, 0x13, 0x1a);
pub const BG3: Color32 = Color32::from_rgb(0x1c, 0x1e, 0x2b);
pub const SURFACE: Color32 = Color32::from_rgb(0x22, 0x26, 0x3a);
pub const SURFACE2: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x47);
pub const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x45);
pub const TEXT: Color32 = Color32::from_rgb(0xc8, 0xd3, 0xf5);
pub const TEXT_MID: Color32 = Color32::from_rgb(0x8b, 0x93, 0xb8);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x5b, 0x64, 0x88);
pub const ACCENT: Color32 = Color32::from_rgb(0x7a, 0xa2, 0xf7);
pub const ACCENT_HI: Color32 = Color32::from_rgb(0xa3, 0xc0, 0xff);
pub const GREEN: Color32 = Color32::from_rgb(0x9e, 0xce, 0x6a);
pub const RED: Color32 = Color32::from_rgb(0xf7, 0x76, 0x8e);
pub const YELLOW: Color32 = Color32::from_rgb(0xe0, 0xaf, 0x68);
pub const CYAN: Color32 = Color32::from_rgb(0x7d, 0xcf, 0xff);
pub const TERM_BG: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x12);

pub const SERVER_COLORS: [&str; 7] = ["#7aa2f7", "#bb9af7", "#9ece6a", "#e0af68", "#7dcfff", "#f7768e", "#ff9e64"];

pub fn parse_hex(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn server_color(color: Option<&str>) -> Color32 {
    color.and_then(parse_hex).unwrap_or(ACCENT)
}

pub fn random_color() -> String {
    SERVER_COLORS[rand::random_range(0..SERVER_COLORS.len())].to_string()
}

pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = BG3;
    v.extreme_bg_color = BG2;
    v.faint_bg_color = BG3;
    v.code_bg_color = BG2;
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = with_alpha(ACCENT, 90);
    v.selection.stroke = Stroke::new(1.0, ACCENT_HI);
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = egui::epaint::Shadow { offset: [0, 12], blur: 36, spread: 0, color: Color32::from_black_alpha(140) };
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(110) };

    let radius = CornerRadius::same(5);
    for (w, fill) in [
        (&mut v.widgets.noninteractive, BG3),
        (&mut v.widgets.inactive, SURFACE),
        (&mut v.widgets.hovered, SURFACE2),
        (&mut v.widgets.active, SURFACE2),
        (&mut v.widgets.open, SURFACE2),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = radius;
        w.bg_stroke = Stroke::new(1.0, BORDER);
        w.fg_stroke = Stroke::new(1.0, TEXT);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MID);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_HI);
    ctx.set_visuals(v);

    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        style.spacing.scroll.bar_width = 8.0;
        style.spacing.scroll.floating = true;
    });
}

/// Windows and macOS ship good monospace faces; the bundled Hack stays as the
/// fallback so a bare system still renders. A CJK face is added as a last
/// resort so file names in those scripts do not come out as boxes.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let mono_candidates = [
        "C:/Windows/Fonts/CascadiaMono.ttf",
        "C:/Windows/Fonts/CascadiaCode.ttf",
        "C:/Windows/Fonts/consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/SFNSMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];
    if let Some((name, data)) = first_font(&mono_candidates, "system-mono") {
        fonts.font_data.insert(name.clone(), Arc::new(data));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, name);
    }

    let ui_candidates = ["C:/Windows/Fonts/segoeui.ttf", "/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Helvetica.ttc"];
    if let Some((name, data)) = first_font(&ui_candidates, "system-ui") {
        fonts.font_data.insert(name.clone(), Arc::new(data));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, name);
    }

    let cjk_candidates = [
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/YuGothM.ttc",
        "C:/Windows/Fonts/malgun.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
    ];
    if let Some((name, data)) = first_font(&cjk_candidates, "system-cjk") {
        fonts.font_data.insert(name.clone(), Arc::new(data));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.clone());
        }
    }

    ctx.set_fonts(fonts);
}

fn first_font(paths: &[&str], name: &str) -> Option<(String, FontData)> {
    paths.iter().find_map(|p| std::fs::read(p).ok()).map(|bytes| (name.to_string(), FontData::from_owned(bytes)))
}

// ---- Server glyphs: told apart by shape, not only colour ----

pub const ICONS: [&str; 10] = ["server", "terminal", "cloud", "database", "globe", "shield", "bolt", "hex", "star", "box"];

/// Servers saved before icons existed fall back to a stable pick derived from
/// their id, so an old list still comes out varied instead of uniform.
pub fn icon_for(seed: &str) -> &'static str {
    let hash = seed.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    ICONS[(hash as usize) % ICONS.len()]
}

fn pts(rect: Rect, list: &[(f32, f32)]) -> Vec<Pos2> {
    list.iter().map(|(x, y)| Pos2::new(rect.min.x + x / 20.0 * rect.width(), rect.min.y + y / 20.0 * rect.height())).collect()
}

/// Draws a 20x20-grid glyph into `rect`.
pub fn paint_glyph(painter: &egui::Painter, rect: Rect, icon: &str, color: Color32) {
    let stroke = Stroke::new((rect.width() / 20.0 * 1.6).max(1.0), color);
    let line = |p: Vec<Pos2>, closed: bool| {
        painter.add(PathShape { points: p, closed, fill: Color32::TRANSPARENT, stroke: stroke.into() });
    };
    let rr = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let r = Rect::from_min_max(pts(rect, &[(x0, y0)])[0], pts(rect, &[(x1, y1)])[0]);
        painter.rect_stroke(r, CornerRadius::same((rect.width() / 20.0 * 1.6) as u8), stroke, StrokeKind::Inside);
    };
    let c = rect.center();
    let s = rect.width() / 20.0;
    match icon {
        "terminal" => {
            rr(2.5, 3.5, 17.5, 16.5);
            line(pts(rect, &[(6.0, 8.5), (8.5, 11.0), (6.0, 13.5)]), false);
            line(pts(rect, &[(10.5, 13.5), (14.0, 13.5)]), false);
        }
        "cloud" => {
            painter.circle_stroke(c + Vec2::new(-2.5 * s, 1.0 * s), 3.8 * s, stroke);
            painter.circle_stroke(c + Vec2::new(2.2 * s, 1.8 * s), 3.2 * s, stroke);
            painter.circle_stroke(c + Vec2::new(0.0, -1.8 * s), 4.0 * s, stroke);
        }
        "database" => {
            rr(4.0, 4.0, 16.0, 16.0);
            line(pts(rect, &[(4.0, 8.5), (16.0, 8.5)]), false);
            line(pts(rect, &[(4.0, 12.5), (16.0, 12.5)]), false);
        }
        "globe" => {
            painter.circle_stroke(c, 6.8 * s, stroke);
            line(pts(rect, &[(10.0, 3.2), (10.0, 16.8)]), false);
            line(pts(rect, &[(3.4, 8.0), (16.6, 8.0)]), false);
            line(pts(rect, &[(3.4, 12.0), (16.6, 12.0)]), false);
        }
        "shield" => line(pts(rect, &[(10.0, 3.0), (16.0, 5.2), (16.0, 9.6), (10.0, 17.0), (4.0, 9.6), (4.0, 5.2)]), true),
        "bolt" => line(pts(rect, &[(11.0, 2.5), (4.8, 11.0), (9.0, 11.0), (8.0, 17.5), (15.2, 9.0), (11.0, 9.0)]), true),
        "hex" => line(pts(rect, &[(10.0, 2.6), (16.6, 6.3), (16.6, 13.7), (10.0, 17.4), (3.4, 13.7), (3.4, 6.3)]), true),
        "star" => line(
            pts(rect, &[(10.0, 2.8), (12.3, 7.5), (17.4, 8.2), (13.7, 11.8), (14.6, 16.9), (10.0, 14.5), (5.4, 16.9), (6.3, 11.8), (2.6, 8.2), (7.7, 7.5)]),
            true,
        ),
        "box" => {
            line(pts(rect, &[(10.0, 2.8), (16.6, 6.4), (16.6, 13.6), (10.0, 17.2), (3.4, 13.6), (3.4, 6.4)]), true);
            line(pts(rect, &[(3.4, 6.4), (10.0, 10.0), (16.6, 6.4)]), false);
            line(pts(rect, &[(10.0, 10.0), (10.0, 17.2)]), false);
        }
        // "server" and anything unknown
        _ => {
            rr(3.0, 3.5, 17.0, 8.5);
            rr(3.0, 11.5, 17.0, 16.5);
            painter.circle_filled(pts(rect, &[(6.0, 6.0)])[0], 0.9 * s, color);
            painter.circle_filled(pts(rect, &[(6.0, 14.0)])[0], 0.9 * s, color);
        }
    }
}

/// A server's badge: its glyph on a tinted rounded square.
pub fn paint_server_badge(painter: &egui::Painter, rect: Rect, icon: &str, color: Color32) {
    painter.rect_filled(rect, CornerRadius::same((rect.width() * 0.26) as u8), with_alpha(color, 38));
    painter.rect_stroke(rect, CornerRadius::same((rect.width() * 0.26) as u8), Stroke::new(1.0, with_alpha(color, 90)), StrokeKind::Inside);
    paint_glyph(painter, rect.shrink(rect.width() * 0.2), icon, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colours_parse() {
        assert_eq!(parse_hex("#7aa2f7"), Some(Color32::from_rgb(0x7a, 0xa2, 0xf7)));
        assert_eq!(parse_hex("zzzzzz"), None);
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(server_color(None), ACCENT);
    }

    #[test]
    fn icon_pick_is_stable_per_id() {
        assert_eq!(icon_for("abc"), icon_for("abc"));
        assert!(ICONS.contains(&icon_for("some-uuid")));
    }
}

// ---- Button icons, drawn rather than typed: no font is guaranteed to have these glyphs ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Plus,
    Folder,
    Sync,
    SplitH,
    SplitV,
    Close,
    Refresh,
    Download,
    Upload,
    Trash,
    Eye,
    EyeOff,
    Copy,
    Edit,
    Check,
    Warn,
    Swap,
    Terminal,
    Gear,
}

pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 16.0;
    let c = rect.center();
    let stroke = Stroke::new((1.4 * s).max(1.0), color);
    let p = |x: f32, y: f32| Pos2::new(c.x + (x - 8.0) * s, c.y + (y - 8.0) * s);
    let line = |pts: &[(f32, f32)]| {
        painter.add(PathShape { points: pts.iter().map(|&(x, y)| p(x, y)).collect(), closed: false, fill: Color32::TRANSPARENT, stroke: stroke.into() });
    };
    let rr = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        painter.rect_stroke(Rect::from_min_max(p(x0, y0), p(x1, y1)), CornerRadius::same((r * s) as u8), stroke, StrokeKind::Middle);
    };
    match icon {
        Icon::Plus => {
            line(&[(8.0, 2.5), (8.0, 13.5)]);
            line(&[(2.5, 8.0), (13.5, 8.0)]);
        }
        Icon::Close => {
            line(&[(3.5, 3.5), (12.5, 12.5)]);
            line(&[(12.5, 3.5), (3.5, 12.5)]);
        }
        Icon::Folder => {
            line(&[(1.6, 4.2), (1.6, 12.4), (14.4, 12.4), (14.4, 5.6), (7.4, 5.6), (6.0, 3.8), (2.6, 3.8), (1.6, 4.2)]);
        }
        Icon::Sync => {
            line(&[(2.5, 8.0), (3.0, 5.5), (5.0, 3.6), (8.0, 3.0), (10.6, 3.6), (12.2, 5.0)]);
            line(&[(13.5, 8.0), (13.0, 10.5), (11.0, 12.4), (8.0, 13.0), (5.4, 12.4), (3.8, 11.0)]);
            line(&[(12.2, 2.4), (12.2, 5.2), (9.4, 5.2)]);
            line(&[(3.8, 13.6), (3.8, 10.8), (6.6, 10.8)]);
        }
        Icon::SplitH => {
            rr(1.5, 2.5, 14.5, 13.5, 2.0);
            line(&[(8.0, 2.5), (8.0, 13.5)]);
        }
        Icon::SplitV => {
            rr(1.5, 2.5, 14.5, 13.5, 2.0);
            line(&[(1.5, 8.0), (14.5, 8.0)]);
        }
        Icon::Refresh => {
            line(&[(13.0, 8.0), (12.4, 10.4), (10.6, 12.2), (8.0, 12.8), (5.4, 12.2), (3.6, 10.4), (3.0, 8.0), (3.6, 5.6), (5.4, 3.8), (8.0, 3.2), (10.6, 3.8)]);
            line(&[(11.6, 1.8), (11.0, 4.2), (8.6, 4.2)]);
        }
        Icon::Download => {
            line(&[(8.0, 2.5), (8.0, 10.5)]);
            line(&[(4.5, 7.5), (8.0, 11.0), (11.5, 7.5)]);
            line(&[(2.5, 13.5), (13.5, 13.5)]);
        }
        Icon::Upload => {
            line(&[(8.0, 11.0), (8.0, 3.0)]);
            line(&[(4.5, 6.0), (8.0, 2.5), (11.5, 6.0)]);
            line(&[(2.5, 13.5), (13.5, 13.5)]);
        }
        Icon::Trash => {
            line(&[(2.5, 4.0), (13.5, 4.0)]);
            line(&[(6.0, 4.0), (6.0, 2.5), (10.0, 2.5), (10.0, 4.0)]);
            line(&[(3.8, 4.0), (4.5, 13.5), (11.5, 13.5), (12.2, 4.0)]);
            line(&[(6.6, 6.5), (6.8, 11.5)]);
            line(&[(9.4, 6.5), (9.2, 11.5)]);
        }
        Icon::Eye | Icon::EyeOff => {
            line(&[(1.5, 8.0), (4.0, 5.0), (8.0, 3.8), (12.0, 5.0), (14.5, 8.0), (12.0, 11.0), (8.0, 12.2), (4.0, 11.0), (1.5, 8.0)]);
            painter.circle_stroke(c, 2.2 * s, stroke);
            if icon == Icon::EyeOff {
                line(&[(2.5, 13.5), (13.5, 2.5)]);
            }
        }
        Icon::Copy => {
            rr(5.5, 5.5, 13.5, 13.5, 1.8);
            line(&[(10.5, 5.5), (10.5, 3.8), (8.8, 2.5), (3.6, 2.5), (2.5, 3.6), (2.5, 8.8), (3.8, 10.5), (5.5, 10.5)]);
        }
        Icon::Edit => {
            line(&[(2.5, 13.5), (3.0, 10.4), (11.0, 2.4), (13.6, 5.0), (5.6, 13.0), (2.5, 13.5)]);
            line(&[(9.4, 4.0), (12.0, 6.6)]);
        }
        Icon::Check => line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)]),
        Icon::Warn => {
            line(&[(8.0, 2.0), (14.5, 13.5), (1.5, 13.5), (8.0, 2.0)]);
            line(&[(8.0, 6.5), (8.0, 9.8)]);
            painter.circle_filled(p(8.0, 11.8), 0.9 * s, color);
        }
        Icon::Swap => {
            line(&[(2.5, 5.0), (13.0, 5.0)]);
            line(&[(10.5, 2.5), (13.0, 5.0), (10.5, 7.5)]);
            line(&[(13.5, 11.0), (3.0, 11.0)]);
            line(&[(5.5, 8.5), (3.0, 11.0), (5.5, 13.5)]);
        }
        Icon::Gear => {
            painter.circle_stroke(c, 2.4 * s, stroke);
            painter.circle_stroke(c, 5.0 * s, stroke);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = a.sin_cos();
                painter.line_segment([c + Vec2::new(cos, sin) * 5.0 * s, c + Vec2::new(cos, sin) * 7.2 * s], Stroke::new((2.2 * s).max(1.5), color));
            }
        }
        Icon::Terminal => {
            rr(1.5, 2.5, 14.5, 13.5, 2.0);
            line(&[(4.5, 6.0), (7.0, 8.2), (4.5, 10.4)]);
            line(&[(8.6, 10.6), (11.5, 10.6)]);
        }
    }
}

/// A square icon button with a hover background.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str) -> egui::Response {
    icon_button_ex(ui, icon, tip, true, TEXT_MID)
}

pub fn icon_button_ex(ui: &mut egui::Ui, icon: Icon, tip: &str, enabled: bool, color: Color32) -> egui::Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), sense);
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(5), SURFACE2);
    }
    let tint = if !enabled {
        with_alpha(color, 70)
    } else if resp.hovered() {
        TEXT
    } else {
        color
    };
    paint_icon(ui.painter(), rect.shrink(6.0), icon, tint);
    resp.on_hover_text(tip)
}
