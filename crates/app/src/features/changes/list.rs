//! The left side of the Changes tab: the uncommitted files, then the latest commits, the one shown
//! unfolded on its message and its files. The review of a branch uses the same rows.

use egui::{Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};
use protocol::{ChangeKind, CommitInfo, FileChange};

use super::rows::shown;
use super::{ADD, Changes, DEL, HUNK, LIST_PAD, Target, diff, split_path};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets::{self, age_label};
use crate::shell::world::unix_now;

/// A file touched more recently than this is highlighted: you see the AI at work.
const RECENT_SECS: u64 = 10;

/// Heights of the rows of the list: its titles, a file, a commit, "Show all".
const TITLE_H: f32 = 30.0;
const FILE_H: f32 = 27.0;
const COMMIT_H: f32 = 29.0;
const MORE_H: f32 = 26.0;
/// Around the content of the rows, and before the files of a commit.
const ROW_PAD: f32 = 10.0;
const COMMIT_INDENT: f32 = 10.0;
/// Where a file's name starts in its row.
const NAME_X: f32 = ROW_PAD + 20.0;
/// Most of the height a commit's message takes: its files stay in view, it scrolls.
const MESSAGE_H: f32 = 90.0;

/// Uncommitted files listed until "Show all": the commits stay in view under them.
pub const FILES_SHOWN: usize = 5;

/// Which of the `n` uncommitted files are listed. The `chosen` one always is.
pub fn listed(n: usize, chosen: Option<usize>, all: bool) -> Vec<usize> {
    let first = if all { n } else { n.min(FILES_SHOWN) };
    (0..first).chain(chosen.filter(|&i| i >= first && i < n)).collect()
}

/// What happened in a commit's row.
pub(super) struct CommitRow {
    pub clicked: bool,
    /// There was no room for the whole summary.
    pub cut: bool,
}

