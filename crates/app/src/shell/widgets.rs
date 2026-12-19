//! Small shared UI components.

use std::sync::Arc;

use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Atom, AtomExt as _, Button, Color32, CornerRadius, FontId, Frame, Galley, Id, Key, Margin, Modal, Modifiers, Painter, Popup, PopupCloseBehavior, Pos2, Rect, RectAlign, Response, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetAtom, WidgetInfo, pos2, vec2,
};

use protocol::{Priority, TermStatus};

use crate::shell::event::Event;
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
            // Two points, less when the mark is drawn small.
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

/// Height of the buttons of the status bar.
pub const BAR_H: f32 = 30.0;

/// What a button of the status bar shows before its text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Icon(Icon),
    Status(TermStatus),
    /// Something is wrong.
    Warning,
}

/// A button of the status bar: a mark, then a text (none: the mark alone, in a square), without a
/// background until it is hovered or `on`.
pub struct BarButton<'a> {
    pub mark: Option<Mark>,
    pub text: &'a str,
    pub strong: bool,
    pub on: bool,
    /// A dimmed text and icon, until `on`.
    pub dim: bool,
}

impl BarButton<'_> {
    const PAD: f32 = 11.0;
    const GAP: f32 = 7.0;

    fn font(&self) -> FontId {
        if self.strong { FontId::new(14.0, fonts::strong()) } else { FontId::proportional(14.0) }
    }

    fn mark_width(&self) -> f32 {
        match self.mark {
            Some(Mark::Icon(_) | Mark::Warning) => MENU_ICON,
            Some(Mark::Status(_)) => STATUS_MARK,
            None => 0.0,
        }
    }

    pub fn width(&self, ui: &Ui) -> f32 {
        if self.text.is_empty() {
            return CONTROL_H;
        }
        let gap = if self.mark.is_some() { Self::GAP } else { 0.0 };
        (2.0 * Self::PAD + self.mark_width() + gap + text_width(ui, self.text, &self.font())).ceil()
    }

    /// Draws it in `rect`. `name`: what assistive tools read. Its id is its own, wherever it moves.
    pub fn show(&self, ui: &Ui, id: Id, rect: Rect, name: &str) -> Response {
        let resp = ui.interact(rect, id, Sense::click());
        resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, resp.enabled(), self.on, name));
        row_background(ui, &resp, rect, self.on || Popup::is_id_open(ui.ctx(), Popup::default_response_id(&resp)));
        let color = if self.dim && !self.on { theme::TEXT_DIM } else { theme::TEXT };
        let y = rect.center().y;
        let mut x = if self.text.is_empty() { rect.center().x - self.mark_width() / 2.0 } else { rect.min.x + Self::PAD };
        match self.mark {
            Some(Mark::Icon(icon)) => icon_at(ui, x, y, MENU_ICON, icon, color),
            Some(Mark::Warning) => icon_at(ui, x, y, MENU_ICON, Icon::Warning, theme::FAILED),
            Some(Mark::Status(status)) => status_mark(ui.painter(), pos2(x + STATUS_MARK / 2.0, y), STATUS_MARK, Some(status)),
            None => {}
        }
        if self.mark.is_some() {
            x += self.mark_width() + Self::GAP;
        }
        text_at(ui, x, y, line(ui, self.text, self.font(), color, f32::INFINITY));
        resp
    }
}

/// A row that scrolls sideways with the mouse wheel when it does not fit.
pub fn scrolling_row(ui: &mut Ui, salt: &str, add: impl FnOnce(&mut Ui)) {
    // The vertical wheel scrolls the row: no Shift needed.
    let row = ScrollArea::horizontal().id_salt(salt).scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden).scroll_source(ScrollSource::MOUSE_WHEEL);
    ui.scope(|ui| {
        ui.style_mut().always_scroll_the_only_direction = true;
        row.show(ui, add);
    });
}

/// The border of a field of a bar or a panel while it does not have the keyboard.
pub fn field_border(ui: &Ui, field: &Response) {
    if !field.has_focus() && !field.hovered() {
        ui.painter().rect_stroke(field.rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
    }
}

/// A field outside any window takes the keyboard from the terminal that has it; Escape in the field
/// gives it back. Call right after drawing the field (and giving it the focus, if so).
pub fn borrow_keyboard(ui: &Ui, field: &Response, events: &mut Vec<Event>) {
    if field.gained_focus() {
        events.push(Event::BorrowKeyboard);
    } else if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        if escape_pressed(ui) {
            events.push(Event::ReturnKeyboard);
        } else {
            field.request_focus();
        }
    }
}

