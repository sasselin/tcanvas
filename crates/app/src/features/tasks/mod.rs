//! Tasks: what to do next in the open group's project. The list lives in the agent, outside the
//! repository (one per repository, shared by its worktrees); this slice subscribes the open
//! group's folder (and the folder of a task being edited), draws the drawer's "Tasks" tab and the
//! task editor, and sends small typed changes.
//!
//! Every change waits for the agent's answer: the tab shows the list the agent sends back, so
//! what is on screen is what is on disk, and typed text stays where it was typed until the agent
//! took it. Without the agent the tab is read-only. Removed tasks can be put back (Undo, last
//! removed first) for the rest of the session; the agent keeps them in the list's trash for a
//! week.
//!
//! The editor checks its save against the task's `content_rev` (title, description, priority)
//! as it was when opened or last saved: notes, dependencies, moves and status changes never make
//! it stale. When someone else changed those fields meanwhile, the editor stays open with the
//! user's text and offers to load their version or to overwrite it.

pub mod by_agent;
pub mod logic;
pub mod start;
mod starter;

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{Align, Button, CollapsingHeader, Color32, ComboBox, Frame, Id, Key, Layout, Margin, Modal, Rect, RichText, ScrollArea, Sides, Stroke, TextEdit, Ui, UiBuilder, vec2};
use protocol::{AgentCmd, AgentEvent, Author, FoundList, FoundWhy, LinkChange, Priority, Problem, SessionInfo, Task, TaskBoard, TaskHooks, TaskOp, TaskStatus, WorktreeList};

use crate::features::drawer::{Tab, status_bar::TabLabel};
use crate::features::shortcuts::keymap::tasks_combo;
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::widgets::{age_label, priority_mark, visible_text};
use crate::shell::world::{CardId, CardTask, Project, ProjectId, World, unix_now};
use logic::{dependency_choices, find, move_op, open_count, ready, sections};
use protocol::blocked_by;
use start::{Blocked, RowAction};

const ERROR: Color32 = theme::FAILED;
const READY: Color32 = theme::RUNNING;
const QUICK_ADD_ID: &str = "tasks-quick-add";
/// Widest the list gets, and around it.
const LIST_W: f32 = 820.0;
const PAD: f32 = 12.0;
const QUICK_ADD_H: f32 = 36.0;
const ROW_H: f32 = 40.0;
/// Width of a row's reference, with what follows it.
const REF_W: f32 = 38.0;
const LONG_REF_W: f32 = 48.0;

pub fn priority_color(p: Priority) -> Color32 {
    match p {
        Priority::None | Priority::Low => theme::TEXT_DIM,
        Priority::Medium => theme::TEXT,
        Priority::High => theme::WARNING,
        Priority::Urgent => ERROR,
    }
}

/// What an answer from the agent closes.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    /// A change from the tab: a refusal shows there.
    Panel,
    /// A quick add: its text leaves the field once added.
    Quick { text: String },
    /// A removal: once done, it can be undone.
    Remove { key: ProjectId, task: String, title: String },
    /// One of the editor's saves (`content`: the title, description, priority one).
    Save { content: bool },
    /// A dependency change from the editor: a refusal shows there.
    Editor,
    /// A note from the editor: its text is cleared once added.
    Note { text: String },
    /// A task's links, set by its start or cleared when its worktree went: a refusal shows in the
    /// panel.
    ClearLink { reference: String },
    /// A started task's links (`starter::Starting`): refused, sent again.
    StartLink { task: String },
    /// An automatic status change (`start::Follow`), for the task `task` of the list `list`: a
    /// refusal because the status changed meanwhile is expected (manual wins), others show.
    Auto { list: String, task: String },
    /// A note nobody waits for (who started a task): a refusal changes nothing.
    Silent,
}

/// A removal that can be undone.
#[derive(Clone, Debug, PartialEq)]
pub struct Undo {
    pub key: ProjectId,
    pub task: String,
    pub title: String,
}

/// The fields of the editor as they are on disk (as last loaded or saved).
#[derive(Clone, Debug, PartialEq)]
struct Fields {
    title: String,
    description: String,
    priority: Priority,
    status: TaskStatus,
}

impl Fields {
    fn of(t: &Task) -> Self {
        Fields { title: t.title.clone(), description: t.description.clone(), priority: t.priority, status: t.status }
    }
}

/// The task being edited, with the fields as typed.
#[derive(Clone, Debug)]
pub struct Editor {
    pub key: ProjectId,
    pub task: String,
    pub title: String,
    pub description: String,
    pub priority: Priority,
    pub status: TaskStatus,
    /// The task's `content_rev` the fields were loaded (or last saved) at.
    pub rev: u64,
    saved: Fields,
    pub note: String,
    pub error: Option<String>,
    /// Saves not answered yet.
    saving: Vec<u64>,
    /// Someone else changed the content meanwhile: load theirs, or overwrite.
    pub conflict: bool,
    /// Escape with unsaved changes: asking before discarding them.
    pub confirm_discard: bool,
    /// The task is not in the list any more: the text stays, to be copied.
    pub gone: bool,
}

impl Editor {
    fn fields(&self) -> Fields {
        Fields { title: self.title.trim().to_string(), description: self.description.clone(), priority: self.priority, status: self.status }
    }

    /// Typed and not saved.
    pub fn dirty(&self) -> bool {
        let mut saved = self.saved.clone();
        saved.title = saved.title.trim().to_string();
        self.fields() != saved || !self.note.trim().is_empty()
    }

    fn load(&mut self, t: &Task) {
        let f = Fields::of(t);
        (self.title, self.description, self.priority, self.status) = (f.title.clone(), f.description.clone(), f.priority, f.status);
        self.rev = t.content_rev;
        self.saved = f;
        self.conflict = false;
        self.error = None;
    }
}

/// What a click in the tab asks for: done once the frame's board is back in place.
enum Action {
    Open(String),
    Op(TaskOp, Pending),
    Adopt {
        from: String,
        merge: bool,
    },
    /// Start (or resume) a task; `ask`: always show the confirmation.
    Start {
        task: String,
        ask: bool,
    },
    GoTo(CardId),
    /// Review the task's worktree (its folder) in the Changes tab.
    Review(String),
}

/// Why a task cannot be started now, translated.
pub fn blocked_text(b: &Blocked) -> &'static str {
    match b {
        Blocked::NoFolder => t().start_blocked_no_folder,
        Blocked::AgentOffline => t().start_blocked_offline,
        Blocked::AgentTooOld => t().start_blocked_too_old,
        Blocked::ReadOnly => t().start_blocked_read_only,
        Blocked::Waiting => t().start_blocked_waiting,
        Blocked::Starting => t().start_blocked_starting,
        Blocked::Shell => t().start_blocked_shell,
    }
}

#[derive(Default)]
pub struct Tasks {
    /// Folders subscribed with the agent (key: project id).
    watched: BTreeMap<ProjectId, String>,
    boards: HashMap<ProjectId, TaskBoard>,
    /// The agent keeps task lists; `None` while it is not connected.
    capable: Option<bool>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    quick: String,
    /// A quick add not answered yet.
    quick_pending: Option<u64>,
    /// Give the quick add the keyboard: asked by opening the tab, valid for one frame only.
    focus_quick: bool,
    editor: Option<Editor>,
    /// Removals that can be undone, last one last.
    undo: Vec<Undo>,
    /// The last refusal of a change from the tab, translated.
    error: Option<(ProjectId, String)>,
    /// The task shown to the user (`Event::ShowTask`): highlighted in the tab, Enter opens it.
    selected: Option<(ProjectId, String)>,
    /// Scroll the tab to it at the next frame.
    reveal: bool,
    /// Merging another list into a group's, waiting for confirmation.
    merge: Option<(ProjectId, FoundList)>,
    /// Whether coding agents get these tasks (a session start hook, a skill): `None` while no
    /// agent able to say is connected.
    task_hooks: Option<TaskHooks>,
    /// Enabling or disabling it, not answered yet.
    task_hooks_pending: bool,
    /// What failed last time, translated.
    task_hooks_error: Option<String>,
    /// The agent records where tasks are worked on (`TaskOp::SetLinks`).
    task_links: bool,
    /// The agent answers `AgentCmd::RefreshWorktrees`.
    worktree_refresh: bool,
    /// The last refresh asked (any group).
    next_refresh: u64,
    /// The last refresh answered, per group.
    refreshed: HashMap<ProjectId, u64>,
    /// Goes up with every list received or forgotten.
    boards_rev: u64,
    /// What `World::card_tasks` was last computed from: (`boards_rev`, `cards_signature`).
    card_tasks_of: Option<(u64, u64)>,
    /// Each group's repository as the agent lists it (`None`: its folder is outside git; missing:
    /// not known yet).
    repos: BTreeMap<ProjectId, Option<WorktreeList>>,
    /// Worktree folders linked to tasks during this run and not yet seen in a list: a list from
    /// before their creation does not clear those links.
    linked_unseen: HashSet<String>,
    /// Tasks whose worktree link is being cleared.
    clearing: HashSet<String>,
    /// The login shell runs the card's task script (bash or zsh), as the agent says.
    shell_ok: bool,
    /// The start being prepared (its dialogs).
    starter: Option<starter::Starter>,
    /// Starts asked while another one was being prepared: (group, task, ask), in order.
    queued: std::collections::VecDeque<(ProjectId, String, bool)>,
    /// Starts sent, until the list shows their session (by task id).
    starts: HashMap<String, starter::Starting>,
    /// Starts asked by an agent, until their card opens or they are refused (by task id).
    agent_starts: HashMap<String, by_agent::AgentStart>,
    /// How each task's status follows its agent, by (list key, task id).
    follows: HashMap<(String, String), start::Follow>,
    /// The last marks counted of each card's session.
    sessions: HashMap<String, start::Obs>,
    /// Marks reported before the list showed their session's link: counted once it does.
    unlinked: HashMap<String, start::Obs>,
    /// Sessions of the cards started for tasks during this run: their first observation counts
    /// from nothing (a prompt already there is a new one).
    fresh: HashSet<String>,
}

