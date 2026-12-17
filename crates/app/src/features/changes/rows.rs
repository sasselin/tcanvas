//! The rows of a diff and their drawing: both line numbers, the sign, then the text, on a color as
//! wide as the panel. The working changes and the review of a branch share them.
//!
//! The text is read once into rows (`rows`), and where each row starts is measured once per width.
//! A frame then only goes through the rows in view; their layout comes from egui's cache.

use std::ops::Range;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::text_selection::LabelSelectionState;
use egui::{Align2, Color32, CornerRadius, FontId, Galley, Id, Pos2, Rect, Response, ScrollArea, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};

use super::diff::{self, FileDiff, FileStatus, Line};
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets;

const FONT: f32 = 12.0;
/// Heights of a line and of a hunk's header, and what is above and below the sentence of a notice.
const LINE_H: f32 = 19.0;
const HUNK_H: f32 = 25.0;
const ABOUT_PAD: f32 = 4.0;
/// Pitch of the rows a wrapped line takes. A little less than a line: two lines selected together
/// never overlap, which egui needs to copy them one under the other.
const WRAPPED_H: f32 = 18.0;
/// Least width of a column of numbers, what is on the right of the numbers, and the sign's column.
const NUMBER_W: f32 = 46.0;
const NUMBER_PAD: f32 = 10.0;
const SIGN_W: f32 = 16.0;
/// On both sides of a hunk's header and of a notice, and on the right of a line.
const PAD: f32 = 14.0;
/// A plain line longer than this is drawn in pieces of this many characters, only those in view.
const PIECE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Starts at this line of the new file.
    Hunk(u32),
    Context,
    Add,
    Del,
    /// About the line above.
    Note,
    /// A sentence about the whole file.
    About,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    /// Line numbers, on the sides where the line exists.
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

impl Row {
    fn about(text: impl Into<String>) -> Self {
        Row { kind: Kind::About, old: None, new: None, text: text.into() }
    }

    /// The row of one line of a diff.
    pub fn of(line: &Line) -> Self {
        let (kind, old, new, text) = match line {
            Line::Hunk { new_start, context } => (Kind::Hunk(*new_start), None, None, context),
            Line::Context { old, new, text } => (Kind::Context, Some(*old), Some(*new), text),
            Line::Del { old, text } => (Kind::Del, Some(*old), None, text),
            Line::Add { new, text } => (Kind::Add, None, Some(*new), text),
            Line::Merged { new, sign: '+', text } => (Kind::Add, None, *new, text),
            Line::Merged { new, sign: '-', text } => (Kind::Del, None, *new, text),
            Line::Merged { new, text, .. } => (Kind::Context, None, *new, text),
            Line::Note(text) if text == "No newline at end of file" => return Row { kind: Kind::Note, old: None, new: None, text: t().diff_no_newline.into() },
            Line::Note(text) => (Kind::Note, None, None, text),
        };
        Row { kind, old, new, text: shown(text) }
    }

    pub fn sign(&self) -> &'static str {
        match self.kind {
            Kind::Add => "+",
            Kind::Del => "-",
            _ => "",
        }
    }

    /// What is drawn as the row's text.
    fn drawn(&self) -> String {
        match self.kind {
            Kind::Hunk(line) if self.text.is_empty() => (t().diff_hunk)(line),
            Kind::Hunk(line) => format!("{}   {}", (t().diff_hunk)(line), self.text),
            _ => self.text.clone(),
        }
    }

    fn color(&self) -> Color32 {
        match self.kind {
            Kind::Hunk(_) => theme::FOCUS,
            Kind::Context => theme::TEXT,
            Kind::Add => theme::ADDED,
            Kind::Del => theme::REMOVED,
            Kind::Note | Kind::About => theme::TEXT_DIM,
        }
    }

    fn background(&self) -> Option<Color32> {
        match self.kind {
            Kind::Hunk(_) => Some(theme::BG),
            Kind::Add => Some(theme::ADDED_BG),
            Kind::Del => Some(theme::REMOVED_BG),
            Kind::Context | Kind::Note | Kind::About => None,
        }
    }

    /// What its line numbers say to assistive tools.
    fn numbers(&self) -> Option<String> {
        match (self.old, self.new) {
            (Some(old), Some(new)) => Some((t().diff_kept_line)(old, new)),
            (None, Some(new)) if self.kind == Kind::Context => Some((t().diff_line)(new)),
            (None, Some(new)) => Some((t().diff_added_line)(new)),
            (Some(old), None) => Some((t().diff_removed_line)(old)),
            (None, None) => None,
        }
    }

    /// Takes the whole width, numbers included.
    fn across(&self) -> bool {
        matches!(self.kind, Kind::Hunk(_) | Kind::About)
    }
}

