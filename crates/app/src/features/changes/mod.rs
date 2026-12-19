//! Changes: modified files in the folder linked to the open group, and their diffs, live.
//! The agent does the work (git in WSL); this slice keeps the list of watched folders
//! up to date, draws the drawer's "Changes" tab (the list on the left, the diff on the right) and
//! requests diffs. A worktree of the group's repository picked in the branch menu
//! (`World::viewed_worktrees`) is watched too, under its own key (`view_key`), and the tab shows it
//! instead of the group's folder. The tab has a second mode, the review of a worktree's whole branch
//! against its base (`review`). Both read diffs with `diff`, draw them with `rows` and list files and
//! commits with `list`.

pub mod diff;
pub mod list;
pub mod merge;
pub mod review;
pub mod rows;

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use protocol::{AgentCmd, AgentEvent, ChangeKind, ChangeSet, CommitInfo, FileChange, Problem, WorktreeList};

use crate::features::drawer::{Tab, status_bar::TabLabel};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets::{self, age_label};
use crate::shell::world::{Project, ProjectId, World, unix_now};

const ADD: Color32 = theme::ADDED;
const DEL: Color32 = theme::REMOVED;
const HUNK: Color32 = theme::FOCUS;

/// Width of the list until it is set by hand, and the least it and the diff keep.
const LIST_W: f32 = 344.0;
const MIN_LIST: f32 = 200.0;
const MIN_DIFF: f32 = 280.0;
/// Least width of the drawer for a diff side by side. The diff then keeps more of it: between this
/// width and the one where both fit, the list gives way.
const MIN_SIDES: f32 = 700.0;
const MIN_SIDES_DIFF: f32 = 480.0;
/// Width of the line between them, where it can be dragged (on the diff's side: the list has its
/// scroll bar there).
const SPLIT_W: f32 = 7.0;

/// Around the rows of the list.
const LIST_PAD: f32 = 8.0;

/// Height of the line above the diff, and of each one below it for its options when it is narrow.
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
    list_width_beside(MIN_DIFF, avail, set)
}

/// The same, next to a diff at least `diff` points wide.
fn list_width_beside(diff: f32, avail: f32, set: Option<f32>) -> f32 {
    if avail <= MIN_LIST + diff {
        return avail.max(0.0) / 2.0;
    }
    set.unwrap_or(LIST_W).round().clamp(MIN_LIST, avail - diff)
}

/// How diffs are shown in a drawer: what was chosen, as far as its width allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Look {
    view: rows::View,
    /// Wide enough for both sides.
    room: bool,
}

impl Look {
    fn of(world: &World, width: f32) -> Self {
        let room = width >= MIN_SIDES;
        Look { view: rows::View { wrap: world.changes_wrap, sides: room && world.diff_side_by_side }, room }
    }

    /// Least width of the diff.
    fn min_diff(self) -> f32 {
        if self.view.sides { MIN_SIDES_DIFF } else { MIN_DIFF }
    }
}

/// What, if it changes, makes the displayed diff stale.
type Fingerprint = (u64, Option<u32>, Option<u32>, ChangeKind);

fn fingerprint(f: &FileChange) -> Fingerprint {
    (f.mtime, f.added, f.removed, f.kind.clone())
}

/// What the diff area shows: an uncommitted file, or a file of a recent commit (`None`: the first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    File(String),
    Commit { sha: String, file: Option<String> },
}

impl Target {
    /// Value of `file` in the agent's `AgentEvent::Diff` response.
    fn reply_key(&self) -> &str {
        match self {
            Target::File(name) | Target::Commit { sha: name, .. } => name,
        }
    }
}

/// The newer of the last touched file and the last commit: what "Follow" shows.
pub fn newest(set: &ChangeSet) -> Option<Target> {
    let file = set.files.iter().max_by_key(|f| f.mtime).map(|f| (f.mtime, Target::File(f.path.clone())));
    let commit = set.commits.first().map(|c| (c.time, Target::Commit { sha: c.sha.clone(), file: None }));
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
        Target::Commit { .. } => None,
    }
}