/// Escape was pressed, not held down since before: its repeats leave nothing more.
pub fn escape_pressed(ui: &Ui) -> bool {
    ui.input(|i| i.events.iter().any(|ev| matches!(ev, egui::Event::Key { key: Key::Escape, pressed: true, repeat: false, .. })))
}

/// Something wrong with the app itself, said in the status bar.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    /// The details and the way out.
    pub hint: String,
    pub color: Color32,
    pub action: Option<NoticeAction>,
}

/// The button of a notice.
#[derive(Clone, Debug, PartialEq)]
pub struct NoticeAction {
    pub label: &'static str,
    pub enabled: bool,
    pub kind: NoticeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    InstallHooks,
    RetryAgent,
}

/// A choice among a few next to each other, or an option on or off: on a lighter background when
/// `on`.
pub fn segment(ui: &mut Ui, on: bool, enabled: bool, text: &str) -> Response {
    let color = if on { theme::TEXT } else { theme::TEXT_DIM };
    let fill = if on { theme::SURFACE_HI } else { Color32::TRANSPARENT };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(10.0, 4.0);
        ui.add_enabled(enabled, Button::selectable(on, strong(text, 13.0).color(color)).fill(fill).min_size(vec2(0.0, SEGMENT_H)))
    })
    .inner
}

/// Height of a `segment`.
pub const SEGMENT_H: f32 = 28.0;

pub fn segment_width(ui: &Ui, text: &str) -> f32 {
    text_width(ui, text, &FontId::new(13.0, fonts::strong())) + 20.0
}

/// Height of the header's buttons and of the rows of their menus.
pub const CONTROL_H: f32 = 32.0;
/// Around the text of a menu's row, and the side of its icon.
pub const MENU_PAD: f32 = 11.0;
pub const MENU_ICON: f32 = 16.0;
/// Between a button and its menu.
const MENU_GAP: f32 = 6.0;

/// One line of text, cut with an ellipsis past `width`.
pub fn line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

/// Width of a line of text.
pub fn text_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), font.clone(), theme::TEXT).size().x
}

/// Draws a line of text of a row, its left end at `x`, centered on `y`: the font's line is a little
/// low, the row's middle is the middle of its letters.
pub fn text_at(ui: &Ui, x: f32, y: f32, galley: Arc<Galley>) {
    let at = pos2(x, y - 1.0 - galley.size().y / 2.0);
    ui.painter().galley(at, galley, theme::TEXT);
}

/// An icon of `side` points, its left end at `x`, centered on `y`.
pub fn icon_at(ui: &Ui, x: f32, y: f32, side: f32, icon: Icon, color: Color32) {
    icons::paint(ui.painter(), Rect::from_center_size(pos2(x + side / 2.0, y), Vec2::splat(side)), icon, color);
}

/// The background of a row: selected or hovered, with a ring when reached with the keyboard.
pub fn row_background(ui: &Ui, resp: &Response, rect: Rect, on: bool) {
    let corners = CornerRadius::same(theme::RADIUS);
    if on || resp.hovered() || resp.context_menu_opened() {
        ui.painter().rect_filled(rect, corners, theme::SURFACE_HI);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, corners, Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
    }
}

/// A button without a background until it is hovered, or its menu `open`: its area and its name.
/// The caller draws what it shows. Its id is its own (`id`), wherever it moves.
pub fn area_button(ui: &mut Ui, id: Id, size: Vec2, label: &str) -> Response {
    let (_, rect) = ui.allocate_space(size);
    let resp = named(ui.interact(rect, id, Sense::click()), label);
    row_background(ui, &resp, rect, Popup::is_id_open(ui.ctx(), Popup::default_response_id(&resp)));
    resp
}

/// The menu `button` opens, its content `width` points wide, under the button (lined up with its
/// right end when `end`). A click inside does not close it: its rows do (`Ui::close`). Built with
/// `menu_row`, `menu_title` and `menu_rule`.
pub fn menu(button: &Response, width: f32, end: bool, content: impl FnOnce(&mut Ui)) {
    let frame = Frame::popup(&button.ctx.global_style()).inner_margin(Margin::same(6));
    let align = if end { RectAlign::BOTTOM_END } else { RectAlign::BOTTOM_START };
    let width = width.min(button.ctx.content_rect().width() - 32.0);
    Popup::menu(button).align(align).gap(MENU_GAP).width(width).frame(frame).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.style_mut().interaction.selectable_labels = false;
        content(ui);
    });
}