/// Text as a diff shows it: what would not be seen, or would change how the text around it reads
/// (control characters, bidirectional marks, most zero-width ones), is written out as `<U+202E>`.
/// Tabs stay, and so do the joiners that emoji and some scripts need.
pub fn shown(text: &str) -> String {
    let written = |c: char| !matches!(c, '\t' | '\u{200c}' | '\u{200d}') && widgets::is_hidden(c);
    if !text.contains(written) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        if written(c) { out.push_str(&format!("<U+{:04X}>", c as u32)) } else { out.push(c) }
    }
    out
}

/// The rows of a file: of its entry in the diff, or of its two entries when it became something else
/// (a file replaced by a link). `cut`: the text was cut inside it.
pub fn rows(files: &[&FileDiff], cut: bool) -> Vec<Row> {
    let mut out = Vec::with_capacity(files.iter().map(|f| f.lines.len() + 2).sum());
    for (i, file) in files.iter().enumerate() {
        let cut = cut && i + 1 == files.len();
        let empty = file.lines.is_empty() && !file.binary && !cut;
        match &file.status {
            FileStatus::Added => out.push(Row::about(if empty { t().diff_new_empty_file } else { t().diff_new_file })),
            FileStatus::Deleted => out.push(Row::about(if empty { t().diff_deleted_empty_file } else { t().diff_deleted_file })),
            FileStatus::Renamed { from } => out.push(Row::about(if empty { (t().diff_only_renamed)(&shown(from)) } else { (t().diff_renamed)(&shown(from)) })),
            FileStatus::Modified if empty => out.push(Row::about(t().diff_nothing)),
            FileStatus::Modified => {}
        }
        if file.binary {
            out.push(Row::about(t().diff_binary));
        }
        if file.conflicted() {
            out.push(Row::about(t().diff_conflicted));
        }
        let mut old_mode = None;
        for (k, line) in file.lines.iter().enumerate() {
            match line {
                Line::Note(text) if text == diff::TO_LF => out.push(Row::about((t().diff_endings)("CRLF", "LF"))),
                Line::Note(text) if text == diff::TO_CRLF => out.push(Row::about((t().diff_endings)("LF", "CRLF"))),
                Line::Note(text) if text.starts_with("old mode ") => old_mode = text.strip_prefix("old mode "),
                Line::Note(text) if text.starts_with("new mode ") => out.push(Row::about((t().diff_mode)(old_mode.take().unwrap_or("?"), &text["new mode ".len()..]))),
                // Nothing left in the new file: numbered from the old one.
                Line::Hunk { new_start: 0, .. } => {
                    let start = file.lines.get(k + 1).and_then(|l| Row::of(l).old).unwrap_or(0);
                    out.push(Row { kind: Kind::Hunk(start), ..Row::of(line) });
                }
                line => out.push(Row::of(line)),
            }
        }
        if cut {
            out.push(Row::about(t().diff_truncated));
        }
    }
    out
}

/// Where the line shown first went in a newer version of the same diff. The numbers of the old side
/// do not move when the file is edited: the closest line that has one is found again, and the first
/// line stays as far from it.
pub fn same_place(old: &[Row], new: &[Row], first: usize) -> usize {
    let last = new.len().saturating_sub(1);
    let numbered = |i: usize| old.get(i).and_then(|r| r.old).map(|n| (i, n));
    let near = (0..old.len()).find_map(|d| numbered(first + d).or_else(|| first.checked_sub(d).and_then(numbered)));
    let found = near.and_then(|(i, n)| Some((i, new.iter().position(|r| r.old.is_some_and(|m| m >= n))?)));
    found.map_or(first, |(i, at)| (at + first).saturating_sub(i)).min(last)
}