impl Tasks {
    pub fn board(&self, key: &str) -> Option<&TaskBoard> {
        self.boards.get(key)
    }

    pub fn has_dialog(&self) -> bool {
        self.editor.is_some() || self.merge.is_some() || self.starter.as_ref().is_some_and(|s| s.shown)
    }

    /// A start is being prepared (its template choice or its confirmation is up).
    pub fn starting(&self) -> bool {
        self.starter.is_some()
    }

    /// The key of the list `key` is subscribed to (the repository's main checkout), else `key`.
    fn list_key(&self, key: &str) -> String {
        self.boards.get(key).and_then(|b| b.list.as_ref()).map_or_else(|| key.to_string(), |l| l.key.clone())
    }

    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }

    pub fn undo(&self) -> &[Undo] {
        &self.undo
    }

    pub fn quick_text(&self) -> &str {
        &self.quick
    }

    /// The group the tab is about: the open one.
    pub fn panel_project<'a>(&self, world: &'a World) -> Option<&'a Project> {
        world.open_group()
    }

    fn tasks_of(&self, key: &str) -> &[Task] {
        self.boards.get(key).and_then(|b| b.list.as_ref()).map(|l| l.tasks.as_slice()).unwrap_or_default()
    }

    /// Every frame: the agent follows the list of every group linked to a folder (the tab's, a
    /// task's card shows its task and its status follows its agent, and the "Your turn" queue
    /// lists what needs the user in all of them), the tab's group first; the count shows in
    /// the status bar even when the drawer is closed. Which task each card was started for goes to the
    /// world (computed again only when a list or the cards changed), and so does every list
    /// received (`World::task_lists`).
    pub fn poll(&mut self, world: &mut World, events: &mut Vec<Event>) {
        let mut wanted: BTreeMap<ProjectId, String> = BTreeMap::new();
        if self.capable != Some(false) {
            wanted = world.projects.iter().filter_map(|p| Some((p.id.clone(), p.cwd.clone()?))).collect();
        }
        let inputs = (self.boards_rev, cards_signature(world));
        if self.card_tasks_of != Some(inputs) {
            self.card_tasks_of = Some(inputs);
            let tasks = card_tasks(&self.boards, world);
            if tasks != world.card_tasks {
                world.card_tasks = tasks;
            }
        }
        let mut cmds = Vec::new();
        self.watched.retain(|key, path| {
            let keep = wanted.get(key) == Some(path);
            if !keep {
                cmds.push(AgentCmd::UnwatchTasks { key: key.clone() });
            }
            keep
        });
        // The tab's list first: the agent answers in order, and it is the one on screen.
        let first = self.panel_project(world).map(|p| p.id.clone());
        let mut new: Vec<(ProjectId, String)> = wanted.into_iter().filter(|(k, _)| !self.watched.contains_key(k)).collect();
        new.sort_by_key(|(k, _)| Some(k) != first.as_ref());
        for (key, path) in new {
            self.watched.insert(key.clone(), path.clone());
            cmds.push(AgentCmd::WatchTasks { key, path });
        }
        events.extend(cmds.into_iter().map(Event::ToAgent));
        self.agent_tick(world, events);
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Sends a change of `key`'s list, naming the list it was shown.
    fn send(&mut self, key: &str, op: TaskOp, expect: Option<u64>, pending: Pending, out: &mut Vec<Event>) -> u64 {
        let id = self.next_id();
        self.pending.insert(id, pending);
        let list = self.boards.get(key).and_then(|b| b.list.as_ref()).map(|l| l.key.clone());
        out.push(Event::ToAgent(AgentCmd::EditTasks { id, key: key.to_string(), op, expect, list }));
        id
    }

    fn adopt(&mut self, key: &str, from: &str, merge: bool, out: &mut Vec<Event>) {
        let id = self.next_id();
        self.pending.insert(id, Pending::Panel);
        let list = self.boards.get(key).and_then(|b| b.list.as_ref()).map(|l| l.key.clone());
        out.push(Event::ToAgent(AgentCmd::AdoptTasks { id, key: key.into(), from: from.into(), merge, list }));
    }

    fn open_editor(&mut self, key: &str, task: &str) {
        let Some(t) = find(self.tasks_of(key), task) else { return };
        let saved = Fields::of(t);
        self.editor = Some(Editor {
            key: key.to_string(),
            task: t.id.clone(),
            title: saved.title.clone(),
            description: saved.description.clone(),
            priority: saved.priority,
            status: saved.status,
            rev: t.content_rev,
            saved,
            note: String::new(),
            error: None,
            saving: Vec::new(),
            conflict: false,
            confirm_discard: false,
            gone: false,
        });
    }

    /// Sends what the editor changed since it was loaded or saved: the content checked against
    /// that version (another writer's change is never overwritten unawares), the status as is.
    fn save(&mut self, out: &mut Vec<Event>) {
        let Some(ed) = self.editor.clone() else { return };
        let now = ed.fields();
        let title = Some(now.title.clone()).filter(|x| *x != ed.saved.title);
        let description = Some(now.description.clone()).filter(|d| *d != ed.saved.description);
        let priority = Some(now.priority).filter(|p| *p != ed.saved.priority);
        let mut ids = Vec::new();
        if title.is_some() || description.is_some() || priority.is_some() {
            let op = TaskOp::Edit { task: ed.task.clone(), title, description, priority };
            ids.push(self.send(&ed.key, op, Some(ed.rev), Pending::Save { content: true }, out));
        }
        if now.status != ed.saved.status {
            ids.push(self.send(&ed.key, TaskOp::SetStatus { task: ed.task.clone(), status: now.status, from: None }, None, Pending::Save { content: false }, out));
        }
        match &mut self.editor {
            Some(e) if !ids.is_empty() => {
                e.saving = ids;
                e.error = None;
            }
            _ => self.editor = None,
        }
    }

    fn act(&mut self, world: &World, key: &str, action: Action, out: &mut Vec<Event>) {
        match action {
            Action::Start { task, ask } => self.begin(world, key, &task, ask),
            Action::GoTo(card) => out.push(Event::GoToCard(card)),
            Action::Review(path) => out.push(Event::ReviewWorktree { project: key.to_string(), path }),
            Action::Open(task) => self.open_editor(key, &task),
            Action::Op(op, mut pending) => {
                if let Pending::Remove { key: k, .. } = &mut pending {
                    *k = key.to_string();
                }
                self.error = None;
                let quick = matches!(pending, Pending::Quick { .. });
                let id = self.send(key, op, None, pending, out);
                if quick {
                    self.quick_pending = Some(id);
                }
            }
            Action::Adopt { from, merge } => self.adopt(key, &from, merge, out),
        }
    }

    fn answered(&mut self, id: u64, key: &str, problem: Option<&Problem>, content_rev: Option<u64>, out: &mut Vec<Event>) {
        let Some(pending) = self.pending.remove(&id) else { return };
        let text = problem.map(|p| t().problem(p));
        match pending {
            Pending::Quick { text: sent } => {
                self.quick_pending = None;
                match text {
                    // Typed meanwhile: kept.
                    None if self.quick.trim() == sent => self.quick.clear(),
                    None => {}
                    Some(text) => self.error = Some((key.to_string(), text)),
                }
            }
            Pending::Remove { key, task, title } if problem.is_none() => self.undo.push(Undo { key, task, title }),
            Pending::Panel | Pending::Remove { .. } => {
                if let Some(text) = text {
                    self.error = Some((key.to_string(), text));
                }
            }
            Pending::Save { content } => {
                let Some(ed) = self.editor.as_mut() else { return };
                ed.saving.retain(|s| *s != id);
                match problem {
                    Some(Problem::TaskStale { .. }) => ed.conflict = true,
                    Some(_) => ed.error = text,
                    None if content => {
                        // Saved: this is the version the next save is checked against.
                        if let Some(rev) = content_rev {
                            ed.rev = rev;
                        }
                        let now = ed.fields();
                        (ed.saved.title, ed.saved.description, ed.saved.priority) = (now.title, now.description, now.priority);
                    }
                    None => ed.saved.status = ed.status,
                }
                if ed.saving.is_empty() && ed.error.is_none() && !ed.conflict && !ed.dirty() {
                    self.editor = None;
                }
            }
            Pending::ClearLink { .. } => {
                if let Some(text) = text {
                    self.error = Some((key.to_string(), text));
                }
            }
            Pending::StartLink { task } => self.link_answered(&task, problem, out),
            Pending::Silent => {}
            Pending::Auto { list, task } => {
                if let Some(follow) = self.follows.get_mut(&(list, task)).filter(|_| problem.is_some()) {
                    follow.refused();
                }
                // The status changed meanwhile: what was done by hand stays, nothing to say.
                if let Some(text) = text.filter(|_| !matches!(problem, Some(Problem::TaskStatusChanged { .. }))) {
                    self.error = Some((key.to_string(), text));
                }
            }
            Pending::Editor | Pending::Note { .. } => {
                let Some(ed) = self.editor.as_mut() else { return };
                match (text, pending) {
                    (Some(text), _) => ed.error = Some(text),
                    (None, Pending::Note { text: sent }) if ed.note.trim() == sent => ed.note.clear(),
                    _ => {}
                }
            }
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::Agent(AgentEvent::Hello { tasks, task_hooks, task_links, worktree_refresh, shell, .. }) => {
                // A new agent: it follows nothing yet, and what the last one was asked is lost.
                self.capable = Some(*tasks);
                self.task_links = *task_links;
                self.worktree_refresh = *worktree_refresh;
                self.shell_ok = shell.is_none_or(|s| s.runs_task_script());
                self.starts_lost();
                self.reset_follow();
                (self.task_hooks, self.task_hooks_pending, self.task_hooks_error) = (*task_hooks, false, None);
                self.watched.clear();
                self.lost();
            }
            Event::Agent(AgentEvent::TaskHooksChanged { task_hooks, problem }) => {
                (self.task_hooks, self.task_hooks_pending) = (Some(*task_hooks), false);
                self.task_hooks_error = problem.as_ref().map(|p| t().problem(p));
            }
            Event::AgentLost => {
                self.capable = None;
                self.starts_lost();
                self.reset_follow();
                (self.task_hooks, self.task_hooks_pending) = (None, false);
                self.watched.clear();
                self.lost();
            }
            // After the `drawer` slice, which opens or closes the tab.
            Event::ToggleTasks => self.focus_quick = world.tasks_open,
            Event::Agent(AgentEvent::Tasks(board)) => {
                if world.project(&board.key).is_some_and(|p| p.cwd.is_some()) {
                    if let Some(list) = &board.list {
                        // Statuses changed by anyone: what the app follows sees them.
                        for t in list.tasks.iter().filter(|t| t.removed.is_none()) {
                            if let Some(follow) = self.follows.get_mut(&(list.key.clone(), t.id.clone())) {
                                follow.seen(t.status);
                            }
                        }
                    }
                    if let Some(list) = &board.list {
                        self.starts_seen(&list.tasks);
                        let shown: HashSet<String> = list.tasks.iter().filter(|t| t.worktree.is_some()).map(|t| t.id.clone()).collect();
                        self.clearing.retain(|id| shown.contains(id));
                    }
                    self.boards.insert(board.key.clone(), (**board).clone());
                    self.boards_rev += 1;
                    match &board.list {
                        Some(list) => world.task_lists.insert(board.key.clone(), list.clone()),
                        None => world.task_lists.remove(&board.key),
                    };
                    world.task_lists_rev += 1;
                    self.reconcile(&board.key, out);
                    self.follow_unlinked(out);
                    // A turn end kept while an automatic change was not shown yet: decided now.
                    self.follow_branches(&board.key, out);
                }
            }
            Event::Agent(AgentEvent::WorktreesRefreshed { key, seq }) => {
                let last = self.refreshed.entry(key.clone()).or_default();
                *last = (*last).max(*seq);
                self.follow_branches(key, out);
            }
            Event::Agent(AgentEvent::Worktrees(list)) => {
                if world.project(&list.key).is_some_and(|p| p.cwd.is_some()) {
                    if !list.worktrees.is_empty() {
                        for path in start::worktree_paths(list) {
                            self.linked_unseen.remove(&path);
                        }
                        self.repos.insert(list.key.clone(), Some(list.clone()));
                        self.reconcile(&list.key, out);
                        self.follow_branches(&list.key, out);
                    } else if !matches!(self.repos.get(&list.key), Some(Some(_))) {
                        // Outside git. A group known to be in a repository is never downgraded by an
                        // empty list (git failing for a moment): it keeps its last list.
                        self.repos.insert(list.key.clone(), None);
                    }
                }
            }
            Event::SetTaskStatus { project, task, status, from } => {
                let op = TaskOp::SetStatus { task: task.clone(), status: *status, from: Some(*from) };
                self.act(world, project, Action::Op(op, Pending::Panel), out);
            }
            Event::TaskWorktreePlanned(plan) => {
                self.starter_planned(plan);
                self.agent_planned(world, plan, out);
            }
            Event::StartTaskByAgent { request, project, task, requested_by } => self.start_by_agent(world, request, project, task, requested_by.as_deref(), out),
            // After `terminal_card`, which made it.
            Event::NewTaskCard(card) => self.agent_card_opened(world, &card.card, out),
            Event::TaskWorktreeCreated { task, path, branch, .. } => self.worktree_created(task, path, branch, out),
            Event::TaskWorktreeFailed { project, task, problem } => self.worktree_failed(world, project, task, problem, out),
            Event::Agent(AgentEvent::Session(info)) => self.follow_session(info, out),
            Event::Agent(AgentEvent::TasksEdited { id, key, problem, content_rev, .. }) => self.answered(*id, key, problem.as_ref(), *content_rev, out),
            Event::Agent(AgentEvent::TasksNotice { key, problem }) => {
                if world.project(key).is_some() {
                    out.push(Event::Inform { title: t().tasks_notice_title.into(), body: t().problem(problem) });
                }
            }
            Event::ShowTask { project, task } => {
                (self.selected, self.reveal) = (Some((project.clone(), task.clone())), true);
                // The tab takes the keyboard (Enter opens the task) from the focused terminal, until the
                // drawer closes.
                out.push(Event::BorrowKeyboard);
                let reference = find(self.tasks_of(project), task).map_or_else(|| "?".to_string(), |t| t.reference.clone());
                match &mut self.editor {
                    Some(e) if e.key == *project && e.task == *task => {}
                    // Typed text is never dropped: the editor stays, and says why.
                    Some(e) if e.dirty() => e.error = Some((t().task_reveal_blocked)(&reference)),
                    _ => self.editor = None,
                }
            }
            Event::SetProjectCwd(id, _) | Event::RemoveProject(id) => {
                self.boards.remove(id);
                self.boards_rev += 1;
                if world.task_lists.remove(id).is_some() {
                    world.task_lists_rev += 1;
                }
                self.repos.remove(id);
                self.undo.retain(|u| &u.key != id);
                if let Some(ed) = self.editor.as_mut().filter(|e| &e.key == id) {
                    // Kept open with its text, to be copied.
                    ed.gone = true;
                }
            }
            _ => {}
        }
    }

    /// The live task the session `session` was started for, with its group and list key: the first
    /// group showing it (groups of one repository share its list).
    fn task_of_session(&self, session: &str) -> Option<(ProjectId, String, Task)> {
        self.boards.iter().find_map(|(project, board)| {
            let list = board.list.as_ref()?;
            let mut linked: Vec<&Task> = list.tasks.iter().filter(|t| t.removed.is_none() && t.session.as_deref() == Some(session)).collect();
            linked.sort_by_key(|t| t.status.finished());
            linked.first().map(|t| (project.clone(), list.key.clone(), (*t).clone()))
        })
    }

    /// An automatic status change, naming the status it expects.
    fn send_move(&mut self, project: &str, list: &str, task: &str, (from, to): start::Move, out: &mut Vec<Event>) {
        let op = TaskOp::SetStatus { task: task.to_string(), status: to, from: Some(from) };
        self.send(project, op, None, Pending::Auto { list: list.to_string(), task: task.to_string() }, out);
    }

    /// The agent changed: what the app followed starts over (no signal is computed from a status
    /// change that never applied, nor from counters of another agent's run).
    fn reset_follow(&mut self) {
        self.follows.clear();
        self.refreshed.clear();
        self.sessions.clear();
        self.unlinked.clear();
        // From now on, the first report of every session is a baseline only: a card started
        // before does not count its marks from nothing again.
        self.fresh.clear();
    }

    /// A session's report: the signals its marks give (a prompt, a turn end) move its task's
    /// status by the rules (`start::Follow`). Only with an agent that records task links.
    fn follow_session(&mut self, info: &SessionInfo, out: &mut Vec<Event>) {
        if !self.task_links {
            return;
        }
        let Some(now) = start::observe(info) else { return };
        self.follow_marks(&info.session, now, out);
    }

    /// The marks of a session's report, against the last ones counted. Counted only once its task
    /// is known: a report coming before the list shows the session's link waits for it.
    fn follow_marks(&mut self, session: &str, now: start::Obs, out: &mut Vec<Event>) {
        let prev = match self.sessions.get(session) {
            Some(prev) => prev.clone(),
            // Started here: from nothing. Otherwise (seen first now, after a restart or a new
            // agent...) a baseline only.
            None if self.fresh.contains(session) => start::Obs::default(),
            None => {
                self.sessions.insert(session.to_string(), now);
                return;
            }
        };
        let Some((project, list, task)) = self.task_of_session(session) else {
            self.unlinked.insert(session.to_string(), now);
            return;
        };
        self.unlinked.remove(session);
        let signals = start::signals(&prev, &now);
        self.sessions.insert(session.to_string(), now);
        let branch = start::branch_state(self.repos.get(&project).and_then(|r| r.as_ref()), task.worktree.as_deref());
        for (signal, head) in signals {
            let follow = self.follows.entry((list.clone(), task.id.clone())).or_default();
            if let Some(change) = follow.signal(task.status, signal, &branch, head.as_deref()) {
                self.send_move(&project, &list, &task.id, change, out);
            }
        }
        let follow = self.follows.entry((list, task.id)).or_default();
        follow.reported(&branch);
        // A turn end waits for a list scanned after it: asked for now, answered even when nothing
        // changed. An agent that cannot refresh decides on the first list whose head moved.
        if follow.wants_refresh() && self.worktree_refresh {
            self.next_refresh += 1;
            follow.asked(self.next_refresh);
            out.push(Event::ToAgent(AgentCmd::RefreshWorktrees { key: project, seq: self.next_refresh }));
        }
    }

    /// The list changed: reports that waited for their session's link are counted now.
    fn follow_unlinked(&mut self, out: &mut Vec<Event>) {
        if !self.task_links {
            return;
        }
        for (session, now) in std::mem::take(&mut self.unlinked) {
            self.follow_marks(&session, now, out);
        }
    }

    /// A new state of a group's repository: a turn end's commit may show up in it.
    fn follow_branches(&mut self, project: &str, out: &mut Vec<Event>) {
        if !self.task_links {
            return;
        }
        let Some(list) = self.boards.get(project).and_then(|b| b.list.clone()) else { return };
        let repo = self.repos.get(project).and_then(|r| r.clone());
        let answered = self.refreshed.get(project).copied();
        for task in list.tasks.iter().filter(|t| t.removed.is_none()) {
            let Some(follow) = self.follows.get_mut(&(list.key.clone(), task.id.clone())).filter(|f| f.awaits_branch()) else { continue };
            if let Some(change) = follow.branch(task.status, &start::branch_state(repo.as_ref(), task.worktree.as_deref()), answered) {
                self.send_move(project, &list.key, &task.id, change, out);
            }
        }
    }

    /// Once both the group's list and its repository are known: a task linked to a worktree the
    /// repository no longer has (the cleanup removed it, even while the app was closed) loses that
    /// link, never the task, its branch or its status. A folder linked during this run and not yet
    /// seen in any list is left alone (the list may predate it).
    fn reconcile(&mut self, project: &str, out: &mut Vec<Event>) {
        if !self.task_links {
            return;
        }
        let (Some(Some(repo)), Some(tasks)) = (self.repos.get(project), self.boards.get(project).and_then(|b| b.list.as_ref()).map(|l| l.tasks.clone())) else { return };
        let paths = start::worktree_paths(repo);
        for task in tasks.iter().filter(|t| t.removed.is_none()) {
            if self.clearing.contains(&task.id) || self.starts.contains_key(&task.id) {
                continue;
            }
            let Some(w) = task.worktree.as_deref() else { continue };
            if paths.iter().any(|p| start::same_path(p, w)) || self.linked_unseen.iter().any(|p| start::same_path(p, w)) {
                continue;
            }
            self.clearing.insert(task.id.clone());
            let op = TaskOp::SetLinks { task: task.id.clone(), worktree: Some(LinkChange::Clear), branch: None, session: None };
            self.send(project, op, None, Pending::ClearLink { reference: task.reference.clone() }, out);
        }
    }

    /// Answers that will never come: nothing waits for them any more, typed text stays.
    fn lost(&mut self) {
        self.pending.clear();
        self.quick_pending = None;
        if let Some(ed) = &mut self.editor
            && !ed.saving.is_empty()
        {
            ed.saving.clear();
            ed.error = Some(t().tasks_agent_offline.into());
        }
    }

    /// The tab's button in the status bar, with the count of open tasks.
    pub fn tab_label(&self, world: &World) -> TabLabel {
        let count = self.panel_project(world).map_or(0, |p| open_count(self.tasks_of(&p.id)));
        TabLabel { tab: Tab::Tasks, count, hint: format!("{} · {}", t().tasks_button_hint, tasks_combo().format()) }
    }

    /// Once per frame, whether the tab is drawn or not: a request to give the quick add the keyboard
    /// holds for this frame only, never later, when the user may be typing in a terminal.
    pub fn take_focus_request(&mut self) -> bool {
        std::mem::take(&mut self.focus_quick)
    }

    /// The drawer's "Tasks" tab. `focus`: give the quick add the keyboard (`take_focus_request`).
    pub fn body_ui(&mut self, ui: &mut Ui, world: &World, focus: bool, events: &mut Vec<Event>) {
        let Some(project) = self.panel_project(world).cloned() else { return };
        // Borrowed out for the frame (no copy), put back after.
        let board = self.boards.remove(&project.id);
        let mut actions = Vec::new();
        let area = ui.max_rect();
        let column = Rect::from_min_size(area.min, vec2(area.width().min(LIST_W), area.height())).shrink2(vec2(PAD, 0.0));
        let mut column = ui.new_child(UiBuilder::new().id_salt("tasks").max_rect(column).layout(Layout::top_down(Align::Min)));
        column.add_space(PAD);
        self.column_ui(&mut column, world, &project, board.as_ref(), focus, &mut actions, events);
        if let Some(board) = board {
            self.boards.entry(project.id.clone()).or_insert(board);
        }
        for action in actions {
            self.act(world, &project.id, action, events);
        }
    }

    /// The quick add and what the last actions came to, then all the rest, which scrolls.
    #[allow(clippy::too_many_arguments)]
    fn column_ui(&mut self, ui: &mut Ui, world: &World, project: &Project, board: Option<&TaskBoard>, focus: bool, actions: &mut Vec<Action>, events: &mut Vec<Event>) {
        let writable = self.capable == Some(true) && board.is_some_and(|b| !b.read_only && b.list.is_some()) && project.cwd.is_some();
        if writable {
            self.quick_add(ui, focus, actions, events);
        }
        if board.is_some_and(|b| b.list.is_some()) && project.cwd.is_some() && self.capable != Some(false) {
            self.outcome_ui(ui, project, writable, actions);
        }
        ScrollArea::vertical().id_salt("tasks-list").auto_shrink([false, false]).show(ui, |ui| {
            self.list_ui(ui, world, project, board, writable, actions, events);
            ui.add_space(PAD);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn list_ui(&mut self, ui: &mut Ui, world: &World, project: &Project, board: Option<&TaskBoard>, writable: bool, actions: &mut Vec<Action>, events: &mut Vec<Event>) {
        if project.cwd.is_none() {
            ui.label(RichText::new(t().tasks_unlinked).color(theme::TEXT_DIM));
            return;
        }
        if self.capable == Some(false) {
            ui.label(RichText::new(t().tasks_agent_too_old).color(theme::TEXT_DIM));
            return;
        }
        if self.capable.is_none() {
            ui.label(RichText::new(t().tasks_agent_offline).color(theme::TEXT_DIM));
        }
        self.task_hooks_bar(ui, events);
        let Some(board) = board else {
            ui.label(RichText::new(t().waiting_for_agent).color(theme::TEXT_DIM));
            return;
        };
        if let Some(p) = &board.problem {
            widgets::warning(ui, t().problem(p), ERROR);
        }
        for found in &board.found {
            self.found_bar(ui, &project.id, board, found, writable, actions);
        }
        let Some(list) = &board.list else { return };
        if logic::live(&list.tasks).next().is_none() {
            ui.label(RichText::new(t().tasks_empty).color(theme::TEXT_DIM));
            return;
        }
        let base = self.readiness(project, writable);
        let launching: Vec<String> = self.starts.keys().cloned().collect();
        let blocked = move |t: &Task| start::blocked(start::Readiness { starting: launching.contains(&t.id), ..base });
        let ctx = StartCtx { world, blocked: &blocked };
        let selected = self.selected.as_ref().filter(|(p, _)| *p == project.id).map(|(_, id)| id.clone());
        // Enter opens the task shown, unless something else has the keyboard (a field, a terminal,
        // a window above the drawer).
        let free = ui.ctx().memory(|m| m.focused().is_none() && m.allows_interaction(ui.layer_id())) && world.focused.is_none();
        if let Some(id) = selected.as_ref().filter(|_| free)
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
        {
            actions.push(Action::Open(id.clone()));
        }
        let reveal = std::mem::take(&mut self.reveal);
        for (status, tasks) in sections(&list.tasks) {
            let header = format!("{} ({})", t().task_status(status), tasks.len());
            let holds = reveal && tasks.iter().any(|t| Some(&t.id) == selected.as_ref());
            let section = CollapsingHeader::new(RichText::new(header).small().family(fonts::strong()).color(theme::TEXT_DIM)).id_salt(("tasks-section", status as u8)).default_open(!status.finished());
            section.open(holds.then_some(true)).show_unindented(ui, |ui| {
                for task in tasks {
                    let on = Some(&task.id) == selected.as_ref();
                    let frame = Frame::new().inner_margin(Margin::symmetric(4, 0));
                    let frame = if on { frame.fill(theme::SURFACE_HI).stroke(Stroke::new(1.0, theme::FOCUS)).corner_radius(f32::from(theme::RADIUS)) } else { frame };
                    let shown = frame.show(ui, |ui| row(ui, task, &list.tasks, writable, &ctx));
                    let rect = shown.response.rect;
                    if !on {
                        ui.painter().hline(rect.x_range(), rect.max.y + 1.0, Stroke::new(1.0, theme::LINE));
                    }
                    if on && reveal {
                        shown.response.scroll_to_me(Some(Align::Center));
                    }
                    actions.extend(shown.inner);
                }
            });
        }
    }

    /// Whether coding agents see these tasks, and the action that changes it (opt-in, separate
    /// from the status bar's hooks). Nothing to offer without a coding agent, or an older agent.
    fn task_hooks_bar(&mut self, ui: &mut Ui, events: &mut Vec<Event>) {
        let (text, action, enabled) = match self.task_hooks {
            Some(TaskHooks::Missing) => (t().task_hooks_missing, t().task_hooks_enable, true),
            Some(TaskHooks::Installed) => (t().task_hooks_on, t().task_hooks_disable, false),
            Some(TaskHooks::Unsupported) | None => return,
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(text).small().color(theme::TEXT_DIM)).on_hover_text(t().task_hooks_hint);
            if ui.add_enabled(!self.task_hooks_pending, Button::new(RichText::new(action).small())).on_hover_text(t().task_hooks_hint).clicked() {
                self.task_hooks_pending = true;
                self.task_hooks_error = None;
                events.push(Event::ToAgent(AgentCmd::SetTaskHooks { enabled }));
            }
        });
        if let Some(e) = &self.task_hooks_error {
            ui.label(RichText::new(e).small().color(ERROR));
        }
    }

    /// Another list that may be this project's: bring its tasks here. A merge asks first, and so
    /// does a list matched only by its history (it may be another clone).
    fn found_bar(&mut self, ui: &mut Ui, key: &str, board: &TaskBoard, found: &FoundList, writable: bool, actions: &mut Vec<Action>) {
        ui.label(RichText::new((t().tasks_found)(&found.key, found.tasks)).color(theme::WARNING));
        if !writable {
            return;
        }
        let here = board.list.as_ref().map_or(0, |l| l.live());
        if found.why == FoundWhy::SameHistory {
            if ui.button(if here == 0 { t().tasks_adopt } else { t().tasks_merge }).clicked() {
                self.merge = Some((key.to_string(), found.clone()));
            }
        } else if here == 0 {
            if ui.button(t().tasks_adopt).clicked() {
                actions.push(Action::Adopt { from: found.key.clone(), merge: false });
            }
        } else if ui.button(t().tasks_merge).clicked() {
            self.merge = Some((key.to_string(), found.clone()));
        }
    }

    /// The undo of a deletion and why an edit failed: in view wherever the list is scrolled.
    fn outcome_ui(&mut self, ui: &mut Ui, project: &Project, writable: bool, actions: &mut Vec<Action>) {
        self.undo_bar(ui, &project.id, writable, actions);
        if let Some((_, text)) = self.error.clone().filter(|(k, _)| *k == project.id) {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(text).color(ERROR));
                if widgets::icon_button(ui, Icon::Close, t().dismiss_error_a11y, false).clicked() {
                    self.error = None;
                }
            });
        }
    }

    fn undo_bar(&mut self, ui: &mut Ui, key: &str, writable: bool, actions: &mut Vec<Action>) {
        let Some(at) = self.undo.iter().rposition(|u| u.key == key) else { return };
        let undo = self.undo[at].clone();
        let more = self.undo.iter().filter(|u| u.key == key).count() - 1;
        ui.horizontal_wrapped(|ui| {
            let text = if more > 0 { format!("{} (+{more})", (t().task_removed)(&undo.title)) } else { (t().task_removed)(&undo.title) };
            ui.label(RichText::new(text).color(theme::TEXT_DIM));
            if ui.add_enabled(writable, Button::new(t().task_undo).small()).clicked() {
                self.undo.remove(at);
                actions.push(Action::Op(TaskOp::Restore { task: undo.task.clone() }, Pending::Panel));
            }
        });
    }

    /// One line: Enter adds an inbox task; its text leaves the field once the agent added it.
    fn quick_add(&mut self, ui: &mut Ui, focus: bool, actions: &mut Vec<Action>, events: &mut Vec<Event>) {
        let field = TextEdit::singleline(&mut self.quick).hint_text(t().tasks_quick_add_hint).margin(Margin::symmetric(12, 8)).min_size(vec2(0.0, QUICK_ADD_H));
        let edit = ui.add(field.desired_width(f32::INFINITY).id(Id::unique(QUICK_ADD_ID)));
        if focus {
            edit.request_focus();
        }
        widgets::field_border(ui, &edit);
        widgets::borrow_keyboard(ui, &edit, events);
        if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let title = self.quick.trim().to_string();
            if !title.is_empty() && self.quick_pending.is_none() {
                let op = TaskOp::Add { title: title.clone(), description: String::new(), priority: Priority::None, status: TaskStatus::Inbox };
                actions.push(Action::Op(op, Pending::Quick { text: title }));
            }
            edit.request_focus();
        }
    }

    /// The task editor (a modal window), the merge confirmation, and a start's dialogs. Call after
    /// the drawer.
    pub fn dialogs(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        if self.starter.is_some() {
            self.starter_ui(ctx, world, events);
            return;
        }
        if let Some((key, found)) = self.merge.clone() {
            let list = self.boards.get(&key).and_then(|b| b.list.as_ref());
            let here = list.map_or(0, |l| l.live());
            let mut body = (t().tasks_merge_body)(&found.key, found.tasks, here);
            if found.why == FoundWhy::SameHistory {
                let this = list.map(|l| l.key.clone()).unwrap_or_default();
                body = format!("{}\n\n{body}", (t().tasks_same_history)(&found.key, &this));
            }
            match widgets::confirm_by_click(ctx, "tasks-merge", t().tasks_merge_title, &body, t().tasks_merge_ok, true) {
                Some(true) => {
                    self.merge = None;
                    self.adopt(&key, &found.key, here > 0, events);
                }
                Some(false) => self.merge = None,
                None => {}
            }
            return;
        }
        let Some(key) = self.editor.as_ref().map(|e| e.key.clone()) else { return };
        // Borrowed out for the frame (no copy), put back after.
        let board = self.boards.remove(&key);
        let start = self.editor_ui(ctx, world, board.as_ref(), events);
        if let Some(board) = board {
            self.boards.entry(key.clone()).or_insert(board);
        }
        if let Some(action) = start {
            self.editor = None;
            self.act(world, &key, action, events);
        }
    }

    /// The editor; its start button's action (the editor then closes).
    fn editor_ui(&mut self, ctx: &egui::Context, world: &World, board: Option<&TaskBoard>, events: &mut Vec<Event>) -> Option<Action> {
        let empty: &[Task] = &[];
        let tasks = board.and_then(|b| b.list.as_ref()).map_or(empty, |l| l.tasks.as_slice());
        let writable = self.capable == Some(true) && board.is_some_and(|b| !b.read_only && b.list.is_some());
        let base = self.editor.as_ref().and_then(|e| world.project(&e.key)).map(|p| self.readiness(p, writable));
        let launching: Vec<String> = self.starts.keys().cloned().collect();
        let blocked = move |t: &Task| match base {
            Some(base) => start::blocked(start::Readiness { starting: launching.contains(&t.id), ..base }),
            None => Some(Blocked::NoFolder),
        };
        let start_ctx = StartCtx { world, blocked: &blocked };
        let mut start_action = None;
        let e = self.editor.as_mut()?;
        let task = find(tasks, &e.task).filter(|t| t.removed.is_none());
        // Gone (removed elsewhere, list unreadable for a moment...): the text stays; back if it is.
        e.gone = task.is_none();
        let reference = task.map_or_else(|| "?".to_string(), |t| t.reference.clone());
        let can_save = writable && !e.gone && e.saving.is_empty() && !e.conflict;
        let mut actions: Vec<(TaskOp, Pending)> = Vec::new();
        let (mut save, mut close, mut overwrite) = (false, false, false);
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if e.confirm_discard || !e.dirty() {
                close = !e.confirm_discard;
                e.confirm_discard = false;
            } else {
                e.confirm_discard = true;
            }
        }
        // A click outside does nothing: only Close, Save or Escape leave.
        Modal::new(Id::unique("task-editor")).show(ctx, |ui| {
            ui.set_width(540.0);
            ui.heading((t().task_editor_title)(&reference));
            if e.gone {
                ui.label(RichText::new(t().task_gone).color(ERROR));
            }
            ui.add_space(4.0);
            ui.label(RichText::new(t().task_title_label).color(theme::TEXT_DIM));
            ui.add(TextEdit::singleline(&mut e.title).desired_width(f32::INFINITY));
            ui.label(RichText::new(t().task_description_label).color(theme::TEXT_DIM));
            ui.add(TextEdit::multiline(&mut e.description).desired_rows(5).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                ui.label(RichText::new(t().task_priority_label).color(theme::TEXT_DIM));
                ComboBox::from_id_salt("task-priority").selected_text(t().priority(e.priority)).show_ui(ui, |ui| {
                    for p in Priority::ALL {
                        ui.selectable_value(&mut e.priority, p, t().priority(p));
                    }
                });
                ui.add_space(12.0);
                ui.label(RichText::new(t().task_status_label).color(theme::TEXT_DIM));
                ComboBox::from_id_salt("task-status").selected_text(t().task_status(e.status)).show_ui(ui, |ui| {
                    for s in TaskStatus::ALL {
                        ui.selectable_value(&mut e.status, s, t().task_status(s));
                    }
                });
                // Started from what is saved: not while the fields hold unsaved text.
                if let Some(task) = task {
                    ui.add_space(12.0);
                    let dirty = e.dirty();
                    ui.add_enabled_ui(!dirty, |ui| start_action = start_button(ui, task, &start_ctx)).response.on_disabled_hover_text(t().task_start_save_first);
                }
            });
            if let Some(branch) = task.and_then(|t| t.branch.as_deref()) {
                let place = task.and_then(|t| t.worktree.as_deref()).map_or_else(|| branch.to_string(), |w| format!("{branch} · {w}"));
                widgets::icon_label(ui, Icon::Branch, RichText::new(place).small(), theme::TEXT_DIM);
            }
            if e.conflict {
                ui.add_space(4.0);
                ui.label(RichText::new(t().task_conflict).color(ERROR));
                if let Some(theirs) = task {
                    ui.label(RichText::new((t().task_their_version)(&theirs.title)).color(theme::TEXT_DIM));
                    if !theirs.description.is_empty() {
                        ScrollArea::vertical().id_salt("task-theirs").max_height(80.0).show(ui, |ui| ui.label(RichText::new(&theirs.description).color(theme::TEXT_DIM)));
                    }
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(task.is_some(), Button::new(t().task_load_theirs)).clicked()
                        && let Some(theirs) = task
                    {
                        e.load(theirs);
                    }
                    if ui.add_enabled(task.is_some() && writable, Button::new(t().task_overwrite)).clicked() {
                        overwrite = true;
                    }
                });
            }
            if let Some(task) = task {
                ui.separator();
                ui.label(RichText::new(t().task_dependencies_label).family(fonts::strong()).color(theme::TEXT_DIM));
                if task.depends_on.is_empty() {
                    ui.label(RichText::new(t().task_no_dependencies).color(theme::TEXT_DIM));
                }
                for dep in task.depends_on.iter().filter_map(|id| find(tasks, id)).filter(|d| d.removed.is_none()) {
                    ui.horizontal(|ui| {
                        let color = if dep.status.finished() { theme::TEXT_DIM } else { theme::TEXT };
                        ui.label(RichText::new(format!("#{} {}", dep.reference, dep.title)).color(color));
                        ui.label(RichText::new(t().task_status(dep.status)).small().color(theme::TEXT_DIM));
                        if ui.add_enabled(writable, Button::new((t().task_remove_dependency)(&dep.reference)).small()).clicked() {
                            actions.push((TaskOp::RemoveDependency { task: task.id.clone(), on: dep.id.clone() }, Pending::Editor));
                        }
                    });
                }
                if writable {
                    ComboBox::from_id_salt("task-add-dependency").selected_text(t().task_add_dependency).width(320.0).show_ui(ui, |ui| {
                        for (candidate, cycle) in dependency_choices(tasks, &task.id) {
                            if ui.selectable_label(false, format!("#{} {}", candidate.reference, candidate.title)).clicked() {
                                if cycle {
                                    // Said right away; the agent would refuse it the same way.
                                    e.error = Some(t().problem(&Problem::TaskCycle { task: task.reference.clone(), on: candidate.reference.clone() }));
                                } else {
                                    actions.push((TaskOp::AddDependency { task: task.id.clone(), on: candidate.id.clone() }, Pending::Editor));
                                }
                            }
                        }
                    });
                }
                ui.separator();
                ui.label(RichText::new(t().task_notes_label).family(fonts::strong()).color(theme::TEXT_DIM));
                if task.notes.is_empty() {
                    ui.label(RichText::new(t().task_no_notes).color(theme::TEXT_DIM));
                }
                let now = unix_now();
                ScrollArea::vertical().id_salt("task-notes").max_height(160.0).show(ui, |ui| {
                    for note in &task.notes {
                        let who = match note.author {
                            Author::User => t().task_note_by_user,
                            Author::Agent => t().task_note_by_agent,
                        };
                        ui.label(RichText::new(format!("{who} · {}", age_label(now, note.at))).small().color(theme::TEXT_DIM));
                        ui.label(RichText::new(&note.text).color(theme::TEXT));
                    }
                });
            }
            ui.add(TextEdit::multiline(&mut e.note).hint_text(t().task_note_hint).desired_rows(2).desired_width(f32::INFINITY));
            if ui.add_enabled(writable && task.is_some() && !e.note.trim().is_empty(), Button::new(t().task_add_note)).clicked() {
                let text = e.note.trim().to_string();
                actions.push((TaskOp::AddNote { task: e.task.clone(), text: text.clone(), author: Author::User }, Pending::Note { text }));
            }
            if let Some(err) = &e.error {
                ui.add_space(4.0);
                ui.label(RichText::new(err).color(ERROR));
            }
            ui.add_space(6.0);
            if e.confirm_discard {
                ui.label(RichText::new(t().task_discard_question).family(fonts::strong()));
                ui.horizontal(|ui| {
                    if ui.button(t().task_discard).clicked() {
                        close = true;
                    }
                    if ui.button(t().task_keep_editing).clicked() {
                        e.confirm_discard = false;
                    }
                });
                return;
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(can_save, Button::new(t().task_save)).clicked() {
                    save = true;
                }
                if ui.button(t().task_close).clicked() {
                    if e.dirty() {
                        e.confirm_discard = true;
                    } else {
                        close = true;
                    }
                }
                if !e.saving.is_empty() {
                    ui.label(RichText::new(t().task_saving).color(theme::TEXT_DIM));
                }
            });
        });
        if close {
            self.editor = None;
            return None;
        }
        if overwrite && let Some(theirs) = task {
            // Keep mine: checked against their version now, saved again.
            if let Some(e) = self.editor.as_mut() {
                e.rev = theirs.content_rev;
                e.saved.title = theirs.title.clone();
                e.saved.description = theirs.description.clone();
                e.saved.priority = theirs.priority;
                e.conflict = false;
            }
            save = true;
        }
        let key = self.editor.as_ref().map(|e| e.key.clone()).unwrap_or_default();
        for (op, pending) in actions {
            if let Some(e) = self.editor.as_mut() {
                e.error = None;
            }
            self.send(&key, op, None, pending, events);
        }
        if save {
            self.save(events);
        }
        start_action
    }
}

