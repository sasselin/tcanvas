//! Colors and a few layout sizes shared by all slices. Each color means one thing: amber is
//! "waiting" and nothing else, blue is focus and accent, green is running (or done), red is failed.

use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals, vec2};
use protocol::TermStatus;

/// The canvas and the text fields.
pub const BG: Color32 = Color32::from_rgb(0x14, 0x17, 0x1D);
/// Bars, panels, menus and windows.
pub const SURFACE: Color32 = Color32::from_rgb(0x1B, 0x1F, 0x27);
/// Selected or hovered row, button.
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x29, 0x30, 0x3C);
pub const LINE: Color32 = Color32::from_rgb(0x32, 0x3A, 0x48);
pub const GRID_DOT: Color32 = Color32::from_rgb(0x2A, 0x30, 0x3B);
/// Background of a terminal.
pub const CARD_BG: Color32 = Color32::from_rgb(0x0F, 0x12, 0x17);
/// Title bar of a terminal.
pub const TITLE_BG: Color32 = Color32::from_rgb(0x20, 0x25, 0x2F);
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF1);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0xA0, 0xAA, 0xBB);
/// Focus and accent.
pub const FOCUS: Color32 = Color32::from_rgb(0x8A, 0xAB, 0xFF);
/// Text on a filled accent or status color.
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x0D, 0x13, 0x22);
/// Selected text, and the selected row of a list driven by the keyboard.
pub const SELECTION: Color32 = Color32::from_rgb(0x37, 0x43, 0x5F);

/// A terminal or an agent waits for an answer. Nothing else is amber.
pub const WAITING: Color32 = Color32::from_rgb(0xF5, 0xB1, 0x4C);
/// Running, and what succeeded.
pub const RUNNING: Color32 = Color32::from_rgb(0x6C, 0xC7, 0x9A);
pub const IDLE: Color32 = Color32::from_rgb(0x8E, 0x9A, 0xAD);
/// Failed or ended, errors, and what deletes.
pub const FAILED: Color32 = Color32::from_rgb(0xF5, 0x85, 0x85);
/// Something to look at that is not a terminal status: missing hooks, alerts, cautions.
pub const WARNING: Color32 = Color32::from_rgb(0xFF, 0xB8, 0xB2);

/// Diffs: added and removed text, and their backgrounds.
pub const ADDED: Color32 = Color32::from_rgb(0x7F, 0xD6, 0xA3);
pub const ADDED_BG: Color32 = Color32::from_rgb(0x17, 0x35, 0x24);
pub const REMOVED: Color32 = Color32::from_rgb(0xFF, 0x9A, 0x93);
pub const REMOVED_BG: Color32 = Color32::from_rgb(0x3F, 0x1F, 0x24);

/// Corners of rows and buttons, then of cards and menus, then of windows.
pub const RADIUS: u8 = 7;
pub const RADIUS_CARD: u8 = 9;
pub const RADIUS_WINDOW: u8 = 12;

/// Height of the open group's label, in screen pixels.
pub const HEADER_H: f32 = 24.0;
/// Distance between the open group's pinned bar and the canvas corner, in screen pixels.
pub const PINNED_MARGIN: f32 = 12.0;
/// Height of the row of linked groups under the open group's label, in screen pixels.
pub const LINKED_ROW_H: f32 = 24.0;
/// Gap between a group's label and the row of linked groups, in screen pixels.
pub const LINKED_ROW_GAP: f32 = 6.0;

pub fn status_color(status: Option<TermStatus>) -> Color32 {
    match status {
        None | Some(TermStatus::Idle) => IDLE,
        Some(TermStatus::Running) => RUNNING,
        Some(TermStatus::WaitingInput) => WAITING,
        Some(TermStatus::Exited(_) | TermStatus::Dead) => FAILED,
    }
}