/// Lines to draw between `top` and `bottom`, given where each line starts (and, last, where the
/// last one ends).
pub fn visible_lines(tops: &[f32], top: f32, bottom: f32) -> Range<usize> {
    let lines = tops.len().saturating_sub(1);
    let first = tops.partition_point(|&y| y <= top).saturating_sub(1).min(lines);
    let end = tops.partition_point(|&y| y < bottom).min(lines);
    first..end.max(first)
}

/// A place in the rows: one of them, and how far into it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    row: usize,
    into: f32,
}

/// Where each row starts, for a given layout: a diff can have thousands of rows.
struct Measured {
    width: f32,
    wrap: bool,
    pixels_per_point: f32,
    /// One more than the rows: the last one is the total height.
    tops: Vec<f32>,
}

/// The rows of one file on screen, and where the reader is in them.
pub struct Page {
    rows: Vec<Row>,
    /// Digits of the greatest line number, and columns of the longest line.
    digits: usize,
    columns: usize,
    measured: Option<Measured>,
    /// How many times the rows were measured (tests).
    measures: usize,
    /// The first row in view at the last frame, and where to scroll at the next one.
    top: Place,
    go: Option<Place>,
    wrapped: bool,
    /// What the scroll bar takes of the width.
    bar: f32,
}

impl Page {
    /// A file, from its first row.
    pub fn new(rows: Vec<Row>) -> Self {
        let mut page = Page { rows: vec![], digits: 0, columns: 0, measured: None, measures: 0, top: Place::default(), go: Some(Place::default()), wrapped: false, bar: 0.0 };
        page.set(rows);
        page
    }

    fn set(&mut self, rows: Vec<Row>) {
        self.digits = rows.iter().filter_map(|r| r.old.max(r.new)).max().unwrap_or(0).to_string().len();
        self.columns = rows.iter().filter(|r| r.kind != Kind::About).map(|r| columns(&r.text) + if r.across() { 16 } else { 0 }).max().unwrap_or(0);
        self.rows = rows;
        self.measured = None;
    }

