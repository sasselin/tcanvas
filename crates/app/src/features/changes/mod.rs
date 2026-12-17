//! Changes: modified files in the folder linked to the open group, and their diffs, live.
//! The agent does the work (git in WSL); this slice keeps the list of watched folders
//! up to date, draws the drawer's "Changes" tab (the list on the left, the diff on the right) and
//! requests diffs. A worktree of the group's repository picked in the branch menu
//! (`World::viewed_worktrees`) is watched too, under its own key (`view_key`), and the tab shows it
//! instead of the group's folder. The tab has a second mode, the review of a worktree's whole branch
//! against its base (`review`).

pub mod diff;
pub mod merge;
pub mod review;

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use protocol::{AgentCmd, AgentEvent, ChangeKind, ChangeSet, CommitInfo, FileChange, Problem, WorktreeList};

use crate::features::drawer::{Tab, status_bar::TabLabel};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets::{self, age_label};
use crate::shell::world::{Project, ProjectId, World, unix_now};

/// A file touched more recently than this is highlighted: you see the AI at work.
const RECENT_SECS: u64 = 10;
const ADD: Color32 = theme::ADDED;
const DEL: Color32 = theme::REMOVED;
const HUNK: Color32 = theme::FOCUS;

/// Width of the list until it is set by hand, and the least it and the diff keep.
const LIST_W: f32 = 344.0;
const MIN_LIST: f32 = 200.0;
const MIN_DIFF: f32 = 280.0;
/// Width of the line between them, where it can be dragged (on the diff's side: the list has its
/// scroll bar there).
const SPLIT_W: f32 = 7.0;

/// Heights of the rows of the list: its titles, a file, a commit.
const TITLE_H: f32 = 30.0;
const FILE_H: f32 = 27.0;
const COMMIT_H: f32 = 29.0;
/// Around the rows of the list, and around their content.
const LIST_PAD: f32 = 8.0;
const ROW_PAD: f32 = 10.0;

/// Height of the line above the diff, and of a second one for its options when it is narrow.
const HEAD_H: f32 = 46.0;
const OPTIONS_H: f32 = 34.0;
/// Most of the diff's height the news of a merge take.
const NEWS_SHARE: f32 = 0.6;
/// Left of the diff, and the least room its name has next to the options.
const DIFF_PAD: f32 = 14.0;
const MIN_NAME: f32 = 130.0;

/// Width of the list out of the `avail` shared with the diff, as `set` by hand or by default.
/// Neither one disappears; in a drawer too narrow for both, each gets half.
pub fn list_width(avail: f32, set: Option<f32>) -> f32 {
    if avail <= MIN_LIST + MIN_DIFF {
        return avail.max(0.0) / 2.0;
    }
    set.unwrap_or(LIST_W).round().clamp(MIN_LIST, avail - MIN_DIFF)
}

/// Lines to draw between `top` and `bottom`, given where each line starts (and, last, where the
/// last one ends).
pub fn visible_lines(tops: &[f32], top: f32, bottom: f32) -> std::ops::Range<usize> {
    let lines = tops.len().saturating_sub(1);
    let first = tops.partition_point(|&y| y <= top).saturating_sub(1).min(lines);
    let end = tops.partition_point(|&y| y < bottom).min(lines);
    first..end.max(first)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Add,
    Del,
    Hunk,
    Meta,
    Context,
}

pub fn classify(line: &str) -> LineKind {
    if line.starts_with("+++")
        || line.starts_with("---")
        || line.starts_with("diff ")
        || line.starts_with("index ")
        || line.starts_with("new file")
        || line.starts_with("deleted file")
        || line.starts_with("similarity")
        || line.starts_with("rename ")
    {
        LineKind::Meta
    } else if line.starts_with('+') {
        LineKind::Add
    } else if line.starts_with('-') {
        LineKind::Del
    } else if line.starts_with("@@") {
        LineKind::Hunk
    } else {
        LineKind::Context
    }
}

/// What, if it changes, makes the displayed diff stale.
type Fingerprint = (u64, Option<u32>, Option<u32>, ChangeKind);

fn fingerprint(f: &FileChange) -> Fingerprint {
    (f.mtime, f.added, f.removed, f.kind.clone())
}

/// What the diff area shows: an uncommitted file, or a recent commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    File(String),
    Commit(String),
}

impl Target {
    /// Value of `file` in the agent's `AgentEvent::Diff` response.
    fn reply_key(&self) -> &str {
        match self {
            Target::File(f) | Target::Commit(f) => f,
        }
    }
}

/// The newer of the last touched file and the last commit: what "Follow" shows.
pub fn newest(set: &ChangeSet) -> Option<Target> {
    let file = set.files.iter().max_by_key(|f| f.mtime).map(|f| (f.mtime, Target::File(f.path.clone())));
    let commit = set.commits.first().map(|c| (c.time, Target::Commit(c.sha.clone())));
    match (file, commit) {
        // On a tie (file touched then committed in the same second), the working file wins.
        (Some(f), Some(c)) => Some(if c.0 > f.0 { c.1 } else { f.1 }),
        (f, c) => f.or(c).map(|x| x.1),
    }
}

fn target_fingerprint(set: &ChangeSet, t: &Target) -> Option<Fingerprint> {
    match t {
        Target::File(path) => set.files.iter().find(|f| &f.path == path).map(fingerprint),
        // A commit never changes.
        Target::Commit(_) => None,
    }
}

fn exists(set: &ChangeSet, t: &Target) -> bool {
    match t {
        Target::File(path) => set.files.iter().any(|f| &f.path == path),
        Target::Commit(sha) => set.commits.iter().any(|c| &c.sha == sha),
    }
}

/// Separates the group from the worktree folder in a view key (never in a project id).
const VIEW_SEP: char = '\u{1f}';

/// Watch key of a worktree shown in place of the group's folder.
pub fn view_key(project: &str, path: &str) -> String {
    format!("{project}{VIEW_SEP}{path}")
}

/// Group a watch key belongs to: the key itself, or the group of a view key.
pub fn project_of(key: &str) -> &str {
    key.split_once(VIEW_SEP).map_or(key, |(p, _)| p)
}

/// Commands to send so the agent watches exactly the linked folders, and the worktree each
/// group shows instead (`viewed`, key: project id).
pub fn reconcile(watched: &mut BTreeMap<ProjectId, String>, projects: &[Project], viewed: &BTreeMap<ProjectId, String>) -> Vec<AgentCmd> {
    let mut wanted: BTreeMap<String, &str> = BTreeMap::new();
    for p in projects {
        let Some(cwd) = p.cwd.as_deref() else { continue };
        wanted.insert(p.id.clone(), cwd);
        if let Some(path) = viewed.get(&p.id) {
            wanted.insert(view_key(&p.id, path), path);
        }
    }
    let mut cmds = Vec::new();
    watched.retain(|key, _| {
        let keep = wanted.contains_key(key);
        if !keep {
            cmds.push(AgentCmd::Unwatch { key: key.clone() });
        }
        keep
    });
    for (key, path) in wanted {
        if watched.get(&key).map(String::as_str) != Some(path) {
            watched.insert(key.clone(), path.to_string());
            cmds.push(AgentCmd::Watch { key, path: path.to_string() });
        }
    }
    cmds
}

/// `src/features/a.rs` → (`src/features/`, `a.rs`).
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    }
}

struct DiffView {
    key: ProjectId,
    target: Target,
    /// `None` until the agent has answered.
    lines: Option<Vec<(LineKind, String)>>,
    truncated: bool,
    /// Reason given by the agent when there is no diff.
    problem: Option<Problem>,
    fingerprint: Option<Fingerprint>,
    wrapped: Option<Wrapped>,
    /// First line in view at the last frame, and whether lines were wrapped: turning the wrap on
    /// or off keeps it in view.
    top_line: usize,
    was_wrapped: bool,
}

/// Where each wrapped line of a diff starts, for a given layout: measured once, a diff can have
/// thousands of lines.
struct Wrapped {
    width: f32,
    pixels_per_point: f32,
    /// One more than the lines: the last one is the total height.
    tops: Vec<f32>,
}

pub struct Changes {
    /// Folders the agent has been asked to watch (key: project id).
    watched: BTreeMap<ProjectId, String>,
    sets: HashMap<ProjectId, ChangeSet>,
    /// Selected file or commit, per group.
    selected: HashMap<ProjectId, Target>,
    diff: Option<DiffView>,
    /// Automatically select the latest modified file (or the latest commit).
    pub follow: bool,
    /// Panel group in the previous frame: switching group re-requests its diff.
    last_panel: Option<ProjectId>,
    /// Groups whose tab shows their review (for this session only).
    reviewing: HashSet<ProjectId>,
    /// Each group's review, kept while its tab shows the working changes.
    reviews: HashMap<ProjectId, review::Review>,
    /// Each group's worktree list: its default branch, and the heads that make a review stale.
    lists: HashMap<ProjectId, WorktreeList>,
    /// Last review request id.
    next_id: u64,
    /// The agent restarted: the reviews shown are asked again once the folders are watched.
    resend_reviews: bool,
    /// The connected agent cannot review (an older one).
    review_unsupported: bool,
    /// The connected agent cannot merge (an older one).
    merge_unsupported: bool,
    /// Merges the previous agent was running when it stopped, per group: what to tell, until closed.
    interrupted: HashMap<ProjectId, Vec<String>>,
}