/// What the cards are, for `card_tasks`: their ids, in order (cheap, no allocation).
fn cards_signature(world: &World) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in &world.cards {
        c.id.hash(&mut h);
    }
    h.finish()
}

/// The task each card was started for: the cards whose session a live task records (an
/// unfinished one first, when two do).
fn card_tasks(boards: &HashMap<ProjectId, TaskBoard>, world: &World) -> BTreeMap<CardId, CardTask> {
    let by_session: HashMap<String, &CardId> = world.cards.iter().map(|c| (c.session(), &c.id)).collect();
    let mut out: BTreeMap<CardId, (bool, CardTask)> = BTreeMap::new();
    for list in boards.values().filter_map(|b| b.list.as_ref()) {
        for t in list.tasks.iter().filter(|t| t.removed.is_none()) {
            let Some(card) = t.session.as_deref().and_then(|s| by_session.get(s)) else { continue };
            let finished = t.status.finished();
            if out.get(*card).is_none_or(|(f, _)| *f && !finished) {
                out.insert((*card).clone(), (finished, CardTask { reference: t.reference.clone(), title: visible_text(&t.title) }));
            }
        }
    }
    out.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

/// What a row may do about starting its task: the action, and why it cannot go now.
struct StartCtx<'a> {
    world: &'a World,
    blocked: &'a dyn Fn(&Task) -> Option<Blocked>,
}