    /// The same file again, changed: what is being read stays where it is.
    pub fn refresh(&mut self, rows: Vec<Row>) {
        if rows == self.rows {
            return;
        }
        // Read from its top, it still is.
        if self.top != Place::default() {
            // Not drawn before the next change, it would be looked for again from here.
            self.top.row = same_place(&self.rows, &rows, self.top.row);
            self.go = Some(self.top);
        }
        self.set(rows);
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Width of a column of numbers.
    fn number_width(&self, glyph: f32) -> f32 {
        NUMBER_W.max((self.digits as f32 * glyph + NUMBER_PAD + 8.0).ceil())
    }

    /// Finds where each row starts, unless it is known for this width; only the rows that may not
    /// fit are laid out. Returns whether it did.
    fn measure(&mut self, ui: &Ui, width: f32, wrap: bool) -> bool {
        let pixels_per_point = ui.ctx().pixels_per_point();
        if self.measured.as_ref().is_some_and(|m| m.width == width && m.wrap == wrap && m.pixels_per_point == pixels_per_point) {
            return false;
        }
        let glyph = glyph_width(ui);
        let room = width - 2.0 * self.number_width(glyph) - SIGN_W - PAD;
        // How much higher than one line.
        let more = |row: &Row, room: f32| {
            let text = row.drawn();
            // One more column: rounding must never hide a second row.
            let fits = !wrap || (text.is_ascii() && (columns(&text) + 1) as f32 * glyph <= room);
            if fits { 0.0 } else { (layout(ui, row, room).rows.len().max(1) - 1) as f32 * WRAPPED_H }
        };
        let mut y = 0.0;
        let mut tops = Vec::with_capacity(self.rows.len() + 1);
        tops.push(y);
        for row in &self.rows {
            y += match row.kind {
                Kind::About => layout(ui, row, width - 2.0 * PAD).size().y + 2.0 * ABOUT_PAD,
                Kind::Hunk(_) => HUNK_H + more(row, width - 2.0 * PAD),
                _ => LINE_H + more(row, room),
            };
            tops.push(y);
        }
        self.measured = Some(Measured { width, wrap, pixels_per_point, tops });
        self.measures += 1;
        true
    }

    /// Draws the rows in view. `id`: what the diff is about, so that a selection never passes from
    /// one file to another.
    pub fn ui(&mut self, ui: &mut Ui, id: Id, wrap: bool) {
        ui.spacing_mut().item_spacing.y = 0.0;
        if std::mem::replace(&mut self.wrapped, wrap) != wrap && self.go.is_none() {
            self.go = Some(Place { row: self.top.row, into: 0.0 });
        }
        let outer = ui.available_width();
        // Another width may move every row: the first one in view stays.
        if self.measure(ui, outer - self.bar, wrap) && self.go.is_none() {
            self.go = Some(self.top);
        }
        let area = if wrap { ScrollArea::vertical().horizontal_scroll_offset(0.0) } else { ScrollArea::both() };
        let mut area = area.id_salt(("diff-rows", id)).auto_shrink([false, false]);
        let asked = self.go.take().map(|place| (place, self.offset(place)));
        if let Some((place, y)) = asked {
            area = area.vertical_scroll_offset(y);
            if place == Place::default() {
                area = area.horizontal_scroll_offset(0.0);
            }
        }
        let shown = area.show_viewport(ui, |ui, viewport| {
            // The scroll bar came or went: measured again, in place at the next frame.
            if (outer - self.bar - viewport.width()).abs() > 0.1 {
                self.bar = outer - viewport.width();
                let top = self.place(viewport.min.y);
                if self.measure(ui, outer - self.bar, wrap) && wrap {
                    self.go = Some(top);
                    ui.ctx().request_repaint();
                }
            }
            self.draw(ui, id, viewport, wrap);
        });
        let y = shown.state.clamped_offset().y;
        self.top = self.place(y);
        // egui holds the offset within the previous content, which may have been shorter: this frame
        // is right, the next one needs to be told again.
        if let Some((place, wanted)) = asked
            && self.go.is_none()
            && (wanted.clamp(0.0, (shown.content_size.y - shown.inner_rect.height()).max(0.0)) - y).abs() > 0.5
        {
            (self.top, self.go) = (place, Some(place));
            ui.ctx().request_repaint();
        }
    }

    fn tops(&self) -> &[f32] {
        self.measured.as_ref().map_or(&[0.0], |m| &m.tops)
    }

    fn offset(&self, place: Place) -> f32 {
        let tops = self.tops();
        let row = place.row.min(tops.len() - 1);
        let height = tops.get(row + 1).map_or(0.0, |next| next - tops[row]);
        tops[row] + place.into.min((height - 1.0).max(0.0))
    }

    fn place(&self, y: f32) -> Place {
        let tops = self.tops();
        let row = tops.partition_point(|&top| top <= y).saturating_sub(1);
        Place { row, into: (y - tops[row]).max(0.0) }
    }

    fn draw(&self, ui: &mut Ui, id: Id, viewport: Rect, wrap: bool) {
        let glyph = glyph_width(ui);
        let number = self.number_width(glyph);
        let gutter = 2.0 * number + SIGN_W;
        let tops = self.tops();
        let origin = ui.max_rect().min;
        ui.set_height(tops[tops.len() - 1]);
        if !wrap {
            ui.set_min_width(viewport.width().max(gutter + self.columns as f32 * glyph + PAD));
        }
        // The numbers stay in view when the text is scrolled sideways: the text goes under them.
        let (left, right) = (origin.x + viewport.min.x, origin.x + viewport.max.x);
        let clip = ui.clip_rect();
        let mut texts = ui.new_child(UiBuilder::new().id_salt("diff-texts"));
        texts.set_clip_rect(clip.with_min_x(clip.min.x.max(left + gutter)));
        let selecting = ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) || ui.ctx().plugin::<LabelSelectionState>().lock().has_selection();

        for i in visible_lines(tops, viewport.min.y, viewport.max.y) {
            let (row, id) = (&self.rows[i], id.with(i));
            let area = Rect::from_min_max(pos2(left, origin.y + tops[i]), pos2(right, origin.y + tops[i + 1]));
            if let Some(color) = row.background() {
                ui.painter().rect_filled(area, CornerRadius::ZERO, color);
            }
            let (on, start) = if row.across() { (&*ui, PAD) } else { (&texts, gutter) };
            let room = if wrap || row.kind == Kind::About { viewport.width() - start - PAD } else { f32::INFINITY };
            let pad = match row.kind {
                Kind::Hunk(_) => (HUNK_H - WRAPPED_H) / 2.0,
                Kind::About => ABOUT_PAD,
                _ => (LINE_H - WRAPPED_H) / 2.0,
            };
            let at = pos2(if row.kind == Kind::About { left } else { origin.x } + start, area.min.y + pad);
            let rect = area.with_min_x(at.x);
            let long = room.is_infinite() && !row.across() && row.text.len() > PIECE && row.text.bytes().all(|b| b.is_ascii() && b != b'\t');
            if long && !selecting {
                selectable(on, rect.with_max_x(at.x + row.text.len() as f32 * glyph), id, row);
                draw_pieces(on, row, at, glyph, viewport);
            } else {
                let galley = layout(on, row, room);
                let resp = selectable(on, rect.with_max_x(right.max(at.x + galley.size().x)), id, row);
                LabelSelectionState::label_text_selection(on, &resp, at, galley, row.color(), Stroke::NONE);
            }
            if let Some(name) = row.numbers() {
                let gutter = area.with_max_x(left + gutter);
                ui.interact(gutter, id.with("numbers"), Sense::hover()).widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &name));
                draw_numbers(ui, row, area, number);
            }
        }
    }
}

