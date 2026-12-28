//! Review mode of the Changes tab: a worktree's whole branch against where it started, like a
//! merge request (the agent computes it: `AgentCmd::Review`, `ReviewFiles`, `ReviewDiff`).
//!
//! Which worktree: each group has at most one review, of a worktree of its repository named when
//! it started (`Event::ReviewWorktree`, sent by the branch menu and by a task in review, or the
//! mode switch on the group's own folder). It may be a linked worktree while the group's folder is
//! the main checkout: the header names the worktree, and the mode switch ("Working changes")
//! brings the group's folder back, the review kept for the next switch. The mode is kept per group
//! for the session only, never in the layout: after a restart the tab shows the working changes
//! (a worktree reviewed yesterday may be merged or gone, its base moved).
//!
//! Freshness: the summary is asked again when the worktree list (sent by the agent whenever it
//! changes) shows that the reviewed worktree's head or dirty state, its distance to the default
//! branch, or the head of the base's branch moved; every request has an id and only the answer to
//! the last one counts.

use egui::{CollapsingHeader, CornerRadius, Frame, Id, Margin, RichText, Stroke, Ui};
use protocol::{AgentCmd, AgentEvent, BaseKind, ChangeKind, ChangeSet, CommitInfo, FileChange, MergeOutcome, Problem, ReviewFiles, ReviewScope, ReviewState, ReviewSummary, WorktreeList};

use super::list::{all_files_row, inset, message_ui, note, title_row};
use super::{Answer, Changes, DEL, Head, Look, answer_ui, commit_head, diff, file_lines, head_ui, merge, rows, say};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::repo;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::{ProjectId, World, unix_now};

/// What the file list and the diffs are narrowed to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selection {
    /// The whole branch.
    #[default]
    All,
    /// One commit of the branch.
    Commit(String),
    /// What is not committed in the worktree (not part of the branch).
    Uncommitted,
}

/// A diff to show: its scope and file (none: the whole commit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffAsk {
    pub scope: ReviewScope,
    pub path: Option<String>,
    pub old_path: Option<String>,
}

pub struct ReviewDiffView {
    /// The request in flight or answered (0: none: lost with the agent, to ask again).
    pub id: u64,
    pub ask: DiffAsk,
    /// `None` until the agent has answered. While the same file's diff is asked again (a refresh),
    /// the previous answer stays shown: the reader keeps their place.
    pub answer: Option<Answer>,
    pub page: rows::Page,
    pub problem: Option<Problem>,
    /// The agent answered `id`.
    pub answered: bool,
}

impl ReviewDiffView {
    /// The file shown: the one asked, or the only one of a commit (`None`: a whole commit).
    fn path(&self) -> Option<&String> {
        self.ask.path.as_ref().or_else(|| self.answer.as_ref()?.only_file())
    }

    fn read(&mut self, text: &str, truncated: bool, problem: Option<&Problem>) {
        let refreshed = self.answer.is_some();
        let answer = problem.is_none().then(|| Answer::read(text, truncated));
        // A file asked alone is all there is, however its name is written.
        let alone = |a: &Answer| self.ask.path.is_some() || a.only_file().is_some();
        let rows = answer.as_ref().map(|a| if alone(a) { a.rows(None) } else { a.whole_rows() }).unwrap_or_default();
        if refreshed && answer.is_some() {
            self.page.refresh(rows)
        } else {
            self.page = rows::Page::new(rows)
        }
        self.answer = answer;
        self.problem = problem.cloned();
        self.answered = true;
    }
}

/// The files of the selected commit.
pub struct CommitFiles {
    /// The request in flight or answered (0: lost with the agent, to ask again).
    pub id: u64,
    pub sha: String,
    /// `None` until the agent has answered.
    pub files: Option<ReviewFiles>,
    pub problem: Option<Problem>,
}

/// What, in a worktree list, tells that a review's branch may be stale (what is not committed
/// has its own mark, `Worktree::status_mark`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heads {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// Head of the worktree that has the base's branch checked out, if any.
    pub base_head: Option<String>,
}

/// Same folder, whatever the trailing slash.
pub fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The reviewed worktree's state in `list` (`None`: not listed).
pub fn heads(list: &WorktreeList, worktree: &str, base: Option<&str>) -> Option<Heads> {
    let wt = list.worktrees.iter().find(|w| same_path(&w.path, worktree))?;
    let base = base.or(list.default_branch.as_deref()).map(|b| b.strip_prefix("origin/").unwrap_or(b));
    let base_head = base.and_then(|b| list.worktrees.iter().find(|w| w.branch.as_deref() == Some(b))).and_then(|w| w.head.clone());
    Some(Heads { head: wt.head.clone(), branch: wt.branch.clone(), ahead: wt.ahead, behind: wt.behind, base_head })
}

/// The reviewed worktree's status mark in `list` (`None`: not listed or not known).
pub fn status_mark(list: &WorktreeList, worktree: &str) -> Option<u64> {
    list.worktrees.iter().find(|w| same_path(&w.path, worktree)).and_then(|w| w.status_mark)
}

/// The local name of a base (`origin/main` -> `main`).
pub fn local_base(base: &str) -> &str {
    base.strip_prefix("origin/").unwrap_or(base)
}

