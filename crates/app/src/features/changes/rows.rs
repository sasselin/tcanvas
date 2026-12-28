//! The rows of a diff and their drawing: both line numbers, the sign, then the text, on a color as
//! wide as the panel; or the old text next to the new one, each side with its number and its sign.
//! The working changes and the review of a branch share them.
//!
//! The text is read once into rows (`rows`), and where each row starts is measured once per width.
//! A frame then only goes through the rows in view; their layout comes from egui's cache.
//!
//! Side by side, a row on screen holds one line or two (`diff::pairs`). The place of the reader is
//! always a line, never a row on screen: it means the same in both views.

use std::ops::Range;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::text_selection::LabelSelectionState;
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Pos2, Rangef, Rect, Response, ScrollArea, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};

use protocol::{ChangeKind, FileChange};

use super::diff::{self, FileDiff, FileStatus, Line, Pair, Part, pairs};
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets;

const FONT: f32 = 12.0;
/// Heights of a line and of a hunk's header, and what is above and below the sentence of a notice.
const LINE_H: f32 = 19.0;
const HUNK_H: f32 = 25.0;
const ABOUT_PAD: f32 = 4.0;
/// The same for the name of a file, and the room of its counts.
const FILE_PAD: f32 = 8.0;
const COUNTS_W: f32 = 120.0;
/// Pitch of the rows a wrapped line takes. A little less than a line: two lines selected together
/// never overlap, which egui needs to copy them one under the other.
const WRAPPED_H: f32 = 18.0;
/// Least width of a column of numbers, what is on the right of the numbers, and the sign's column.
const NUMBER_W: f32 = 46.0;
const NUMBER_PAD: f32 = 10.0;
const SIGN_W: f32 = 16.0;
/// On both sides of a hunk's header and of a notice, and on the right of a line.
const PAD: f32 = 14.0;
/// When both sides show: what is on the right of a line, and of its number, where the sign is.
const SIDE_PAD: f32 = 10.0;
const SIDE_NUMBER_PAD: f32 = 15.0;
const SIDE_SIGN: f32 = 11.0;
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
    /// The name of a file, above its lines, when several are shown; the lines added and removed, if
    /// they were counted.
    File {
        added: Option<u32>,
        removed: Option<u32>,
    },
}

/// How the rows are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// Long lines continue on the next row.
    pub wrap: bool,
    /// The old text next to the new one.
    pub sides: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Old,
    New,
}

/// What a selection stays in when both sides show: the lines of one side, or the rest (headers and
/// what is said about the file or a line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    Lines(Side),
    Rest,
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

    /// The name of a file among several.
    pub fn file(f: &FileChange) -> Self {
        let text = match &f.kind {
            ChangeKind::Renamed(from) => format!("{} → {}", shown(from), shown(&f.path)),
            _ => shown(&f.path),
        };
        Row { kind: Kind::File { added: f.added, removed: f.removed }, old: None, new: None, text }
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
            Kind::Context | Kind::File { .. } => theme::TEXT,
            Kind::Add => theme::ADDED,
            Kind::Del => theme::REMOVED,
            Kind::Note | Kind::About => theme::TEXT_DIM,
        }
    }

    fn background(&self) -> Option<Color32> {
        match self.kind {
            Kind::Hunk(_) => Some(theme::BG),
            Kind::File { .. } => Some(theme::SURFACE_HI),
            Kind::Add => Some(theme::ADDED_BG),
            Kind::Del => Some(theme::REMOVED_BG),
            Kind::Context | Kind::Note | Kind::About => None,
        }
    }

    /// What its line numbers say to assistive tools, on one side or for both at once.
    fn numbers(&self, side: Option<Side>) -> Option<String> {
        match (side, self.kind) {
            (Some(Side::Old), Kind::Context) => return self.old.map(t().diff_line_before),
            (Some(Side::New), Kind::Context) => return self.new.map(t().diff_line_after),
            _ => {}
        }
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
        matches!(self.kind, Kind::Hunk(_)) || self.fixed()
    }

    /// Always in view whole: it wraps, and does not move when the lines are scrolled sideways.
    fn fixed(&self) -> bool {
        matches!(self.kind, Kind::About | Kind::File { .. })
    }

    /// What is above and below the text of a row that is `fixed`.
    fn fixed_pad(&self) -> f32 {
        if self.kind == Kind::About { ABOUT_PAD } else { FILE_PAD }
    }

    /// Width of the text of a row that is `fixed`, in a page this wide: a file's counts are on its right.
    fn fixed_room(&self, width: f32) -> f32 {
        width - 2.0 * PAD - if self.kind == Kind::About { 0.0 } else { COUNTS_W }
    }

    fn zone(&self, side: Option<Side>) -> Zone {
        match (side, self.kind) {
            (Some(side), Kind::Context | Kind::Add | Kind::Del) => Zone::Lines(side),
            _ => Zone::Rest,
        }
    }
}