impl Changes {
    /// The uncommitted files, then the latest commits. `folder`: what is shown, with
    /// its branch, said above them unless they are `named` in the header.
    pub(super) fn list_ui(&mut self, ui: &mut Ui, key: &str, folder: &str, named: bool, events: &mut Vec<Event>) {
        let Some(set) = self.sets.get(key).cloned() else {
            inset(ui, |ui| {
                widgets::icon_label(ui, Icon::Folder, RichText::new(folder), theme::TEXT_DIM);
                ui.label(RichText::new(t().waiting_for_agent).color(theme::TEXT_DIM));
            });
            return;
        };
        let now = unix_now();
        let root = set.root.as_deref().unwrap_or(folder);
        let branch = set.branch.as_deref().or(set.detached.then_some(t().detached_head));
        if set.error.is_some() || (!named && branch.is_some()) {
            inset(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    widgets::icon_label(ui, Icon::Folder, RichText::new(root), theme::TEXT_DIM).on_hover_text(root);
                    if let Some(b) = branch {
                        widgets::icon_label(ui, Icon::Branch, RichText::new(b), theme::TEXT);
                    }
                });
            });
        }
        if let Some(err) = &set.error {
            inset(ui, |ui| widgets::warning(ui, t().problem(err), theme::FAILED));
        } else {
            let place = branch.map_or_else(|| root.to_string(), |b| format!("{root}\n{b}"));
            let n = set.files.len();
            let totals = set.git.then(|| set.files.iter().fold((0, 0), |(a, r), f| (a + u64::from(f.added.unwrap_or(0)), r + u64::from(f.removed.unwrap_or(0))))).filter(|_| n > 1);
            let (word, count) = if set.git { (t().uncommitted.to_string(), Some(n)) } else { ((t().file_count)(n), None) };
            title_row(ui, &word, count, totals).on_hover_text(place);
        }
        let n_files = set.files.len();
        if !set.git && set.error.is_none() {
            note(ui, t().not_a_git_repo);
        }
        if set.files.is_empty() && set.error.is_none() {
            note(ui, if set.git { t().all_committed } else { t().nothing_modified });
        }
        let chosen = self.selected(key).and_then(|path| set.files.iter().position(|f| f.path == path));
        let all = self.all_files.contains(key);
        for i in listed(n_files, chosen, all) {
            let f = &set.files[i];
            if self.file_row(ui, f, &(t().modified_file)(&f.path), 0.0, now, chosen == Some(i)) {
                self.follow = false;
                self.select(key, Target::File(f.path.clone()), events);
            }
        }
        if n_files > FILES_SHOWN && more_row(ui, key, n_files, all) && !self.all_files.remove(key) {
            self.all_files.insert(key.to_string());
        }
        if set.truncated {
            note(ui, t().list_truncated);
        }
        if !set.commits.is_empty() {
            ui.add_space(8.0);
            title_row(ui, t().recent_commits, None, None);
            for c in &set.commits {
                let on = matches!(self.selected_target(key), Some(Target::Commit { sha, .. }) if sha == &c.sha);
                let top = ui.cursor().min.y;
                let row = self.commit_row(ui, c, now, on);
                if row.clicked {
                    self.follow = false;
                    if on {
                        // Again: folded, and nothing shown until something is picked.
                        self.deselect(key);
                    } else {
                        self.select(key, Target::Commit { sha: c.sha.clone(), file: None }, events);
                    }
                }
                let on = on && !row.clicked;
                if on && let Some(file) = self.commit_details_ui(ui, key, &c.sha, row.cut, now) {
                    self.follow = false;
                    self.select(key, Target::Commit { sha: c.sha.clone(), file }, events);
                }
                if on && self.diff.as_mut().is_some_and(|d| d.key == key && std::mem::take(&mut d.reveal)) {
                    // Its row stays in view, with as many of its files as there is room for.
                    let bottom = ui.cursor().min.y.min(top + ui.clip_rect().height());
                    ui.scroll_to_rect(Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=bottom), None);
                }
            }
        }
        let fading = set.files.iter().any(|f| now.saturating_sub(f.mtime) < RECENT_SECS);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(if fading { 250 } else { 5000 }));
    }

    /// Under the commit shown: the rest of its message, then its files, under a row for all of them.
    /// Returns what was clicked: a file, or all of them (`Some(None)`).
    fn commit_details_ui(&self, ui: &mut Ui, key: &str, sha: &str, cut: bool, now: u64) -> Option<Option<String>> {
        let d = self.diff.as_ref().filter(|d| d.key == key && d.target.reply_key() == sha)?;
        let answer = d.answer.as_ref()?;
        if let Some(commit) = &answer.commit {
            message_ui(ui, sha, commit, cut);
        }
        let mut clicked = None;
        if !answer.files.is_empty() && answer.only_file().is_none() && all_files_row(ui, sha, (!answer.truncated).then_some(answer.files.len() as u64), COMMIT_INDENT, d.path().is_none()) {
            clicked = Some(None);
        }
        for f in &answer.files {
            if self.file_row(ui, f, &(t().commit_file)(&f.path), COMMIT_INDENT, now, d.path() == Some(&f.path)) {
                clicked = Some(Some(f.path.clone()));
            }
        }
        if answer.truncated && !answer.files.is_empty() {
            note(ui, t().commit_truncated);
        }
        clicked
    }

    /// The row of a file, `name` for assistive tools. Returns `true` if it was clicked.
    pub(super) fn file_row(&self, ui: &mut Ui, f: &FileChange, name: &str, indent: f32, now: u64, selected: bool) -> bool {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FILE_H), Sense::hover());
        let rect = rect.with_min_x(rect.min.x + indent);
        let resp = ui.interact(rect, ui.scope_id().with(("file", name)), Sense::click());
        let path = match &f.kind {
            ChangeKind::Renamed(from) => format!("{} → {}", shown(from), shown(&f.path)),
            _ => shown(&f.path),
        };
        let resp = resp.on_hover_text(if f.mtime > 0 { format!("{path}\n{}", age_label(now, f.mtime)) } else { path });
        resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, shown(name)));
        // A commit can have thousands of files.
        if !ui.is_rect_visible(rect) {
            return resp.clicked();
        }
        let age = now.saturating_sub(f.mtime);
        if !selected && f.mtime > 0 && age < RECENT_SECS {
            // Highlight that fades out within a few seconds.
            let fade = 1.0 - age as f32 / RECENT_SECS as f32;
            ui.painter().rect_filled(rect, CornerRadius::same(theme::RADIUS), ADD.gamma_multiply(0.25 * fade));
        }
        widgets::row_background(ui, &resp, rect, selected);
        let color = match f.kind {
            ChangeKind::Added | ChangeKind::Untracked => ADD,
            ChangeKind::Deleted => DEL,
            ChangeKind::Renamed(_) => theme::TEXT_DIM,
            // Not amber, which only says that someone waits.
            ChangeKind::Modified => theme::FOCUS,
        };
        let painter = ui.painter_at(rect);
        let (y, small) = (rect.center().y, FontId::proportional(12.0));
        // New, whether git knows it already or not: "?" says nothing.
        let letter = if f.kind == ChangeKind::Untracked { 'N' } else { f.kind.letter() };
        painter.text(pos2(rect.min.x + ROW_PAD, y), Align2::LEFT_CENTER, letter, FontId::new(14.0, fonts::strong()), color);
        // On the right: +/−, measured to leave room for the name.
        let mut right = rect.max.x - LIST_PAD;
        let mut put = |text: String, color: Color32| right -= painter.text(pos2(right, y), Align2::RIGHT_CENTER, text, small.clone(), color).width() + 8.0;
        if f.binary {
            put("bin".into(), theme::TEXT_DIM);
        } else {
            f.removed.into_iter().for_each(|r| put(format!("−{r}"), DEL));
            f.added.into_iter().for_each(|a| put(format!("+{a}"), ADD));
        }
        let path = shown(&f.path);
        let (dir, name) = split_path(&path);
        let x = rect.min.x + NAME_X;
        let name = widgets::line(ui, name, FontId::proportional(14.0), theme::TEXT, right - x);
        let after = x + name.size().x + 8.0;
        widgets::text_at(ui, x, y, name);
        // The end of a folder says more than its start.
        let measure = |s: &str| widgets::text_width(ui, s, &small);
        if right - after > 24.0 {
            let dir = widgets::elide_to_width(dir.trim_end_matches('/'), right - after, widgets::elide_start, measure);
            widgets::text_at(ui, after, y, widgets::line(ui, &dir, small.clone(), theme::TEXT_DIM, right - after));
        }
        resp.clicked()
    }

    pub(super) fn commit_row(&self, ui: &mut Ui, c: &CommitInfo, now: u64, selected: bool) -> CommitRow {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), COMMIT_H), Sense::click());
        let summary = shown(&c.summary);
        let resp = resp.on_hover_text(format!("{summary}\n{} · {} · {}", shown(&c.author), &c.sha[..c.sha.len().min(12)], age_label(now, c.time)));
        resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, (t().commit_a11y)(&summary)));
        let age = now.saturating_sub(c.time);
        if !selected && age < RECENT_SECS {
            ui.painter().rect_filled(rect, CornerRadius::same(theme::RADIUS), HUNK.gamma_multiply(0.25 * (1.0 - age as f32 / RECENT_SECS as f32)));
        }
        widgets::row_background(ui, &resp, rect, selected);
        let painter = ui.painter_at(rect);
        let y = rect.center().y;
        let sha = painter.text(pos2(rect.min.x + ROW_PAD, y), Align2::LEFT_CENTER, &c.sha[..c.sha.len().min(7)], FontId::monospace(12.0), HUNK);
        let w = painter.text(pos2(rect.max.x - LIST_PAD, y), Align2::RIGHT_CENTER, (t().waited)(age), FontId::proportional(12.0), theme::TEXT_DIM).width();
        let x = sha.max.x + 9.0;
        let font = if selected { FontId::new(14.0, fonts::strong()) } else { FontId::proportional(14.0) };
        let summary = widgets::line(ui, &summary, font, theme::TEXT, rect.max.x - LIST_PAD - w - 9.0 - x);
        let cut = summary.elided;
        widgets::text_at(ui, x, y, summary);
        CommitRow { clicked: resp.clicked(), cut }
    }
}