/// The same file's diff in the same kind of scope: a refresh of what is shown.
fn same_file(a: &DiffAsk, b: &DiffAsk) -> bool {
    let same_scope = match (&a.scope, &b.scope) {
        // Two commits may both touch a file, or neither have one chosen yet.
        (ReviewScope::Commit { sha: a }, ReviewScope::Commit { sha: b }) => a == b,
        (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
    };
    a.path == b.path && same_scope
}

/// The worktree the mode switch reviews for a group: the one holding its folder, when it is on
/// another branch than the default one (or detached). `None` outside git or on the default branch.
pub fn folder_target(set: &ChangeSet, default_branch: Option<&str>) -> Option<String> {
    let root = set.root.clone().filter(|_| set.git && set.error.is_none())?;
    let base = default_branch.map(local_base);
    (set.detached || (set.branch.is_some() && set.branch.as_deref() != base)).then_some(root)
}

/// Why the mode switch cannot review the group's folder: the agent cannot, the folder is
/// outside git, what it is on is not known yet, or it is on its base (named locally).
pub fn unavailable(set: Option<&ChangeSet>, list: Option<&WorktreeList>, unsupported: bool) -> String {
    match (set, list) {
        _ if unsupported => t().review_agent_too_old.to_string(),
        (Some(s), _) if !s.git => t().review_needs_git.to_string(),
        (None, _) | (_, None) => t().review_waiting.to_string(),
        (Some(_), Some(l)) => match l.default_branch.as_deref() {
            Some(base) => (t().review_on_base)(local_base(base)),
            None => t().review_needs_git.to_string(),
        },
    }
}

/// Files, lines added and removed.
pub fn totals(files: &ReviewFiles) -> (u64, u64, u64) {
    (files.count(), files.added, files.removed)
}

pub struct Review {
    pub worktree: String,
    /// The base chosen (`None`: the default branch).
    pub base: Option<String>,
    /// The last summary asked (its answer is the only one that counts).
    pub asked: u64,
    pub loading: bool,
    pub summary: Option<ReviewSummary>,
    pub bases: Vec<String>,
    pub problem: Option<Problem>,
    pub selection: Selection,
    pub commit_files: Option<CommitFiles>,
    /// The file picked (`None`: the first one, or a commit's files all together).
    pub file: Option<String>,
    pub diff: Option<ReviewDiffView>,
    /// The last whole commit answered (sha, what it says): its message stays while its files are read.
    pub message: Option<(String, diff::Commit)>,
    /// The worktree list's state when the summary was last asked.
    pub heads: Option<Heads>,
    /// The status mark when what is not committed was last asked.
    pub mark: Option<u64>,
    /// The last request for what is not committed alone (0: none in flight).
    pub uncommitted_asked: u64,
    /// The worktree was seen in a worktree list: its absence from a later one means it is gone.
    pub seen: bool,
    /// Its merge, from the confirmation to the outcome.
    pub merge: merge::State,
}

impl Review {
    pub fn new(worktree: &str) -> Self {
        Review {
            worktree: worktree.to_string(),
            base: None,
            asked: 0,
            loading: false,
            summary: None,
            bases: Vec::new(),
            problem: None,
            selection: Selection::All,
            commit_files: None,
            file: None,
            diff: None,
            message: None,
            heads: None,
            mark: None,
            uncommitted_asked: 0,
            seen: false,
            merge: merge::State::Idle,
        }
    }

    /// The agent went: what it was asked and has not answered never will be. Each such request
    /// is forgotten, so that it is asked again (by the next refresh, or a click).
    pub fn lose_requests(&mut self) {
        self.asked = 0;
        self.loading = false;
        self.uncommitted_asked = 0;
        // A merge sent and not answered: its outcome will never come.
        if self.merge.running() {
            self.merge = merge::State::Lost;
        }
        if let Some(d) = self.diff.as_mut().filter(|d| !d.answered) {
            d.id = 0;
        }
        if let Some(c) = self.commit_files.as_mut().filter(|c| c.files.is_none() && c.problem.is_none()) {
            c.id = 0;
        }
    }

    /// What is not committed, asked alone: kept apart from the branch's files.
    pub fn uncommitted_answered(&mut self, files: ReviewFiles) {
        self.uncommitted_asked = 0;
        let Some(s) = self.summary.as_mut() else { return };
        s.uncommitted = files;
        if self.selection == Selection::Uncommitted && !s.dirty() {
            self.selection = Selection::All;
            self.file = None;
        }
    }

    /// The base shown: the one compared with, else the one asked.
    pub fn base_name(&self) -> Option<&str> {
        self.summary.as_ref().map(|s| s.base.as_str()).or(self.base.as_deref())
    }

    pub fn state(&self) -> Option<ReviewState> {
        self.summary.as_ref().map(|s| s.state)
    }

    /// The files the list shows for the selection (`None`: not known yet).
    pub fn shown_files(&self) -> Option<&ReviewFiles> {
        let s = self.summary.as_ref()?;
        match &self.selection {
            Selection::All => Some(&s.files),
            Selection::Uncommitted => Some(&s.uncommitted),
            Selection::Commit(sha) => self.commit_files.as_ref().filter(|c| &c.sha == sha).and_then(|c| c.files.as_ref()),
        }
    }

    /// The file the diff is about: the one picked if listed, else the first one (a commit is asked
    /// whole until a file is picked).
    pub fn shown_file(&self) -> Option<&FileChange> {
        let files = &self.shown_files()?.files;
        let picked = self.file.as_deref().and_then(|p| files.iter().find(|f| f.path == p));
        match self.selection {
            Selection::Commit(_) => picked,
            _ => picked.or(files.first()),
        }
    }

    /// The diff the selection calls for.
    pub fn wanted_diff(&self) -> Option<DiffAsk> {
        let s = self.summary.as_ref()?;
        let file = self.shown_file();
        let old_path = file.and_then(|f| match &f.kind {
            ChangeKind::Renamed(from) => Some(from.clone()),
            _ => None,
        });
        let path = file.map(|f| f.path.clone());
        let scope = match &self.selection {
            // A whole commit shows without a file; the branch and the uncommitted changes need one.
            Selection::Commit(sha) => ReviewScope::Commit { sha: sha.clone() },
            _ if path.is_none() => return None,
            Selection::All => ReviewScope::Branch { merge_base: s.merge_base.clone().filter(|_| s.state == ReviewState::Ahead)?, head: s.head.clone() },
            Selection::Uncommitted => ReviewScope::Uncommitted,
        };
        Some(DiffAsk { scope, path, old_path })
    }

    /// A new summary: the selection stays when it still makes sense.
    pub fn answered(&mut self, summary: Option<ReviewSummary>, bases: Vec<String>, problem: Option<Problem>) {
        self.loading = false;
        self.bases = bases;
        self.problem = problem;
        self.summary = summary;
        let Some(s) = &self.summary else {
            self.selection = Selection::All;
            self.diff = None;
            return;
        };
        let keep = match &self.selection {
            Selection::All => true,
            Selection::Commit(sha) => s.commits.iter().any(|c| &c.sha == sha),
            Selection::Uncommitted => s.dirty(),
        };
        if !keep {
            self.selection = Selection::All;
            self.commit_files = None;
            self.file = None;
        }
    }
}

/// What the user did in the review this frame.
pub(super) enum Act {
    Working,
    All,
    Commit(String),
    Uncommitted(bool),
    File(String),
    /// All the files of the selected commit.
    WholeCommit,
    Base(Option<String>),
    /// The Merge button: opens its confirmation.
    MergeAsk,
    /// Closes a merge's outcome.
    MergeDismiss,
    /// A follow-up for another slice (the cleanup window, a task, a card).
    Event(Box<Event>),
}

impl Changes {
    /// The group's review (in review mode or not).
    pub fn review(&self, project: &str) -> Option<&Review> {
        self.reviews.get(project)
    }

    /// The tab shows the group's review.
    pub fn reviewing(&self, project: &str) -> bool {
        self.reviewing.contains(project) && self.reviews.contains_key(project)
    }

    /// Changes of the folder the tab shows for the group: its own, or the worktree picked.
    fn shown_set(&self, project: &str) -> Option<&ChangeSet> {
        let key = self.last_panel.as_ref().filter(|(of, _)| of == project).map_or(project, |(_, key)| key);
        self.sets.get(key)
    }

    /// What the mode switch would review for the group (the worktree of the folder shown).
    pub fn folder_review_target(&self, project: &str) -> Option<String> {
        let set = self.shown_set(project)?;
        folder_target(set, self.lists.get(project).and_then(|l| l.default_branch.as_deref()))
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Review mode on `worktree` (the same one again keeps its base and selection).
    pub(super) fn start_review(&mut self, project: &str, worktree: &str, out: &mut Vec<Event>) {
        if self.reviews.get(project).is_none_or(|r| !same_path(&r.worktree, worktree)) {
            self.reviews.insert(project.to_string(), Review::new(worktree));
        }
        self.reviewing.insert(project.to_string());
        self.ask_summary(project, out);
    }

    /// The mode switch: the group's review if there is one, else its own folder's.
    pub(super) fn switch_to_review(&mut self, project: &str, out: &mut Vec<Event>) {
        match (self.reviews.get(project), self.folder_review_target(project)) {
            (Some(r), _) => {
                let worktree = r.worktree.clone();
                self.start_review(project, &worktree, out);
            }
            (None, Some(target)) => self.start_review(project, &target, out),
            (None, None) => {}
        }
    }

    pub(super) fn ask_summary(&mut self, project: &str, out: &mut Vec<Event>) {
        let id = self.next_id();
        let list = self.lists.get(project);
        let Some(r) = self.reviews.get_mut(project) else { return };
        r.asked = id;
        r.loading = true;
        r.heads = list.and_then(|l| heads(l, &r.worktree, r.base_name()));
        r.mark = list.and_then(|l| status_mark(l, &r.worktree));
        r.seen |= r.heads.is_some();
        r.uncommitted_asked = 0;
        out.push(Event::ToAgent(AgentCmd::Review { id, key: project.to_string(), worktree: r.worktree.clone(), base: r.base.clone() }));
    }

    /// Asks the diff the selection calls for, unless it is the one shown (`force`: again anyway).
    /// A request lost with the agent (`id` 0) is asked again.
    fn ask_diff(&mut self, project: &str, force: bool, out: &mut Vec<Event>) {
        let Some(r) = self.reviews.get(project) else { return };
        let wanted = r.wanted_diff();
        if !force && wanted.as_ref().is_some_and(|a| r.diff.as_ref().is_some_and(|d| &d.ask == a && d.id != 0)) {
            return;
        }
        let id = self.next_id();
        let r = self.reviews.get_mut(project).expect("checked above");
        let Some(ask) = wanted else {
            r.diff = None;
            return;
        };
        out.push(Event::ToAgent(AgentCmd::ReviewDiff { id, key: project.to_string(), worktree: r.worktree.clone(), scope: ask.scope.clone(), path: ask.path.clone(), old_path: ask.old_path.clone() }));
        // The same file again (new commits, a refresh): its lines stay until the new ones come.
        let kept = r.diff.take().filter(|d| same_file(&d.ask, &ask) && d.answer.is_some());
        let (answer, page) = kept.map_or_else(|| (None, rows::Page::new(Vec::new())), |d| (d.answer, d.page));
        r.diff = Some(ReviewDiffView { id, ask, answer, page, problem: None, answered: false });
    }

    /// What is not committed changed: asked alone (cheap), the branch left as it is.
    fn ask_uncommitted(&mut self, project: &str, out: &mut Vec<Event>) {
        let id = self.next_id();
        let Some(r) = self.reviews.get_mut(project) else { return };
        r.uncommitted_asked = id;
        out.push(Event::ToAgent(AgentCmd::ReviewFiles { id, key: project.to_string(), worktree: r.worktree.clone(), scope: ReviewScope::Uncommitted }));
    }

    /// Asks the selected commit's files when they are not there nor on their way.
    fn ask_commit_files(&mut self, project: &str, out: &mut Vec<Event>) {
        let id = self.next_id();
        let Some(r) = self.reviews.get_mut(project) else { return };
        let Selection::Commit(sha) = r.selection.clone() else { return };
        if r.commit_files.as_ref().is_some_and(|c| c.sha == sha && c.problem.is_none() && c.id != 0) {
            return;
        }
        r.commit_files = Some(CommitFiles { id, sha: sha.clone(), files: None, problem: None });
        out.push(Event::ToAgent(AgentCmd::ReviewFiles { id, key: project.to_string(), worktree: r.worktree.clone(), scope: ReviewScope::Commit { sha } }));
    }

    pub(super) fn act(&mut self, project: &str, act: Act, out: &mut Vec<Event>) {
        match act {
            Act::Working => {
                self.reviewing.remove(project);
                return;
            }
            // Handled by `do_acts`, which has the world.
            Act::MergeAsk | Act::MergeDismiss => return,
            Act::Event(ev) => {
                out.push(*ev);
                return;
            }
            Act::Base(base) => {
                if let Some(r) = self.reviews.get_mut(project) {
                    r.base = base;
                    r.selection = Selection::All;
                    (r.file, r.commit_files, r.diff) = (None, None, None);
                }
                self.ask_summary(project, out);
                return;
            }
            Act::Commit(sha) => {
                let Some(r) = self.reviews.get_mut(project) else { return };
                r.selection = Selection::Commit(sha);
                r.file = None;
                self.ask_commit_files(project, out);
            }
            Act::All => {
                if let Some(r) = self.reviews.get_mut(project) {
                    r.selection = Selection::All;
                    r.file = None;
                }
            }
            Act::Uncommitted(open) => {
                let Some(r) = self.reviews.get_mut(project) else { return };
                r.selection = if open { Selection::Uncommitted } else { Selection::All };
                r.file = None;
                if open {
                    // Fresh when opened.
                    self.ask_uncommitted(project, out);
                }
            }
            Act::File(path) => {
                if let Some(r) = self.reviews.get_mut(project) {
                    r.file = Some(path);
                }
            }
            Act::WholeCommit => {
                if let Some(r) = self.reviews.get_mut(project) {
                    r.file = None;
                }
            }
        }
        self.ask_diff(project, false, out);
    }

    /// The agent's answers about reviews; a stale one (not the last asked) changes nothing.
    pub(super) fn on_review_event(&mut self, ev: &AgentEvent, out: &mut Vec<Event>) {
        match ev {
            AgentEvent::Review { id, key, summary, bases, problem } => {
                let Some(r) = self.reviews.get_mut(key).filter(|r| r.asked == *id) else { return };
                let uncommitted = r.selection == Selection::Uncommitted;
                r.answered(summary.as_deref().cloned(), bases.clone(), problem.clone());
                // An uncommitted file's diff may have changed with the same name: asked again.
                self.ask_diff(key, uncommitted, out);
            }
            AgentEvent::ReviewFiles { id, key, files, problem } => {
                let Some(r) = self.reviews.get_mut(key) else { return };
                if *id != 0 && r.uncommitted_asked == *id {
                    if problem.is_none() {
                        r.uncommitted_answered(files.clone());
                    } else {
                        r.uncommitted_asked = 0;
                    }
                    // The open file's text may have changed under the same name.
                    let open = r.selection == Selection::Uncommitted;
                    self.ask_diff(key, open, out);
                    return;
                }
                let Some(c) = r.commit_files.as_mut().filter(|c| c.id == *id && *id != 0) else { return };
                c.files = problem.is_none().then(|| files.clone());
                c.problem = problem.clone();
                self.ask_diff(key, false, out);
            }
            AgentEvent::ReviewDiff { id, key, text, truncated, problem } => {
                let Some(r) = self.reviews.get_mut(key) else { return };
                if let Some(d) = r.diff.as_mut().filter(|d| d.id == *id && *id != 0) {
                    d.read(text, *truncated, problem.as_ref());
                    if let (ReviewScope::Commit { sha }, Some(commit)) = (&d.ask.scope, d.answer.as_ref().and_then(|a| a.commit.clone())) {
                        r.message = Some((sha.clone(), commit));
                    }
                }
            }
            _ => {}
        }
    }

    /// A new worktree list: kept (default branch, heads). A review whose branch moved is asked
    /// again; one whose uncommitted changes moved has those alone asked again; one whose worktree
    /// went (seen before, missing now) is dropped, the tab falling back on the group's folder.
    pub(super) fn on_worktrees(&mut self, list: &WorktreeList, out: &mut Vec<Event>) {
        let key = list.key.clone();
        self.lists.insert(key.clone(), list.clone());
        let Some(r) = self.reviews.get_mut(&key) else { return };
        let Some(now) = heads(list, &r.worktree, r.base_name()) else {
            if r.seen {
                self.reviews.remove(&key);
                if self.reviewing.remove(&key)
                    && let Some(target) = self.folder_review_target(&key)
                {
                    self.start_review(&key, &target, out);
                }
            }
            return;
        };
        r.seen = true;
        if !self.reviewing(&key) {
            return;
        }
        let r = &self.reviews[&key];
        let mark = status_mark(list, &r.worktree);
        if Some(&now) != r.heads.as_ref() {
            self.ask_summary(&key, out);
        } else if mark != r.mark && r.summary.is_some() {
            if let Some(r) = self.reviews.get_mut(&key) {
                r.mark = mark;
            }
            self.ask_uncommitted(&key, out);
        }
    }

    /// The link to the agent closed (or another agent said hello): unanswered requests are
    /// forgotten, to be asked again.
    pub(super) fn lose_review_requests(&mut self) {
        for r in self.reviews.values_mut() {
            r.lose_requests();
        }
    }

    pub(super) fn forget_review(&mut self, project: &str) {
        self.drop_review(project);
        self.lists.remove(project);
    }

    /// The review goes, but not what its merge comes to if one is running (`orphans`).
    pub(super) fn drop_review(&mut self, project: &str) {
        if let Some(merge::State::Running { id, draft, .. }) = self.reviews.remove(project).map(|r| r.merge) {
            self.orphans.insert(id, draft);
        }
        self.reviewing.remove(project);
    }

    /// The agent restarted: every review shown is asked again, once it watches the folders, with
    /// what its selection was waiting for.
    pub(super) fn resend_reviews(&mut self, out: &mut Vec<Event>) {
        let shown: Vec<ProjectId> = self.reviewing.iter().filter(|p| self.reviews.contains_key(*p)).cloned().collect();
        for project in shown {
            self.ask_summary(&project, out);
            self.ask_commit_files(&project, out);
            self.ask_diff(&project, false, out);
        }
    }

    /// The mode switch, above the list.
    pub(super) fn mode_ui(&mut self, ui: &mut Ui, project: &str, events: &mut Vec<Event>) {
        let reviewing = self.reviewing(project);
        let can = !self.review_unsupported && (self.reviews.contains_key(project) || self.folder_review_target(project).is_some());
        let mut clicked = None;
        let frame =
            Frame::new().stroke(Stroke::new(1.0, theme::LINE)).corner_radius(CornerRadius::same(theme::RADIUS_CARD)).inner_margin(Margin::same(2)).outer_margin(Margin { bottom: 4, ..Margin::ZERO });
        frame.show(ui, |ui| {
            let fits = widgets::segment_width(ui, t().review_mode_working) + widgets::segment_width(ui, t().review_mode_review) <= ui.available_width();
            let buttons = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                if widgets::segment(ui, !reviewing, true, t().review_mode_working).on_hover_text(t().review_mode_working_hint).clicked() && reviewing {
                    clicked = Some(false);
                }
                let why = unavailable(self.shown_set(project), self.lists.get(project), self.review_unsupported);
                let review = widgets::segment(ui, reviewing, can, t().review_mode_review).on_hover_text(t().review_mode_review_hint).on_disabled_hover_text(why);
                if review.clicked() && !reviewing {
                    clicked = Some(true);
                }
            };
            // On two lines in a narrow list.
            if fits { ui.horizontal(buttons) } else { ui.vertical(buttons) }
        });
        match clicked {
            Some(true) => self.switch_to_review(project, events),
            Some(false) => self.act(project, Act::Working, events),
            None => {}
        }
    }

    /// The list of the review of the tab's group: its branch, its merge, its commits and files. The
    /// drawing reads; what was clicked is done after.
    pub(super) fn review_list_ui(&mut self, ui: &mut Ui, world: &World, project: &str, events: &mut Vec<Event>) {
        let Some(r) = self.reviews.get(project) else { return };
        let own = self.sets.get(project).and_then(|s| s.root.as_deref()).is_some_and(|root| same_path(root, &r.worktree));
        let list = self.lists.get(project);
        let agent_in = |path: &str| merge::agent_busy(world, path);
        let facts = merge::Facts { summary: r.summary.as_ref(), bases: &r.bases, list, unsupported: self.merge_unsupported, running: r.merge.running(), agent_in: &agent_in };
        let block = merge::block(&facts);
        let mut acts = Vec::new();
        review_list(self, ui, r, own, block.as_ref(), &mut acts);
        self.do_acts(world, project, acts, events);
    }

    /// The running merge or its outcome, and what can follow it.
    pub(super) fn merge_state_ui(&mut self, ui: &mut Ui, world: &World, project: &str, events: &mut Vec<Event>) {
        let Some(r) = self.reviews.get(project) else { return };
        let task = self.merge_task(world, project, r);
        let mut acts = Vec::new();
        merge::state_ui(ui, &r.merge, project, self.lists.get(project), task.as_ref(), &mut acts);
        self.do_acts(world, project, acts, events);
    }

    fn do_acts(&mut self, world: &World, project: &str, acts: Vec<Act>, events: &mut Vec<Event>) {
        for act in acts {
            match act {
                Act::MergeAsk => self.ask_merge(world, project),
                Act::MergeDismiss => {
                    if let Some(r) = self.reviews.get_mut(project) {
                        r.merge = merge::State::Idle;
                    }
                }
                Act::Event(ev) => events.push(*ev),
                act => self.act(project, act, events),
            }
        }
    }

    /// The diff of what is selected in the review.
    pub(super) fn review_diff_ui(&mut self, ui: &mut Ui, project: &str, look: Look, events: &mut Vec<Event>) {
        if let Some(r) = self.reviews.get_mut(project) {
            diff_ui(ui, project, r, look, events);
        }
    }

    /// The task linked to the review's worktree (or branch), as the group's list shows it now.
    fn merge_task(&self, world: &World, project: &str, r: &Review) -> Option<merge::LinkedTask> {
        let tasks = &world.task_lists.get(repo::project_of(project))?.tasks;
        let branch = r.summary.as_ref().and_then(|s| s.branch.as_deref());
        merge::linked_task(tasks, r.summary.as_ref().map_or(r.worktree.as_str(), |s| s.worktree.as_str()), branch)
    }

    /// Opens the merge's confirmation with what the review shows now, the group's last strategy
    /// chosen first.
    fn ask_merge(&mut self, world: &World, project: &str) {
        let Some(r) = self.reviews.get(project) else { return };
        let (Some(summary), Some(list)) = (r.summary.as_ref(), self.lists.get(project)) else { return };
        let strategy = world.project(repo::project_of(project)).and_then(|p| p.merge_strategy);
        let task = self.merge_task(world, project, r);
        if let Some(draft) = merge::draft(summary, list, strategy, task)
            && let Some(r) = self.reviews.get_mut(project)
        {
            r.merge = merge::State::Confirm(Box::new(draft));
        }
    }

    /// A merge's confirmation is open (it takes the keyboard).
    pub fn has_dialog(&self) -> bool {
        self.reviews.values().any(|r| matches!(r.merge, merge::State::Confirm(_)))
    }

    /// The merge confirmation, whichever group it is for (one at a time). Confirmed: the merge is
    /// sent, and the strategy remembered for the group.
    pub fn dialogs(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        let Some(project) = self.reviews.iter().find(|(_, r)| matches!(r.merge, merge::State::Confirm(_))).map(|(p, _)| p.clone()) else { return };
        let id = self.next_id();
        let r = self.reviews.get_mut(&project).expect("found above");
        let merge::State::Confirm(draft) = &mut r.merge else { return };
        match merge::dialog(ctx, draft) {
            Some(true) if draft.ready() => {
                events.push(Event::ToAgent(draft.request(id, &project)));
                events.extend(merge::remember(&project, world, draft.strategy));
                let draft = draft.clone();
                r.merge = merge::State::Running { id, draft, still: None };
            }
            Some(_) => r.merge = merge::State::Idle,
            None => {}
        }
    }

    /// The agent's answer to a merge; a later one with the same id follows a `StillRunning`.
    pub(super) fn on_merged(&mut self, id: u64, key: &str, outcome: &MergeOutcome) -> Option<Event> {
        if !matches!(outcome, MergeOutcome::StillRunning { .. })
            && let Some(draft) = self.orphans.remove(&id)
        {
            return Some(merge::told(&draft, outcome));
        }
        let r = self.reviews.get_mut(key)?;
        let merge::State::Running { id: sent, draft, still } = &mut r.merge else { return None };
        if *sent != id {
            return None;
        }
        match outcome {
            MergeOutcome::StillRunning { secs } => *still = Some(*secs),
            outcome => r.merge = merge::State::Done { draft: draft.clone(), outcome: outcome.clone() },
        }
        None
    }
}

fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(path)
}