fn exists(set: &ChangeSet, t: &Target) -> bool {
    match t {
        Target::File(path) => set.files.iter().any(|f| &f.path == path),
        Target::Commit { sha, .. } => set.commits.iter().any(|c| &c.sha == sha),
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

/// A diff as the agent answered it, read once.
pub struct Answer {
    patch: diff::Patch,
    commit: Option<diff::Commit>,
    truncated: bool,
    /// The files of the diff, as a list shows them.
    files: Vec<FileChange>,
}

impl Answer {
    fn read(text: &str, truncated: bool) -> Self {
        let patch = diff::parse(text);
        let commit = patch.commit().map(|c| {
            let safe = |text: &str| text.lines().map(rows::shown).collect::<Vec<_>>().join("\n");
            diff::Commit { message: safe(&c.message), author: rows::shown(&c.author), author_line: rows::shown(&c.author_line), ..c }
        });
        let last = patch.files.len().saturating_sub(1);
        let mut files: Vec<FileChange> = Vec::with_capacity(patch.files.len());
        for (i, f) in patch.files.iter().enumerate() {
            // Lines are counted by hand: not for a file cut in the middle, nor for a merge.
            let counted = !(f.binary || f.conflicted() || truncated && i == last);
            let (added, removed) = (counted.then_some(f.added), counted.then_some(f.removed));
            match files.last_mut().filter(|before| before.path == f.path) {
                // A file replaced by a link: removed, then added.
                Some(before) => {
                    let sum = |a: Option<u32>, b: Option<u32>| Some(a?.saturating_add(b?));
                    (before.kind, before.added, before.removed) = (ChangeKind::Modified, sum(before.added, added), sum(before.removed, removed));
                }
                None => {
                    let kind = match &f.status {
                        diff::FileStatus::Added => ChangeKind::Added,
                        diff::FileStatus::Deleted => ChangeKind::Deleted,
                        diff::FileStatus::Modified => ChangeKind::Modified,
                        diff::FileStatus::Renamed { from } => ChangeKind::Renamed(from.clone()),
                    };
                    files.push(FileChange { path: f.path.clone(), kind, added, removed, mtime: 0, binary: f.binary });
                }
            }
        }
        Answer { patch, commit, truncated, files }
    }

    /// The rows of the file `path` (`None`: of everything, when a single file was asked).
    fn rows(&self, path: Option<&str>) -> Vec<rows::Row> {
        let files: Vec<&diff::FileDiff> = self.patch.files.iter().filter(|f| path.is_none_or(|p| f.path == p)).collect();
        let cut = self.truncated && files.last().zip(self.patch.files.last()).is_some_and(|(shown, last)| std::ptr::eq(*shown, last));
        rows::rows(&files, cut)
    }

    /// What to say when there is no file to show.
    fn nothing(&self) -> &'static str {
        match &self.commit {
            _ if self.truncated => t().diff_truncated,
            Some(c) if c.parents.is_some_and(|n| n > 1) => t().merge_changed_nothing,
            Some(_) => t().commit_changed_nothing,
            None => t().diff_nothing,
        }
    }
}

struct DiffView {
    key: ProjectId,
    target: Target,
    /// `None` until the agent has answered. While the same file is asked again, the previous answer
    /// stays: the reader keeps their place.
    answer: Option<Answer>,
    /// Reason given by the agent when there is no diff.
    problem: Option<Problem>,
    fingerprint: Option<Fingerprint>,
    page: rows::Page,
    /// A commit just unfolded: the list scrolls to its files, once.
    reveal: bool,
}

impl DiffView {
    /// The file shown, once known.
    fn path(&self) -> Option<&String> {
        match &self.target {
            Target::File(path) => Some(path),
            Target::Commit { file, .. } => file.as_ref().or_else(|| Some(&self.answer.as_ref()?.files.first()?.path)),
        }
    }

    /// The rows of the file shown.
    fn rows(&self) -> Vec<rows::Row> {
        let path = match &self.target {
            // Asked alone; its name may be written another way in the diff (not UTF-8).
            Target::File(_) => None,
            Target::Commit { .. } => self.path().map(String::as_str),
        };
        self.answer.as_ref().map(|a| a.rows(path)).unwrap_or_default()
    }
}

pub struct Changes {
    /// Folders the agent has been asked to watch (key: project id).
    watched: BTreeMap<ProjectId, String>,
    sets: HashMap<ProjectId, ChangeSet>,
    /// Selected file or commit, per group.
    selected: HashMap<ProjectId, Target>,
    diff: Option<DiffView>,
    /// What lists all its uncommitted files, not only the first ones (watch keys).
    all_files: HashSet<String>,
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
            all_files: HashSet::new(),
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

    /// Rows of the displayed diff, if it has arrived: sign and text (tests).
    pub fn diff_rows(&self) -> Option<Vec<String>> {
        self.diff.as_ref().filter(|d| d.answer.is_some()).map(|d| d.page.rows().iter().map(|r| format!("{}{}", r.sign(), r.text)).collect())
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
        self.selected.insert(key.to_string(), target.clone());
        let same =
            self.diff.take().filter(|d| d.key == key && d.target.reply_key() == target.reply_key() && std::mem::discriminant(&d.target) == std::mem::discriminant(&target) && d.answer.is_some());
        let cmd = match &target {
            Target::File(file) => AgentCmd::Diff { key: key.to_string(), file: file.clone() },
            Target::Commit { sha, .. } => AgentCmd::ShowCommit { key: key.to_string(), sha: sha.clone() },
        };
        match (same, &target) {
            // Another file of the commit shown: it is already there.
            (Some(mut d), Target::Commit { .. }) => {
                d.target = target;
                d.page = rows::Page::new(d.rows());
                self.diff = Some(d);
                return;
            }
            (Some(d), Target::File(_)) => self.diff = Some(DiffView { fingerprint: fp, ..d }),
            (None, _) => self.diff = Some(DiffView { key: key.to_string(), target, answer: None, problem: None, fingerprint: fp, page: rows::Page::new(Vec::new()), reveal: false }),
        }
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
            Event::SideBySideDiff(on) => {
                world.diff_side_by_side = *on;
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
                    let refreshed = d.answer.is_some();
                    d.reveal = !refreshed;
                    d.problem = problem.clone();
                    d.answer = problem.is_none().then(|| Answer::read(text, *truncated));
                    let rows = d.rows();
                    if refreshed && d.answer.is_some() { d.page.refresh(rows) } else { d.page = rows::Page::new(rows) }
                }
            }
            Event::SetProjectCwd(id, _) | Event::RemoveProject(id) => {
                self.view(id, None, world);
                self.forget_review(id);
                self.sets.remove(id);
                self.selected.remove(id);
                self.all_files.remove(id);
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
        let look = Look::of(world, area.width());
        let split = area.min.x + list_width_beside(look.min_diff(), area.width(), world.changes_list_width);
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
            self.review_diff_ui(&mut right, &project.id, look, events);
        } else {
            self.diff_ui(&mut right, &key, look, events);
        }
        if let Some(width) = split_ui(ui, area, split, look.min_diff()) {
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

    /// The diff of the file or commit selected, under its name and the diff's options.
    fn diff_ui(&mut self, ui: &mut Ui, key: &str, look: Look, events: &mut Vec<Event>) {
        let set = self.sets.get(key);
        let head = self.diff.as_ref().filter(|d| d.key == key).map(|d| match &d.target {
            Target::File(path) => {
                let file = set.and_then(|s| s.files.iter().find(|f| &f.path == path));
                let place = if set.is_some_and(|s| s.git) { t().uncommitted } else { "" };
                let path = rows::shown(path);
                Head { path: Some(path.clone()), name: path.clone(), detail: place.into(), hint: path, lines: file.and_then(file_lines) }
            }
            Target::Commit { sha, .. } => commit_head(sha, set.and_then(|s| s.commits.iter().find(|c| &c.sha == sha)), d.answer.as_ref(), d.path()),
        });
        if head_ui(ui, head.as_ref(), look, Some(self.follow), events) {
            self.follow = !self.follow;
            if self.follow
                && let Some(n) = self.sets.get(key).and_then(newest)
            {
                self.select(key, n, events);
            }
        }
        let Some(d) = self.diff.as_mut().filter(|d| d.key == key) else {
            if self.sets.get(key).is_some_and(|s| s.git) {
                say(ui, t().pick_a_file);
            }
            return;
        };
        let id = Id::unique(("diff", key, d.target.reply_key(), d.path()));
        answer_ui(ui, d.answer.as_ref(), d.problem.as_ref(), &mut d.page, id, look.view);
    }
}

/// What the agent answered: rows, or why there are none.
fn answer_ui(ui: &mut Ui, answer: Option<&Answer>, problem: Option<&Problem>, page: &mut rows::Page, id: Id, view: rows::View) {
    match (problem, answer) {
        (Some(p), _) => say(ui, &t().problem(p)),
        (None, None) => say(ui, t().loading_diff),
        (None, Some(a)) if page.rows().is_empty() => say(ui, a.nothing()),
        (None, Some(_)) => page.ui(ui, id, view),
    }
}

/// A sentence in place of a diff.
fn say(ui: &mut Ui, text: &str) {
    Frame::new().inner_margin(Margin::same(DIFF_PAD as i8)).show(ui, |ui| ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT_DIM)).wrap()));
}