impl Default for Changes {
    fn default() -> Self {
        Self {
            watched: BTreeMap::new(),
            sets: HashMap::new(),
            selected: HashMap::new(),
            diff: None,
            follow: true,
            last_panel: None,
            reviewing: HashSet::new(),
            reviews: HashMap::new(),
            lists: HashMap::new(),
            next_id: 0,
            resend_reviews: false,
            review_unsupported: false,
            merge_unsupported: false,
            interrupted: HashMap::new(),
        }
    }
}

impl Changes {
    pub fn set(&self, project: &str) -> Option<&ChangeSet> {
        self.sets.get(project)
    }

    /// Selected file of the group (not a commit).
    pub fn selected(&self, project: &str) -> Option<&str> {
        match self.selected.get(project) {
            Some(Target::File(f)) => Some(f),
            _ => None,
        }
    }

    /// What the tab says about a merge the previous agent did not finish, until closed.
    pub fn interrupted(&self, project: &str) -> Option<&Vec<String>> {
        self.interrupted.get(project)
    }

    pub fn selected_target(&self, project: &str) -> Option<&Target> {
        self.selected.get(project)
    }

    /// Lines of the displayed diff, if it has arrived (tests).
    pub fn diff_lines(&self) -> Option<Vec<(LineKind, String)>> {
        self.diff.as_ref().and_then(|d| d.lines.clone())
    }