/// A count of lines, its right end at `right`, read by assistive tools. Returns its width.
fn count_at(ui: &Ui, right: f32, y: f32, text: &str, font: FontId, color: Color32) -> f32 {
    let galley = widgets::line(ui, text, font, color, f32::INFINITY);
    let size = galley.size();
    let rect = Rect::from_min_size(pos2(right - size.x, y - size.y / 2.0), size);
    let resp = ui.interact(rect, ui.scope_id().with(("count", text, y as i32)), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    widgets::text_at(ui, rect.min.x, y, galley);
    size.x
}

/// The title of a part of the list, its count dimmed, the lines added and removed on the right.
pub(super) fn title_row(ui: &mut Ui, text: &str, count: Option<usize>, lines: Option<(u64, u64)>) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), TITLE_H), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, count.map_or_else(|| text.to_string(), |n| format!("{text} {n}"))));
    let y = rect.center().y;
    let mut right = rect.max.x - LIST_PAD;
    for (text, color) in lines.iter().flat_map(|(a, r)| [(format!("−{r}"), DEL), (format!("+{a}"), ADD)]) {
        right -= count_at(ui, right, y, &text, FontId::proportional(12.0), color) + 8.0;
    }
    let mut x = rect.min.x + ROW_PAD;
    for (text, font, color) in
        [Some((text.to_string(), FontId::new(14.0, fonts::strong()), theme::TEXT)), count.map(|n| (n.to_string(), FontId::proportional(14.0), theme::TEXT_DIM))].into_iter().flatten()
    {
        let galley = widgets::line(ui, &text, font, color, right - x);
        let w = galley.size().x;
        widgets::text_at(ui, x, y, galley);
        x += w + 7.0;
    }
    resp
}