/// What a diff is about.
struct Head {
    /// Of a file: its name is shown before its folder.
    path: Option<String>,
    name: String,
    /// A second line.
    detail: String,
    /// Shown while the pointer is over it.
    hint: String,
    /// Added and removed.
    lines: Option<(u64, u64)>,
}

/// Lines added to and removed from a file.
fn file_lines(f: &FileChange) -> Option<(u64, u64)> {
    Some((f.added?.into(), f.removed?.into()))
}

/// What the commit `sha` is, above its file `path`, or above what there is to say about it. `info`:
/// its row in the list, which knows it before the agent has answered.
fn commit_head(sha: &str, info: Option<&CommitInfo>, answer: Option<&Answer>, path: Option<&String>) -> Head {
    let commit = answer.and_then(|a| a.commit.as_ref());
    let summary = rows::shown(info.map(|c| c.summary.as_str()).or(commit.and_then(|c| c.message.lines().next())).unwrap_or_default());
    let author = rows::shown(commit.map(|c| c.author.as_str()).or(info.map(|c| c.author.as_str())).unwrap_or_default());
    let detail = (t().commit_by)(&sha[..sha.len().min(7)], &author, &info.map_or_else(|| commit.map(|c| c.date.clone()).unwrap_or_default(), |c| age_label(unix_now(), c.time)));
    let exact = commit.map(|c| format!("\n{}\n{}", c.author_line, c.date)).unwrap_or_default();
    let file = path.and_then(|p| answer?.files.iter().find(|f| &f.path == p));
    let path = path.map(|p| rows::shown(p));
    let name = path.clone().unwrap_or_else(|| summary.clone());
    let hint = if path.is_some() { format!("{name}\n{summary}{exact}") } else { format!("{name}{exact}") };
    Head { path, name, detail, hint, lines: file.and_then(file_lines) }
}