impl From<&Row> for Part {
    fn from(row: &Row) -> Self {
        match row.kind {
            Kind::Del => Part::Removed,
            Kind::Add => Part::Added,
            Kind::Context => Part::Kept,
            Kind::Note => Part::Note,
            Kind::Hunk(_) | Kind::About | Kind::File { .. } => Part::Head,
        }
    }
}

/// Text as a diff shows it: what would not be seen, or would change how the text around it reads
/// (control characters, bidirectional marks, most zero-width ones), is written out as `<U+202E>`.
/// Tabs stay, and so do the joiners that emoji and some scripts need, and the selectors of an
/// emoji's or a text's look (`U+FE0E`, `U+FE0F`).
pub fn shown(text: &str) -> String {
    let written = |c: char| !matches!(c, '\t' | '\u{200c}' | '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') && widgets::is_hidden(c);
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

/// A place in the diff: one of its rows (`Page::rows`), and how far into it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    row: usize,
    into: f32,
}

/// Where each row on screen starts, for a given layout: a diff can have thousands of rows.
struct Measured {
    width: f32,
    view: View,
    pixels_per_point: f32,
    /// One more than the rows: the last one is the total height.
    tops: Vec<f32>,
}

/// The rows of a file, or of a whole commit, on screen, and where the reader is in them.
pub struct Page {
    rows: Vec<Row>,
    /// The rows on screen when both sides show, and which one each of `rows` is in.
    pairs: Vec<Pair>,
    pair_of: Vec<usize>,
    /// Digits of the greatest line number, and columns of the longest line.
    digits: usize,
    columns: usize,
    measured: Option<Measured>,
    /// How many times the rows were measured (tests).
    measures: usize,
    /// The first row in view at the last frame and how far the page was scrolled then, and where to
    /// scroll at the next one.
    top: Place,
    scrolled: f32,
    go: Option<Place>,
    view: View,
    /// Where the selection was started, when both sides show.
    zone: Zone,
    /// What the scroll bar takes of the width.
    bar: f32,
}

impl Page {
    /// A file, from its first row.
    pub fn new(rows: Vec<Row>) -> Self {
        let mut page = Page {
            rows: vec![],
            pairs: vec![],
            pair_of: vec![],
            digits: 0,
            columns: 0,
            measured: None,
            measures: 0,
            top: Place::default(),
            scrolled: 0.0,
            go: Some(Place::default()),
            view: View::default(),
            zone: Zone::Rest,
            bar: 0.0,
        };
        page.set(rows);
        page
    }

    fn set(&mut self, rows: Vec<Row>) {
        self.digits = rows.iter().filter_map(|r| r.old.max(r.new)).max().unwrap_or(0).to_string().len();
        self.columns = rows.iter().filter(|r| !r.fixed()).map(|r| columns(&r.text) + if r.across() { 16 } else { 0 }).max().unwrap_or(0);
        self.pairs = pairs(&rows);
        self.pair_of = vec![0; rows.len()];
        for (i, pair) in self.pairs.iter().enumerate() {
            for row in lines_of(*pair) {
                self.pair_of[row] = i;
            }
        }
        self.rows = rows;
        self.measured = None;
    }

