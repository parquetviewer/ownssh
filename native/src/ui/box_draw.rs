//! Box drawing and block elements, drawn natively so lines meet across cells
//! instead of showing the gaps a font leaves between glyphs.

use super::theme::with_alpha;
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke};

/// Line weights (left, right, up, down): 0 none, 1 light, 2 heavy.
fn box_arms(ch: char) -> Option<(u8, u8, u8, u8)> {
    Some(match ch {
        '─' | '┄' | '┈' | '╌' => (1, 1, 0, 0),
        '━' | '┅' | '┉' | '╍' => (2, 2, 0, 0),
        '│' | '┆' | '┊' | '╎' => (0, 0, 1, 1),
        '┃' | '┇' | '┋' | '╏' => (0, 0, 2, 2),
        '┌' => (0, 1, 0, 1),
        '┏' => (0, 2, 0, 2),
        '┐' => (1, 0, 0, 1),
        '┓' => (2, 0, 0, 2),
        '└' => (0, 1, 1, 0),
        '┗' => (0, 2, 2, 0),
        '┘' => (1, 0, 1, 0),
        '┛' => (2, 0, 2, 0),
        '├' => (0, 1, 1, 1),
        '┣' => (0, 2, 2, 2),
        '┤' => (1, 0, 1, 1),
        '┫' => (2, 0, 2, 2),
        '┬' => (1, 1, 0, 1),
        '┳' => (2, 2, 0, 2),
        '┴' => (1, 1, 1, 0),
        '┻' => (2, 2, 2, 0),
        '┼' => (1, 1, 1, 1),
        '╋' => (2, 2, 2, 2),
        '╴' => (1, 0, 0, 0),
        '╵' => (0, 0, 1, 0),
        '╶' => (0, 1, 0, 0),
        '╷' => (0, 0, 0, 1),
        // Rounded corners look like plain ones at this size
        '╭' => (0, 1, 0, 1),
        '╮' => (1, 0, 0, 1),
        '╯' => (1, 0, 1, 0),
        '╰' => (0, 1, 1, 0),
        _ => return None,
    })
}

/// Draws box-drawing and block characters into `r`. False when the glyph should come from the font.
pub fn draw_special(painter: &egui::Painter, r: Rect, ch: char, color: Color32) -> bool {
    if let Some((l, rt, u, d)) = box_arms(ch) {
        let c = r.center();
        let light = (r.height() / 14.0).round().max(1.0);
        let w = |weight: u8| if weight == 2 { light * 2.0 } else { light };
        let (cx, cy) = (c.x.round(), c.y.round());
        // Each arm runs from the middle to the cell edge, overlapping a little at the
        // join so corners come out solid
        let seg = |a: Pos2, b: Pos2, weight: u8| {
            painter.line_segment([a, b], Stroke::new(w(weight), color));
        };
        let join = light / 2.0;
        if l > 0 {
            seg(Pos2::new(r.left(), cy), Pos2::new(cx + join, cy), l);
        }
        if rt > 0 {
            seg(Pos2::new(cx - join, cy), Pos2::new(r.right(), cy), rt);
        }
        if u > 0 {
            seg(Pos2::new(cx, r.top()), Pos2::new(cx, cy + join), u);
        }
        if d > 0 {
            seg(Pos2::new(cx, cy - join), Pos2::new(cx, r.bottom()), d);
        }
        return true;
    }

    let part = |x0: f32, y0: f32, x1: f32, y1: f32, alpha: u8| {
        let rect = Rect::from_min_max(
            Pos2::new(r.left() + r.width() * x0, r.top() + r.height() * y0),
            Pos2::new(r.left() + r.width() * x1, r.top() + r.height() * y1),
        );
        painter.rect_filled(rect, CornerRadius::ZERO, with_alpha(color, alpha));
    };
    match ch {
        '█' => part(0.0, 0.0, 1.0, 1.0, 255),
        '▀' => part(0.0, 0.0, 1.0, 0.5, 255),
        '▄' => part(0.0, 0.5, 1.0, 1.0, 255),
        '▌' => part(0.0, 0.0, 0.5, 1.0, 255),
        '▐' => part(0.5, 0.0, 1.0, 1.0, 255),
        '▁' => part(0.0, 7.0 / 8.0, 1.0, 1.0, 255),
        '▂' => part(0.0, 6.0 / 8.0, 1.0, 1.0, 255),
        '▃' => part(0.0, 5.0 / 8.0, 1.0, 1.0, 255),
        '▅' => part(0.0, 3.0 / 8.0, 1.0, 1.0, 255),
        '▆' => part(0.0, 2.0 / 8.0, 1.0, 1.0, 255),
        '▇' => part(0.0, 1.0 / 8.0, 1.0, 1.0, 255),
        '░' => part(0.0, 0.0, 1.0, 1.0, 64),
        '▒' => part(0.0, 0.0, 1.0, 1.0, 128),
        '▓' => part(0.0, 0.0, 1.0, 1.0, 192),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_and_tees_have_the_right_arms() {
        assert_eq!(box_arms('┌'), Some((0, 1, 0, 1)));
        assert_eq!(box_arms('┴'), Some((1, 1, 1, 0)));
        assert_eq!(box_arms('┼'), Some((1, 1, 1, 1)));
        assert_eq!(box_arms('a'), None);
    }
}