/// The line above a diff: what it is about, then its options (one column or two, the wrap, and
/// "Follow" where there is something to follow), below it when there is no room for both. Returns
/// whether "Follow" was clicked, and leaves `ui` with the diff's area.
fn head_ui(ui: &mut Ui, head: Option<&Head>, look: Look, follow: Option<bool>, events: &mut Vec<Event>) -> bool {
    const GAP: f32 = 10.0;
    let area = ui.max_rect();
    let strong = FontId::new(14.0, fonts::strong());
    let mut options = vec![(Opt::Sides, sides_switch_width(ui) + GAP), (Opt::Wrap, widgets::segment_width(ui, t().wrap) + GAP)];
    options.extend(follow.map(|on| (Opt::Follow(on), widgets::segment_width(ui, t().follow) + GAP)));
    let wide: f32 = options.iter().map(|(_, width)| width).sum();
    let counts = head.and_then(|h| h.lines).map(|(a, r)| [(format!("+{a}"), ADD), (format!("−{r}"), DEL)]);
    let counts_w: f32 = counts.iter().flatten().map(|(text, _)| widgets::text_width(ui, text, &strong) + GAP).sum();
    let one_line = area.width() >= DIFF_PAD + MIN_NAME + counts_w + GAP + wide;
    let line = Rect::from_min_size(area.min, vec2(area.width(), HEAD_H));
    // Below: as many lines as they need.
    let room = area.width() - LIST_PAD;
    let mut lines: Vec<Vec<Opt>> = vec![vec![]];
    let mut taken = 0.0;
    for (option, width) in options {
        if !one_line && taken > 0.0 && taken + width - GAP > room {
            lines.push(vec![]);
            taken = 0.0;
        }
        taken += width;
        lines.last_mut().expect("at least one line").push(option);
    }
    let bottom = if one_line { line.max.y } else { line.max.y + lines.len() as f32 * OPTIONS_H };
    ui.painter().hline(area.x_range(), bottom - 0.5, Stroke::new(1.0, theme::LINE));

    let mut right = if one_line { line.max.x - wide - GAP } else { line.max.x - GAP };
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
        resp.on_hover_text(&h.hint);
        let name = widgets::line(ui, name, strong, theme::TEXT, room);
        let after = x + name.size().x + 5.0;
        widgets::text_at(ui, x, y, name);
        if right - after > 24.0 {
            let font = FontId::proportional(14.0);
            let dir = widgets::elide_to_width(dir.trim_end_matches('/'), right - after, widgets::elide_start, |s| widgets::text_width(ui, s, &font));
            widgets::text_at(ui, after, y, widgets::line(ui, &dir, font, theme::TEXT_DIM, right - after));
        }
        if !h.detail.is_empty() {
            let rect = rect.with_min_y(line.min.y + 24.0);
            let resp = ui.interact(rect, ui.scope_id().with("diff-detail"), Sense::hover());
            resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &h.detail));
            resp.on_hover_text(&h.hint);
            widgets::text_at(ui, x, line.min.y + 33.0, widgets::line(ui, &h.detail, FontId::proportional(12.0), theme::TEXT_DIM, room));
        }
    }

    let mut follow_clicked = false;
    for (n, options) in lines.into_iter().enumerate() {
        let top = line.max.y - 6.0 + n as f32 * OPTIONS_H;
        let row = if one_line { line.with_min_x(line.max.x - wide) } else { Rect::from_min_max(pos2(line.min.x + LIST_PAD, top), pos2(line.max.x, top + OPTIONS_H + 6.0)) };
        let mut part = ui.new_child(UiBuilder::new().id_salt(("diff-options", n)).max_rect(row).layout(Layout::left_to_right(Align::Center)));
        part.spacing_mut().item_spacing.x = GAP;
        for option in options {
            match option {
                Opt::Sides => events.extend(sides_switch_ui(&mut part, look).map(Event::SideBySideDiff)),
                Opt::Wrap => {
                    if widgets::segment(&mut part, look.view.wrap, true, t().wrap).on_hover_text(t().wrap_hint).clicked() {
                        events.push(Event::WrapDiff(!look.view.wrap));
                    }
                }
                Opt::Follow(on) => follow_clicked = widgets::segment(&mut part, on, true, t().follow).on_hover_text(t().follow_hint).clicked(),
            }
        }
    }
    let rest = Rect::from_min_max(pos2(area.min.x, bottom), area.max);
    let mut below = ui.new_child(UiBuilder::new().id_salt("diff-body").max_rect(rest).layout(Layout::top_down(Align::Min)));
    below.shrink_clip_rect(rest);
    *ui = below;
    follow_clicked
}

