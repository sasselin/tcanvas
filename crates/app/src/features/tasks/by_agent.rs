//! Starts asked by an agent (the dispatcher's `AgentEvent::StartTaskRequest`, handed over by the
//! `dispatch` slice as `Event::StartTaskByAgent`): the same start as the tab's Start (same plan,
//! same worktree creation, same recipe consent, same links), without any dialog. Whatever would
//! need the user (no task command, a dependency not finished, a branch checked out again, no
//! worktree, a problem in the plan) refuses the start instead of asking. The card opens behind
//! (`TaskCard::by_agent`): never the keyboard, the view, the open project nor full screen. One start
//! per task at a time; each answered once (`Event::AgentStartAnswered`), when the card exists.

use std::time::{Duration, Instant};

use protocol::{Author, SESSION_PREFIX, StartRefusal, StartTaskOutcome, TaskOp};

use super::logic::find;
use super::start::{self, Blocked, Branch, RowAction, Target};
use super::starter::Starter;
use super::{Pending, Tasks};
use crate::shell::event::{Event, TaskWorktreePlan};
use crate::shell::i18n::t;
use crate::shell::world::{CardId, ProjectId, World};

/// A start not launched within this time (its plan never came) is refused.
const PLAN_LIMIT: Duration = Duration::from_secs(60);
/// A start launched whose card did not open within this time (a worktree creation, a recipe) is
/// given up: refused, the start itself goes on.
const OPEN_LIMIT: Duration = Duration::from_secs(15 * 60);

/// A start asked by an agent, until its card opens or it is refused.
pub(super) struct AgentStart {
    request: String,
    project: ProjectId,
    title: String,
    requested_by: Option<String>,
    starter: Starter,
    /// The card opened for it, once launched.
    card: Option<CardId>,
    since: Instant,
}

/// Why a start cannot go now, as told to the agent: what may pass soon (the list being read, the
/// same task already starting) is "busy", the rest needs the user.
pub fn refusal_of(blocked: &Blocked) -> StartRefusal {
    match blocked {
        Blocked::Starting | Blocked::Waiting | Blocked::AgentOffline => StartRefusal::AppBusy,
        Blocked::NoFolder | Blocked::AgentTooOld | Blocked::ReadOnly | Blocked::Shell => StartRefusal::NotStartable,
    }
}

/// A task named by an agent: its reference (with or without `#`) or its id.
pub fn names(task: &protocol::Task, wanted: &str) -> bool {
    let wanted = wanted.trim().trim_start_matches('#');
    !wanted.is_empty() && (task.reference == wanted || task.id == wanted)
}

fn answer(out: &mut Vec<Event>, request: &str, project: &str, title: Option<String>, outcome: StartTaskOutcome) {
    out.push(Event::AgentStartAnswered { request: request.to_string(), project: project.to_string(), title, outcome });
}

fn refused(reason: StartRefusal) -> StartTaskOutcome {
    StartTaskOutcome::Refused { reason }
}

impl Tasks {
    /// An agent asks to start `task` of the group `project`.
    pub(super) fn start_by_agent(&mut self, world: &World, request: &str, project: &str, task: &str, requested_by: Option<&str>, out: &mut Vec<Event>) {
        let Some(group) = world.project(project) else {
            return answer(out, request, project, None, refused(StartRefusal::UnknownProject));
        };
        // Its list is not read yet: soon.
        let Some(board) = self.boards.get(project) else {
            return answer(out, request, project, None, refused(StartRefusal::AppBusy));
        };
        let Some(found) = board.list.as_ref().and_then(|l| l.tasks.iter().find(|t| t.removed.is_none() && names(t, task))).cloned() else {
            return answer(out, request, project, None, refused(StartRefusal::UnknownTask));
        };
        let title = Some(start::one_line(&found.title));
        let busy = self.agent_starts.contains_key(&found.id) || self.starts.contains_key(&found.id) || self.starter.as_ref().is_some_and(|s| s.task == found.id);
        if busy {
            return answer(out, request, project, title, refused(StartRefusal::AppBusy));
        }
        if !matches!(start::row_action(&found, world), RowAction::Start | RowAction::Resume) {
            return answer(out, request, project, title, refused(StartRefusal::NotStartable));
        }
        if let Some(blocked) = self.start_blocked(world, project, &found.id) {
            return answer(out, request, project, title, refused(refusal_of(&blocked)));
        }
        if start::task_template(group).is_none() {
            return answer(out, request, project, title, refused(StartRefusal::NotStartable));
        }
        let starter = Starter::new(project.to_string(), found.id.clone(), false, group.task_settings.clone());
        let start = AgentStart {
            request: request.to_string(),
            project: project.to_string(),
            title: start::one_line(&found.title),
            requested_by: requested_by.map(String::from),
            starter,
            card: None,
            since: Instant::now(),
        };
        self.agent_starts.insert(found.id.clone(), start);
        self.agent_step(world, &found.id, out);
    }