/// The line numbers and the sign, on the left of the first line of `area`.
fn draw_numbers(ui: &Ui, row: &Row, area: Rect, width: f32) {
    let (font, y) = (FontId::monospace(FONT), area.min.y + LINE_H / 2.0);
    for (number, side) in [(row.old, 1.0), (row.new, 2.0)] {
        if let Some(n) = number {
            ui.painter().text(pos2(area.min.x + side * width - NUMBER_PAD, y), Align2::RIGHT_CENTER, n, font.clone(), theme::TEXT_DIM);
        }
    }
    ui.painter().text(pos2(area.min.x + 2.0 * width, y), Align2::LEFT_CENTER, row.sign(), font, row.color());
}

/// The text of a row, to select, read by assistive tools with its sign.
fn selectable(ui: &Ui, rect: Rect, id: Id, row: &Row) -> Response {
    let resp = ui.interact(rect, id, Sense::click_and_drag() - Sense::FOCUSABLE);
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, format!("{}{}", row.sign(), row.drawn())));
    resp
}

/// The part in view of a long plain line, in pieces of a fixed length: their layout is found again
/// while scrolling sideways.
fn draw_pieces(ui: &Ui, row: &Row, at: Pos2, glyph: f32, viewport: Rect) {
    let hidden = (ui.clip_rect().min.x - at.x).max(0.0);
    let first = (hidden / glyph) as usize / PIECE * PIECE;
    let last = (((hidden + viewport.width()) / glyph) as usize + 1).min(row.text.len());
    for start in (first..last).step_by(PIECE) {
        let piece = row.text[start..(start + PIECE).min(row.text.len())].to_string();
        ui.painter().galley(at + vec2(start as f32 * glyph, 0.0), galley(ui, piece, row, f32::INFINITY), row.color());
    }
}

fn layout(ui: &Ui, row: &Row, room: f32) -> Arc<Galley> {
    galley(ui, row.drawn(), row, room)
}

fn galley(ui: &Ui, text: String, row: &Row, room: f32) -> Arc<Galley> {
    let format = match row.kind {
        Kind::About => TextFormat::simple(FontId::proportional(13.0), row.color()),
        _ => TextFormat { line_height: Some(WRAPPED_H), ..TextFormat::simple(FontId::monospace(FONT), row.color()) },
    };
    let mut job = LayoutJob::single_section(text, format);
    job.wrap.max_width = room.max(0.0);
    ui.painter().layout_job(job)
}

fn glyph_width(ui: &Ui) -> f32 {
    ui.fonts_mut(|f| f.glyph_width(&FontId::monospace(FONT), 'm'))
}

