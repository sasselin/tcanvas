//! Small shared UI components.

use egui::{Align2, Atom, AtomExt as _, Button, Color32, CornerRadius, Id, Key, Modal, Modifiers, Painter, Pos2, Rect, Response, RichText, Stroke, StrokeKind, Ui, Vec2, WidgetAtom, WidgetInfo, vec2};

use protocol::{Priority, TermStatus};

use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::{fonts, theme};

/// Side of an icon next to text.
pub const ICON: f32 = 14.0;
/// Side of the square that stands for a project, and of a status mark.
const PROJECT_MARK: f32 = 10.0;
const STATUS_MARK: f32 = 9.0;

/// Semibold text.
pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(fonts::strong()).size(size)
}

/// A button with an icon. `label` is its accessibility name, shown next to the icon with
/// `show_text`.
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str, show_text: bool) -> Response {
    if show_text {
        return ui.button((icons::atom(icon, ICON, None), label));
    }
    let resp = ui.add(Button::new(icons::atom(icon, ICON, Some(theme::TEXT_DIM))).frame_when_inactive(false));
    named(resp, label)
}

/// Gives a button without text (or with one that does not say enough) its accessibility name.
pub fn named(resp: Response, label: &str) -> Response {
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, resp.enabled(), label));
    resp
}

/// The menu opened by an icon alone, named `label`.
pub fn icon_menu<R>(ui: &mut Ui, icon: Icon, label: &str, content: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let button = Button::new(icons::atom(icon, ICON, Some(theme::TEXT_DIM))).frame_when_inactive(false);
    let (resp, inner) = egui::containers::menu::MenuButton::from_button(button).ui(ui, content);
    named(resp, label).on_hover_text(label);
    inner.map(|i| i.inner)
}

/// A line of text after an icon of the same color. Its accessibility name is the text alone.
pub fn icon_label(ui: &mut Ui, icon: Icon, text: RichText, color: Color32) -> Response {
    atom_label(ui, icons::atom(icon, ICON, Some(color)), text.color(color))
}

/// A line of text after a mark or an icon. Its accessibility name is the text alone.
pub fn atom_label(ui: &mut Ui, mark: Atom<'static>, text: RichText) -> Response {
    let name = text.text().to_owned();
    let resp = WidgetAtom::new((mark, text)).gap(6.0).show(ui).response;
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &name));
    resp
}

/// A mark or an icon alone, which says `meaning` on hover and to assistive tools.
pub fn mark(ui: &mut Ui, mark: Atom<'static>, meaning: &str) -> Response {
    let resp = WidgetAtom::new(mark).show(ui).response;
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), meaning));
    resp.on_hover_text(meaning)
}

/// A count in a filled pill. Its accessibility name is the number.
pub fn badge(ui: &mut Ui, n: usize, color: Color32) -> Response {
    let text = n.to_string();
    let galley = ui.painter().layout_no_wrap(text.clone(), egui::FontId::new(12.0, fonts::strong()), theme::ON_ACCENT);
    let size = vec2((galley.size().x + 10.0).max(18.0), 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &text));
    ui.painter().rect_filled(rect, CornerRadius::same(9), color);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, theme::ON_ACCENT);
    resp
}

/// The mark of a status, `size` wide: a filled disc when waiting or running, a ring when idle, a
/// square when failed or ended. The shape says it without the color.
pub fn status_mark(p: &Painter, center: Pos2, size: f32, status: Option<TermStatus>) {
    let color = theme::status_color(status);
    match status {
        Some(TermStatus::WaitingInput | TermStatus::Running) => {
            p.circle_filled(center, size / 2.0, color);
        }
        None | Some(TermStatus::Idle) => {
            // Two points, less when the mark is drawn small (a card zoomed out).
            let width = if size < 8.0 { size * 2.0 / STATUS_MARK } else { (size * 2.0 / STATUS_MARK).max(2.0) };
            p.circle_stroke(center, (size - width) / 2.0, Stroke::new(width, color));
        }
        Some(TermStatus::Exited(_) | TermStatus::Dead) => {
            p.rect_filled(Rect::from_center_size(center, Vec2::splat(size)), CornerRadius::same((size / STATUS_MARK).round() as u8), color);
        }
    }
}

/// `status_mark` to put before the text of a button or a label.
pub fn status_atom(status: Option<TermStatus>) -> Atom<'static> {
    Atom::paint(Vec2::splat(STATUS_MARK), move |ui, args| status_mark(ui.painter(), args.rect.center(), STATUS_MARK, status)).atom_align(Align2::CENTER_CENTER)
}

/// The square of a project's color.
pub fn project_mark(p: &Painter, center: Pos2, color: Color32) {
    p.rect_filled(Rect::from_center_size(center, Vec2::splat(PROJECT_MARK)), CornerRadius::same(3), color);
}

