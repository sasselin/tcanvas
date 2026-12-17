//! Changes: modified files in the folder linked to the open group, and their diffs, live.
//! The agent does the work (git in WSL); this slice keeps the list of watched folders
//! up to date, shows the side panel and requests diffs. A worktree of the group's repository
//! picked in the branch menu (`World::viewed_worktrees`) is watched too, under its own key
//! (`view_key`), and the panel shows it instead of the group's folder. The panel has a second mode, the
//! review of a worktree's whole branch against its base (`review`).

pub mod diff;
pub mod merge;
pub mod review;

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{Align, Align2, Color32, CornerRadius, FontId, Layout, Panel, RichText, ScrollArea, Sense, Ui, vec2};
use protocol::{AgentCmd, AgentEvent, ChangeKind, ChangeSet, CommitInfo, FileChange, Problem, WorktreeList};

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

/// Share of the panel's height the list takes at most, until the split is set by hand.
const DEFAULT_SPLIT: f32 = 0.42;
/// Heights the list and the diff (with its title) always keep.
const MIN_LIST: f32 = 64.0;
const MIN_DIFF: f32 = 100.0;
/// Height of the line between them, where it can be dragged.
const SPLIT_H: f32 = 11.0;

/// Height of the list (at most, when `split` is not set) out of the `avail` shared with the diff.
/// Neither one disappears; in a panel too short for both, each gets half.
pub fn list_height(avail: f32, split: Option<f32>) -> f32 {
    if avail <= MIN_LIST + MIN_DIFF {
        return avail.max(0.0) / 2.0;
    }
    let wanted = split.map_or((avail * DEFAULT_SPLIT).max(100.0), |s| avail * s);
    wanted.clamp(MIN_LIST, avail - MIN_DIFF)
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
    /// Groups whose panel shows their review (for this session only).
    reviewing: HashSet<ProjectId>,
    /// Each group's review, kept while its panel shows the working changes.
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

    /// What the panel says about a merge the previous agent did not finish, until closed.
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

    /// Group whose changes the panel shows: the open group, when it has a linked folder.
    pub fn panel_project<'a>(&self, world: &'a World) -> Option<&'a Project> {
        world.open_group().filter(|p| p.cwd.is_some())
    }

    /// Watch key of what the panel shows: the worktree picked for the group, or its folder.
    pub fn panel_key(&self, world: &World) -> Option<String> {
        let p = self.panel_project(world)?;
        Some(match world.viewed_worktrees.get(&p.id) {
            Some(path) => view_key(&p.id, path),
            None => p.id.clone(),
        })
    }

    /// Every frame: syncs the agent's watches with the linked folders, and re-requests the
    /// diff when the panel switches to another group or worktree.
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
        // Only the panel's group shows a diff: no need to request it for the others.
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
                    if !world.changes_open {
                        world.changes_open = true;
                        world.touch();
                    }
                    // The panel shows the open group.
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
            Event::ToggleChanges => {
                world.changes_open = !world.changes_open;
                world.touch();
            }
            Event::SetChangesSplit(split) => {
                world.changes_split = *split;
                world.touch();
            }
            Event::WrapDiff(on) => {
                world.changes_wrap = *on;
                world.touch();
            }
            Event::ShowChanges => {
                if !world.changes_open {
                    world.changes_open = true;
                    world.touch();
                }
            }
            Event::ViewWorktree(id, path) => {
                if world.project(id).is_some_and(|p| p.cwd.is_some()) {
                    self.view(id, path.clone(), world);
                    // Its working changes are asked for, even on the worktree under review.
                    self.reviewing.remove(id);
                    if !world.changes_open {
                        world.changes_open = true;
                        world.touch();
                    }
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

    /// Top bar button: opens or closes the panel.
    pub fn toolbar_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        let Some(key) = self.panel_key(world) else { return };
        let n = self.sets.get(&key).map(|s| s.files.len()).unwrap_or(0);
        let on = world.changes_open;
        if widgets::toggle(ui, on, Icon::Changes, RichText::new((t().changes_button)(n))).on_hover_text(t().changes_button_hint).clicked() {
            events.push(Event::ToggleChanges);
        }
    }

    /// Side panel. Call before the canvas (it takes space from it).
    pub fn panel_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        if !world.changes_open {
            return;
        }
        let Some(project) = self.panel_project(world).cloned() else { return };
        let Some(key) = self.panel_key(world) else { return };
        let folder = world.viewed_worktrees.get(&key).cloned().or_else(|| project.cwd.clone()).unwrap_or_default();
        Panel::right("changes").resizable(true).default_size(440.0).min_size(260.0).show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                widgets::atom_label(ui, widgets::project_atom(project.color), widgets::strong(&project.name, 15.0).color(theme::TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, t().close_changes, false).on_hover_text(t().close_changes).clicked() {
                        events.push(Event::ToggleChanges);
                    }
                    if self.reviewing(&project.id) {
                        return;
                    }
                    let follow = ui.checkbox(&mut self.follow, t().follow).on_hover_text(t().follow_hint);
                    if follow.changed()
                        && self.follow
                        && let Some(n) = self.sets.get(&key).and_then(newest)
                    {
                        self.select(&key, n, events);
                    }
                });
            });
            self.mode_ui(ui, &project.id, events);
            if let Some(lines) = self.interrupted.get(&project.id)
                && merge::interrupted_ui(ui, lines)
            {
                self.interrupted.remove(&project.id);
            }
            if self.reviewing(&project.id) {
                self.review_ui(ui, world, &project.id, events);
                return;
            }
            let Some(set) = self.sets.get(&key).cloned() else {
                widgets::icon_label(ui, Icon::Folder, RichText::new(&folder), theme::TEXT_DIM);
                ui.label(RichText::new(t().waiting_for_agent).color(theme::TEXT_DIM));
                return;
            };
            self.header(ui, &folder, &set);
            ui.separator();
            let now = unix_now();
            let (top, avail) = (ui.cursor().min.y, (ui.available_height() - SPLIT_H).max(1.0));
            let list_h = list_height(avail, world.changes_split);
            // Set by hand, the split stays there even when the list is short.
            let shrink = world.changes_split.is_none();
            ScrollArea::vertical().id_salt("changes-list").max_height(list_h).min_scrolled_height(0.0).auto_shrink([false, shrink]).show(ui, |ui| {
                if set.git {
                    ui.label(RichText::new((t().uncommitted)(set.files.len())).small().family(fonts::strong()).color(theme::TEXT_DIM));
                }
                if set.files.is_empty() && set.error.is_none() {
                    ui.label(RichText::new(if set.git { t().all_committed } else { t().nothing_modified }).color(theme::TEXT_DIM));
                }
                for f in &set.files {
                    let on = self.selected(&key) == Some(f.path.as_str());
                    if self.file_row(ui, f, now, on) {
                        self.follow = false;
                        self.select(&key, Target::File(f.path.clone()), events);
                    }
                }
                if set.truncated {
                    ui.label(RichText::new(t().list_truncated).color(theme::TEXT_DIM));
                }
                if !set.commits.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new(t().recent_commits).small().family(fonts::strong()).color(theme::TEXT_DIM));
                    for c in &set.commits {
                        let on = self.selected_target(&key) == Some(&Target::Commit(c.sha.clone()));
                        if self.commit_row(ui, c, now, on) {
                            self.follow = false;
                            self.select(&key, Target::Commit(c.sha.clone()), events);
                        }
                    }
                }
            });
            if set.files.iter().any(|f| now.saturating_sub(f.mtime) < RECENT_SECS) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(5));
            }
            if let Some(split) = split_ui(ui, top, avail) {
                events.push(Event::SetChangesSplit(split));
            }
            self.diff_ui(ui, &key, set.git, world.changes_wrap, events);
        });
    }

    fn header(&self, ui: &mut Ui, folder: &str, set: &ChangeSet) {
        let root = set.root.as_deref().unwrap_or(folder);
        widgets::icon_label(ui, Icon::Folder, RichText::new(root), theme::TEXT_DIM).on_hover_text(root);
        if let Some(err) = &set.error {
            widgets::warning(ui, t().problem(err), theme::FAILED);
            return;
        }
        ui.horizontal(|ui| {
            if let Some(b) = set.branch.as_deref().or(set.detached.then_some(t().detached_head)) {
                widgets::icon_label(ui, Icon::Branch, RichText::new(b), theme::TEXT);
            }
            let (a, r) = set.files.iter().fold((0, 0), |(a, r), f| (a + f.added.unwrap_or(0), r + f.removed.unwrap_or(0)));
            let n = set.files.len();
            ui.label(RichText::new((t().file_count)(n)).color(theme::TEXT_DIM));
            if set.git {
                ui.label(RichText::new(format!("+{a}")).color(ADD));
                ui.label(RichText::new(format!("−{r}")).color(DEL));
            }
        });
        if !set.git {
            ui.label(RichText::new(t().not_a_git_repo).color(theme::TEXT_DIM));
        }
    }

    /// One list row. Returns `true` if it was clicked.
    fn file_row(&self, ui: &mut Ui, f: &FileChange, now: u64, selected: bool) -> bool {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
        let resp = resp.on_hover_text(match &f.kind {
            ChangeKind::Renamed(from) => format!("{from} → {}", f.path),
            _ => f.path.clone(),
        });
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, (t().modified_file)(&f.path)));
        let painter = ui.painter_at(rect);
        let age = now.saturating_sub(f.mtime);
        if selected {
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::SURFACE_HI);
        } else if f.mtime > 0 && age < RECENT_SECS {
            // Highlight that fades out within a few seconds.
            let fade = 1.0 - age as f32 / RECENT_SECS as f32;
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), ADD.gamma_multiply(0.25 * fade));
        } else if resp.hovered() {
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::TITLE_BG);
        }
        let color = match f.kind {
            ChangeKind::Added | ChangeKind::Untracked => ADD,
            ChangeKind::Deleted => DEL,
            ChangeKind::Renamed(_) => theme::TEXT_DIM,
            // Not amber, which only says that someone waits.
            ChangeKind::Modified => theme::FOCUS,
        };
        let mono = FontId::monospace(12.0);
        let y = rect.center().y;
        painter.text(egui::pos2(rect.min.x + 6.0, y), Align2::LEFT_CENTER, f.kind.letter(), mono.clone(), color);
        // On the right: age then +/−, measured to leave room for the name.
        let mut right = rect.max.x - 6.0;
        let age_text = age_label(now, f.mtime);
        let small = FontId::proportional(11.0);
        let w = painter.text(egui::pos2(right, y), Align2::RIGHT_CENTER, &age_text, small, theme::TEXT_DIM).width();
        right -= w + 10.0;
        if f.binary {
            let w = painter.text(egui::pos2(right, y), Align2::RIGHT_CENTER, "bin", mono.clone(), theme::TEXT_DIM).width();
            right -= w + 8.0;
        } else {
            if let Some(r) = f.removed {
                let w = painter.text(egui::pos2(right, y), Align2::RIGHT_CENTER, format!("−{r}"), mono.clone(), DEL).width();
                right -= w + 6.0;
            }
            if let Some(a) = f.added {
                let w = painter.text(egui::pos2(right, y), Align2::RIGHT_CENTER, format!("+{a}"), mono.clone(), ADD).width();
                right -= w + 8.0;
            }
        }
        let (dir, name) = split_path(&f.path);
        let clip = painter.with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y)));
        let x = rect.min.x + 22.0;
        let w = clip.text(egui::pos2(x, y), Align2::LEFT_CENTER, name, FontId::proportional(13.0), theme::TEXT).width();
        clip.text(egui::pos2(x + w + 6.0, y), Align2::LEFT_CENTER, dir, FontId::proportional(11.0), theme::TEXT_DIM);
        resp.clicked()
    }

    /// A commit row. Returns `true` if it was clicked.
    fn commit_row(&self, ui: &mut Ui, c: &CommitInfo, now: u64, selected: bool) -> bool {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
        let resp = resp.on_hover_text(format!("{}\n{} · {}", c.summary, c.author, &c.sha[..c.sha.len().min(12)]));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, (t().commit_a11y)(&c.summary)));
        let painter = ui.painter_at(rect);
        let age = now.saturating_sub(c.time);
        if selected {
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::SURFACE_HI);
        } else if age < RECENT_SECS {
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), HUNK.gamma_multiply(0.25 * (1.0 - age as f32 / RECENT_SECS as f32)));
        } else if resp.hovered() {
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::TITLE_BG);
        }
        let y = rect.center().y;
        let mono = FontId::monospace(12.0);
        let sha = painter.text(egui::pos2(rect.min.x + 6.0, y), Align2::LEFT_CENTER, &c.sha[..c.sha.len().min(7)], mono, HUNK);
        let w = painter.text(egui::pos2(rect.max.x - 6.0, y), Align2::RIGHT_CENTER, age_label(now, c.time), FontId::proportional(11.0), theme::TEXT_DIM).width();
        let clip = painter.with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(rect.max.x - w - 16.0, rect.max.y)));
        clip.text(egui::pos2(sha.max.x + 8.0, y), Align2::LEFT_CENTER, &c.summary, FontId::proportional(13.0), theme::TEXT);
        resp.clicked()
    }

    fn diff_ui(&mut self, ui: &mut Ui, key: &str, git: bool, wrap: bool, events: &mut Vec<Event>) {
        let Some(d) = self.diff.as_mut().filter(|d| d.key == key) else {
            if git {
                ui.label(RichText::new(t().pick_a_file).color(theme::TEXT_DIM));
            }
            return;
        };
        let title = match &d.target {
            Target::File(f) => f.clone(),
            Target::Commit(sha) => format!("commit {}", &sha[..sha.len().min(7)]),
        };
        ui.horizontal_top(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                let mut on = wrap;
                if ui.checkbox(&mut on, t().wrap).on_hover_text(t().wrap_hint).changed() {
                    events.push(Event::WrapDiff(on));
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| ui.add(egui::Label::new(RichText::new(title).family(fonts::strong()).color(theme::TEXT)).wrap()));
            });
        });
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