    /// Group whose changes the tab shows: the open group, when it has a linked folder.
    pub fn panel_project<'a>(&self, world: &'a World) -> Option<&'a Project> {
        world.open_group().filter(|p| p.cwd.is_some())
    }

    /// Watch key of what the tab shows: the worktree picked for the group, or its folder.
    pub fn panel_key(&self, world: &World) -> Option<String> {
        let p = self.panel_project(world)?;
        Some(match world.viewed_worktrees.get(&p.id) {
            Some(path) => view_key(&p.id, path),
            None => p.id.clone(),
        })
    }

    /// Every frame: syncs the agent's watches with the linked folders, and re-requests the
    /// diff when the tab switches to another group or worktree.
    pub fn poll(&mut self, world: &mut World, events: &mut Vec<Event>) {
        let reviewed: BTreeMap<ProjectId, String> = self.reviewing.iter().filter_map(|p| Some((p.clone(), self.reviews.get(p)?.worktree.clone()))).collect();
        if world.reviewed_worktrees != reviewed {
            world.reviewed_worktrees = reviewed;
        }
        events.extend(reconcile(&mut self.watched, &world.projects, &world.viewed_worktrees).into_iter().map(Event::ToAgent));
        // After the watches: the agent answers a review only for a folder it watches.
        if std::mem::take(&mut self.resend_reviews) {
            self.resend_reviews(events);
        }
        let panel = self.panel_key(world);
        if panel != self.last_panel {
            self.last_panel = panel.clone();
            if let Some(id) = panel
                && let Some(t) = self.selected.get(&id).cloned()
                && self.diff.as_ref().is_none_or(|d| d.key != id || d.target != t)
            {
                self.select(&id, t, events);
            }
        }
    }

    /// Shows `path` (a worktree folder) in place of the group's folder, or the folder again
    /// (`None`). What was known about the previous worktree is dropped: its watch goes too.
    fn view(&mut self, project: &str, path: Option<String>, world: &mut World) {
        if world.viewed_worktrees.get(project) == path.as_ref() {
            return;
        }
        // The review mode follows: it reviews the folder shown.
        self.reviews.remove(project);
        self.reviewing.remove(project);
        if let Some(old) = world.viewed_worktrees.remove(project) {
            let key = view_key(project, &old);
            self.sets.remove(&key);
            self.selected.remove(&key);
            if self.diff.as_ref().is_some_and(|d| d.key == key) {
                self.diff = None;
            }
        }
        if let Some(path) = path {
            world.viewed_worktrees.insert(project.to_string(), path);
        }
    }

    fn select(&mut self, key: &str, target: Target, out: &mut Vec<Event>) {
        let fp = self.sets.get(key).and_then(|s| target_fingerprint(s, &target));
        let cmd = match &target {
            Target::File(file) => AgentCmd::Diff { key: key.to_string(), file: file.clone() },
            Target::Commit(sha) => AgentCmd::ShowCommit { key: key.to_string(), sha: sha.clone() },
        };
        self.selected.insert(key.to_string(), target.clone());
        self.diff = Some(DiffView { key: key.to_string(), target, lines: None, truncated: false, problem: None, fingerprint: fp, wrapped: None, top_line: 0, was_wrapped: false });
        out.push(Event::ToAgent(cmd));
    }

    /// New state of a folder: follow the last touched file (or commit), refresh the displayed diff.
    fn on_changes(&mut self, set: ChangeSet, world: &mut World, out: &mut Vec<Event>) {
        let key = set.key.clone();
        // The group's activity and Δ badge are those of its own folder, not of a viewed worktree.
        if project_of(&key) == key {
            if let Some(t) = set.files.iter().map(|f| f.mtime).max() {
                world.file_activity.insert(key.clone(), t);
            }
            world.change_counts.insert(key.clone(), set.files.len());
        }
        let newest = newest(&set);
        self.sets.insert(key.clone(), set);
        let set = &self.sets[&key];
        let current = self.selected.get(&key).cloned();
        let target = match (&current, &newest) {
            (_, Some(n)) if self.follow => Some(n.clone()),
            (Some(c), _) if exists(set, c) => Some(c.clone()),
            _ => None,
        };
        let Some(target) = target else {
            self.selected.remove(&key);
            if self.diff.as_ref().is_some_and(|d| d.key == key) {
                self.diff = None;
            }
            return;
        };
        let fp = target_fingerprint(set, &target);
        let shown = self.diff.as_ref().is_some_and(|d| d.key == key && d.target == target && d.fingerprint == fp);
        // Only the tab's group shows a diff: no need to request it for the others.
        if !shown && self.panel_key(world).is_some_and(|k| k == key) {
            self.select(&key, target, out);
        } else {
            self.selected.insert(key, target);
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            // Agent (re)started: it watches nothing anymore, so resend everything next frame.
            Event::Agent(AgentEvent::Hello { review, merge, .. }) => {
                self.watched.clear();
                self.lose_review_requests();
                self.resend_reviews = true;
                self.review_unsupported = !review;
                self.merge_unsupported = !merge;
                if world.review_unsupported != !review {
                    world.review_unsupported = !review;
                }
            }
            Event::AgentLost => self.lose_review_requests(),
            Event::ReviewWorktree { project, path } => {
                if !self.review_unsupported && world.project(project).is_some_and(|p| p.cwd.is_some()) {
                    self.start_review(project, path, out);
                    out.push(Event::ShowChanges);
                    // The drawer shows the open group.
                    if world.space.as_ref() != Some(project) {
                        out.push(Event::EnterSpace(project.clone()));
                    }
                }
            }
            Event::Agent(ev @ (AgentEvent::Review { .. } | AgentEvent::ReviewFiles { .. } | AgentEvent::ReviewDiff { .. })) => self.on_review_event(ev, out),
            Event::Agent(AgentEvent::Merged { id, key, outcome }) => self.on_merged(*id, key, outcome),
            Event::Agent(AgentEvent::MergeInterrupted { record, previous_alive, applied, base_tip, base_checkout, base_dirty }) => {
                if world.project(&record.key).is_some() {
                    let lines = merge::interrupted_lines(record, *previous_alive, *applied, base_tip.as_deref(), base_checkout.as_deref(), *base_dirty);
                    out.push(Event::Inform { title: t().merge_interrupted_title.into(), body: lines.join("\n") });
                    self.interrupted.insert(record.key.clone(), lines);
                }
            }
            Event::Agent(AgentEvent::MergeRecordCorrupt { path, detail }) => {
                out.push(Event::Inform { title: t().merge_interrupted_title.into(), body: (t().merge_record_corrupt)(path, detail) });
            }
            Event::Agent(AgentEvent::Worktrees(list)) => {
                if world.project(&list.key).is_some_and(|p| p.cwd.is_some()) {
                    self.on_worktrees(list, out);
                }
            }
            Event::SetChangesListWidth(width) => {
                world.changes_list_width = *width;
                world.touch();
            }
            Event::WrapDiff(on) => {
                world.changes_wrap = *on;
                world.touch();
            }
            Event::ViewWorktree(id, path) => {
                if world.project(id).is_some_and(|p| p.cwd.is_some()) {
                    self.view(id, path.clone(), world);
                    // Its working changes are asked for, even on the worktree under review.
                    self.reviewing.remove(id);
                    out.push(Event::ShowChanges);
                }
            }
            Event::Agent(AgentEvent::Changes(set)) => {
                let key = project_of(&set.key);
                let viewed = key == set.key || world.viewed_worktrees.get(key).is_some_and(|path| view_key(key, path) == set.key);
                if viewed && world.project(key).is_some_and(|p| p.cwd.is_some()) {
                    self.on_changes(set.clone(), world, out);
                }
            }
            Event::Agent(AgentEvent::Diff { key, file, text, truncated, problem }) => {
                if let Some(d) = self.diff.as_mut().filter(|d| &d.key == key && d.target.reply_key() == file) {
                    d.lines = Some(text.lines().map(|l| (classify(l), l.to_string())).collect());
                    d.truncated = *truncated;
                    d.wrapped = None;
                    d.problem = problem.clone();
                }
            }
            Event::SetProjectCwd(id, _) | Event::RemoveProject(id) => {
                self.view(id, None, world);
                self.forget_review(id);
                self.sets.remove(id);
                self.selected.remove(id);
                world.file_activity.remove(id);
                world.change_counts.remove(id);
                if self.diff.as_ref().is_some_and(|d| &d.key == id) {
                    self.diff = None;
                }
            }
            _ => {}
        }
    }

    /// The tab's button in the status bar, with the count of uncommitted files.
    pub fn tab_label(&self, world: &World) -> TabLabel {
        let count = self.panel_key(world).and_then(|key| self.sets.get(&key)).map_or(0, |s| s.files.len());
        TabLabel { tab: Tab::Changes, count, hint: t().changes_button_hint.into() }
    }

    /// The drawer's "Changes" tab: the list on the left, the diff on the right.
    pub fn body_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        let area = ui.max_rect();
        let Some((project, key)) = self.panel_project(world).cloned().zip(self.panel_key(world)) else {
            Frame::new().inner_margin(Margin::same(DIFF_PAD as i8)).show(ui, |ui| ui.label(RichText::new(t().changes_unlinked).color(theme::TEXT_DIM)));
            return;
        };
        let split = area.min.x + list_width(area.width(), world.changes_list_width);
        let list = Rect::from_min_max(area.min, pos2(split, area.max.y));
        let diff = Rect::from_min_max(pos2(split + 1.0, area.min.y), area.max);
        ui.painter().vline(split + 0.5, area.y_range(), Stroke::new(1.0, theme::LINE));
        let part = |ui: &mut Ui, salt: &str, rect: Rect| {
            let mut part = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(rect).layout(Layout::top_down(Align::Min)));
            part.shrink_clip_rect(rect);
            part
        };
        let mut left = part(ui, "changes-left", list.shrink2(vec2(LIST_PAD, 0.0)));
        left.spacing_mut().item_spacing.y = 0.0;
        left.add_space(LIST_PAD);
        self.mode_ui(&mut left, &project.id, events);
        let reviewing = self.reviewing(&project.id);
        let mut rows = part(ui, "changes-rows", Rect::from_min_max(pos2(list.min.x + LIST_PAD, left.cursor().min.y), pos2(list.max.x - LIST_PAD, list.max.y)));
        rows.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().id_salt(("changes-list", reviewing)).auto_shrink([false, false]).show(&mut rows, |ui| {
            if reviewing {
                // Texts and buttons, not only rows.
                ui.spacing_mut().item_spacing.y = 4.0;
                self.review_list_ui(ui, world, &project.id, events);
            } else {
                let viewed = world.viewed_worktrees.get(&project.id);
                // The header names the group's own folder and, once its worktrees are known, its branch.
                let named = viewed.is_none() && world.git_groups.contains(&project.id);
                self.list_ui(ui, &key, viewed.or(project.cwd.as_ref()).map_or("", String::as_str), named, events);
            }
            ui.add_space(LIST_PAD);
        });
        let top = diff.min.y + self.merge_news_ui(&mut part(ui, "merge-news", diff), &project.id, reviewing, world, events);
        let mut right = part(ui, "changes-right", Rect::from_min_max(pos2(diff.min.x, top), diff.max));
        if reviewing {
            self.review_diff_ui(&mut right, &project.id);
        } else {
            self.diff_ui(&mut right, &key, world.changes_wrap, events);
        }
        if let Some(width) = split_ui(ui, area, split) {
            events.push(Event::SetChangesListWidth(width));
        }
    }

    /// What there is to say about a merge (running, its outcome and what can follow, one the previous
    /// agent did not finish), above the diff, where lines are long enough for it. It scrolls past a
    /// share of the height: the diff stays in view. Returns the height taken.
    fn merge_news_ui(&mut self, ui: &mut Ui, project: &str, reviewing: bool, world: &World, events: &mut Vec<Event>) -> f32 {
        let merging = reviewing && self.reviews.get(project).is_some_and(|r| r.merge.has_news());
        if !merging && !self.interrupted.contains_key(project) {
            return 0.0;
        }
        let area = ui.max_rect();
        let frame = Frame::new().inner_margin(Margin { left: DIFF_PAD as i8, right: LIST_PAD as i8, top: LIST_PAD as i8, bottom: LIST_PAD as i8 });
        let shown = ScrollArea::vertical().id_salt("merge-news").max_height(area.height() * NEWS_SHARE).min_scrolled_height(0.0).auto_shrink([false, true]).show(ui, |ui| {
            frame.show(ui, |ui| {
                if let Some(lines) = self.interrupted.get(project)
                    && merge::interrupted_ui(ui, lines)
                {
                    self.interrupted.remove(project);
                }
                if merging {
                    self.merge_state_ui(ui, world, project, events);
                }
            });
        });
        let bottom = area.min.y + shown.content_size.y.min(shown.inner_rect.height());
        ui.painter().hline(area.x_range(), bottom + 0.5, Stroke::new(1.0, theme::LINE));
        bottom + 1.0 - area.min.y
    }

    /// The uncommitted files, then the latest commits. `folder`: what is shown, with
    /// its branch, said above them unless they are `named` in the header.
    fn list_ui(&mut self, ui: &mut Ui, key: &str, folder: &str, named: bool, events: &mut Vec<Event>) {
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
        if !set.git && set.error.is_none() {
            note(ui, t().not_a_git_repo);
        }
        if set.files.is_empty() && set.error.is_none() {
            note(ui, if set.git { t().all_committed } else { t().nothing_modified });
        }
        for f in &set.files {
            let on = self.selected(key) == Some(f.path.as_str());
            if self.file_row(ui, f, now, on) {
                self.follow = false;
                self.select(key, Target::File(f.path.clone()), events);
            }
        }
        if set.truncated {
            note(ui, t().list_truncated);
        }
        if !set.commits.is_empty() {
            ui.add_space(8.0);
            title_row(ui, t().recent_commits, None, None);
            for c in &set.commits {
                let on = self.selected_target(key) == Some(&Target::Commit(c.sha.clone()));
                if self.commit_row(ui, c, now, on) {
                    self.follow = false;
                    self.select(key, Target::Commit(c.sha.clone()), events);
                }
            }
        }
        let fading = set.files.iter().any(|f| now.saturating_sub(f.mtime) < RECENT_SECS);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(if fading { 250 } else { 5000 }));
    }

    /// One list row. Returns `true` if it was clicked.
    fn file_row(&self, ui: &mut Ui, f: &FileChange, now: u64, selected: bool) -> bool {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), FILE_H), Sense::click());
        let path = match &f.kind {
            ChangeKind::Renamed(from) => format!("{from} → {}", f.path),
            _ => f.path.clone(),
        };
        let resp = resp.on_hover_text(if f.mtime > 0 { format!("{path}\n{}", age_label(now, f.mtime)) } else { path });
        resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, (t().modified_file)(&f.path)));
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
        let (dir, name) = split_path(&f.path);
        let x = rect.min.x + ROW_PAD + 20.0;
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

    /// A commit row. Returns `true` if it was clicked.
    fn commit_row(&self, ui: &mut Ui, c: &CommitInfo, now: u64, selected: bool) -> bool {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), COMMIT_H), Sense::click());
        let resp = resp.on_hover_text(format!("{}\n{} · {} · {}", c.summary, c.author, &c.sha[..c.sha.len().min(12)], age_label(now, c.time)));
        resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, (t().commit_a11y)(&c.summary)));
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
        widgets::text_at(ui, x, y, widgets::line(ui, &c.summary, FontId::proportional(14.0), theme::TEXT, rect.max.x - LIST_PAD - w - 9.0 - x));
        resp.clicked()
    }

    /// The diff of the file or commit selected, under its name and the diff's options.
    fn diff_ui(&mut self, ui: &mut Ui, key: &str, wrap: bool, events: &mut Vec<Event>) {
        let set = self.sets.get(key);
        let head = self.diff.as_ref().filter(|d| d.key == key).map(|d| match &d.target {
            Target::File(path) => {
                let file = set.and_then(|s| s.files.iter().find(|f| &f.path == path));
                let place = if set.is_some_and(|s| s.git) { t().uncommitted } else { "" };
                Head { path: Some(path.clone()), name: path.clone(), detail: place.into(), lines: file.and_then(file_lines) }
            }
            Target::Commit(sha) => {
                let summary = set.and_then(|s| s.commits.iter().find(|c| &c.sha == sha)).map(|c| c.summary.clone());
                Head { path: None, name: commit_name(sha), detail: summary.unwrap_or_default(), lines: None }
            }
        });
        let options = [(t().wrap, t().wrap_hint, wrap), (t().follow, t().follow_hint, self.follow)];
        match head_ui(ui, head.as_ref(), &options) {
            Some(0) => events.push(Event::WrapDiff(!wrap)),
            Some(_) => {
                self.follow = !self.follow;
                if self.follow
                    && let Some(n) = self.sets.get(key).and_then(newest)
                {
                    self.select(key, n, events);
                }
            }
            None => {}
        }
        let Some(d) = self.diff.as_mut().filter(|d| d.key == key) else {
            if self.sets.get(key).is_some_and(|s| s.git) {
                ui.label(RichText::new(t().pick_a_file).color(theme::TEXT_DIM));
            }
            return;
        };
        let Some(lines) = &d.lines else {
            ui.label(RichText::new(t().loading_diff).color(theme::TEXT_DIM));
            return;
        };
        if let Some(p) = &d.problem {
            ui.label(RichText::new(t().problem(p)).color(theme::TEXT_DIM));
            return;
        }
        let truncated = d.truncated.then(|| RichText::new(t().diff_truncated).color(theme::TEXT_DIM));
        let count = lines.len() + usize::from(d.truncated);
        let text = |i: usize| lines.get(i).map(|(kind, text)| diff_text(*kind, text)).or_else(|| truncated.clone()).unwrap_or_default();
        let back_to = (std::mem::replace(&mut d.was_wrapped, wrap) != wrap && d.top_line > 0).then_some(d.top_line);
        if !wrap {
            let row_h = ui.fonts_mut(|f| f.row_height(&FontId::monospace(DIFF_FONT)));
            let mut area = ScrollArea::both().id_salt("changes-diff").auto_shrink([false, false]);
            let step = row_h + ui.spacing().item_spacing.y;
            if let Some(line) = back_to {
                area = area.vertical_scroll_offset(line as f32 * step);
            }
            let out = area.show_rows(ui, row_h, count, |ui, range| {
                for i in range {
                    ui.add(egui::Label::new(text(i)).extend());
                }
            });
            d.top_line = (out.state.clamped_offset().y / step).round() as usize;
            return;
        }
        // Same scroll state as without wrapping, brought back to the left edge.
        ScrollArea::vertical().id_salt("changes-diff").horizontal_scroll_offset(0.0).auto_shrink([false, false]).show_viewport(ui, |ui, viewport| {
            let (width, pixels_per_point) = (ui.available_width(), ui.ctx().pixels_per_point());
            if d.wrapped.as_ref().is_none_or(|w| w.width != width || w.pixels_per_point != pixels_per_point) {
                d.wrapped = Some(Wrapped { width, pixels_per_point, tops: line_tops(ui, width, lines, truncated.as_ref()) });
            }
            let tops = &d.wrapped.as_ref().expect("just measured").tops;
            ui.set_height(tops[count]);
            let range = visible_lines(tops, viewport.min.y, viewport.max.y);
            let area = ui.max_rect();
            if let Some(line) = back_to {
                let top = egui::pos2(area.left(), area.top() + tops[line.min(count)]);
                ui.scroll_to_rect_animation(egui::Rect::from_min_size(top, vec2(1.0, 1.0)), Some(Align::Min), egui::style::ScrollAnimation::none());
            } else {
                d.top_line = range.start;
            }
            let rect = egui::Rect::from_x_y_ranges(area.x_range(), area.top() + tops[range.start]..=area.top() + tops[range.end]);
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.skip_ahead_auto_ids(range.start);
                for i in range {
                    ui.add(egui::Label::new(text(i)).wrap());
                }
            });
        });
    }
}