/// The start button of a task (`Start`, `Resume` or `Go to`), disabled with its reason.
fn start_button(ui: &mut Ui, task: &Task, ctx: &StartCtx) -> Option<Action> {
    let action = start::row_action(task, ctx.world);
    let (label, hint) = match &action {
        RowAction::Start => (t().task_start, t().task_start_hint),
        RowAction::Resume => (t().task_resume, t().task_resume_hint),
        RowAction::GoTo(_) => (t().task_go_to, t().task_go_to_hint),
        RowAction::None => return None,
    };
    let blocked = match action {
        RowAction::GoTo(_) => None,
        _ => (ctx.blocked)(task),
    };
    let hint = blocked.as_ref().map_or(hint, blocked_text);
    let clicked = ui.add_enabled(blocked.is_none(), Button::new(RichText::new(label).small())).on_hover_text(hint).on_disabled_hover_text(hint).clicked();
    if matches!(action, RowAction::Resume) {
        ui.label(RichText::new(t().task_card_closed).small().color(theme::TEXT_DIM));
    }
    clicked.then(|| match action {
        RowAction::GoTo(card) => Action::GoTo(card),
        _ => Action::Start { task: task.id.clone(), ask: false },
    })
}

/// One task row: reference, priority mark, title (click: edit; right-click: actions), then what
/// holds it up (or "ready"), its notes and the actions menu.
fn row(ui: &mut Ui, task: &Task, tasks: &[Task], writable: bool, start_ctx: &StartCtx) -> Vec<Action> {
    let mut actions = Vec::new();
    let (left, right) = Sides::new().height(ROW_H).shrink_left().show(
        ui,
        |ui| {
            let mut pick = None;
            // The titles line up, whatever their references.
            let left = ui.cursor().min.x;
            ui.label(RichText::new(format!("#{}", task.reference)).size(13.0).color(theme::TEXT_DIM));
            let used = ui.cursor().min.x - left;
            ui.add_space(if used <= REF_W { REF_W } else { LONG_REF_W.max(used) } - used);
            let mark = priority_mark(task.priority);
            if !mark.is_empty() {
                ui.label(RichText::new(mark).family(fonts::strong()).color(priority_color(task.priority))).on_hover_text(t().priority(task.priority));
            }
            let color = if task.status.finished() { theme::TEXT_DIM } else { theme::TEXT };
            let title = ui.add(Button::new(RichText::new(&task.title).color(color)).frame(false).truncate()).on_hover_text(&task.title);
            if title.clicked() {
                pick = Some(Action::Open(task.id.clone()));
            }
            if writable {
                title.context_menu(|ui| {
                    if let Some(a) = row_menu(ui, task, tasks, start_ctx) {
                        pick = Some(a);
                    }
                });
            }
            pick
        },
        |ui| {
            let mut pick = None;
            if writable {
                widgets::icon_menu(ui, Icon::More, t().task_actions, |ui| pick = row_menu(ui, task, tasks, start_ctx));
            }
            // Shown read-only too: disabled, with the reason.
            if let Some(a) = start_button(ui, task, start_ctx) {
                pick = Some(a);
            }
            if let Some(path) = task.review_worktree() {
                let button = ui.add_enabled(!start_ctx.world.review_unsupported, Button::new(t().review_button).small());
                if button.on_hover_text(t().review_button_hint).on_disabled_hover_text(t().review_agent_too_old).clicked() {
                    pick = Some(Action::Review(path.to_string()));
                }
            }
            if let Some(branch) = &task.branch {
                let hover = task.worktree.as_deref().map_or_else(|| branch.clone(), |w| format!("{branch}\n{w}"));
                widgets::icon_label(ui, Icon::Branch, RichText::new(widgets::elide_middle(branch, 16)).small(), theme::TEXT_DIM).on_hover_text(hover);
            }
            if !task.notes.is_empty() {
                ui.label(RichText::new((t().task_notes)(task.notes.len())).small().color(theme::TEXT_DIM));
            }
            let blockers = blocked_by(task, tasks);
            if !blockers.is_empty() && !task.status.finished() {
                let refs = blockers.iter().map(|b| b.reference.as_str()).collect::<Vec<_>>().join(", #");
                let titles = blockers.iter().map(|b| format!("#{} {}", b.reference, b.title)).collect::<Vec<_>>().join("\n");
                ui.label(RichText::new((t().task_waits_for)(&refs)).small().color(theme::WARNING)).on_hover_text(titles);
            } else if ready(task, tasks) {
                ui.label(RichText::new(t().task_ready).small().color(READY)).on_hover_text(t().task_ready_hint);
            }
            pick
        },
    );
    actions.extend(left);
    actions.extend(right);
    actions
}