/// An option above the diff.
enum Opt {
    Sides,
    Wrap,
    Follow(bool),
}

/// Around the two buttons of the switch, its line included.
const SWITCH_PAD: f32 = 3.0;

fn sides_switch_width(ui: &Ui) -> f32 {
    widgets::segment_width(ui, t().unified) + widgets::segment_width(ui, t().side_by_side) + 2.0 * SWITCH_PAD
}

/// One column or two. Without room for two, it shows the one in use, and says why on hover and to
/// assistive tools. Returns the one clicked: whether both sides show.
fn sides_switch_ui(ui: &mut Ui, look: Look) -> Option<bool> {
    let (_, rect) = ui.allocate_space(vec2(sides_switch_width(ui), widgets::SEGMENT_H + 2.0 * SWITCH_PAD));
    ui.painter().rect_stroke(rect, CornerRadius::same(theme::RADIUS_CARD), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
    let mut part = ui.new_child(UiBuilder::new().id_salt("diff-sides").max_rect(rect.shrink(SWITCH_PAD)).layout(Layout::left_to_right(Align::Center)));
    part.spacing_mut().item_spacing.x = 0.0;
    let mut clicked = None;
    for (sides, text, hint) in [(false, t().unified, t().unified_hint), (true, t().side_by_side, t().side_by_side_hint)] {
        let resp = widgets::segment(&mut part, look.view.sides == sides, look.room, text).on_hover_text(hint).on_disabled_hover_text(t().side_by_side_narrow);
        if !look.room {
            part.ctx().accesskit_node_builder(resp.id, |node| node.set_description(t().side_by_side_narrow));
        }
        if resp.clicked() && look.view.sides != sides {
            clicked = Some(sides);
        }
    }
    clicked
}

/// The line between the list and the diff, at `x` in `area`. Returns the list's new width when it is
/// dragged or double-clicked (back to the default).
fn split_ui(ui: &Ui, area: Rect, x: f32, min_diff: f32) -> Option<Option<f32>> {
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
    if area.width() <= MIN_LIST + min_diff {
        return None;
    }
    let pointer = resp.interact_pointer_pos().filter(|_| resp.dragged() && resp.drag_delta().x != 0.0)?;
    Some(Some(list_width_beside(min_diff, area.width(), Some(pointer.x - SPLIT_W / 2.0 + 1.0 - area.min.x))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, cwd: Option<&str>) -> Project {
        Project {
            id: id.into(),
            name: id.into(),
            color: [0; 3],
            tiles: Default::default(),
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

    /// The diff git gives of `path` for these lines, from line 1.
    fn diff_of(path: &str, lines: &str) -> String {
        let count = |side: char| lines.lines().filter(|l| l.starts_with([' ', side])).count();
        format!("diff --git a/{path} b/{path}\nindex 1..2 100644\n--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@ fn f()\n{lines}", count('-'), count('+'))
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
    fn names_never_deceive_in_the_header_of_a_diff() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        let info = CommitInfo { sha: "1".repeat(40), summary: "fix \u{202e}txt".into(), author: "Ann\u{200b}".into(), time: 0 };
        let path = "src/a\nb\u{202e}.rs".to_string();
        let head = commit_head(&info.sha, Some(&info), None, Some(&path));
        assert_eq!(head.name, "src/a<U+000A>b<U+202E>.rs");
        assert!(head.hint.contains("fix <U+202E>txt") && head.detail.contains("Ann<U+200B>"), "{} {}", head.hint, head.detail);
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
                dispatch: false,
                version: "x".into(),
                hooks: protocol::Hooks::Installed,
                send_text: true,
                tasks: true,
                task_hooks: None,
                task_links: true,
                worktree_refresh: true,
                review: true,
                merge: true,
                activity: false,
                hooks_outdated: false,
                shell: None,
                usage: false,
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
        c.handle(&Event::Agent(AgentEvent::Diff { key: "api".into(), file: "a.rs".into(), text: diff_of("a.rs", "+a\n"), truncated: false, problem: None }), &mut w, &mut vec![]);
        assert_eq!(c.diff_rows().unwrap(), ["fn f()", "+a"]);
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
        assert!(c.diff_rows().is_none());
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
        c.handle(
            &Event::Agent(AgentEvent::Diff { key: "api".into(), file: sha, text: format!("commit x\n\n    S\n\n{}", diff_of("a.rs", "+a\n")), truncated: false, problem: None }),
            &mut w,
            &mut vec![],
        );
        assert_eq!(c.diff_rows().unwrap()[1], "+a");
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

    /// From 700 points on, the diff gets two columns; the list gives way until both fit.
    #[test]
    fn side_by_side_needs_700_points_and_takes_from_the_list() {
        let mut w = World::default();
        w.diff_side_by_side = true;
        assert_eq!(Look::of(&w, 699.0), Look { view: rows::View::default(), room: false }, "unified");
        let sides = Look::of(&w, 700.0);
        assert!(sides.view.sides && sides.room);
        let list = |width: f32, set| list_width_beside(Look::of(&w, width).min_diff(), width, set);
        assert_eq!((list(699.0, None), list(700.0, None), list(760.0, None), list(900.0, None)), (344.0, 220.0, 280.0, 344.0));
        assert_eq!((list(700.0, Some(210.0)), list(700.0, Some(400.0))), (210.0, 220.0), "set by hand");
        w.diff_side_by_side = false;
        assert_eq!(Look::of(&w, 700.0).min_diff(), MIN_DIFF, "one column: the list keeps its width");
    }

    #[test]
    fn newest_prefers_the_file_being_edited_on_a_tie() {
        let mut s = set("api", vec![file("a.rs", 10, 1)]);
        assert_eq!(newest(&s), Some(Target::File("a.rs".into())));
        s.commits = vec![commit('c', 10)];
        assert_eq!(newest(&s), Some(Target::File("a.rs".into())));
        s.commits = vec![commit('c', 11)];
        assert_eq!(newest(&s), Some(Target::Commit { sha: "c".repeat(40), file: None }));
        assert_eq!(newest(&set("api", vec![])), None);
    }

    #[test]
    fn stale_answers_are_ignored() {
        let mut c = Changes::default();
        let mut w = world();
        c.handle(&Event::Agent(AgentEvent::Changes(set("unknown", vec![file("a.rs", 1, 1)]))), &mut w, &mut vec![]);
        assert!(c.set("unknown").is_none());
        c.handle(&Event::Agent(AgentEvent::Diff { key: "api".into(), file: "z.rs".into(), text: "+x".into(), truncated: false, problem: None }), &mut w, &mut vec![]);
        assert!(c.diff_rows().is_none());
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
            dispatch: false,
            version: "x".into(),
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks: None,
            task_links: true,
            worktree_refresh: true,
            review,
            merge: review,
            activity: false,
            hooks_outdated: false,
            shell: None,
            usage: false,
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
        c.handle(&Event::Agent(AgentEvent::ReviewDiff { id, key: "api".into(), text: diff_of("a.rs", text), truncated: false, problem: None }), w, &mut vec![]);
    }

    fn shown_lines(c: &Changes) -> Vec<String> {
        let shown = c.review("api").and_then(|r| r.diff.as_ref()).map(|d| d.page.rows().iter().filter(|r| !matches!(r.kind, rows::Kind::Hunk(_))));
        shown.into_iter().flatten().map(|r| format!("{}{}", r.sign(), r.text)).collect()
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
                dispatch: false,
                version: "x".into(),
                hooks: protocol::Hooks::Installed,
                send_text: true,
                tasks: true,
                task_hooks: None,
                task_links: true,
                worktree_refresh: true,
                review: true,
                merge: true,
                activity: false,
                hooks_outdated: false,
                shell: None,
                usage: false,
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