    /// Moves an agent's start on with what is known now: launched once ready, refused when it
    /// would need the user, given up when too long.
    pub(super) fn agent_step(&mut self, world: &World, task: &str, out: &mut Vec<Event>) {
        let Some(mut a) = self.agent_starts.remove(task) else { return };
        let now = Instant::now();
        if a.card.is_some() {
            if now.duration_since(a.since) >= OPEN_LIMIT {
                answer(out, &a.request, &a.project, Some(a.title), refused(StartRefusal::Failed));
            } else {
                self.agent_starts.insert(task.to_string(), a);
            }
            return;
        }
        let found = self.boards.get(&a.project).and_then(|b| b.list.as_ref()).and_then(|l| find(&l.tasks, task)).filter(|t| t.removed.is_none()).cloned();
        let (Some(project), Some(found)) = (world.project(&a.project).cloned(), found) else {
            return answer(out, &a.request, &a.project, Some(a.title), refused(StartRefusal::UnknownTask));
        };
        let before = a.starter.folder_choice.clone();
        let mut p = self.prepare(&mut a.starter, &project, &found, out, now);
        // The folder was taken: the free one is asked for at once.
        if a.starter.folder_choice != before {
            p = self.prepare(&mut a.starter, &project, &found, out, now);
        }
        let needs_user = !p.waits.is_empty() || p.target == Target::Plain || matches!(p.branch, Some(Branch::Existing { .. }));
        let failed = matches!(p.branch, Some(Branch::NoBase)) || p.plan.as_ref().is_some_and(|plan| !plan.problems.is_empty());
        let outcome = if failed {
            Some(refused(StartRefusal::Failed))
        } else if needs_user || p.refused() || p.template.is_none() {
            Some(refused(StartRefusal::NotStartable))
        } else if p.ready() {
            match self.launch(&a.starter, &project, &found, &p, true, out) {
                Some(card) => {
                    a.card = Some(card);
                    None
                }
                None => Some(refused(StartRefusal::AppBusy)),
            }
        } else if now.duration_since(a.since) >= PLAN_LIMIT {
            Some(refused(StartRefusal::Failed))
        } else {
            None
        };
        match outcome {
            Some(outcome) => answer(out, &a.request, &a.project, Some(a.title), outcome),
            None => {
                self.agent_starts.insert(task.to_string(), a);
            }
        }
    }

    /// The `worktrees` slice's plan for an agent's start.
    pub(super) fn agent_planned(&mut self, world: &World, plan: &TaskWorktreePlan, out: &mut Vec<Event>) {
        let Some(a) = self.agent_starts.get_mut(&plan.spec.task).filter(|a| a.card.is_none()) else { return };
        a.starter.planned = Some(plan.clone());
        self.agent_step(world, &plan.spec.task.clone(), out);
    }

    /// Every frame: plans asked again when left unanswered, starts that took too long given up.
    pub(super) fn agent_tick(&mut self, world: &World, out: &mut Vec<Event>) {
        let tasks: Vec<String> = self.agent_starts.keys().cloned().collect();
        for task in tasks {
            self.agent_step(world, &task, out);
        }
    }

    /// A task's card opened: the agent's start it was for is answered, and the task says who
    /// started it (a note).
    pub(super) fn agent_card_opened(&mut self, card: &str, out: &mut Vec<Event>) {
        let Some(task) = self.agent_starts.iter().find(|(_, a)| a.card.as_deref() == Some(card)).map(|(task, _)| task.clone()) else { return };
        let a = self.agent_starts.remove(&task).expect("just found");
        let note = TaskOp::AddNote { task: task.clone(), text: (t().dispatch_task_note)(a.requested_by.as_deref()), author: Author::Agent };
        self.send(&a.project, note, None, Pending::Silent, out);
        answer(out, &a.request, &a.project, Some(a.title), StartTaskOutcome::Started { session: format!("{SESSION_PREFIX}{card}") });
    }