/// `project_mark` to put before the text of a button or a label.
pub fn project_atom(color: [u8; 3]) -> Atom<'static> {
    Atom::paint(Vec2::splat(PROJECT_MARK), move |ui, args| project_mark(ui.painter(), args.rect.center(), theme::rgb(color)))
}

/// A button that opens or closes a panel: an icon and a text, on a lighter background while open.
pub fn toggle(ui: &mut Ui, on: bool, icon: Icon, text: RichText) -> Response {
    let color = if on { theme::TEXT } else { theme::TEXT_DIM };
    let fill = if on { theme::SURFACE_HI } else { Color32::TRANSPARENT };
    ui.add(Button::selectable(on, (icons::atom(icon, ICON, Some(color)), text.color(color))).fill(fill))
}

/// The main action of a place: filled with the accent color.
pub fn primary<'a>(icon: Option<Icon>, text: &str) -> Button<'a> {
    let text = RichText::new(text).family(fonts::strong()).color(theme::ON_ACCENT);
    match icon {
        Some(icon) => Button::new((icons::atom(icon, ICON, Some(theme::ON_ACCENT)), text)),
        None => Button::new(text),
    }
    .fill(theme::FOCUS)
}

/// A caution or a refusal, with its sign.
pub fn warning(ui: &mut Ui, text: impl Into<RichText>, color: Color32) -> Response {
    icon_label(ui, Icon::Warning, text.into(), color)
}

/// A floating chip over the canvas: its background and its border.
pub fn chip_frame(p: &Painter, rect: Rect, hot: bool) {
    p.rect_filled(rect, CornerRadius::same(theme::RADIUS), if hot { theme::SURFACE_HI } else { theme::SURFACE });
    p.rect_stroke(rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
}

/// "just now", "12 s ago", "3 min ago"…
pub fn age_label(now: u64, mtime: u64) -> String {
    if mtime == 0 {
        return String::new();
    }
    match now.saturating_sub(mtime) {
        0..=2 => t().just_now.into(),
        s @ 3..=59 => (t().secs_ago)(s),
        s @ 60..=3599 => (t().mins_ago)(s / 60),
        s @ 3600..=86_399 => (t().hours_ago)(s / 3600),
        s => (t().days_ago)(s / 86_400),
    }
}

/// Text as a header shows it: control characters and the invisible ones that reorder or hide
/// what is drawn around them (bidirectional controls, zero-width marks) dropped.
pub fn visible_text(text: &str) -> String {
    let hidden = |c: char| c.is_control() || matches!(c, '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).filter(|c| !hidden(*c) || *c == ' ').collect::<String>().trim().to_string()
}

/// The mark of a priority in a row (empty for none).
pub fn priority_mark(p: Priority) -> &'static str {
    match p {
        Priority::None => "",
        Priority::Low => "↓",
        Priority::Medium => "!",
        Priority::High => "!!",
        Priority::Urgent => "!!!",
    }
}

/// Modal confirmation. `Some(true)`: confirmed (button or Enter), `Some(false)`: cancelled
/// (button, Escape or click outside), `None`: still open.
pub fn confirm(ctx: &egui::Context, id: &str, title: &str, body: &str, ok_label: &str) -> Option<bool> {
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
        return Some(true);
    }
    confirm_dialog(ctx, id, title, body, ok_label, 380.0, None, true)
}

/// Like `confirm`, for a deletion: only a click on the button confirms (Enter does nothing), and
/// a long body scrolls instead of pushing the buttons off screen. `ready`: the button can be
/// clicked (`false` while what it would delete is not fully listed yet).
pub fn confirm_by_click(ctx: &egui::Context, id: &str, title: &str, body: &str, ok_label: &str, ready: bool) -> Option<bool> {
    // Swallowed: Enter must neither confirm nor reach a terminal.
    ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    let max = (ctx.content_rect().height() * 0.5).max(120.0);
    confirm_dialog(ctx, id, title, body, ok_label, 460.0, Some(max), ready)
}

/// Like `confirm_by_click`, with a body drawn by `body` (choices, a text field...). Enter is
/// swallowed unless `typing` (a multi-line field of the body has the keyboard: Enter is a new line
/// there, never a confirmation).
pub fn confirm_by_click_with(ctx: &egui::Context, id: &str, title: &str, ok_label: &str, ready: bool, typing: bool, mut body: impl FnMut(&mut egui::Ui)) -> Option<bool> {
    if !typing {
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    }
    let max = (ctx.content_rect().height() * 0.7).max(160.0);
    modal_dialog(ctx, id, title, ok_label, 520.0, Some(max), ready, &mut body)
}