const DIFF_FONT: f32 = 12.0;

fn diff_text(kind: LineKind, text: &str) -> RichText {
    let (color, bg) = match kind {
        LineKind::Add => (ADD, theme::ADDED_BG),
        LineKind::Del => (DEL, theme::REMOVED_BG),
        LineKind::Hunk => (HUNK, Color32::TRANSPARENT),
        LineKind::Meta => (theme::TEXT_DIM, Color32::TRANSPARENT),
        LineKind::Context => (theme::TEXT, Color32::TRANSPARENT),
    };
    RichText::new(text.replace('\t', "    ")).font(FontId::monospace(DIFF_FONT)).color(color).background_color(bg)
}

/// Where each line starts once wrapped at `width`, then where the last one ends. Only the lines
/// that may not fit are laid out.
fn line_tops(ui: &Ui, width: f32, lines: &[(LineKind, String)], truncated: Option<&RichText>) -> Vec<f32> {
    let mono = FontId::monospace(DIFF_FONT);
    let (row_h, glyph) = ui.fonts_mut(|f| (f.row_height(&mono), f.glyph_width(&mono, 'm')));
    let measure = |text: RichText| egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Wrap), width, egui::FontSelection::Default).size().y;
    let heights = lines.iter().map(|(kind, text)| {
        let cols = text.len() + 3 * text.matches('\t').count();
        // One more column: rounding must never hide a second row.
        if text.is_ascii() && (cols + 1) as f32 * glyph <= width { row_h } else { measure(diff_text(*kind, text)) }
    });
    let gap = ui.spacing().item_spacing.y;
    let mut y = 0.0;
    let mut tops = vec![0.0];
    for h in heights.chain(truncated.map(|text| measure(text.clone()))) {
        y += h + gap;
        tops.push(y);
    }
    tops
}

/// What a diff is about.
struct Head {
    /// Of a file: its name is shown before its folder.
    path: Option<String>,
    name: String,
    /// A second line.
    detail: String,
    /// Added and removed.
    lines: Option<(u64, u64)>,
}

/// Lines added to and removed from a file.
fn file_lines(f: &FileChange) -> Option<(u64, u64)> {
    Some((f.added?.into(), f.removed?.into()))
}

fn commit_name(sha: &str) -> String {
    format!("commit {}", &sha[..sha.len().min(7)])
}