/// The line between the list, which starts at `top`, and the diff: `avail` is the height they
/// share. Returns the new split when it is dragged or double-clicked (back to the default).
fn split_ui(ui: &mut Ui, top: f32, avail: f32) -> Option<Option<f32>> {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), SPLIT_H), Sense::click_and_drag());
    let active = resp.hovered() || resp.dragged();
    let stroke = if active { ui.visuals().widgets.hovered.fg_stroke } else { ui.visuals().widgets.noninteractive.bg_stroke };
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
    let resp = resp.on_hover_and_drag_cursor(egui::CursorIcon::ResizeVertical).on_hover_text(t().changes_split_hint);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, t().changes_split_hint));
    if resp.double_clicked() {
        return Some(None);
    }
    // Too short to choose anything: the split set in a taller window is kept.
    if avail <= MIN_LIST + MIN_DIFF {
        return None;
    }
    let pointer = resp.interact_pointer_pos().filter(|_| resp.dragged() && resp.drag_delta().y != 0.0)?;
    let height = pointer.y - SPLIT_H / 2.0 - top;
    Some(Some(list_height(avail, Some(height / avail)) / avail))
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
        c.handle(&Event::ViewWorktree("api".into(), Some("/w/api-x".into())), &mut w, &mut vec![]);
        assert!(w.changes_open, "clicking a worktree opens the panel");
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
        c.handle(&Event::ShowChanges, &mut w, &mut vec![]);
        assert!(w.changes_open, "the badge opens the panel");
        let mut out = vec![];
        c.poll(&mut w, &mut out);
        assert!(diff_requests(&out).is_empty(), "only once");
    }

    #[test]
    fn the_split_never_hides_the_list_nor_the_diff() {
        assert_eq!(list_height(1000.0, None), 420.0, "default share");
        assert_eq!(list_height(200.0, None), 100.0, "the default list keeps a usable height");
        assert_eq!(list_height(1000.0, Some(0.7)), 700.0);
        assert_eq!(list_height(1000.0, Some(0.0)), MIN_LIST, "dragged to the top");
        assert_eq!(list_height(1000.0, Some(-3.0)), MIN_LIST);
        assert_eq!(list_height(1000.0, Some(2.0)), 1000.0 - MIN_DIFF, "dragged to the bottom");
        assert_eq!(list_height(300.0, Some(0.9)), 300.0 - MIN_DIFF, "the window got shorter");
        assert_eq!(list_height(100.0, Some(0.9)), 50.0, "too short for both: half each");
        assert_eq!(list_height(-5.0, None), 0.0);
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
        assert!(c.reviewing("api") && w.changes_open);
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