/// The actions on one task: start (always asking first), order, status, removal.
fn row_menu(ui: &mut Ui, task: &Task, tasks: &[Task], start_ctx: &StartCtx) -> Option<Action> {
    let mut pick = None;
    if matches!(start::row_action(task, start_ctx.world), RowAction::Start | RowAction::Resume) {
        let blocked = (start_ctx.blocked)(task);
        let button = ui.add_enabled(blocked.is_none(), Button::new(t().task_start_options));
        if let Some(b) = &blocked {
            button.clone().on_disabled_hover_text(blocked_text(b));
        }
        if button.clicked() {
            pick = Some(Action::Start { task: task.id.clone(), ask: true });
        }
        ui.separator();
    }
    for (up, label) in [(true, t().task_move_up), (false, t().task_move_down)] {
        let op = move_op(tasks, &task.id, up);
        if ui.add_enabled(op.is_some(), Button::new(label)).clicked()
            && let Some(op) = op
        {
            pick = Some(Action::Op(op, Pending::Panel));
        }
    }
    ui.separator();
    for status in logic::DISPLAY.iter().rev().filter(|s| **s != task.status) {
        if ui.button((t().task_move_to)(t().task_status(*status))).clicked() {
            pick = Some(Action::Op(TaskOp::SetStatus { task: task.id.clone(), status: *status, from: None }, Pending::Panel));
        }
    }
    ui.separator();
    if ui.button(t().task_remove).clicked() {
        pick = Some(Action::Op(TaskOp::Remove { task: task.id.clone() }, Pending::Remove { key: String::new(), task: task.id.clone(), title: task.title.clone() }));
    }
    if pick.is_some() {
        ui.close();
    }
    pick
}