/// The line above a diff: what it is about, then its `options` (text, hint, on), on a second line
/// when there is no room for both. Returns the option clicked, and leaves `ui` with the diff's area.
fn head_ui(ui: &mut Ui, head: Option<&Head>, options: &[(&str, &str, bool)]) -> Option<usize> {
    const GAP: f32 = 10.0;
    let area = ui.max_rect();
    let strong = FontId::new(14.0, fonts::strong());
    let wide: f32 = options.iter().map(|(text, ..)| widgets::segment_width(ui, text) + GAP).sum();
    let counts = head.and_then(|h| h.lines).map(|(a, r)| [(format!("+{a}"), ADD), (format!("−{r}"), DEL)]);
    let counts_w: f32 = counts.iter().flatten().map(|(text, _)| widgets::text_width(ui, text, &strong) + GAP).sum();
    let one_line = area.width() >= DIFF_PAD + MIN_NAME + counts_w + wide;
    let line = Rect::from_min_size(area.min, vec2(area.width(), HEAD_H));
    let bottom = if one_line || options.is_empty() { line.max.y } else { line.max.y + OPTIONS_H };
    ui.painter().hline(area.x_range(), bottom - 0.5, Stroke::new(1.0, theme::LINE));

    let mut right = if one_line && !options.is_empty() { line.max.x - wide } else { line.max.x - GAP };
    for (text, color) in counts.iter().flatten().rev() {
        let galley = widgets::line(ui, text, strong.clone(), *color, f32::INFINITY);
        right -= galley.size().x;
        widgets::text_at(ui, right, line.center().y, galley);
        right -= GAP;
    }
    if let Some(h) = head {
        let x = line.min.x + DIFF_PAD;
        let room = (right - x).max(0.0);
        let (dir, name) = h.path.as_deref().map_or(("", h.name.as_str()), split_path);
        let y = if h.detail.is_empty() { line.center().y } else { line.min.y + 15.0 };
        let rect = Rect::from_min_size(line.min + vec2(DIFF_PAD, 0.0), vec2(room, HEAD_H));
        let resp = ui.interact(rect, ui.scope_id().with("diff-name"), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &h.name));
        resp.on_hover_text(if h.detail.is_empty() || h.path.is_some() { h.name.clone() } else { format!("{}\n{}", h.name, h.detail) });
        let name = widgets::line(ui, name, strong, theme::TEXT, room);
        let after = x + name.size().x + 5.0;
        widgets::text_at(ui, x, y, name);
        if right - after > 24.0 {
            let font = FontId::proportional(14.0);
            let dir = widgets::elide_to_width(dir.trim_end_matches('/'), right - after, widgets::elide_start, |s| widgets::text_width(ui, s, &font));
            widgets::text_at(ui, after, y, widgets::line(ui, &dir, font, theme::TEXT_DIM, right - after));
        }
        if !h.detail.is_empty() {
            widgets::text_at(ui, x, line.min.y + 33.0, widgets::line(ui, &h.detail, FontId::proportional(12.0), theme::TEXT_DIM, room));
        }
    }

    let mut clicked = None;
    let row = if one_line { Rect::from_min_max(pos2(line.max.x - wide, line.min.y), line.max) } else { Rect::from_min_max(pos2(line.min.x + LIST_PAD, line.max.y - 6.0), pos2(line.max.x, bottom)) };
    let mut part = ui.new_child(UiBuilder::new().id_salt("diff-options").max_rect(row).layout(Layout::left_to_right(Align::Center)));
    part.spacing_mut().item_spacing.x = GAP;
    for (k, (text, hint, on)) in options.iter().enumerate() {
        if widgets::segment(&mut part, *on, true, text).on_hover_text(*hint).clicked() {
            clicked = Some(k);
        }
    }
    let rest = Rect::from_min_max(pos2(area.min.x + DIFF_PAD, bottom + 4.0), area.max);
    let mut below = ui.new_child(UiBuilder::new().id_salt("diff-body").max_rect(rest).layout(Layout::top_down(Align::Min)));
    below.shrink_clip_rect(Rect::from_min_max(pos2(area.min.x, bottom), area.max));
    *ui = below;
    clicked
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
fn title_row(ui: &mut Ui, text: &str, count: Option<usize>, lines: Option<(u64, u64)>) -> egui::Response {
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
fn inset<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new().inner_margin(Margin { left: ROW_PAD as i8, right: LIST_PAD as i8, top: 2, bottom: 4 }).show(ui, add).inner
}

/// A dimmed line of the list.
fn note(ui: &mut Ui, text: &str) {
    inset(ui, |ui| ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT_DIM)).wrap()));
}

/// The line between the list and the diff, at `x` in `area`. Returns the list's new width when it is
/// dragged or double-clicked (back to the default).
fn split_ui(ui: &Ui, area: Rect, x: f32) -> Option<Option<f32>> {
    let rect = Rect::from_min_max(pos2(x - 1.0, area.min.y), pos2(x - 1.0 + SPLIT_W, area.max.y));
    let resp = ui.interact(rect, Id::unique("changes-split"), Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        ui.painter().vline(x + 0.5, area.y_range(), ui.visuals().widgets.hovered.fg_stroke);
    }
    let resp = resp.on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal).on_hover_text(t().changes_split_hint);
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Splitter, true, t().changes_split_hint));
    if resp.double_clicked() {
        return Some(None);
    }
    // Too narrow to choose anything: the width set in a wider window is kept.
    if area.width() <= MIN_LIST + MIN_DIFF {
        return None;
    }
    let pointer = resp.interact_pointer_pos().filter(|_| resp.dragged() && resp.drag_delta().x != 0.0)?;
    Some(Some(list_width(area.width(), Some(pointer.x - SPLIT_W / 2.0 + 1.0 - area.min.x))))
}