pub fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// egui's own widgets in the app's colors.
pub fn visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = SURFACE;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(RADIUS_WINDOW);
    v.menu_corner_radius = CornerRadius::same(RADIUS_CARD);
    v.extreme_bg_color = BG;
    v.code_bg_color = SURFACE_HI;
    v.faint_bg_color = TITLE_BG;
    v.hyperlink_color = FOCUS;
    v.warn_fg_color = WARNING;
    v.error_fg_color = FAILED;
    v.weak_text_color = Some(TEXT_DIM);
    v.selection.bg_fill = SELECTION;
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.text_cursor.stroke.color = FOCUS;
    let radius = CornerRadius::same(RADIUS);
    let w = &mut v.widgets;
    for (state, fill, border, text) in [
        (&mut w.noninteractive, SURFACE, LINE, TEXT),
        (&mut w.inactive, SURFACE_HI, Color32::TRANSPARENT, TEXT),
        (&mut w.hovered, LINE, IDLE, TEXT),
        (&mut w.active, LINE, FOCUS, TEXT),
        (&mut w.open, SURFACE_HI, LINE, TEXT),
    ] {
        (state.bg_fill, state.weak_bg_fill) = (fill, fill);
        state.bg_stroke = Stroke::new(1.0, border);
        state.fg_stroke.color = text;
        state.corner_radius = radius;
    }
    // Checkboxes and fields stand out on the surface without being hovered.
    w.inactive.bg_fill = LINE;
    v
}

/// The whole look: colors, and text sizes (14 for text, 12 for details).
pub fn install(ctx: &egui::Context) {
    ctx.set_visuals(visuals());
    ctx.all_styles_mut(|s| {
        for (style, size) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Small, 12.0)] {
            s.text_styles.insert(style, FontId::proportional(size));
        }
        s.text_styles.insert(TextStyle::Heading, FontId::new(18.0, FontFamily::Name(super::fonts::STRONG.into())));
        s.spacing.button_padding = vec2(5.0, 2.0);
        // As high as a button: the labels of a row line up with its buttons.
        s.spacing.interact_size.y = 22.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::PROJECT_COLORS;

    const STATUS: [(&str, Color32); 5] = [("waiting", WAITING), ("running", RUNNING), ("idle", IDLE), ("failed", FAILED), ("warning", WARNING)];

    fn luminance(c: Color32) -> f32 {
        let channel = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn waiting_is_the_only_amber() {
        let tokens = [BG, SURFACE, SURFACE_HI, LINE, GRID_DOT, CARD_BG, TITLE_BG, TEXT, TEXT_DIM, FOCUS, ON_ACCENT, SELECTION, RUNNING, IDLE, FAILED, WARNING, ADDED, ADDED_BG, REMOVED, REMOVED_BG];
        for c in tokens.into_iter().chain(PROJECT_COLORS.map(rgb)) {
            let d = |a: u8, b: u8| (f32::from(a) - f32::from(b)).powi(2);
            let distance = (d(c.r(), WAITING.r()) + d(c.g(), WAITING.g()) + d(c.b(), WAITING.b())).sqrt();
            assert!(distance > 60.0, "{c:?} looks like waiting ({distance})");
        }
        assert_eq!(status_color(Some(TermStatus::WaitingInput)), WAITING);
        for s in [None, Some(TermStatus::Idle), Some(TermStatus::Running), Some(TermStatus::Exited(1)), Some(TermStatus::Dead)] {
            assert_ne!(status_color(s), WAITING, "{s:?}");
        }
    }

    #[test]
    fn text_tokens_are_readable() {
        for (name, c) in STATUS.into_iter().chain([("text", TEXT), ("dim", TEXT_DIM), ("accent", FOCUS), ("added", ADDED), ("removed", REMOVED)]) {
            for (on, bg) in [("surface", SURFACE), ("canvas", BG), ("title bar", TITLE_BG)] {
                assert!(contrast(c, bg) >= 4.5, "{name} on {on}: {}", contrast(c, bg));
            }
        }
        for (name, fg, bg) in
            [("added", ADDED, ADDED_BG), ("removed", REMOVED, REMOVED_BG), ("accent", ON_ACCENT, FOCUS), ("failed", ON_ACCENT, FAILED), ("waiting", ON_ACCENT, WAITING), ("row", TEXT_DIM, SURFACE_HI)]
        {
            assert!(contrast(fg, bg) >= 4.5, "{name}: {}", contrast(fg, bg));
        }
    }
}