    /// The same file again, changed: what is being read stays where it is.
    pub fn refresh(&mut self, rows: Vec<Row>) {
        if rows == self.rows {
            return;
        }
        // Read from its top, it still is.
        if self.scrolled == 0.0 && self.go.is_none() {
            self.top = Place::default();
        }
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

    /// Width of what is before the text of a side: its numbers and its sign.
    fn side_gutter(&self, glyph: f32) -> f32 {
        NUMBER_W.max((self.digits as f32 * glyph + SIDE_NUMBER_PAD + 8.0).ceil())
    }

    /// Width of the text of a side.
    fn side_room(&self, width: f32, glyph: f32) -> f32 {
        half(width) - self.side_gutter(glyph) - SIDE_PAD
    }

    /// Finds where each row on screen starts, unless it is known for this width; only the lines that
    /// may not fit are laid out. Returns whether it did.
    fn measure(&mut self, ui: &Ui, width: f32, view: View) -> bool {
        let pixels_per_point = ui.ctx().pixels_per_point();
        if self.measured.as_ref().is_some_and(|m| m.width == width && m.view == view && m.pixels_per_point == pixels_per_point) {
            return false;
        }
        let glyph = glyph_width(ui);
        // How much higher than one line.
        let more = |row: &Row, room: f32| {
            let text = row.drawn();
            // One more column: rounding must never hide a second row.
            let fits = !view.wrap || (text.is_ascii() && (columns(&text) + 1) as f32 * glyph <= room);
            if fits { 0.0 } else { (layout(ui, row, room).rows.len().max(1) - 1) as f32 * WRAPPED_H }
        };
        let height = |row: usize, room: f32| {
            let row = &self.rows[row];
            match row.kind {
                Kind::About | Kind::File { .. } => layout(ui, row, row.fixed_room(width)).size().y + 2.0 * row.fixed_pad(),
                Kind::Hunk(_) => HUNK_H + more(row, width - 2.0 * PAD),
                _ => LINE_H + more(row, room),
            }
        };
        let room = width - 2.0 * self.number_width(glyph) - SIGN_W - PAD;
        let side_room = self.side_room(width, glyph);
        let shown = if view.sides { self.pairs.len() } else { self.rows.len() };
        let mut tops = Vec::with_capacity(shown + 1);
        tops.push(0.0);
        for i in 0..shown {
            let height = match self.shown(i) {
                Pair::Head(row) => height(row, room),
                // As high as the taller side.
                pair => lines_of(pair).map(|row| height(row, side_room)).fold(0.0, f32::max),
            };
            tops.push(tops[i] + height);
        }
        self.measured = Some(Measured { width, view, pixels_per_point, tops });
        self.measures += 1;
        true
    }

    /// Draws the rows in view. `id`: what the diff is about, so that a selection never passes from
    /// one file to another.
    pub fn ui(&mut self, ui: &mut Ui, id: Id, view: View) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let outer = ui.available_width();
        // Another view, or another width, may move every row: the first one in view stays.
        if std::mem::replace(&mut self.view, view) != view && self.go.is_none() {
            self.go = Some(Place { row: self.top.row, into: 0.0 });
        }
        if self.measure(ui, outer - self.bar, view) && self.go.is_none() {
            self.go = Some(self.top);
        }
        let area = if view.wrap { ScrollArea::vertical().horizontal_scroll_offset(0.0) } else { ScrollArea::both() };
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
                let top = asked.map_or_else(|| self.reading(viewport.min.y), |(place, _)| place);
                if self.measure(ui, outer - self.bar, view) && view.wrap {
                    self.go = Some(top);
                    ui.ctx().request_repaint();
                }
            }
            self.draw(ui, id, viewport);
        });
        let y = shown.state.clamped_offset().y;
        // Asked to go to a line, even one too close to the end to come first: it is the one being
        // read until the page is scrolled.
        self.top = asked.map_or_else(|| self.reading(y), |(place, _)| place);
        self.scrolled = y;
        // egui holds the offset within the previous content, which may have been shorter: this frame
        // is right, the next one needs to be told again.
        if let Some((place, wanted)) = asked
            && self.go.is_none()
            && (wanted.clamp(0.0, (shown.content_size.y - shown.inner_rect.height()).max(0.0)) - y).abs() > 0.5
        {
            self.go = Some(place);
            ui.ctx().request_repaint();
        }
    }

    fn tops(&self) -> &[f32] {
        self.measured.as_ref().map_or(&[0.0], |m| &m.tops)
    }

    /// The row on screen that holds a row of the diff.
    fn shown_in(&self, row: usize) -> usize {
        if self.view.sides { self.pair_of.get(row).copied().unwrap_or(self.pairs.len()) } else { row }
    }

    /// What a row on screen holds. In one column, each is a row of the diff.
    fn shown(&self, i: usize) -> Pair {
        if self.view.sides { self.pairs[i] } else { Pair::Head(i) }
    }

    fn offset(&self, place: Place) -> f32 {
        let tops = self.tops();
        let i = self.shown_in(place.row).min(tops.len() - 1);
        let height = tops.get(i + 1).map_or(0.0, |next| next - tops[i]);
        tops[i] + place.into.min((height - 1.0).max(0.0))
    }

    /// What is being read when the page is scrolled to `y`: the same line as long as it is the first
    /// one in view, and as long as the page is not scrolled.
    fn reading(&self, y: f32) -> Place {
        if (y - self.scrolled).abs() < 0.5 {
            return self.top;
        }
        let tops = self.tops();
        let i = tops.partition_point(|&top| top <= y).saturating_sub(1);
        let into = (y - tops[i]).max(0.0);
        if i + 1 >= tops.len() {
            return Place { row: self.rows.len(), into };
        }
        // Of two lines facing each other, the removed one: in one column, what follows it holds both.
        let row = if self.shown_in(self.top.row) == i { self.top.row } else { lines_of(self.shown(i)).next().unwrap_or(0) };
        Place { row, into }
    }

    fn draw(&mut self, ui: &mut Ui, id: Id, viewport: Rect) {
        let view = self.view;
        let glyph = glyph_width(ui);
        let number = self.number_width(glyph);
        let origin = ui.max_rect().min;
        // The numbers stay in view when the text is scrolled sideways: the text goes under them.
        let (left, right) = (origin.x + viewport.min.x, origin.x + viewport.max.x);
        let middle = left + half(viewport.width());
        let text_w = self.columns as f32 * glyph;
        let clip = ui.clip_rect();
        let mut lane = |side: Option<Side>, left: f32, right: f32| {
            let (gutter, room) = match side {
                None => (2.0 * number + SIGN_W, right - left - 2.0 * number - SIGN_W - PAD),
                Some(_) => (self.side_gutter(glyph), self.side_room(viewport.width(), glyph)),
            };
            let mut texts = ui.new_child(UiBuilder::new().id_salt(("diff-texts", side)));
            texts.set_clip_rect(clip.intersect(Rect::everything_right_of(left + gutter)).intersect(Rect::everything_left_of(right)));
            Lane { side, left, right, number, gutter, room, texts }
        };
        let whole = lane(None, left, right);
        let sides = view.sides.then(|| [lane(Some(Side::Old), left, middle - 1.0), lane(Some(Side::New), middle, right)]);
        ui.set_height(self.tops()[self.tops().len() - 1]);
        if !view.wrap {
            // One scroll for both sides: as far as the longest line of either needs.
            let lane = sides.as_ref().map_or(&whole, |[old, _]| old);
            ui.set_min_width(viewport.width() + (text_w - lane.room).max(0.0));
        }
        if let Some([_, new]) = &sides {
            self.start_selection(ui, clip, origin.y, new.left);
        }
        let (selecting, dragging, copying) = ui.input(|i| {
            let down = i.pointer.any_down();
            (down || i.pointer.any_released(), down, i.events.iter().any(|e| matches!(e, egui::Event::Copy | egui::Event::Cut)))
        });
        let selecting = selecting || ui.ctx().plugin::<LabelSelectionState>().lock().has_selection();
        let frame = FrameState { id, viewport, wrap: view.wrap, glyph, selecting, dragging, zone: view.sides.then_some(self.zone) };

        let tops = self.tops();
        for i in visible_lines(tops, viewport.min.y, viewport.max.y) {
            let until = |side: Option<Side>| copying.then(|| origin.y + self.copied_until(i, side));
            let y = Rangef::new(origin.y + tops[i], origin.y + tops[i + 1]);
            match (self.shown(i), &sides) {
                (Pair::Both { left, right }, Some([old, new])) => {
                    for (lane, row) in [(old, left), (new, right)] {
                        match row {
                            Some(row) => self.draw_row(ui, lane, row, y, until(lane.side), &frame),
                            None => {
                                ui.painter().rect_filled(Rect::from_x_y_ranges(lane.left..=lane.right, y), CornerRadius::ZERO, theme::BG);
                            }
                        }
                    }
                    ui.painter().vline(middle - 0.5, y, Stroke::new(1.0, theme::LINE));
                }
                (Pair::Head(row), _) => self.draw_row(ui, &whole, row, y, until(None), &frame),
                (Pair::Both { .. }, None) => {}
            }
        }
    }

    /// A press decides where the selection it starts stays: on one side, or out of both.
    fn start_selection(&mut self, ui: &Ui, clip: Rect, top: f32, middle: f32) {
        let pressed = ui.input(|i| (i.pointer.primary_pressed() && !i.modifiers.shift).then(|| i.pointer.interact_pos()).flatten());
        let Some(at) = pressed.filter(|at| clip.contains(*at)) else { return };
        let tops = self.tops();
        let i = tops.partition_point(|&y| y <= at.y - top).saturating_sub(1);
        let side = if at.x < middle { Side::Old } else { Side::New };
        self.zone = match self.pairs.get(i) {
            Some(Pair::Both { left, right }) => {
                let row = if side == Side::Old { left } else { right };
                // Nothing there: the drag goes on to the lines of that side.
                row.map_or(Zone::Lines(side), |row| self.rows[row].zone(Some(side)))
            }
            _ => Zone::Rest,
        };
    }

    /// How far down the text of the row on screen `i` reaches when it is copied. egui puts copied
    /// texts one under the other from where they are: it adds an empty line where there is a gap, and
    /// skips empty texts. So a text reaches the next one to copy (on its side, past the rows where the
    /// other side is alone), and an empty line, copied as a line break, starts inside the one above:
    /// no line break is added for it.
    fn copied_until(&self, i: usize, side: Option<Side>) -> f32 {
        let line = |i: usize| match (self.shown(i), side) {
            (Pair::Both { left, .. }, Some(Side::Old)) => left,
            (Pair::Both { right, .. }, Some(Side::New)) => right,
            (Pair::Head(row), None) => Some(row),
            _ => None,
        };
        let copied = |row: &usize| side.is_none() || self.rows[*row].zone(side) != Zone::Rest;
        let tops = self.tops();
        let next = (i + 1..tops.len() - 1).find_map(|i| Some((i, line(i).filter(copied)?)));
        next.map_or(tops[i + 1], |(i, row)| tops[i] + if self.rows[row].drawn().is_empty() { 2.0 } else { 0.0 })
    }

    /// Draws one row of the diff in its lane, at the height `y`. `until`: what the copied text of the
    /// row reaches down to.
    fn draw_row(&self, ui: &Ui, lane: &Lane, row: usize, y: Rangef, until: Option<f32>, frame: &FrameState) {
        let (index, row) = (row, &self.rows[row]);
        let id = lane.side.map_or_else(|| frame.id.with(index), |side| frame.id.with((side, index)));
        let (glyph, viewport) = (frame.glyph, frame.viewport);
        let area = Rect::from_x_y_ranges(lane.left..=lane.right, y);
        if let Some(color) = row.background() {
            ui.painter().rect_filled(area, CornerRadius::ZERO, color);
        }
        let (on, start) = if row.across() { (ui, PAD) } else { (&lane.texts, lane.gutter) };
        let room = match row.kind {
            Kind::About | Kind::File { .. } => row.fixed_room(area.width()),
            _ if !frame.wrap => f32::INFINITY,
            Kind::Hunk(_) => area.width() - 2.0 * PAD,
            _ => lane.room,
        };
        let pad = match row.kind {
            Kind::Hunk(_) => (HUNK_H - WRAPPED_H) / 2.0,
            Kind::About | Kind::File { .. } => row.fixed_pad(),
            _ => (LINE_H - WRAPPED_H) / 2.0,
        };
        let scrolled = if row.fixed() { 0.0 } else { viewport.min.x };
        let at = pos2(lane.left - scrolled + start, area.min.y + pad);
        let rect = area.with_min_x(at.x);
        // Side by side, a selection started in another zone does not enter this row.
        let active = frame.zone.is_none_or(|zone| zone == row.zone(lane.side));
        let long = room.is_infinite() && !row.across() && row.text.len() > PIECE && row.text.bytes().all(|b| b.is_ascii() && b != b'\t');
        if long && !(frame.selecting && active) {
            selectable(on, rect.with_max_x(at.x + row.text.len() as f32 * glyph), id, row);
            draw_pieces(on, row, at, glyph, viewport);
        } else {
            let mut galley = layout(on, row, room);
            let rect = rect.with_max_x(area.max.x.max(at.x + galley.size().x));
            if !active {
                if selectable(on, rect, id, row).hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Text);
                }
                on.painter().galley(at, galley, row.color());
            } else {
                // Dragged over the other side, the selection goes on along this one.
                let across = frame.dragging && matches!(frame.zone, Some(Zone::Lines(_)));
                let resp = if across { selectable(ui, Rect::from_x_y_ranges(ui.clip_rect().x_range(), y), id, row) } else { selectable(on, rect, id, row) };
                if let Some(until) = until {
                    let mut copied = if galley.text().is_empty() { (*self::galley(on, "\n".into(), row, room)).clone() } else { (*galley).clone() };
                    copied.rect.max.y = copied.rect.min.y + until - at.y;
                    galley = Arc::new(copied);
                }
                LabelSelectionState::label_text_selection(on, &resp, at, galley, row.color(), Stroke::NONE);
            }
        }
        if let Some(name) = row.numbers(lane.side) {
            let gutter = area.with_max_x(lane.left + lane.gutter);
            ui.interact(gutter, id.with("numbers"), Sense::hover()).widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &name));
        }
        if let Kind::File { added, removed } = row.kind {
            draw_counts(ui, area, added, removed);
        }
        draw_numbers(ui, row, lane, area.min.y + LINE_H / 2.0);
    }
}