#[allow(clippy::too_many_arguments)]
fn confirm_dialog(ctx: &egui::Context, id: &str, title: &str, body: &str, ok_label: &str, width: f32, max_body: Option<f32>, ready: bool) -> Option<bool> {
    modal_dialog(ctx, id, title, ok_label, width, max_body, ready, &mut |ui: &mut egui::Ui| {
        ui.label(body);
    })
}

#[allow(clippy::too_many_arguments)]
fn modal_dialog(ctx: &egui::Context, id: &str, title: &str, ok_label: &str, width: f32, max_body: Option<f32>, ready: bool, body: &mut dyn FnMut(&mut egui::Ui)) -> Option<bool> {
    let mut result = None;
    let modal = Modal::new(Id::unique(("confirm", id))).show(ctx, |ui| {
        ui.set_width(width);
        ui.label(strong(title, 16.0));
        ui.add_space(4.0);
        match max_body {
            Some(max) => {
                egui::ScrollArea::vertical().max_height(max).show(ui, |ui| body(ui));
            }
            None => body(ui),
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let danger = Button::new(RichText::new(ok_label).family(fonts::strong()).color(theme::ON_ACCENT))
                .fill(theme::FAILED)
                // Clicked only: never focused (Tab then Space must not confirm a deletion).
                .sense(egui::Sense::CLICK);
            if ui.add_enabled(ready, danger).clicked() {
                result = Some(true);
            }
            if ui.button(t().cancel).clicked() {
                result = Some(false);
            }
        });
    });
    if modal.should_close() && result.is_none() {
        result = Some(false);
    }
    result
}

/// Keys of a searchable list of `len` rows: the arrows move `selected`. Returns whether Enter was
/// pressed, and whether the selection moved.
pub fn list_keys(ctx: &egui::Context, selected: &mut usize, len: usize) -> (bool, bool) {
    let (down, up, enter) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::Enter)));
    if down {
        *selected += 1;
    }
    if up {
        *selected = selected.saturating_sub(1);
    }
    *selected = (*selected).min(len.saturating_sub(1));
    (enter, down || up)
}

/// Modal input box. `Some(true)`: confirmed, `Some(false)`: cancelled, `None`: still open.
pub fn text_prompt(ctx: &egui::Context, id: &str, title: &str, text: &mut String) -> Option<bool> {
    let mut result = None;
    let modal = Modal::new(Id::unique(("prompt", id))).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.label(title);
        let edit = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY).id(Id::unique(("prompt-edit", id))));
        if !edit.has_focus() && !edit.lost_focus() {
            edit.request_focus();
        }
        if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            result = Some(true);
        }
        ui.horizontal(|ui| {
            if ui.button(t().ok).clicked() {
                result = Some(true);
            }
            if ui.button(t().cancel).clicked() {
                result = Some(false);
            }
        });
    });
    if modal.should_close() && result.is_none() {
        result = Some(false);
    }
    result
}

/// `feat/very-long-branch-name` -> `feat/ver…anch-name`: keeps both ends, which tell branches apart.
pub fn elide_middle(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max || max < 3 {
        return s.to_string();
    }
    let tail = (max - 1) / 2;
    let head = max - 1 - tail;
    let chars: Vec<char> = s.chars().collect();
    format!("{}…{}", chars[..head].iter().collect::<String>(), chars[n - tail..].iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Shape, pos2};

    /// What `draw` paints.
    fn shapes(draw: impl Fn(&mut Ui)) -> Vec<Shape> {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        let mut out = ctx.run_ui(Default::default(), |ui| draw(ui));
        out.textures_delta.clear();
        out.shapes.into_iter().map(|s| s.shape).filter(|s| !matches!(s, Shape::Noop)).collect()
    }

    #[test]
    fn a_status_is_told_by_its_shape() {
        let mark = |status| shapes(|ui| status_mark(ui.painter(), pos2(50.0, 50.0), 9.0, status));
        for s in [TermStatus::WaitingInput, TermStatus::Running] {
            assert!(matches!(mark(Some(s)).as_slice(), [Shape::Circle(c)] if c.fill == theme::status_color(Some(s)) && c.stroke.is_empty()), "{s:?}: a disc");
        }
        for s in [None, Some(TermStatus::Idle)] {
            assert!(matches!(mark(s).as_slice(), [Shape::Circle(c)] if c.fill == Color32::TRANSPARENT && c.stroke.color == theme::IDLE), "{s:?}: a ring");
        }
        for s in [TermStatus::Exited(1), TermStatus::Dead] {
            assert!(matches!(mark(Some(s)).as_slice(), [Shape::Rect(r)] if r.fill == theme::FAILED), "{s:?}: a square");
        }
    }
}