#[cfg(test)]
mod tests {
    use super::*;

    use protocol::{Extra, TaskList};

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

    fn world() -> World {
        let mut w = World::default();
        w.projects.push(project("shop", Some("~/shop")));
        w.projects.push(project("draft", None));
        w.projects.push(project("blog", Some("~/blog")));
        w.space = Some("shop".into());
        w
    }

    fn hello(tasks: bool) -> Event {
        Event::Agent(AgentEvent::Hello {
            dispatch: false,
            version: "x".into(),
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks,
            task_hooks: None,
            task_links: true,
            worktree_refresh: true,
            review: true,
            merge: true,
            activity: false,
            hooks_outdated: false,
            shell: None,
            usage: false,
        })
    }

    fn task(id: &str) -> Task {
        Task {
            id: id.into(),
            reference: format!("r{id}"),
            title: id.into(),
            description: String::new(),
            status: TaskStatus::Inbox,
            priority: Priority::None,
            depends_on: vec![],
            notes: vec![],
            created: 0,
            updated: 0,
            rev: 1,
            content_rev: 1,
            removed: None,
            worktree: None,
            branch: None,
            session: None,
            extra: Extra::new(),
        }
    }

    fn board(key: &str, tasks: Vec<Task>) -> Event {
        let list = TaskList { tasks, ..TaskList::empty("/home/me/shop") };
        Event::Agent(AgentEvent::Tasks(Box::new(TaskBoard { key: key.into(), list: Some(list), read_only: false, problem: None, found: vec![] })))
    }