/// What the rows drawn in a frame share.
struct FrameState {
    id: Id,
    viewport: Rect,
    wrap: bool,
    glyph: f32,
    selecting: bool,
    /// A button of the pointer is down.
    dragging: bool,
    /// The only zone the selection is in (`None`: anywhere).
    zone: Option<Zone>,
}

/// Where rows are drawn: the whole width (`side`: `None`), or one side of it.
struct Lane {
    side: Option<Side>,
    left: f32,
    right: f32,
    /// Width of a column of numbers when there are two, of all that comes before the text, and of the
    /// text.
    number: f32,
    gutter: f32,
    room: f32,
    /// Draws the texts, which never go over the numbers nor over the other side.
    texts: Ui,
}

/// Width of the left side, the line between both included.
fn half(width: f32) -> f32 {
    (width / 2.0).floor()
}

/// The lines of a row on screen, the old one first; a line on both sides once.
fn lines_of(pair: Pair) -> impl Iterator<Item = usize> {
    let (first, second) = match pair {
        Pair::Head(row) => (Some(row), None),
        Pair::Both { left, right } => (left, right.filter(|_| right != left)),
    };
    first.into_iter().chain(second)
}

/// The line numbers and the sign of a row, on the left of its first line, centered on `y`.
fn draw_numbers(ui: &Ui, row: &Row, lane: &Lane, y: f32) {
    let font = FontId::monospace(FONT);
    let text_x = lane.left + lane.gutter;
    let (numbers, sign_x) = match lane.side {
        None => (vec![(row.old, lane.left + lane.number - NUMBER_PAD), (row.new, lane.left + 2.0 * lane.number - NUMBER_PAD)], text_x - SIGN_W),
        Some(side) => (vec![(if side == Side::Old { row.old } else { row.new }, text_x - SIDE_NUMBER_PAD)], text_x - SIDE_SIGN),
    };
    for (number, x) in numbers {
        if let Some(n) = number {
            ui.painter().text(pos2(x, y), Align2::RIGHT_CENTER, n, font.clone(), theme::TEXT_DIM);
        }
    }
    if !row.sign().is_empty() {
        ui.painter().text(pos2(sign_x, y), Align2::LEFT_CENTER, row.sign(), font, row.color());
    }
}