/// What is not a row in the list, lined up with the content of its rows.
pub(super) fn inset<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new().inner_margin(Margin { left: ROW_PAD as i8, right: LIST_PAD as i8, top: 2, bottom: 4 }).show(ui, add).inner
}

/// A dimmed line of the list.
pub(super) fn note(ui: &mut Ui, text: &str) {
    inset(ui, |ui| ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT_DIM)).wrap()));
}

/// The message of a commit under its row, without the first line when the row shows it whole.
pub(super) fn message_ui(ui: &mut Ui, sha: &str, commit: &diff::Commit, cut: bool) {
    let text = if cut { commit.message.as_str() } else { commit.body() };
    if text.is_empty() {
        return;
    }
    inset(ui, |ui| {
        ScrollArea::vertical().id_salt(("commit-message", sha)).max_height(MESSAGE_H).auto_shrink([false, true]).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme::TEXT_DIM)).wrap().selectable(true));
        });
    });
}

/// The row above the files of the commit `sha`, `n` of them when it is known: shows them all, one after
/// the other. Returns `true` if it was clicked.
pub(super) fn all_files_row(ui: &mut Ui, sha: &str, n: Option<u64>, indent: f32, selected: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FILE_H), Sense::hover());
    let rect = rect.with_min_x(rect.min.x + indent);
    let resp = ui.interact(rect, ui.scope_id().with(("all-files", sha)), Sense::click()).on_hover_text(t().commit_all_files_hint);
    let text = (t().commit_all_files)(n);
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, &text));
    widgets::row_background(ui, &resp, rect, selected);
    let x = rect.min.x + ROW_PAD;
    widgets::text_at(ui, x, rect.center().y, widgets::line(ui, &text, FontId::proportional(14.0), theme::TEXT, rect.max.x - LIST_PAD - x));
    resp.clicked()
}

/// "Show all n", or "Show fewer" once they are. Returns `true` if it was clicked.
pub(super) fn more_row(ui: &mut Ui, key: &str, n: usize, all: bool) -> bool {
    let text = if all { t().show_fewer_files.to_string() } else { (t().show_all_files)(n) };
    let id = ui.scope_id().with(("more-files", key));
    let resp = widgets::area_button(ui, id, vec2(ui.available_width(), MORE_H), &text);
    widgets::text_at(ui, resp.rect.min.x + NAME_X, resp.rect.center().y, widgets::line(ui, &text, FontId::proportional(13.0), theme::FOCUS, resp.rect.width() - NAME_X));
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_files_are_listed_with_the_chosen_one() {
        assert_eq!(listed(0, None, false), Vec::<usize>::new());
        assert_eq!(listed(5, Some(4), false), [0, 1, 2, 3, 4]);
        assert_eq!(listed(9, None, false), [0, 1, 2, 3, 4]);
        assert_eq!(listed(9, Some(2), false), [0, 1, 2, 3, 4]);
        assert_eq!(listed(9, Some(7), false), [0, 1, 2, 3, 4, 7], "the chosen one too");
        assert_eq!(listed(7, Some(6), true), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(listed(6, Some(9), false), [0, 1, 2, 3, 4], "gone meanwhile");
    }
}