    fn edited(id: u64, problem: Option<Problem>, content_rev: Option<u64>) -> Event {
        Event::Agent(AgentEvent::TasksEdited { id, key: "shop".into(), task: Some("a".into()), problem, content_rev })
    }

    fn cmds(out: &[Event]) -> Vec<AgentCmd> {
        out.iter()
            .filter_map(|e| match e {
                Event::ToAgent(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_linked_group_is_followed_the_panels_first_and_its_list_published() {
        let mut tasks = Tasks::default();
        let mut w = world();
        w.space = Some("blog".into());
        let mut out = vec![];
        tasks.poll(&mut w, &mut out);
        let watch = |key: &str, path: &str| AgentCmd::WatchTasks { key: key.into(), path: path.into() };
        assert_eq!(cmds(&out), vec![watch("blog", "~/blog"), watch("shop", "~/shop")], "the open group's list first; not the group without a folder");
        let mut out = vec![];
        tasks.poll(&mut w, &mut out);
        assert!(out.is_empty(), "once");
        // A folder unlinked: that list only goes.
        w.projects[0].cwd = None;
        let mut out = vec![];
        tasks.poll(&mut w, &mut out);
        assert_eq!(cmds(&out), vec![AgentCmd::UnwatchTasks { key: "shop".into() }]);
        // A new agent: subscribed again.
        tasks.handle(&hello(true), &mut w, &mut vec![]);
        let mut out = vec![];
        tasks.poll(&mut w, &mut out);
        assert_eq!(cmds(&out), vec![watch("blog", "~/blog")]);
        // An agent without task lists is asked nothing.
        tasks.handle(&hello(false), &mut w, &mut vec![]);
        let mut out = vec![];
        tasks.poll(&mut w, &mut out);
        assert!(cmds(&out).is_empty());
        tasks.handle(&board("blog", vec![task("a")]), &mut w, &mut vec![]);
        assert_eq!(w.task_lists.get("blog").map(|l| l.tasks.len()), Some(1));
        let empty = Event::Agent(AgentEvent::Tasks(Box::new(TaskBoard { key: "blog".into(), list: None, read_only: false, problem: None, found: vec![] })));
        tasks.handle(&empty, &mut w, &mut vec![]);
        assert!(!w.task_lists.contains_key("blog"), "no list any more");
        tasks.handle(&board("shop", vec![task("a")]), &mut w, &mut vec![]);
        tasks.handle(&Event::RemoveProject("shop".into()), &mut w, &mut vec![]);
        assert!(w.task_lists.is_empty());
    }

    #[test]
    fn showing_a_task_selects_it_in_the_panel_without_its_editor_and_never_over_typed_text() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut tasks = Tasks::default();
        let mut w = world();
        tasks.handle(&board("blog", vec![task("a"), task("b")]), &mut w, &mut vec![]);
        let mut out = vec![];
        tasks.handle(&Event::ShowTask { project: "blog".into(), task: "a".into() }, &mut w, &mut out);
        assert_eq!(tasks.selected, Some(("blog".into(), "a".into())));
        assert!(tasks.reveal && tasks.editor().is_none(), "revealed, not opened");
        assert!(matches!(out.as_slice(), [Event::BorrowKeyboard]), "the tab takes the keyboard");
        // An editor with typed text stays, and says why the other task does not show.
        tasks.open_editor("blog", "b");
        tasks.editor.as_mut().unwrap().title = "typed".into();
        tasks.handle(&Event::ShowTask { project: "blog".into(), task: "a".into() }, &mut w, &mut vec![]);
        let ed = tasks.editor().expect("kept");
        assert_eq!((ed.task.as_str(), ed.title.as_str()), ("b", "typed"));
        assert_eq!(ed.error.as_deref(), Some("#ra est affichée dans le panneau : enregistrez ou fermez cette tâche pour la voir"));
        // Without typed text, it closes to let the tab show.
        tasks.editor.as_mut().unwrap().title = "b".into();
        tasks.handle(&Event::ShowTask { project: "blog".into(), task: "a".into() }, &mut w, &mut vec![]);
        assert!(tasks.editor().is_none());
    }

    #[test]
    fn answers_undo_and_notices() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut tasks = Tasks::default();
        let mut w = world();
        tasks.handle(&board("shop", vec![task("a"), task("b")]), &mut w, &mut vec![]);
        tasks.handle(&board("nobody", vec![task("x")]), &mut w, &mut vec![]);
        assert!(tasks.board("nobody").is_none(), "unknown group ignored");
        assert_eq!(open_count(tasks.tasks_of("shop")), 2);

        // Changes name the list they were shown.
        let mut out = vec![];
        tasks.send("shop", TaskOp::Remove { task: "a".into() }, None, Pending::Remove { key: "shop".into(), task: "a".into(), title: "a".into() }, &mut out);
        assert!(matches!(&cmds(&out)[..], [AgentCmd::EditTasks { list: Some(l), .. }] if l == "/home/me/shop"));
        tasks.send("shop", TaskOp::Remove { task: "b".into() }, None, Pending::Remove { key: "shop".into(), task: "b".into(), title: "b".into() }, &mut vec![]);
        tasks.handle(&edited(1, None, None), &mut w, &mut vec![]);
        tasks.handle(&edited(2, None, None), &mut w, &mut vec![]);
        assert_eq!(tasks.undo().iter().map(|u| u.task.as_str()).collect::<Vec<_>>(), vec!["a", "b"], "a stack, last removed last");

        // A refusal from the tab shows there, translated.
        let id = tasks.send("shop", TaskOp::Remove { task: "zz".into() }, None, Pending::Panel, &mut vec![]);
        tasks.handle(&edited(id, Some(Problem::TaskNotFound { task: "zz".into() }), None), &mut w, &mut vec![]);
        assert_eq!(tasks.error.as_ref().map(|(_, e)| e.as_str()), Some("Cette tâche n'existe plus (supprimée entre-temps ?)."));

        // A file set aside: a toast.
        let mut out = vec![];
        let notice = AgentEvent::TasksNotice { key: "shop".into(), problem: Problem::TasksSetAside { path: "/x.corrupt-1".into(), detail: "EOF".into() } };
        tasks.handle(&Event::Agent(notice), &mut w, &mut out);
        assert!(matches!(&out[..], [Event::Inform { title, body }] if title == "Liste de tâches mise de côté" && body.contains("/x.corrupt-1")));

        // Unlinking the group forgets its list; an editor on it stays, its text kept.
        tasks.open_editor("shop", "a");
        tasks.editor.as_mut().unwrap().description = "my text".into();
        tasks.handle(&Event::SetProjectCwd("shop".into(), None), &mut w, &mut vec![]);
        assert!(tasks.board("shop").is_none() && tasks.undo().is_empty());
        assert!(tasks.editor().is_some_and(|e| e.gone && e.description == "my text"));
    }

    #[test]
    fn a_note_then_a_save_is_not_stale_and_the_revision_follows_saves() {
        let mut tasks = Tasks::default();
        let mut w = world();
        let mut a = task("a");
        a.content_rev = 4;
        tasks.handle(&board("shop", vec![a.clone()]), &mut w, &mut vec![]);
        tasks.open_editor("shop", "a");
        let ed = tasks.editor.as_mut().unwrap();
        ed.title = "  Invoice PDF ".into();
        ed.status = TaskStatus::Todo;
        let mut out = vec![];
        tasks.save(&mut out);
        let sent = cmds(&out);
        assert_eq!(sent.len(), 2);
        assert!(matches!(&sent[0], AgentCmd::EditTasks { op: TaskOp::Edit { title: Some(t), description: None, priority: None, .. }, expect: Some(4), .. } if t == "Invoice PDF"));
        assert!(matches!(&sent[1], AgentCmd::EditTasks { op: TaskOp::SetStatus { status: TaskStatus::Todo, .. }, expect: None, .. }));
        // The status refused, the content saved: the editor stays, checked against the new revision.
        tasks.handle(&edited(1, None, Some(5)), &mut w, &mut vec![]);
        tasks.handle(&edited(2, Some(Problem::TasksFailed { detail: "disk full".into() }), None), &mut w, &mut vec![]);
        let ed = tasks.editor().expect("still open");
        assert_eq!(ed.rev, 5);
        // A note in between does not change the content revision: the next save is not stale.
        a.rev = 9;
        a.content_rev = 5;
        a.title = "Invoice PDF".into();
        tasks.handle(&board("shop", vec![a]), &mut w, &mut vec![]);
        tasks.editor.as_mut().unwrap().description = "Totals".into();
        let mut out = vec![];
        tasks.save(&mut out);
        assert!(cmds(&out).iter().any(|c| matches!(c, AgentCmd::EditTasks { op: TaskOp::Edit { description: Some(_), title: None, .. }, expect: Some(5), .. })));
        // Nothing changed: closing, nothing sent.
        tasks.open_editor("shop", "a");
        let mut out = vec![];
        tasks.save(&mut out);
        assert!(out.is_empty() && tasks.editor().is_none());
    }

    #[test]
    fn a_real_conflict_offers_their_version_or_an_overwrite() {
        let mut tasks = Tasks::default();
        let mut w = world();
        tasks.handle(&board("shop", vec![task("a")]), &mut w, &mut vec![]);
        tasks.open_editor("shop", "a");
        tasks.editor.as_mut().unwrap().title = "mine".into();
        tasks.save(&mut vec![]);
        tasks.handle(&edited(1, Some(Problem::TaskStale { task: "ra".into() }), None), &mut w, &mut vec![]);
        let ed = tasks.editor().expect("open");
        assert!(ed.conflict && ed.title == "mine" && ed.dirty());
        // Theirs, now in the list.
        let mut theirs = task("a");
        theirs.title = "theirs".into();
        theirs.content_rev = 2;
        let ed = tasks.editor.as_mut().unwrap();
        ed.load(&theirs);
        assert!(!ed.conflict && ed.title == "theirs" && ed.rev == 2 && !ed.dirty());
    }

    #[test]
    fn quick_add_text_stays_until_the_agent_took_it() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut tasks = Tasks::default();
        let mut w = world();
        tasks.handle(&hello(true), &mut w, &mut vec![]);
        tasks.quick = "Invoice PDF".into();
        let id = tasks.send("shop", TaskOp::Remove { task: "x".into() }, None, Pending::Quick { text: "Invoice PDF".into() }, &mut vec![]);
        tasks.quick_pending = Some(id);
        // The agent goes away: the text stays, and nothing waits any more.
        tasks.handle(&Event::AgentLost, &mut w, &mut vec![]);
        assert_eq!((tasks.quick.as_str(), tasks.quick_pending), ("Invoice PDF", None));
        let id = tasks.send("shop", TaskOp::Remove { task: "x".into() }, None, Pending::Quick { text: "Invoice PDF".into() }, &mut vec![]);
        tasks.handle(&edited(id, Some(Problem::TaskTooLong { field: protocol::TaskField::Title, max: 200 }), None), &mut w, &mut vec![]);
        assert_eq!(tasks.quick, "Invoice PDF", "refused: kept");
        let id = tasks.send("shop", TaskOp::Remove { task: "x".into() }, None, Pending::Quick { text: "Invoice PDF".into() }, &mut vec![]);
        tasks.handle(&edited(id, None, Some(1)), &mut w, &mut vec![]);
        assert_eq!(tasks.quick, "", "added: cleared");
    }
}