fn review_list(changes: &Changes, ui: &mut Ui, r: &Review, own: bool, block: Option<&merge::Block>, acts: &mut Vec<Act>) {
    inset(ui, |ui| {
        let (wt_line, wt_hover) = if own { (r.worktree.clone(), r.worktree.clone()) } else { ((t().review_in_worktree)(folder_name(&r.worktree)), r.worktree.clone()) };
        widgets::icon_label(ui, Icon::Folder, RichText::new(wt_line), theme::TEXT_DIM).on_hover_text(wt_hover);
        header(ui, r, block, acts);
        merge::block_ui(ui, block, acts);
        if let Some(p) = &r.problem {
            widgets::warning(ui, t().problem(p), theme::FAILED);
        }
        if r.summary.is_none() && r.problem.is_none() {
            ui.label(RichText::new(t().review_loading).color(theme::TEXT_DIM));
        }
    });
    let Some(s) = &r.summary else { return };
    // From here, rows: next to each other.
    ui.spacing_mut().item_spacing.y = 0.0;
    let now = unix_now();
    let branch = s.branch.as_deref().unwrap_or(t().detached_head);
    match s.state {
        ReviewState::UpToDate => note(ui, &(t().review_nothing)(branch, &s.base)),
        ReviewState::Unrelated => {
            inset(ui, |ui| ui.label(RichText::new((t().review_unrelated)(&s.base)).color(DEL)));
        }
        ReviewState::Ahead => {
            commits_ui(changes, ui, r, s, now, acts);
            ui.add_space(6.0);
            files_ui(changes, ui, r, now, acts);
        }
    }
    if s.dirty() {
        ui.add_space(6.0);
        uncommitted_ui(changes, ui, r, s, now, own, acts);
    }
}