/// On the right of a file's name: its lines added and removed.
fn draw_counts(ui: &Ui, area: Rect, added: Option<u32>, removed: Option<u32>) {
    let mut right = area.max.x - PAD;
    for (text, color) in [(removed.map(|n| format!("−{n}")), theme::REMOVED), (added.map(|n| format!("+{n}")), theme::ADDED)] {
        if let Some(text) = text {
            right -= ui.painter().text(pos2(right, area.center().y), Align2::RIGHT_CENTER, text, FontId::proportional(12.0), color).width() + 8.0;
        }
    }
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
        Kind::File { .. } => TextFormat::simple(FontId::new(14.0, fonts::strong()), row.color()),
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
        assert_eq!(shown("\u{26a0}\u{fe0f} ok"), "\u{26a0}\u{fe0f} ok", "an emoji's look stays");
        assert_eq!(shown("a\u{2028}b\u{e0041}c\u{e0100}"), "a<U+2028>b<U+E0041>c<U+E0100>", "a separator, a tag, a rare selector");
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
        view: View,
    }

    const VIEWS: [View; 4] = [View { wrap: false, sides: false }, View { wrap: true, sides: false }, View { wrap: false, sides: true }, View { wrap: true, sides: true }];

    fn panel(rows: Vec<Row>, view: View) -> Harness<'static, Shown> {
        i18n::set(Lang::En);
        Harness::builder()
            .with_size(Vec2::new(800.0, 400.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(|ui, s: &mut Shown| s.page.ui(ui, Id::unique("page"), s.view), Shown { page: Page::new(rows), view })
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
        for view in VIEWS {
            let wrap = view.wrap;
            for rows in [many(), long()] {
                let mut h = panel(rows, view);
                h.run_steps(3);
                let measures = h.state().page.measures;
                h.run_steps(20);
                assert_eq!(h.state().page.measures, measures, "{view:?}: not measured again");
                assert!(measures <= 2, "once, and once more when the scroll bar appears: {measures}");
                let (shapes, glyphs) = text_shapes(&h);
                // 22 rows fit: a number, a sign and up to three pieces of text each.
                assert!(shapes < 120, "{view:?}: {shapes} texts");
                assert!(wrap || glyphs < 40_000, "{glyphs} characters for what is in view");
            }
        }
    }

    #[test]
    fn a_long_plain_line_is_drawn_where_its_whole_text_would_be() {
        let mut h = panel(vec![added("x".repeat(3000), 1)], View::default());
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
            let mut h = panel(rows(&patch.files.iter().collect::<Vec<_>>(), false), View { wrap, sides: false });
            h.run_steps(2);
            // From the start of the first line to the end of the last one.
            let x = 8.0 + 2.0 * NUMBER_W + SIGN_W;
            let copied = copy(&mut h, pos2(x + 1.0, 8.0 + HUNK_H + 9.0), pos2(x + 300.0, 8.0 + HUNK_H + 4.0 * LINE_H + 9.0));
            assert_eq!(copied.as_deref(), Some("\tkept\ngone\nnew one\n\nlast"), "wrap {wrap}");
        }
    }

    /// What is copied after dragging from a point to another.
    fn copy(h: &mut Harness<'_, Shown>, from: Pos2, to: Pos2) -> Option<String> {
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
        h.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
    }

    /// Empty lines are copied, however many follow each other.
    #[test]
    fn empty_lines_are_copied() {
        let rows: Vec<Row> = ["a", "", "", "b", "", "c", "", "", "", "d"].iter().zip(1..).map(|(text, n)| added(*text, n)).collect();
        for view in VIEWS {
            let mut h = panel(rows.clone(), view);
            h.run_steps(2);
            let x = if view.sides { side_x(Side::New) } else { 8.0 + 2.0 * NUMBER_W + SIGN_W };
            assert_eq!(copy(&mut h, pos2(x + 1.0, 17.0), pos2(x + 100.0, 17.0 + 9.0 * LINE_H)).as_deref(), Some("a\n\n\nb\n\nc\n\n\n\nd"), "{view:?}");
        }
    }

    /// The rows of two files, each under its name, with their counts.
    fn two_named_files(first: &str, counts: u32) -> Vec<Row> {
        let patch = parse("diff --git a/a b/a\n@@ -1 +1 @@\n-old a\n+new a\ndiff --git a/b b/b\nnew file mode 100644\n@@ -0,0 +1,2 @@\n+new b\n+end b\n");
        let named = |path: &str, kind: ChangeKind| Row::file(&FileChange { path: path.into(), kind, added: Some(counts), removed: Some(counts), mtime: 0, binary: false });
        let files = [named(first, ChangeKind::Modified), named("b", ChangeKind::Renamed("was b".into()))];
        files.into_iter().zip(&patch.files).flat_map(|(name, file)| [vec![name], rows(&[file], false)].concat()).collect()
    }

    /// A panel this wide with the app's fonts, which the name of a file needs.
    fn panel_with_fonts(rows: Vec<Row>, view: View, width: f32) -> Harness<'static, Shown> {
        i18n::set(Lang::En);
        let mut installed = false;
        let mut h = Harness::builder().with_size(Vec2::new(width, 400.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            move |ui, s: &mut Shown| {
                // Known from the next frame.
                if std::mem::replace(&mut installed, true) {
                    s.page.ui(ui, Id::unique("page"), s.view);
                } else {
                    fonts::install(ui.ctx());
                }
            },
            Shown { page: Page::new(rows), view },
        );
        h.run_steps(4);
        h
    }

    /// A selection that goes from one file to the next takes the name between them, without an empty
    /// line around it; side by side, a side holds only its lines, and the names go with the headers.
    #[test]
    fn a_selection_across_two_files_copies_the_name_between_them() {
        use egui_kittest::kittest::Queryable;
        for view in VIEWS {
            let mut h = panel_with_fonts(two_named_files("a", 1), view, 800.0);
            let at = |h: &Harness<'_, Shown>, label: &str| h.get_by_label(label).rect().left_center() + vec2(1.0, 0.0);
            let (old, new, end) = (at(&h, "-old a"), at(&h, "+new a"), at(&h, "+end b") + vec2(200.0, 0.0));
            let across = copy(&mut h, if view.sides { new } else { old }, end);
            let expected = if view.sides { "new a\nnew b\nend b" } else { "old a\nnew a\nwas b → b\nNew file.\nLine 1\nnew b\nend b" };
            assert_eq!(across.as_deref(), Some(expected), "{view:?}");
            if view.sides {
                let name = at(&h, "a");
                let last = at(&h, "+new b");
                assert_eq!(copy(&mut h, name, pos2(name.x + 300.0, last.y)).as_deref(), Some("a\nLine 1\nwas b → b\nNew file.\nLine 1"), "{view:?}");
            }
        }
    }

    /// However long a name and narrow the panel, it shows whole and never under its counts, nor over
    /// the first line of its file.
    #[test]
    fn a_long_file_name_wraps_beside_its_counts() {
        use egui_kittest::kittest::Queryable;
        fn texts(shape: &Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let long = format!("src/{}/mod.rs", "a_very_long_folder_name/".repeat(6).trim_end_matches('/'));
        for view in VIEWS {
            for width in [800.0, 260.0] {
                let h = panel_with_fonts(two_named_files(&long, 99_999), view, width);
                let mut drawn = Vec::new();
                h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut drawn));
                let rect = |text: &str| drawn.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("{text} not drawn: {drawn:?}")).1;
                let (name, added, removed) = (rect(&long), rect("+99999"), rect("−99999"));
                assert!(name.max.x <= added.min.x && added.max.x <= removed.min.x && removed.max.x <= width, "{view:?} {width}: {name:?} {added:?} {removed:?}");
                assert!(name.max.y <= rect("Line 1").min.y && name.min.x >= 0.0, "{view:?} {width}: {name:?}");
                assert!(width > 300.0 || name.height() > 3.0 * 14.0, "on several lines: {name:?}");
                assert!(h.get_by_label(&long).rect().height() >= name.height());
            }
        }
    }

    /// Where the text of a side starts, in the harness.
    fn side_x(side: Side) -> f32 {
        let start = if side == Side::Old { 0.0 } else { half(800.0 - 16.0) };
        8.0 + start + NUMBER_W
    }

    #[test]
    fn a_selection_side_by_side_stays_on_its_side() {
        let text = "diff --git a/x b/x\n@@ -1,4 +1,5 @@\n kept\n-gone\n-\n+new one\n+second\n+third\n end\n@@ -20 +21 @@ fn f()\n-old tail\n+new tail\n\\ No newline at end of file\n";
        let patch = parse(text);
        for wrap in [false, true] {
            i18n::set(Lang::En);
            let mut h = panel(rows(&patch.files.iter().collect::<Vec<_>>(), false), View { wrap, sides: true });
            h.run_steps(2);
            let line = |n: f32| 8.0 + HUNK_H + n * LINE_H + 9.0;
            let tail = line(5.0) + HUNK_H;
            let (old, new) = (side_x(Side::Old), side_x(Side::New));
            let (olds, news) = ("kept\ngone\n\nend\nold tail", "kept\nnew one\nsecond\nthird\nend\nnew tail");
            assert_eq!(copy(&mut h, pos2(old + 1.0, line(0.0)), pos2(old + 200.0, tail)).as_deref(), Some(olds), "wrap {wrap}: the old text, without a gap where the new one is longer");
            assert_eq!(copy(&mut h, pos2(new + 1.0, line(0.0)), pos2(new + 200.0, tail)).as_deref(), Some(news), "wrap {wrap}");
            // Dragged into the other side, downwards then upwards: still the side it started on.
            assert_eq!(copy(&mut h, pos2(old + 1.0, line(0.0)), pos2(new + 200.0, tail)).as_deref(), Some(olds), "wrap {wrap}");
            assert_eq!(copy(&mut h, pos2(new + 200.0, tail), pos2(old + 1.0, line(0.0))).as_deref(), Some(news), "wrap {wrap}");
            // A header is selected alone.
            assert_eq!(copy(&mut h, pos2(8.0 + PAD + 1.0, 8.0 + 12.0), pos2(old + 100.0, line(2.0))).as_deref(), Some("Line 1"), "wrap {wrap}");
        }
    }

    #[test]
    fn a_row_is_as_high_as_its_taller_side() {
        let long = "word ".repeat(40);
        let del = |old: u32, text: &str| Row { kind: Kind::Del, old: Some(old), new: None, text: text.into() };
        let mut h = panel(vec![del(1, "a"), added(long.clone(), 1), context(2, 2), del(3, &long), del(4, "b"), added("c", 3)], View { wrap: true, sides: true });
        h.run_steps(3);
        let tops = h.state().page.tops().to_vec();
        let heights: Vec<f32> = tops.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(heights.len(), 4, "{heights:?}");
        assert!(heights[0] > 2.0 * LINE_H && heights[0] == heights[2], "{heights:?}");
        assert_eq!((heights[1], heights[3]), (LINE_H, LINE_H));
        h.state_mut().view.wrap = false;
        h.run_steps(2);
        assert_eq!(h.state().page.tops().last(), Some(&(4.0 * LINE_H)), "one line each without the wrap");
    }

    /// From one view to the other and back, the line read is the same one: of the lines removed or
    /// of those added, even where fewer rows are left to scroll.
    #[test]
    fn the_line_read_survives_the_views() {
        let del = |old: u32| Row { kind: Kind::Del, old: Some(old), new: None, text: format!("del {old}") };
        let rows: Vec<Row> = (1..=60).map(|n| context(n, n)).chain((61..=90).map(del)).chain((61..=90).map(|n| added("new", n))).chain((91..=100).map(|n| context(n, n))).collect();
        for line in [30, 70, 100, 125] {
            let mut h = panel(rows.clone(), View::default());
            h.run_steps(2);
            h.state_mut().page.go = Some(Place { row: line, into: 0.0 });
            h.run_steps(3);
            for view in [VIEWS[2], VIEWS[3], VIEWS[0], VIEWS[2], VIEWS[1]] {
                h.state_mut().view = view;
                h.run_steps(4);
                let page = &h.state().page;
                assert_eq!(page.top.row, line, "{view:?}");
                let (from, y) = (page.scrolled, page.tops()[page.shown_in(line)]);
                assert!(y >= from - 0.5 && y < from + 384.0, "line {line} is in view, {view:?}: {y} from {from}");
            }
        }
    }

    /// Each line says its side and what happened to it; the colors are not alone to say so.
    #[test]
    fn every_side_says_its_line_and_its_sign() {
        use egui_kittest::kittest::Queryable;
        let patch = parse("diff --git a/x b/x\n@@ -7,2 +9,2 @@\n kept\n-gone\n+new\ndiff --cc y\n@@@ -1,1 -1,1 +1,1 @@@\n- M\n++R\n");
        i18n::set(Lang::En);
        for file in &patch.files {
            let mut h = panel(rows(&[file], false), View { wrap: false, sides: true });
            h.run_steps(2);
            let x = |label: &str| h.get_by_label(label).rect().min.x;
            let names: &[(&str, Side)] = match file.path.as_str() {
                "x" => &[("line 7 before", Side::Old), ("line 9 after", Side::New), ("removed line 8", Side::Old), ("added line 10", Side::New), ("-gone", Side::Old), ("+new", Side::New)],
                // A resolved conflict has no old numbers: the signs are there.
                _ => &[("-M", Side::Old), ("+R", Side::New), ("added line 1", Side::New)],
            };
            for (name, side) in names {
                assert_eq!(x(name) >= side_x(Side::New) - NUMBER_W, *side == Side::New, "{name}");
            }
            let signs = h.output().shapes.iter().filter(|s| matches!(&s.shape, Shape::Text(t) if matches!(t.galley.text(), "+" | "-"))).count();
            assert_eq!(signs, 2, "drawn too");
        }
    }

    /// What a big diff costs: `cargo test --release -p tcanvas --lib big_diffs_are_cheap -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn big_diffs_are_cheap() {
        let many = || (1..=5000).map(|n| added(format!("    let value_{n} = compute({n}, \"some text\");"), n)).collect::<Vec<_>>();
        let long = || (1..=50).map(|n| added(format!("{n} {}", "word_and_more ".repeat(715)), n)).collect::<Vec<_>>();
        for (name, rows) in [("5000 lines", many()), ("50 lines of 10000 characters", long())] {
            for view in VIEWS {
                let mut h = panel(rows.clone(), view);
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
                println!("{name}, {view:?}: measured in {first:?}, then {frame:?} a frame, {} texts, {:?} to tessellate ({} meshes)", text_shapes(&h).0, start.elapsed(), meshes.len());
                assert!(frame < std::time::Duration::from_millis(4), "{frame:?}");
            }
        }
    }
}