    /// The worktree of an agent's start was not created: refused. Whether it was one.
    pub(super) fn agent_failed(&mut self, task: &str, out: &mut Vec<Event>) -> bool {
        let Some(a) = self.agent_starts.remove(task) else { return false };
        answer(out, &a.request, &a.project, Some(a.title), refused(StartRefusal::Failed));
        true
    }

    /// Whether an agent's start of this task is under way.
    pub fn agent_starting(&self, task: &str) -> bool {
        self.agent_starts.contains_key(task)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::{CommandTemplate, Project};
    use protocol::{AgentEvent, Extra, LocalBranch, Priority, Task, TaskBoard, TaskList, TaskStatus, Worktree, WorktreeList};

    fn world() -> World {
        let mut w = World::default();
        let id = w.new_project("shop".into());
        let p: &mut Project = w.projects.iter_mut().find(|p| p.id == id).unwrap();
        p.id = "shop".into();
        p.cwd = Some("/home/me/shop".into());
        p.templates.push(CommandTemplate { name: "Claude".into(), command: "claude \"$TCANVAS_TASK\"".into(), task: true });
        w
    }

    fn hello() -> Event {
        Event::Agent(AgentEvent::Hello {
            version: "x".into(),
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks: None,
            task_links: true,
            shell: None,
            worktree_refresh: true,
            review: true,
            merge: true,
            usage: false,
            activity: false,
            hooks_outdated: false,
            dispatch: true,
        })
    }

    fn task(id: &str, reference: &str) -> Task {
        Task {
            id: id.into(),
            reference: reference.into(),
            title: format!("Task {id}"),
            description: String::new(),
            status: TaskStatus::Todo,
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

    fn wt(path: &str, branch: &str, main: bool) -> Worktree {
        Worktree {
            path: path.into(),
            head: Some("h".into()),
            branch: Some(branch.into()),
            detached: false,
            main,
            bare: false,
            locked: false,
            lock_reason: None,
            prunable: false,
            dirty: Some(false),
            ahead: Some(0),
            behind: Some(0),
            merged: None,
            last_commit: None,
            branch_deletable: false,
            reflog_commits: false,
            new_branch: false,
            status_mark: None,
        }
    }

    /// Tasks knowing the group `shop`, its list (`tasks`) and its repository (the main checkout and
    /// one task worktree).
    fn ready(tasks: Vec<Task>) -> (Tasks, World) {
        let mut slice = Tasks::default();
        let mut w = world();
        slice.handle(&hello(), &mut w, &mut vec![]);
        let list = TaskList { tasks, ..TaskList::empty("/home/me/shop") };
        let board = TaskBoard { key: "shop".into(), list: Some(list), read_only: false, problem: None, found: vec![] };
        slice.handle(&Event::Agent(AgentEvent::Tasks(Box::new(board))), &mut w, &mut vec![]);
        let repo = WorktreeList {
            key: "shop".into(),
            repo: Some("/home/me/shop".into()),
            default_branch: Some("main".into()),
            worktrees: vec![wt("/home/me/shop", "main", true), wt("/home/me/wt/b", "task/b", false)],
            merged_branches: vec![],
        };
        slice.handle(&Event::Agent(AgentEvent::Worktrees(repo)), &mut w, &mut vec![]);
        (slice, w)
    }

    fn ask(slice: &mut Tasks, w: &mut World, request: &str, task: &str) -> Vec<Event> {
        let mut out = vec![];
        let ev = Event::StartTaskByAgent { request: request.into(), project: "shop".into(), task: task.into(), requested_by: Some("dispatcher".into()) };
        slice.handle(&ev, w, &mut out);
        out
    }

    fn answered(out: &[Event]) -> Option<(String, StartTaskOutcome)> {
        out.iter().find_map(|e| match e {
            Event::AgentStartAnswered { request, outcome, .. } => Some((request.clone(), outcome.clone())),
            _ => None,
        })
    }

    #[test]
    fn unknown_projects_and_tasks_are_refused() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut slice, mut w) = ready(vec![task("a", "k3f")]);
        let mut out = vec![];
        slice.handle(&Event::StartTaskByAgent { request: "r".into(), project: "nope".into(), task: "k3f".into(), requested_by: None }, &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::UnknownProject))));
        let out = ask(&mut slice, &mut w, "r", "zzz");
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::UnknownTask))));
        // A finished task: not to be started.
        let mut done = task("d", "d00");
        done.status = TaskStatus::Done;
        let (mut slice, mut w) = ready(vec![done]);
        let out = ask(&mut slice, &mut w, "r", "#d00");
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::NotStartable))));
    }

    #[test]
    fn a_group_without_task_command_is_not_startable_by_an_agent() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut slice, mut w) = ready(vec![task("a", "k3f")]);
        w.projects[0].templates.clear();
        let out = ask(&mut slice, &mut w, "r", "k3f");
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::NotStartable))));
        assert!(!slice.has_dialog() && !slice.starting(), "no dialog for an agent");
    }

    #[test]
    fn a_task_with_its_worktree_opens_its_card_behind_and_answers_started() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut b = task("b", "b22");
        b.worktree = Some("/home/me/wt/b".into());
        b.branch = Some("task/b".into());
        let (mut slice, mut w) = ready(vec![b]);
        let out = ask(&mut slice, &mut w, "r1", "#b22");
        assert_eq!(answered(&out), None, "answered once the card exists");
        let card = out
            .iter()
            .find_map(|e| match e {
                Event::NewTaskCard(c) => Some(c.clone()),
                _ => None,
            })
            .expect("the card opens at once");
        assert!(card.by_agent && card.cwd == "/home/me/wt/b");
        assert!(!slice.has_dialog());
        // Asked again meanwhile: one start per task.
        let again = ask(&mut slice, &mut w, "r2", "b22");
        assert_eq!(answered(&again), Some(("r2".into(), refused(StartRefusal::AppBusy))));
        let mut out = vec![];
        slice.handle(&Event::NewTaskCard(card.clone()), &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r1".into(), StartTaskOutcome::Started { session: format!("{SESSION_PREFIX}{}", card.card) })));
        let note = out.iter().any(|e| matches!(e, Event::ToAgent(protocol::AgentCmd::EditTasks { op: TaskOp::AddNote { author: Author::Agent, text, .. }, .. }) if text.contains("dispatcher")));
        assert!(note, "the task says who started it: {out:?}");
        assert!(!slice.agent_starting("b"));
        // The same card again: answered once only.
        let mut out = vec![];
        slice.handle(&Event::NewTaskCard(card), &mut w, &mut out);
        assert_eq!(answered(&out), None);
    }

    #[test]
    fn a_new_worktree_is_planned_created_and_its_failure_refused_without_a_dialog() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut slice, mut w) = ready(vec![task("a", "k3f")]);
        let out = ask(&mut slice, &mut w, "r1", "k3f");
        assert_eq!(answered(&out), None);
        let spec = out
            .iter()
            .find_map(|e| match e {
                Event::PlanTaskWorktree(s) => Some((**s).clone()),
                _ => None,
            })
            .expect("planned");
        let plan = TaskWorktreePlan {
            spec: spec.clone(),
            branches: vec![LocalBranch { name: "main".into(), checked_out: Some("/home/me/shop".into()) }],
            default_branch: Some("main".into()),
            path: Some("/home/me/wt/x".into()),
            free_folder: None,
            exclude: None,
            problems: vec![],
            recipe: None,
        };
        let mut out = vec![];
        slice.handle(&Event::TaskWorktreePlanned(Box::new(plan.clone())), &mut w, &mut out);
        let order = out
            .iter()
            .find_map(|e| match e {
                Event::CreateTaskWorktree(o) => Some(o.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("created: {out:?}"));
        assert!(order.card.by_agent && !order.run_setup);
        let mut out = vec![];
        slice.handle(&Event::TaskWorktreeFailed { project: "shop".into(), task: "a".into(), problem: protocol::Problem::NotAGitRepo }, &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r1".into(), refused(StartRefusal::Failed))));
        assert!(!slice.starting() && !slice.has_dialog(), "no start dialog opens for an agent's start");
        // A plan with a problem: refused at once.
        let out = ask(&mut slice, &mut w, "r2", "k3f");
        let spec = out
            .iter()
            .find_map(|e| match e {
                Event::PlanTaskWorktree(s) => Some((**s).clone()),
                _ => None,
            })
            .expect("planned again");
        let bad = TaskWorktreePlan { spec, problems: vec![protocol::Problem::NotAGitRepo], ..plan };
        let mut out = vec![];
        slice.handle(&Event::TaskWorktreePlanned(Box::new(bad)), &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r2".into(), refused(StartRefusal::Failed))));
    }

    #[test]
    fn a_new_agent_forgets_the_starts_in_flight() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut slice, mut w) = ready(vec![task("a", "k3f")]);
        ask(&mut slice, &mut w, "r1", "k3f");
        assert!(slice.agent_starting("a"));
        slice.handle(&Event::AgentLost, &mut w, &mut vec![]);
        assert!(!slice.agent_starting("a"));
    }
}