fn header(ui: &mut Ui, r: &Review, block: Option<&merge::Block>, acts: &mut Vec<Act>) {
    let s = r.summary.as_ref();
    ui.horizontal_wrapped(|ui| {
        let branch = s.map(|s| s.branch.as_deref().unwrap_or(t().detached_head));
        if let Some(b) = branch {
            widgets::icon_label(ui, Icon::Branch, RichText::new(b).family(fonts::strong()), theme::TEXT);
        }
        let base = r.base_name().unwrap_or("…");
        ui.menu_button(((t().review_against)(base), icons::atom(Icon::Down, widgets::ICON, None)), |ui| {
            if r.bases.is_empty() {
                ui.label(RichText::new(t().review_no_other_base).color(theme::TEXT_DIM));
            }
            for (i, b) in r.bases.iter().enumerate() {
                let label = if i == 0 && r.base.is_none() { (t().review_default_base)(b) } else { b.clone() };
                if ui.selectable_label(Some(b.as_str()) == r.base_name(), label).clicked() {
                    // The first one listed is the default branch: choosing it follows the default.
                    acts.push(Act::Base(if i == 0 && r.base.is_none() { None } else { Some(b.clone()) }));
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(t().review_against_hint);
        if let Some(s) = s {
            match s.base_kind {
                BaseKind::Branch => {}
                BaseKind::Remote => {
                    ui.label(RichText::new(t().review_base_remote).small().color(theme::TEXT_DIM));
                }
                BaseKind::Other => {
                    ui.label(RichText::new(t().review_base_other).small().color(theme::WARNING));
                }
            }
            ui.label(RichText::new(format!("↑{} ↓{}", s.ahead, s.behind)).color(theme::TEXT_DIM)).on_hover_text((t().ahead_behind_hint)(&s.base));
        }
        if r.loading {
            ui.spinner();
        }
        merge::button_ui(ui, block, acts);
    });
    if let Some(s) = s.filter(|s| s.base_moved() && s.state != ReviewState::Unrelated) {
        widgets::warning(ui, (t().review_base_moved)(&s.base, s.behind), theme::WARNING);
    }
    if s.is_some_and(|s| s.several_merge_bases) {
        widgets::warning(ui, (t().review_several_bases)(r.base_name().unwrap_or_default()), theme::WARNING);
    }
}

fn commits_ui(changes: &Changes, ui: &mut Ui, r: &Review, s: &ReviewSummary, now: u64, acts: &mut Vec<Act>) {
    let total = s.commits.len() as u32 + s.more_commits;
    let all = r.selection == Selection::All;
    if widgets::segment(ui, all, true, &(t().review_all_commits)(total)).clicked() && !all {
        acts.push(Act::All);
    }
    for c in &s.commits {
        let on = r.selection == Selection::Commit(c.sha.clone());
        let merge;
        let shown = if s.merges.contains(&c.sha) {
            merge = CommitInfo { summary: format!("{} {}", t().review_merge_mark, c.summary), ..c.clone() };
            &merge
        } else {
            c
        };
        // The same commit again, its files lost with the agent: asked again.
        let lost = on && r.commit_files.as_ref().is_some_and(|f| f.id == 0);
        let row = changes.commit_row(ui, shown, now, on);
        if row.clicked {
            // Again: folded, the whole branch shown.
            acts.push(if on && !lost { Act::All } else { Act::Commit(c.sha.clone()) });
        }
        if let Some((sha, commit)) = r.message.as_ref().filter(|(sha, _)| on && sha == &c.sha) {
            message_ui(ui, sha, commit, row.cut);
        }
    }
    if s.more_commits > 0 {
        note(ui, &(t().review_more_commits)(s.more_commits));
    }
}

/// The files of the branch, or of the selected commit, with their total.
fn files_ui(changes: &Changes, ui: &mut Ui, r: &Review, now: u64, acts: &mut Vec<Act>) {
    if r.selection == Selection::Uncommitted {
        return;
    }
    let commit = match &r.selection {
        Selection::Commit(sha) => r.summary.as_ref().and_then(|s| s.commits.iter().find(|c| &c.sha == sha)),
        _ => None,
    };
    if let Some(c) = r.commit_files.as_ref().filter(|_| commit.is_some()).and_then(|c| c.problem.as_ref()) {
        inset(ui, |ui| ui.label(RichText::new(t().problem(c)).color(DEL)));
        return;
    }
    let Some(files) = r.shown_files() else {
        note(ui, t().review_loading);
        return;
    };
    files_list(changes, ui, r, files, commit, now, acts);
}

fn files_list(changes: &Changes, ui: &mut Ui, r: &Review, files: &ReviewFiles, commit: Option<&CommitInfo>, now: u64, acts: &mut Vec<Act>) {
    let (n, a, d) = totals(files);
    let title = match commit {
        Some(c) => (t().review_commit_files)(&c.sha[..c.sha.len().min(7)], n),
        None => (t().review_files)(n),
    };
    title_row(ui, &title, None, Some((a, d)));
    // The diff shown, lost with the agent: a click on its row asks it again.
    let lost = r.diff.as_ref().is_some_and(|d| d.id == 0);
    let whole = r.shown_file().is_none();
    if let Some(c) = commit.filter(|_| n > 1)
        && all_files_row(ui, &c.sha, Some(n), 0.0, whole)
        && (!whole || lost)
    {
        acts.push(Act::WholeCommit);
    }
    if commit.is_some() && whole && r.diff.as_ref().and_then(|d| d.answer.as_ref()).is_some_and(|a| a.truncated) {
        note(ui, t().review_commit_truncated);
    }
    // The only file of a commit is all of it.
    let shown = r.shown_file().or(files.files.first().filter(|_| whole && n == 1)).map(|f| f.path.as_str());
    for f in &files.files {
        let on = shown == Some(f.path.as_str());
        if changes.file_row(ui, f, &(t().modified_file)(&f.path), 0.0, now, on) && (!on || lost) {
            acts.push(Act::File(f.path.clone()));
        }
    }
    if files.more > 0 {
        note(ui, &(t().review_more_files)(files.more));
    }
}

/// What is not committed: collapsed; opening it shows those files and their diffs in place of the
/// branch's (the working changes of that worktree).
fn uncommitted_ui(changes: &Changes, ui: &mut Ui, r: &Review, s: &ReviewSummary, now: u64, own: bool, acts: &mut Vec<Act>) {
    let open = r.selection == Selection::Uncommitted;
    let title = RichText::new((t().review_uncommitted)(s.uncommitted.count())).small().family(fonts::strong()).color(theme::TEXT);
    let section = CollapsingHeader::new(title).id_salt("review-uncommitted").open(Some(open)).show(ui, |ui| {
        ui.label(RichText::new(t().review_uncommitted_hint).small().color(theme::TEXT_DIM));
        if own && ui.small_button(t().review_open_working).clicked() {
            acts.push(Act::Working);
        }
        files_list(changes, ui, r, &s.uncommitted, None, now, acts);
    });
    if section.header_response.clicked() {
        acts.push(Act::Uncommitted(!open));
    }
}

fn diff_ui(ui: &mut Ui, project: &str, r: &mut Review, look: Look, events: &mut Vec<Event>) {
    let head = r.diff.as_ref().map(|d| match &d.ask.scope {
        ReviewScope::Commit { sha } => {
            let info = r.summary.as_ref().and_then(|s| s.commits.iter().find(|c| &c.sha == sha));
            let head = commit_head(sha, info, d.answer.as_ref(), d.path());
            // The agent's own count, where there is one: the text of a file asked alone has no header,
            // and that of a big commit is cut.
            let counted = match d.path() {
                Some(path) => r.shown_file().filter(|f| &f.path == path).and_then(file_lines),
                None => r.shown_files().map(totals).filter(|(n, ..)| *n > 0).map(|(_, added, removed)| (added, removed)),
            };
            Head { lines: counted.or(head.lines), ..head }
        }
        scope => {
            let name = d.ask.path.clone().unwrap_or_default();
            let detail = if *scope == ReviewScope::Uncommitted { t().uncommitted.to_string() } else { String::new() };
            let lines = r.shown_file().filter(|f| f.path == name).and_then(file_lines);
            let name = rows::shown(&name);
            Head { path: d.ask.path.is_some().then(|| name.clone()), hint: name.clone(), name, detail, lines }
        }
    });
    head_ui(ui, head.as_ref(), look, None, events);
    let ahead = r.state() == Some(ReviewState::Ahead);
    match r.diff.as_mut() {
        Some(d) => {
            let scope = match &d.ask.scope {
                ReviewScope::Commit { sha } => sha.as_str(),
                ReviewScope::Uncommitted => "uncommitted",
                _ => "branch",
            };
            let id = Id::unique(("review-diff", project, &r.worktree, scope, d.path()));
            answer_ui(ui, d.answer.as_ref(), d.problem.as_ref(), &mut d.page, id, look.view);
        }
        None if ahead => say(ui, t().pick_a_file),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{CommitInfo, Worktree};

    fn file(path: &str, added: u32, removed: u32) -> FileChange {
        FileChange { path: path.into(), kind: ChangeKind::Modified, added: Some(added), removed: Some(removed), mtime: 0, binary: false }
    }

    fn commit(c: char) -> CommitInfo {
        CommitInfo { sha: c.to_string().repeat(40), summary: format!("commit {c}"), author: "me".into(), time: 1 }
    }

    fn summary(state: ReviewState) -> ReviewSummary {
        ReviewSummary {
            worktree: "/home/me/shop/.claude/worktrees/invoices".into(),
            branch: Some("feat/invoices".into()),
            head: "h".repeat(40),
            base: "main".into(),
            base_sha: "b".repeat(40),
            merge_base: (state != ReviewState::Unrelated).then(|| "m".repeat(40)),
            state,
            ahead: if state == ReviewState::Ahead { 2 } else { 0 },
            behind: 1,
            commits: if state == ReviewState::Ahead { vec![commit('2'), commit('1')] } else { vec![] },
            more_commits: 0,
            files: if state == ReviewState::Ahead { ReviewFiles { files: vec![file("a.rs", 3, 1), file("b.rs", 1, 0)], more: 3, added: 40, removed: 2 } } else { ReviewFiles::default() },
            uncommitted: ReviewFiles::default(),
            base_kind: protocol::BaseKind::Branch,
            several_merge_bases: false,
            merges: vec![],
        }
    }

    fn worktree(path: &str, branch: Option<&str>, head: &str) -> Worktree {
        Worktree {
            path: path.into(),
            head: Some(head.into()),
            branch: branch.map(String::from),
            detached: branch.is_none(),
            main: false,
            bare: false,
            locked: false,
            lock_reason: None,
            prunable: false,
            dirty: Some(false),
            ahead: Some(2),
            behind: Some(1),
            merged: None,
            last_commit: None,
            branch_deletable: false,
            reflog_commits: false,
            status_mark: None,
            new_branch: false,
        }
    }

    fn set(root: &str, branch: Option<&str>) -> ChangeSet {
        ChangeSet {
            key: "p".into(),
            root: Some(root.into()),
            git: true,
            branch: branch.map(String::from),
            detached: branch.is_none(),
            error: None,
            files: vec![],
            truncated: false,
            commits: vec![],
            repos: vec![],
            repos_omitted: 0,
            repos_held: vec![],
            watched: None,
            place: None,
        }
    }

    #[test]
    fn the_switch_says_why_it_cannot_review() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        let list = WorktreeList { key: "p".into(), repo: Some("/r".into()), default_branch: Some("origin/main".into()), worktrees: vec![], merged_branches: vec![] };
        let on_main = set("/r", Some("main"));
        assert_eq!(unavailable(Some(&on_main), Some(&list), false), "The folder is on main: nothing to review here. Review a worktree from the branch menu, or a task in review.");
        assert_eq!(unavailable(Some(&on_main), None, false), "Waiting for the agent to list this folder's worktrees…", "not known yet, not \"not git\"");
        assert_eq!(unavailable(None, Some(&list), false), "Waiting for the agent to list this folder's worktrees…");
        let mut plain = on_main.clone();
        plain.git = false;
        assert_eq!(unavailable(Some(&plain), None, false), "Review needs a git folder on another branch than its base.");
        assert_eq!(unavailable(Some(&on_main), Some(&list), true), "The agent is too old to review branches: restart the app to update it.");
    }

    #[test]
    fn the_switch_reviews_the_folder_only_off_its_base() {
        assert_eq!(folder_target(&set("/r", Some("feat")), Some("main")).as_deref(), Some("/r"));
        assert_eq!(folder_target(&set("/r", Some("main")), Some("main")), None, "on the base");
        assert_eq!(folder_target(&set("/r", Some("main")), Some("origin/main")), None, "the remote's base is the same branch");
        assert_eq!(folder_target(&set("/r", None), Some("main")).as_deref(), Some("/r"), "detached");
        assert_eq!(folder_target(&set("/r", Some("feat")), None).as_deref(), Some("/r"), "no default branch known: the agent says");
        let mut plain = set("/r", Some("feat"));
        plain.git = false;
        assert_eq!(folder_target(&plain, Some("main")), None, "outside git");
    }

    #[test]
    fn heads_follow_the_reviewed_worktree_and_the_base_branch() {
        let list = WorktreeList {
            key: "p".into(),
            repo: Some("/home/me/shop".into()),
            default_branch: Some("origin/main".into()),
            worktrees: vec![worktree("/home/me/shop", Some("main"), "1"), worktree("/home/me/shop/wt/inv", Some("inv"), "2")],
            merged_branches: vec![],
        };
        let h = heads(&list, "/home/me/shop/wt/inv/", None).unwrap();
        assert_eq!((h.head.as_deref(), h.base_head.as_deref()), (Some("2"), Some("1")), "the default branch's local checkout");
        assert_eq!(heads(&list, "/home/me/shop/wt/inv", Some("inv")).unwrap().base_head.as_deref(), Some("2"));
        assert_eq!(heads(&list, "/home/me/shop/wt/inv", Some("develop")).unwrap().base_head, None);
        assert!(heads(&list, "/home/me/elsewhere", None).is_none());
    }

    #[test]
    fn selecting_a_commit_narrows_the_files_and_the_diff() {
        let mut r = Review::new("/w");
        r.answered(Some(summary(ReviewState::Ahead)), vec!["main".into()], None);
        assert_eq!(r.shown_files().map(|f| f.files.len()), Some(2));
        assert_eq!(totals(r.shown_files().unwrap()), (5, 40, 2), "listed and not listed");
        let branch = ReviewScope::Branch { merge_base: "m".repeat(40), head: "h".repeat(40) };
        assert_eq!(r.wanted_diff(), Some(DiffAsk { scope: branch.clone(), path: Some("a.rs".into()), old_path: None }), "the first file by default");
        r.file = Some("b.rs".into());
        assert_eq!(r.wanted_diff().unwrap().path.as_deref(), Some("b.rs"));

        // One commit: the whole commit, until one of its files is picked.
        let sha = "1".repeat(40);
        r.selection = Selection::Commit(sha.clone());
        r.file = None;
        r.commit_files = Some(CommitFiles { id: 4, sha: sha.clone(), files: None, problem: None });
        assert!(r.shown_files().is_none(), "not known yet");
        assert_eq!(r.wanted_diff(), Some(DiffAsk { scope: ReviewScope::Commit { sha: sha.clone() }, path: None, old_path: None }));
        let mut renamed = file("new.rs", 0, 0);
        renamed.kind = ChangeKind::Renamed("old.rs".into());
        r.commit_files.as_mut().unwrap().files = Some(ReviewFiles { files: vec![renamed], more: 0, added: 0, removed: 0 });
        assert_eq!(totals(r.shown_files().unwrap()), (1, 0, 0));
        assert!(r.shown_file().is_none() && r.wanted_diff().is_some_and(|ask| ask.path.is_none()), "still whole once its files are known");
        r.file = Some("new.rs".into());
        assert_eq!(r.wanted_diff(), Some(DiffAsk { scope: ReviewScope::Commit { sha: sha.clone() }, path: Some("new.rs".into()), old_path: Some("old.rs".into()) }));
        // Another commit's files do not count for this one.
        r.selection = Selection::Commit("2".repeat(40));
        assert!(r.shown_files().is_none());

        // A refresh where the commit is gone (history rewritten): back to the whole branch.
        r.selection = Selection::Commit(sha);
        let mut s = summary(ReviewState::Ahead);
        s.commits.retain(|c| c.sha.starts_with('2'));
        r.answered(Some(s), vec![], None);
        assert_eq!((r.selection.clone(), r.file.clone()), (Selection::All, None));
    }

    #[test]
    fn the_lines_kept_while_asking_are_of_the_same_file_and_commit() {
        let commit = |sha: &str, path: Option<&str>| DiffAsk { scope: ReviewScope::Commit { sha: sha.into() }, path: path.map(String::from), old_path: None };
        let branch = |head: &str| DiffAsk { scope: ReviewScope::Branch { merge_base: "m".into(), head: head.into() }, path: Some("a.rs".into()), old_path: None };
        assert!(same_file(&commit("1", Some("a.rs")), &commit("1", Some("a.rs"))) && same_file(&branch("1"), &branch("2")), "new commits of the branch");
        assert!(!same_file(&commit("1", None), &commit("2", None)) && !same_file(&commit("1", Some("a.rs")), &commit("2", Some("a.rs"))));
        assert!(!same_file(&commit("1", Some("a.rs")), &branch("1")));
    }

    #[test]
    fn nothing_to_review_and_unrelated_histories_ask_no_diff() {
        let mut r = Review::new("/w");
        r.answered(Some(summary(ReviewState::UpToDate)), vec![], None);
        assert_eq!((r.state(), r.wanted_diff()), (Some(ReviewState::UpToDate), None));
        r.answered(Some(summary(ReviewState::Unrelated)), vec![], None);
        assert_eq!((r.state(), r.wanted_diff()), (Some(ReviewState::Unrelated), None));
        r.answered(None, vec!["main".into()], Some(Problem::ReviewBaseNotFound { base: "x".into() }));
        assert!(r.summary.is_none() && r.problem.is_some() && r.bases == ["main"]);
    }

    #[test]
    fn uncommitted_changes_stay_apart() {
        let mut s = summary(ReviewState::UpToDate);
        s.uncommitted = ReviewFiles { files: vec![file("notes.txt", 2, 0)], more: 0, added: 2, removed: 0 };
        let mut r = Review::new("/w");
        r.answered(Some(s.clone()), vec![], None);
        r.selection = Selection::Uncommitted;
        assert_eq!(r.shown_files().map(|f| f.files[0].path.as_str()), Some("notes.txt"));
        assert_eq!(r.wanted_diff(), Some(DiffAsk { scope: ReviewScope::Uncommitted, path: Some("notes.txt".into()), old_path: None }));
        // Committed meanwhile: the section closes.
        s.uncommitted = ReviewFiles::default();
        r.answered(Some(s), vec![], None);
        assert_eq!(r.selection, Selection::All);
    }
}