/// A row of a menu: an icon if any, then a text (cut when too long).
pub fn menu_row(ui: &mut Ui, icon: Option<Icon>, text: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), CONTROL_H), Sense::click());
    let resp = named(resp, text);
    row_background(ui, &resp, rect, false);
    menu_row_content(ui, rect, icon, text, theme::TEXT);
    resp
}

/// A row of a menu that can be disabled: dimmed then, and a click on it does nothing.
pub fn menu_row_enabled(ui: &mut Ui, icon: Option<Icon>, text: &str, enabled: bool) -> Response {
    if enabled {
        return menu_row(ui, icon, text);
    }
    let (rect, resp) = ui.add_enabled_ui(false, |ui| ui.allocate_exact_size(vec2(ui.available_width(), CONTROL_H), Sense::hover())).inner;
    let resp = named(resp, text);
    menu_row_content(ui, rect, icon, text, theme::TEXT_DIM);
    resp
}

fn menu_row_content(ui: &Ui, rect: Rect, icon: Option<Icon>, text: &str, color: Color32) {
    let (mut x, y) = (rect.min.x + MENU_PAD, rect.center().y);
    if let Some(icon) = icon {
        icon_at(ui, x, y, MENU_ICON, icon, color);
        x += MENU_ICON + 7.0;
    }
    text_at(ui, x, y, line(ui, text, FontId::proportional(14.0), color, rect.max.x - MENU_PAD - x));
}

/// The dimmed title of a part of a menu, with that much room above and below it.
pub fn menu_title(ui: &mut Ui, text: &str, above: f32, below: f32) -> Response {
    const LINE_H: f32 = 17.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), above + LINE_H + below), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    let galley = line(ui, text, FontId::new(13.0, fonts::strong()), theme::TEXT_DIM, rect.width() - 2.0 * MENU_PAD);
    text_at(ui, rect.min.x + MENU_PAD, rect.min.y + above + LINE_H / 2.0 + 1.0, galley);
    resp
}

/// The line between two parts of a menu.
pub fn menu_rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 13.0), Sense::hover());
    ui.painter().rect_filled(Rect::from_center_size(rect.center(), vec2(rect.width(), 1.0)), CornerRadius::ZERO, theme::LINE);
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
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).filter(|c| !is_hidden(*c)).collect::<String>().trim().to_string()
}

/// A control character, or an invisible one that reorders or hides what is drawn around it: line
/// and paragraph separators, tags (they can spell text nobody sees) and variation selectors
/// included.
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
                | '\u{e0100}'..='\u{e01ef}'
        )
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

/// `/home/me/code/api` -> `…/code/api`: keeps the end, which tells paths apart.
pub fn elide_start(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    format!("…{}", s.chars().skip(n + 1 - max.max(1)).collect::<String>())
}

/// `text` cut by `elide` (`elide_start`, `elide_middle`) to the most characters that fit in `width`.
pub fn elide_to_width(text: &str, width: f32, elide: fn(&str, usize) -> String, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_string();
    }
    // Longest cut that fits (cutting more never makes it wider).
    let (mut fits, mut over) = (3, text.chars().count());
    while over > fits + 1 {
        let max = (fits + over) / 2;
        if measure(&elide(text, max)) <= width { fits = max } else { over = max }
    }
    elide(text, fits)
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

    #[test]
    fn a_long_text_is_cut_to_the_room_it_has() {
        let wide = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(elide_to_width("~/api", 50.0, elide_start, wide), "~/api", "it fits");
        assert_eq!(elide_to_width("/home/me/code/api", 100.0, elide_start, wide), "…/code/api", "the end of a path");
        assert_eq!(elide_to_width("feat/very-long-branch", 110.0, elide_middle, wide), "feat/…ranch", "both ends of a branch");
        assert_eq!(elide_to_width("feat/very-long-branch", 5.0, elide_start, wide), "…ch", "never less than a few characters");
        assert_eq!(elide_to_width("ab", 5.0, elide_middle, wide), "ab");
    }
}