/// How many columns a text takes, or close to it: wide scripts take two.
fn columns(text: &str) -> usize {
    if text.is_ascii() {
        return text.len() + 3 * text.bytes().filter(|&b| b == b'\t').count();
    }
    text.chars().map(|c| if c == '\t' { 4 } else { 1 + usize::from(c >= '\u{1100}') }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::changes::diff::parse;
    use crate::shell::i18n::{self, Lang};
    use egui::{Event, Modifiers, PointerButton, Shape, Vec2};
    use egui_kittest::Harness;

    /// The rows of the only file of `text`, as sign and text.
    fn texts(text: &str, cut: bool) -> Vec<String> {
        i18n::set(Lang::En);
        let patch = parse(text);
        rows(&patch.files.iter().collect::<Vec<_>>(), cut).iter().map(|r| format!("{}{}", r.sign(), r.drawn())).collect()
    }

    fn added(text: impl Into<String>, new: u32) -> Row {
        Row { kind: Kind::Add, old: None, new: Some(new), text: text.into() }
    }

    fn context(old: u32, new: u32) -> Row {
        Row { kind: Kind::Context, old: Some(old), new: Some(new), text: format!("line {old}") }
    }

    #[test]
    fn a_diff_changed_several_times_while_hidden_keeps_its_place() {
        let text = |above: u32| {
            let added: String = (0..above).map(|i| format!("+new {i}\n")).collect();
            let kept: String = (1..=300).map(|i| format!(" line {i}\n")).collect();
            rows(&[&parse(&format!("diff --git a/x b/x\n@@ -1,300 +1,{} @@\n{added}{kept}", 300 + above)).files[0]], false)
        };
        let mut page = Page::new(text(0));
        page.top = Place { row: 262, into: 3.0 };
        let read = page.rows[262].text.clone();
        for above in [40, 80, 120] {
            page.refresh(text(above));
            let place = page.go.unwrap();
            assert_eq!((page.rows[place.row].text.as_str(), place.into), (read.as_str(), 3.0));
        }
    }

    #[test]
    fn every_state_of_a_file_is_said() {
        let head = "diff --git a/x b/x\n";
        assert_eq!(
            texts(&format!("{head}new file mode 100644\n--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+a\n\\ No newline at end of file\n"), false),
            ["New file.", "Line 1", "+a", "No newline at the end of the file"]
        );
        assert_eq!(texts(&format!("{head}new file mode 100644\n"), false), ["New file, empty."]);
        assert_eq!(texts(&format!("{head}deleted file mode 100644\n@@ -4 +0,0 @@ fn f()\n-a\n"), false), ["Deleted file.", "Line 4   fn f()", "-a"], "numbered from what it was");
        assert_eq!(texts(&format!("{head}deleted file mode 100644\n"), false), ["Deleted file, it was empty."]);
        assert_eq!(texts(&format!("{head}rename from old/x\nrename to x\n"), false), ["Renamed from old/x, nothing else changed."]);
        assert_eq!(texts(&format!("{head}rename from old/x\nrename to x\n@@ -1 +1 @@\n-a\n+b\n"), false), ["Renamed from old/x.", "Line 1", "-a", "+b"]);
        assert_eq!(texts(&format!("{head}old mode 100644\nnew mode 100755\n"), false), ["Permissions changed from 100644 to 100755."]);
        assert_eq!(texts(&format!("{head}@@ -1 +1 @@\n-a\r\n+a\n"), false), ["Line endings changed from CRLF to LF.", "Line 1", "-a", "+a"]);
        assert_eq!(texts("diff --cc x\nindex 1,2..3\nmode 100644,100644..100755\n", false), ["Permissions changed from 100644 to 100755."]);
        assert_eq!(texts(&format!("{head}Binary files a/x and b/x differ\n"), false), ["Binary file: its content is not shown."]);
        assert_eq!(texts(&format!("{head}new file mode 100644\nBinary files /dev/null and b/x differ\n"), false), ["New file.", "Binary file: its content is not shown."]);
        let merged = texts("diff --cc x\n@@@ -1,1 -1,1 +1,1 @@@\n- M\n -S\n++R\n", false);
        assert_eq!(merged[1..], ["Line 1", "-M", "-S", "+R"], "a resolved conflict: a sentence, then its lines");
        assert!(merged[0].starts_with("This merge resolved conflicts in this file."));
        assert_eq!(texts(&format!("{head}index 1..2\n"), false), ["Nothing to show for this file."]);
        // Cut in its header, then in a hunk.
        assert_eq!(texts(&format!("{head}new file mode 100644\n"), true), ["New file.", "This diff is too large: it is cut here."]);
        assert_eq!(texts(&format!("{head}@@ -1,9 +1,9 @@\n a\n-b"), true), ["Line 1", "a", "-b", "This diff is too large: it is cut here."]);
        // A file replaced by a link: two entries of the same path.
        assert_eq!(
            texts(&format!("{head}deleted file mode 100644\n@@ -1 +0,0 @@\n-a\n{head}new file mode 120000\n@@ -0,0 +1 @@\n+y\n"), false),
            ["Deleted file.", "Line 1", "-a", "New file.", "Line 1", "+y"]
        );
    }

    #[test]
    fn invisible_characters_are_written_out() {
        assert_eq!(shown("a\tb \u{e9}\u{4f60}"), "a\tb \u{e9}\u{4f60}");
        assert_eq!(shown("if \u{202e}x\u{2069}\u{7} \u{1b}[0m\u{feff}\u{200b}"), "if <U+202E>x<U+2069><U+0007> <U+001B>[0m<U+FEFF><U+200B>");
        assert_eq!(shown("a\rb"), "a<U+000D>b");
        assert_eq!(shown("\u{1f468}\u{200d}\u{1f4bb}"), "\u{1f468}\u{200d}\u{1f4bb}", "one emoji, not three");
    }

    #[test]
    fn the_visible_lines_follow_their_heights() {
        // Three lines: 10, 50 then 20 high.
        let tops = [0.0, 10.0, 60.0, 80.0];
        assert_eq!(visible_lines(&tops, 0.0, 80.0), 0..3);
        assert_eq!(visible_lines(&tops, 0.0, 10.0), 0..1);
        assert_eq!(visible_lines(&tops, 30.0, 40.0), 1..2, "inside the tall one");
        assert_eq!(visible_lines(&tops, 10.0, 61.0), 1..3);
        assert_eq!(visible_lines(&tops, 500.0, 600.0), 3..3, "past the end");
        assert_eq!(visible_lines(&[0.0], 0.0, 100.0), 0..0, "no line");
    }

    #[test]
    fn the_first_line_is_found_again_in_a_newer_diff() {
        let old: Vec<Row> = (1..=50).map(|n| context(n, n)).collect();
        // Three lines added above: the same line is three rows further.
        let new: Vec<Row> = (1..=3).map(|n| added("new", n)).chain((1..=50).map(|n| context(n, n + 3))).collect();
        assert_eq!(same_place(&old, &new, 20), 23);
        assert_eq!(same_place(&new, &old, 23), 20);
        // On an added line: placed from the closest line that was there before.
        assert_eq!(same_place(&new, &old, 2), 0);
        // The line is no longer near a change: the next one. Nothing left after: not past the end.
        assert_eq!(same_place(&old, &old[30..], 20), 0);
        assert_eq!(same_place(&old, &old[..10], 40), 9);
        // A new file has no old side: the same row.
        let lines: Vec<Row> = (1..=9).map(|n| added("x", n)).collect();
        assert_eq!((same_place(&lines, &lines, 4), same_place(&lines, &[], 4), same_place(&[], &lines, 0)), (4, 0, 0));
    }

    struct Shown {
        page: Page,
        wrap: bool,
    }

    fn panel(rows: Vec<Row>, wrap: bool) -> Harness<'static, Shown> {
        i18n::set(Lang::En);
        Harness::builder()
            .with_size(Vec2::new(800.0, 400.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(|ui, s: &mut Shown| s.page.ui(ui, Id::unique("page"), s.wrap), Shown { page: Page::new(rows), wrap })
    }

    fn text_shapes(h: &Harness<'_, Shown>) -> (usize, usize) {
        fn count(shape: &Shape, out: &mut (usize, usize)) {
            match shape {
                Shape::Text(t) => *out = (out.0 + 1, out.1 + t.galley.num_vertices / 4),
                Shape::Vec(shapes) => shapes.iter().for_each(|s| count(s, out)),
                _ => {}
            }
        }
        let mut out = (0, 0);
        h.output().shapes.iter().for_each(|s| count(&s.shape, &mut out));
        out
    }

    /// Review focus: thousands of lines, or very long ones, are measured once and only the rows in
    /// view are drawn.
    #[test]
    fn only_the_rows_in_view_are_drawn_and_they_are_measured_once() {
        let many = || (1..=5000).map(|n| added(format!("line {n}"), n)).collect::<Vec<_>>();
        let long = || (1..=40).map(|n| added(format!("{n} {}", "word_and_more ".repeat(750)), n)).collect::<Vec<_>>();
        for wrap in [false, true] {
            for rows in [many(), long()] {
                let mut h = panel(rows, wrap);
                h.run_steps(3);
                let measures = h.state().page.measures;
                h.run_steps(20);
                assert_eq!(h.state().page.measures, measures, "wrap {wrap}: not measured again");
                assert!(measures <= 2, "once, and once more when the scroll bar appears: {measures}");
                let (shapes, glyphs) = text_shapes(&h);
                // 22 rows fit: a number, a sign and up to three pieces of text each.
                assert!(shapes < 120, "wrap {wrap}: {shapes} texts");
                assert!(wrap || glyphs < 40_000, "{glyphs} characters for what is in view");
            }
        }
    }

    #[test]
    fn a_long_plain_line_is_drawn_where_its_whole_text_would_be() {
        let mut h = panel(vec![added("x".repeat(3000), 1)], false);
        h.run_steps(2);
        let glyph = |h: &Harness<'_, Shown>| h.ctx.fonts_mut(|f| f.glyph_width(&FontId::monospace(FONT), 'm'));
        let whole = h.ctx.fonts_mut(|f| f.layout_no_wrap("x".repeat(3000), FontId::monospace(FONT), Color32::WHITE).size().x);
        assert!((whole - 3000.0 * glyph(&h)).abs() < 1.0, "{whole}");
    }

    /// Dragging over lines selects them all; what is copied is their text alone.
    #[test]
    fn copied_lines_have_no_number_nor_sign() {
        let text = "diff --git a/x b/x\n@@ -1,3 +1,4 @@\n \tkept\n-gone\n+new one\n+\n+last\n";
        let patch = parse(text);
        for wrap in [false, true] {
            i18n::set(Lang::En);
            let mut h = panel(rows(&patch.files.iter().collect::<Vec<_>>(), false), wrap);
            h.run_steps(2);
            // From the start of the first line to the end of the last one.
            let x = 8.0 + 2.0 * NUMBER_W + SIGN_W;
            let (from, to) = (pos2(x + 1.0, 8.0 + HUNK_H + 9.0), pos2(x + 300.0, 8.0 + HUNK_H + 4.0 * LINE_H + 9.0));
            let press = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            h.event(Event::PointerMoved(from));
            h.event(press(from, true));
            h.step();
            for k in 1..=5 {
                h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 5.0)));
                h.step();
            }
            h.event(press(to, false));
            h.step();
            h.event(Event::Copy);
            h.step();
            let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            });
            assert_eq!(copied.as_deref(), Some("\tkept\ngone\nnew one\n\nlast"), "wrap {wrap}");
        }
    }

    /// What a big diff costs: `cargo test --release -p tcanvas --lib big_diffs_are_cheap -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn big_diffs_are_cheap() {
        let many = || (1..=5000).map(|n| added(format!("    let value_{n} = compute({n}, \"some text\");"), n)).collect::<Vec<_>>();
        let long = || (1..=50).map(|n| added(format!("{n} {}", "word_and_more ".repeat(715)), n)).collect::<Vec<_>>();
        for (name, rows) in [("5000 lines", many()), ("50 lines of 10000 characters", long())] {
            for wrap in [false, true] {
                let mut h = panel(rows.clone(), wrap);
                h.run_steps(3);
                // Other lines: nothing of the layout is in egui's cache.
                let other = rows.iter().map(|r| added(format!("other {}", r.text), r.new.unwrap_or(0))).collect();
                h.state_mut().page = Page::new(other);
                let start = std::time::Instant::now();
                h.step();
                let first = start.elapsed();
                let start = std::time::Instant::now();
                h.run_steps(100);
                let frame = start.elapsed() / 100;
                let shapes = h.output().shapes.clone();
                let start = std::time::Instant::now();
                let meshes = h.ctx.tessellate(shapes, 1.0);
                println!("{name}, wrap {wrap}: measured in {first:?}, then {frame:?} a frame, {} texts, {:?} to tessellate ({} meshes)", text_shapes(&h).0, start.elapsed(), meshes.len());
                assert!(frame < std::time::Duration::from_millis(4), "{frame:?}");
            }
        }
    }
}