/// The lines of a diff, colored, then the truncation notice when it was cut.
fn diff_body(ui: &mut Ui, lines: &[(LineKind, String)], truncated: bool, salt: &str) {
    let row_h = ui.fonts_mut(|f| f.row_height(&FontId::monospace(DIFF_FONT)));
    ScrollArea::both().id_salt(salt).auto_shrink([false, false]).show_rows(ui, row_h, lines.len() + usize::from(truncated), |ui, range| {
        for i in range {
            let text = lines.get(i).map_or_else(|| RichText::new(t().diff_truncated).color(theme::TEXT_DIM), |(kind, text)| diff_text(*kind, text));
            ui.add(egui::Label::new(text).extend());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Rect, Vec2};

    fn project(id: &str, cwd: Option<&str>) -> Project {
        Project {
            id: id.into(),
            name: id.into(),
            color: [0; 3],
            rect: Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0)),
            cwd: cwd.map(Into::into),
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        }
    }

    fn file(path: &str, mtime: u64, added: u32) -> FileChange {
        FileChange { path: path.into(), kind: ChangeKind::Modified, added: Some(added), removed: Some(0), mtime, binary: false }
    }

    fn set(key: &str, files: Vec<FileChange>) -> ChangeSet {
        ChangeSet { key: key.into(), root: Some("/r".into()), git: true, branch: Some("main".into()), detached: false, error: None, files, truncated: false, commits: vec![] }
    }

    fn world() -> World {
        let mut w = World::default();
        w.projects.push(project("api", Some("~/api")));
        w.space = Some("api".into());
        w
    }

    fn diff_requests(out: &[Event]) -> Vec<String> {
        out.iter()
            .filter_map(|e| match e {
                Event::ToAgent(AgentCmd::Diff { file, .. }) => Some(file.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn diff_lines_are_classified() {
        let kinds: Vec<LineKind> = ["diff --git a/x b/x", "index 1..2", "--- a/x", "+++ b/x", "@@ -1 +1 @@", "-old", "+new", " same"].iter().map(|l| classify(l)).collect();
        use LineKind::*;
        assert_eq!(kinds, vec![Meta, Meta, Meta, Meta, Hunk, Del, Add, Context]);
    }

    #[test]
    fn reconcile_watches_linked_folders_only_once() {
        let mut watched = BTreeMap::new();
        let mut projects = vec![project("a", Some("~/a")), project("b", None)];
        assert_eq!(reconcile(&mut watched, &projects, &BTreeMap::new()), vec![AgentCmd::Watch { key: "a".into(), path: "~/a".into() }]);
        assert!(reconcile(&mut watched, &projects, &BTreeMap::new()).is_empty(), "already watched");
        projects[0].cwd = Some("~/a2".into());
        projects[1].cwd = Some("~/b".into());
        let mut cmds = reconcile(&mut watched, &projects, &BTreeMap::new());
        cmds.sort_by_key(|c| format!("{c:?}"));
        assert_eq!(cmds, vec![AgentCmd::Watch { key: "a".into(), path: "~/a2".into() }, AgentCmd::Watch { key: "b".into(), path: "~/b".into() }]);
        projects.remove(0);
        assert_eq!(reconcile(&mut watched, &projects, &BTreeMap::new()), vec![AgentCmd::Unwatch { key: "a".into() }]);
    }

    #[test]
    fn view_keys_name_their_group() {
        let key = view_key("api", "/home/me/api-taxes");
        assert_ne!(key, "api");
        assert_eq!(project_of(&key), "api");
        assert_eq!(project_of("api"), "api");
    }

    #[test]
    fn reconcile_watches_the_viewed_worktree_too() {
        let mut watched = BTreeMap::new();
        let projects = vec![project("a", Some("~/a")), project("b", None)];
        let mut viewed = BTreeMap::from([("a".to_string(), "/w/a-x".to_string()), ("b".to_string(), "/w/b-x".to_string())]);
        let cmds = reconcile(&mut watched, &projects, &viewed);
        // A group without a folder watches nothing, not even a worktree.
        assert_eq!(cmds, vec![AgentCmd::Watch { key: "a".into(), path: "~/a".into() }, AgentCmd::Watch { key: view_key("a", "/w/a-x"), path: "/w/a-x".into() }]);
        viewed.clear();
        assert_eq!(reconcile(&mut watched, &projects, &viewed), vec![AgentCmd::Unwatch { key: view_key("a", "/w/a-x") }]);
    }

    #[test]
    fn a_viewed_worktree_replaces_the_group_folder_in_the_panel() {
        let mut c = Changes::default();
        let mut w = world();
        c.poll(&mut w, &mut vec![]);
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 10, 1)]))), &mut w, &mut vec![]);
        assert_eq!(c.panel_key(&w).as_deref(), Some("api"));
        let mut out = vec![];
        c.handle(&Event::ViewWorktree("api".into(), Some("/w/api-x".into())), &mut w, &mut out);
        assert!(matches!(out.as_slice(), [Event::ShowChanges]), "clicking a worktree opens its tab");
        let key = view_key("api", "/w/api-x");
        assert_eq!(c.panel_key(&w), Some(key.clone()));
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        assert!(matches!(out.as_slice(), [Event::ToAgent(AgentCmd::Watch { key: k, path })] if *k == key && path == "/w/api-x"));
        // Its changes: their diff is requested, the group's Δ badge keeps counting its own folder.
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(set(&key, vec![file("x.rs", 50, 1), file("y.rs", 40, 1)]))), &mut w, &mut out);
        assert!(matches!(out.as_slice(), [Event::ToAgent(AgentCmd::Diff { key: k, file })] if *k == key && file == "x.rs"));
        assert_eq!(w.change_counts.get("api"), Some(&1));
        assert_eq!(w.file_activity.get("api"), Some(&10));
        // Back to the group's folder: the worktree's state and watch go.
        c.handle(&Event::ViewWorktree("api".into(), None), &mut w, &mut vec![]);
        assert_eq!(c.panel_key(&w).as_deref(), Some("api"));
        assert!(c.set(&key).is_none());
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        assert!(out.iter().any(|e| matches!(e, Event::ToAgent(AgentCmd::Unwatch { key: k }) if *k == key)));
        // A late answer for the worktree no longer shown is ignored.
        c.handle(&Event::Agent(AgentEvent::Changes(set(&key, vec![file("x.rs", 60, 1)]))), &mut w, &mut vec![]);
        assert!(c.set(&key).is_none());
    }

    #[test]
    fn relinking_the_group_folder_drops_the_viewed_worktree() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&Event::ViewWorktree("api".into(), Some("/w/api-x".into())), &mut w, &mut vec![]);
        c.handle(&Event::SetProjectCwd("api".into(), Some("~/other".into())), &mut w, &mut vec![]);
        assert!(w.viewed_worktrees.is_empty());
    }

    #[test]
    fn agent_restart_resends_watches() {
        let mut c = Changes::default();
        let mut w = world();
        let mut ev = vec![];
        c.poll(&mut w, &mut ev);
        assert_eq!(ev.len(), 1);
        c.handle(
            &Event::Agent(AgentEvent::Hello {
                version: "x".into(),
                hooks: protocol::Hooks::Installed,
                send_text: true,
                tasks: true,
                task_hooks: None,
                task_links: true,
                worktree_refresh: true,
                review: true,
                merge: true,
                shell: None,
            }),
            &mut world(),
            &mut vec![],
        );
        let mut ev = vec![];
        c.poll(&mut w, &mut ev);
        assert!(matches!(ev.as_slice(), [Event::ToAgent(AgentCmd::Watch { .. })]));
    }

    #[test]
    fn follow_selects_the_newest_file_and_refreshes_its_diff() {
        let mut c = Changes::default();
        let mut w = world();
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 10, 1), file("b.rs", 20, 1)]))), &mut w, &mut out);
        assert_eq!(diff_requests(&out), vec!["b.rs"]);
        assert_eq!(w.file_activity.get("api"), Some(&20));
        // Same state: nothing to re-request.
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 10, 1), file("b.rs", 20, 1)]))), &mut w, &mut out);
        assert!(diff_requests(&out).is_empty());
        // a.rs was just touched: follow it.
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 30, 2), file("b.rs", 20, 1)]))), &mut w, &mut out);
        assert_eq!(diff_requests(&out), vec!["a.rs"]);
        c.handle(&Event::Agent(AgentEvent::Diff { key: "api".into(), file: "a.rs".into(), text: "@@ x\n+a\n".into(), truncated: false, problem: None }), &mut w, &mut vec![]);
        assert_eq!(c.diff_lines().unwrap(), vec![(LineKind::Hunk, "@@ x".into()), (LineKind::Add, "+a".into())]);
    }

    #[test]
    fn without_follow_the_selection_stays_and_refreshes_when_its_file_changes() {
        let mut c = Changes { follow: false, ..Default::default() };
        let mut w = world();
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 10, 1), file("b.rs", 20, 1)]))), &mut w, &mut vec![]);
        assert_eq!(c.selected("api"), None, "nothing forced without Follow");
        let mut out = vec![];
        c.select("api", Target::File("a.rs".into()), &mut out);
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 10, 1), file("b.rs", 40, 3)]))), &mut w, &mut out);
        assert!(diff_requests(&out).is_empty(), "b.rs changed, not a.rs");
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 50, 4), file("b.rs", 40, 3)]))), &mut w, &mut out);
        assert_eq!(diff_requests(&out), vec!["a.rs"]);
        // a.rs committed: it leaves the list, and so does the selection.
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("b.rs", 40, 3)]))), &mut w, &mut vec![]);
        assert_eq!(c.selected("api"), None);
        assert!(c.diff_lines().is_none());
    }

    fn commit(sha: char, time: u64) -> protocol::CommitInfo {
        protocol::CommitInfo { sha: sha.to_string().repeat(40), summary: format!("commit {sha}"), author: "t".into(), time }
    }

    fn requests(out: &[Event]) -> Vec<AgentCmd> {
        out.iter()
            .filter_map(|e| match e {
                Event::ToAgent(c @ (AgentCmd::Diff { .. } | AgentCmd::ShowCommit { .. })) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_clean_repo_shows_its_latest_commit() {
        let mut c = Changes::default();
        let mut w = world();
        let mut s = set("api", vec![]);
        s.commits = vec![commit('b', 50), commit('a', 10)];
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(s.clone())), &mut w, &mut out);
        assert_eq!(requests(&out), vec![AgentCmd::ShowCommit { key: "api".into(), sha: "b".repeat(40) }]);
        assert_eq!(w.change_counts.get("api"), Some(&0));
        let sha = "b".repeat(40);
        c.handle(&Event::Agent(AgentEvent::Diff { key: "api".into(), file: sha, text: "commit x\n+a\n".into(), truncated: false, problem: None }), &mut w, &mut vec![]);
        assert_eq!(c.diff_lines().unwrap()[1], (LineKind::Add, "+a".into()));
        // A file modified after the last commit takes precedence.
        s.files = vec![file("x.rs", 60, 1)];
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(s)), &mut w, &mut out);
        assert_eq!(requests(&out), vec![AgentCmd::Diff { key: "api".into(), file: "x.rs".into() }]);
        assert_eq!(w.change_counts.get("api"), Some(&1));
    }

    #[test]
    fn the_panel_follows_the_open_group() {
        let mut c = Changes::default();
        let mut w = world();
        w.projects.push(project("web", Some("~/web")));
        w.projects.push(project("draft", None));
        w.space = Some("draft".into());
        assert!(c.panel_project(&w).is_none(), "no linked folder");
        // Both groups have changes; no diff is requested while none is shown.
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 10, 1)]))), &mut w, &mut out);
        c.handle(&Event::Agent(AgentEvent::Changes(set("web", vec![file("w.rs", 10, 1)]))), &mut w, &mut out);
        assert!(requests(&out).is_empty());

        w.space = Some("web".into());
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        assert_eq!(diff_requests(&out), vec!["w.rs"], "the shown group's diff is requested");
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        assert!(diff_requests(&out).is_empty(), "only once");
    }

    #[test]
    fn the_split_never_hides_the_list_nor_the_diff() {
        assert_eq!(list_width(1152.0, None), LIST_W, "by default");
        assert_eq!(list_width(584.0, None), 584.0 - MIN_DIFF, "a narrow window");
        assert_eq!(list_width(1000.0, Some(700.0)), 700.0);
        for dragged in [0.0, -3.0] {
            assert_eq!(list_width(1000.0, Some(dragged)), MIN_LIST, "dragged to the left");
        }
        assert_eq!(list_width(1000.0, Some(2000.0)), 1000.0 - MIN_DIFF, "dragged to the right");
        assert_eq!(list_width(600.0, Some(550.0)), 600.0 - MIN_DIFF, "the window got narrower");
        assert_eq!(list_width(300.0, Some(250.0)), 150.0, "too narrow for both: half each");
        assert_eq!(list_width(-5.0, None), 0.0);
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
    fn newest_prefers_the_file_being_edited_on_a_tie() {
        let mut s = set("api", vec![file("a.rs", 10, 1)]);
        assert_eq!(newest(&s), Some(Target::File("a.rs".into())));
        s.commits = vec![commit('c', 10)];
        assert_eq!(newest(&s), Some(Target::File("a.rs".into())));
        s.commits = vec![commit('c', 11)];
        assert_eq!(newest(&s), Some(Target::Commit("c".repeat(40))));
        assert_eq!(newest(&set("api", vec![])), None);
    }

    #[test]
    fn stale_answers_are_ignored() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&Event::Agent(AgentEvent::Changes(set("unknown", vec![file("a.rs", 1, 1)]))), &mut w, &mut vec![]);
        assert!(c.set("unknown").is_none());
        c.handle(&Event::Agent(AgentEvent::Diff { key: "api".into(), file: "z.rs".into(), text: "+x".into(), truncated: false, problem: None }), &mut w, &mut vec![]);
        assert!(c.diff_lines().is_none());
        c.handle(&Event::Agent(AgentEvent::Changes(set("api", vec![file("a.rs", 1, 1)]))), &mut w, &mut vec![]);
        c.handle(&Event::SetProjectCwd("api".into(), Some("~/other".into())), &mut w, &mut vec![]);
        assert!(c.set("api").is_none() && c.selected("api").is_none() && !w.file_activity.contains_key("api"));
    }

    fn review_cmds(out: &[Event]) -> Vec<AgentCmd> {
        out.iter()
            .filter_map(|e| match e {
                Event::ToAgent(c @ (AgentCmd::Review { .. } | AgentCmd::ReviewFiles { .. } | AgentCmd::ReviewDiff { .. })) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn summary_id(out: &[Event]) -> u64 {
        match review_cmds(out).as_slice() {
            [AgentCmd::Review { id, .. }] => *id,
            other => panic!("one review asked: {other:?}"),
        }
    }

    fn review_summary(head: &str) -> protocol::ReviewSummary {
        let f = |path: &str| FileChange { path: path.into(), kind: ChangeKind::Modified, added: Some(1), removed: Some(0), mtime: 0, binary: false };
        protocol::ReviewSummary {
            worktree: "/home/me/api-wt".into(),
            branch: Some("feat".into()),
            head: head.into(),
            base: "main".into(),
            base_sha: "b".repeat(40),
            merge_base: Some("m".repeat(40)),
            state: protocol::ReviewState::Ahead,
            ahead: 1,
            behind: 0,
            commits: vec![commit('c', 5)],
            more_commits: 0,
            files: protocol::ReviewFiles { files: vec![f("a.rs"), f("b.rs")], more: 0, added: 2, removed: 0 },
            uncommitted: protocol::ReviewFiles::default(),
            base_kind: protocol::BaseKind::Branch,
            several_merge_bases: false,
            merges: vec![],
        }
    }

    fn worktrees(head: &str) -> Event {
        worktrees_with(head, None, true)
    }

    fn worktrees_with(head: &str, mark: Option<u64>, listed: bool) -> Event {
        let main = protocol::Worktree { path: "/home/me/api".into(), branch: Some("main".into()), main: true, ..worktree_of(head, None) };
        let wt = worktree_of(head, mark);
        let worktrees = if listed { vec![main, wt] } else { vec![main] };
        Event::Agent(AgentEvent::Worktrees(WorktreeList { key: "api".into(), repo: Some("/home/me/api".into()), default_branch: Some("main".into()), worktrees, merged_branches: vec![] }))
    }

    fn worktree_of(head: &str, mark: Option<u64>) -> protocol::Worktree {
        protocol::Worktree {
            path: "/home/me/api-wt".into(),
            head: Some(head.into()),
            branch: Some("feat".into()),
            detached: false,
            main: false,
            bare: false,
            locked: false,
            lock_reason: None,
            prunable: false,
            dirty: Some(false),
            ahead: Some(1),
            behind: Some(0),
            merged: Some(false),
            last_commit: None,
            branch_deletable: false,
            reflog_commits: false,
            status_mark: mark,
            new_branch: false,
        }
    }

    fn hello(review: bool) -> Event {
        Event::Agent(AgentEvent::Hello {
            version: "x".into(),
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks: None,
            task_links: true,
            worktree_refresh: true,
            review,
            merge: review,
            shell: None,
        })
    }

    /// A review of `api-wt` answered with `review_summary(head)`, and its first file's diff.
    fn answered_review(c: &mut Changes, w: &mut World, head: &str) {
        let mut out = vec![];
        c.handle(&Event::ReviewWorktree { project: "api".into(), path: "/home/me/api-wt".into() }, w, &mut out);
        let id = summary_id(&out);
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Review { id, key: "api".into(), summary: Some(Box::new(review_summary(head))), bases: vec![], problem: None }), w, &mut out);
        answer_diff(c, w, &out, "+first\n");
    }

    /// Answers the diff asked in `out`.
    fn answer_diff(c: &mut Changes, w: &mut World, out: &[Event], text: &str) {
        let id = review_cmds(out)
            .iter()
            .rev()
            .find_map(|c| match c {
                AgentCmd::ReviewDiff { id, .. } => Some(*id),
                _ => None,
            })
            .expect("a diff asked");
        c.handle(&Event::Agent(AgentEvent::ReviewDiff { id, key: "api".into(), text: text.into(), truncated: false, problem: None }), w, &mut vec![]);
    }

    fn shown_lines(c: &Changes) -> Vec<String> {
        c.review("api").and_then(|r| r.diff.as_ref()).and_then(|d| d.lines.clone()).unwrap_or_default().into_iter().map(|(_, l)| l).collect()
    }

    #[test]
    fn requests_lost_with_the_agent_are_asked_again() {
        let mut c = Changes::default();
        let mut w = world();
        answered_review(&mut c, &mut w, "1");
        // A file picked, its diff not answered when the link closes.
        let mut out = vec![];
        c.act("api", review::Act::File("b.rs".into()), &mut out);
        assert_eq!(review_cmds(&out).len(), 1);
        c.handle(&Event::AgentLost, &mut w, &mut vec![]);
        // Picking it again asks it again (it was never answered).
        let mut out = vec![];
        c.act("api", review::Act::File("b.rs".into()), &mut out);
        assert!(matches!(review_cmds(&out).as_slice(), [AgentCmd::ReviewDiff { path: Some(p), .. }] if p == "b.rs"), "{out:?}");
        // A commit's files lost too: a new agent asks them again, with the diff.
        let mut out = vec![];
        c.act("api", review::Act::Commit("c".repeat(40)), &mut out);
        c.handle(&hello(true), &mut w, &mut vec![]);
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        let cmds = review_cmds(&out);
        assert!(matches!(&cmds[..], [AgentCmd::Review { .. }, AgentCmd::ReviewFiles { .. }, AgentCmd::ReviewDiff { .. }]), "{cmds:?}");
        // An answer to a request of the old agent changes nothing.
        let mut lost = vec![];
        c.handle(&Event::AgentLost, &mut w, &mut vec![]);
        c.handle(&Event::Agent(AgentEvent::ReviewFiles { id: 0, key: "api".into(), files: protocol::ReviewFiles::default(), problem: None }), &mut w, &mut lost);
        assert!(c.review("api").unwrap().commit_files.as_ref().unwrap().files.is_none());
    }

    #[test]
    fn an_agent_that_cannot_review_disables_it() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&hello(false), &mut w, &mut vec![]);
        assert!(w.review_unsupported);
        let mut out = vec![];
        c.handle(&Event::ReviewWorktree { project: "api".into(), path: "/home/me/api-wt".into() }, &mut w, &mut out);
        assert!(!c.reviewing("api") && review_cmds(&out).is_empty());
        c.handle(&hello(true), &mut w, &mut vec![]);
        assert!(!w.review_unsupported);
    }

    #[test]
    fn uncommitted_changes_refresh_alone_keeping_the_selection_and_the_lines() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&worktrees_with("1", Some(7), true), &mut w, &mut vec![]);
        let mut out = vec![];
        c.handle(&Event::ReviewWorktree { project: "api".into(), path: "/home/me/api-wt".into() }, &mut w, &mut out);
        let id = summary_id(&out);
        let mut s = review_summary("1");
        let notes = |added| protocol::ReviewFiles {
            files: vec![FileChange { path: "notes.txt".into(), kind: ChangeKind::Untracked, added: Some(added), removed: Some(0), mtime: 0, binary: false }],
            more: 0,
            added: u64::from(added),
            removed: 0,
        };
        s.uncommitted = notes(1);
        c.handle(&Event::Agent(AgentEvent::Review { id, key: "api".into(), summary: Some(Box::new(s)), bases: vec![], problem: None }), &mut w, &mut vec![]);
        let mut out = vec![];
        c.act("api", review::Act::Uncommitted(true), &mut out);
        // Opening it asks it fresh, alone.
        let files_id = |out: &[Event]| {
            review_cmds(out).iter().find_map(|c| match c {
                AgentCmd::ReviewFiles { id, scope: protocol::ReviewScope::Uncommitted, .. } => Some(*id),
                _ => None,
            })
        };
        let id = files_id(&out).expect("asked");
        c.handle(&Event::Agent(AgentEvent::ReviewFiles { id, key: "api".into(), files: notes(1), problem: None }), &mut w, &mut out);
        answer_diff(&mut c, &mut w, &out, "+one\n");
        assert_eq!(shown_lines(&c), vec!["+one"]);

        // The agent writes again: same head, new status mark: only what is not committed is asked.
        let mut out = vec![];
        c.handle(&worktrees_with("1", Some(8), true), &mut w, &mut out);
        let id = files_id(&out).expect("the uncommitted files asked again");
        assert!(!review_cmds(&out).iter().any(|c| matches!(c, AgentCmd::Review { .. })), "not the whole branch");
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::ReviewFiles { id, key: "api".into(), files: notes(2), problem: None }), &mut w, &mut out);
        let r = c.review("api").unwrap();
        assert_eq!((r.selection.clone(), r.summary.as_ref().unwrap().uncommitted.added), (review::Selection::Uncommitted, 2));
        assert_eq!(shown_lines(&c), vec!["+one"], "the lines stay while the new ones come: the reader keeps their place");
        answer_diff(&mut c, &mut w, &out, "+one\n+two\n");
        assert_eq!(shown_lines(&c), vec!["+one", "+two"]);
    }

    #[test]
    fn new_commits_keep_the_file_being_read() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&worktrees("1"), &mut w, &mut vec![]);
        answered_review(&mut c, &mut w, "1");
        let mut out = vec![];
        c.act("api", review::Act::File("b.rs".into()), &mut out);
        answer_diff(&mut c, &mut w, &out, "+b\n");
        let mut out = vec![];
        c.handle(&worktrees("2"), &mut w, &mut out);
        let id = summary_id(&out);
        let mut out = vec![];
        c.handle(&Event::Agent(AgentEvent::Review { id, key: "api".into(), summary: Some(Box::new(review_summary("2"))), bases: vec![], problem: None }), &mut w, &mut out);
        assert!(matches!(review_cmds(&out).as_slice(), [AgentCmd::ReviewDiff { path: Some(p), scope: protocol::ReviewScope::Branch { head, .. }, .. }] if p == "b.rs" && head == "2"));
        assert_eq!(shown_lines(&c), vec!["+b"], "still shown until the new diff comes");
    }

    #[test]
    fn a_reviewed_worktree_that_went_falls_back_on_the_group_folder() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&worktrees("1"), &mut w, &mut vec![]);
        let mut set = set("api", vec![]);
        set.root = Some("/home/me/api".into());
        set.branch = Some("fix".into());
        c.handle(&Event::Agent(AgentEvent::Changes(set)), &mut w, &mut vec![]);
        answered_review(&mut c, &mut w, "1");
        let mut out = vec![];
        c.handle(&worktrees_with("1", None, false), &mut w, &mut out);
        assert_eq!(c.review("api").map(|r| r.worktree.as_str()), Some("/home/me/api"), "the group's own folder");
        assert!(matches!(review_cmds(&out).as_slice(), [AgentCmd::Review { worktree, .. }] if worktree == "/home/me/api"));
    }

    #[test]
    fn a_review_started_before_its_worktree_is_listed_is_kept() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&Event::ReviewWorktree { project: "api".into(), path: "/home/me/api-wt".into() }, &mut w, &mut vec![]);
        c.handle(&worktrees_with("1", None, false), &mut w, &mut vec![]);
        assert!(c.reviewing("api"), "never seen yet: a list from before its creation");
    }

    #[test]
    fn a_review_is_asked_answered_in_order_and_follows_new_commits() {
        let mut c = Changes::default();
        let mut w = world();
        let mut out = vec![];
        c.handle(&worktrees("1"), &mut w, &mut out);
        assert!(out.is_empty(), "no review yet");
        c.handle(&Event::ReviewWorktree { project: "api".into(), path: "/home/me/api-wt".into() }, &mut w, &mut out);
        assert!(c.reviewing("api") && out.iter().any(|e| matches!(e, Event::ShowChanges)), "its tab opens");
        assert!(matches!(review_cmds(&out).as_slice(), [AgentCmd::Review { key, worktree, base: None, .. }] if key == "api" && worktree == "/home/me/api-wt"));
        let first = summary_id(&out);

        // Asked again (another base) before the first answer: the first answer is stale.
        let mut out = vec![];
        c.act("api", review::Act::Base(Some("develop".into())), &mut out);
        let second = summary_id(&out);
        let answer = |id, head: &str| Event::Agent(AgentEvent::Review { id, key: "api".into(), summary: Some(Box::new(review_summary(head))), bases: vec!["main".into()], problem: None });
        let mut out = vec![];
        c.handle(&answer(first, "1"), &mut w, &mut out);
        assert!(c.review("api").unwrap().summary.is_none() && out.is_empty(), "stale answer ignored");
        c.handle(&answer(second, "1"), &mut w, &mut out);
        let diffs = review_cmds(&out);
        assert!(matches!(diffs.as_slice(), [AgentCmd::ReviewDiff { path: Some(p), scope: protocol::ReviewScope::Branch { .. }, .. }] if p == "a.rs"), "the first file's diff: {diffs:?}");

        // The same list again: nothing; a new head on the branch: asked again, with the same base.
        let mut out = vec![];
        c.handle(&worktrees("1"), &mut w, &mut out);
        let after_first_list = review_cmds(&out).len();
        let mut out = vec![];
        c.handle(&worktrees("1"), &mut w, &mut out);
        assert!(review_cmds(&out).is_empty(), "nothing moved ({after_first_list} at first sight)");
        c.handle(&worktrees("2"), &mut w, &mut out);
        assert!(matches!(review_cmds(&out).as_slice(), [AgentCmd::Review { base: Some(b), .. }] if b == "develop"));

        // A commit narrows the files (asked once), back to all commits.
        let mut out = vec![];
        c.act("api", review::Act::Commit("c".repeat(40)), &mut out);
        let cmds = review_cmds(&out);
        assert!(matches!(&cmds[..], [AgentCmd::ReviewFiles { .. }, AgentCmd::ReviewDiff { path: None, scope: protocol::ReviewScope::Commit { .. }, .. }]), "{cmds:?}");

        // Back to the working changes: the review is kept for the switch, and not refreshed.
        c.act("api", review::Act::Working, &mut vec![]);
        assert!(!c.reviewing("api") && c.review("api").is_some());
        let mut out = vec![];
        c.handle(&worktrees("3"), &mut w, &mut out);
        assert!(review_cmds(&out).is_empty());
        c.switch_to_review("api", &mut out);
        assert!(c.reviewing("api") && review_cmds(&out).len() == 1);

        // The agent restarted: asked again once the folders are watched again.
        c.handle(
            &Event::Agent(AgentEvent::Hello {
                version: "x".into(),
                hooks: protocol::Hooks::Installed,
                send_text: true,
                tasks: true,
                task_hooks: None,
                task_links: true,
                worktree_refresh: true,
                review: true,
                merge: true,
                shell: None,
            }),
            &mut w,
            &mut vec![],
        );
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        assert!(matches!(out.first(), Some(Event::ToAgent(AgentCmd::Watch { .. }))), "{out:?}");
        let cmds = review_cmds(&out);
        assert!(matches!(&cmds[..], [AgentCmd::Review { .. }, AgentCmd::ReviewFiles { .. }, AgentCmd::ReviewDiff { .. }]), "the summary, and what the selected commit was waiting for: {cmds:?}");

        // Another folder: the review goes.
        c.handle(&Event::SetProjectCwd("api".into(), Some("~/other".into())), &mut w, &mut vec![]);
        assert!(c.review("api").is_none() && !c.reviewing("api"));
    }

    #[test]
    fn a_review_from_another_group_opens_that_group() {
        let mut c = Changes::default();
        let mut w = world();
        w.projects.push(project("web", Some("~/web")));
        let mut out = vec![];
        c.handle(&Event::ReviewWorktree { project: "web".into(), path: "/home/me/web".into() }, &mut w, &mut out);
        assert!(out.iter().any(|e| matches!(e, Event::EnterSpace(p) if p == "web")));
        // A group without a folder: nothing.
        w.projects.push(project("bare", None));
        c.handle(&Event::ReviewWorktree { project: "bare".into(), path: "/x".into() }, &mut w, &mut vec![]);
        assert!(!c.reviewing("bare"));
    }

    #[test]
    fn labels() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        assert_eq!(age_label(100, 99), "à l'instant");
        assert_eq!(age_label(100, 88), "il y a 12 s");
        assert_eq!(age_label(1000, 100), "il y a 15 min");
        assert_eq!(age_label(100, 0), "");
        assert_eq!(split_path("src/a/b.rs"), ("src/a/", "b.rs"));
        assert_eq!(split_path("b.rs"), ("", "b.rs"));
    }
}
