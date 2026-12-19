//! Starts asked by an agent (the dispatcher's `AgentEvent::StartTaskRequest`, handed over by the
//! `dispatch` slice as `Event::StartTaskByAgent`): the same start as the tab's Start (same plan,
//! same worktree creation, same recipe consent, same links), without any dialog. Whatever would
//! need the user refuses the start instead of asking, with a typed reason the dispatcher can put in
//! words: no task command (`NoTaskCommand`), a folder outside git (`NotAGitRepo`), a branch checked
//! out again (`BranchExists`), a dependency not finished or a task started before
//! (`NotStartable`), the rest (no folder, a read-only list, the shell, an older agent, a command
//! refused, the main checkout as the task's worktree: `NeedsPerson`). The card opens behind
//! (`TaskCard::by_agent`): never the keyboard, the view, the open project nor full screen. One
//! start per task at a time; each answered once (`Event::AgentStartAnswered`), `Started` once its
//! card really exists, `Failed` with its reason in words (a toast says it). Turning "Let agents
//! start tasks" off refuses the starts not launched yet.

use std::time::{Duration, Instant};

use protocol::{Author, Problem, SESSION_PREFIX, StartRefusal, StartTaskOutcome, TaskOp};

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
/// given up: refused, the start itself goes on. Shorter than the agent's own wait
/// (`START_ANSWER_LIMIT_SECS`), so that this answer comes first.
const OPEN_LIMIT: Duration = Duration::from_secs(protocol::dispatch::START_OPEN_LIMIT_SECS);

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
        Blocked::NoFolder | Blocked::AgentTooOld | Blocked::ReadOnly | Blocked::Shell => StartRefusal::NeedsPerson,
    }
}

/// A worktree's problem as told to the agent: what the person must settle, else a failure (its
/// reason in words).
pub fn problem_refusal(problem: &Problem) -> (StartRefusal, Option<String>) {
    match problem {
        Problem::NotAGitRepo => (StartRefusal::NotAGitRepo, None),
        Problem::BranchExists { .. } | Problem::BranchCheckedOut { .. } => (StartRefusal::BranchExists, None),
        other => (StartRefusal::Failed, Some(t().problem(other))),
    }
}

/// A task named by an agent: its reference (with or without `#`) or its id.
pub fn names(task: &protocol::Task, wanted: &str) -> bool {
    let wanted = wanted.trim().trim_start_matches('#');
    !wanted.is_empty() && (task.reference == wanted || task.id == wanted)
}

fn answer(out: &mut Vec<Event>, request: &str, project: &str, title: Option<String>, outcome: StartTaskOutcome, why: Option<String>) {
    out.push(Event::AgentStartAnswered { request: request.to_string(), project: project.to_string(), title, outcome, why });
}

fn refused(reason: StartRefusal) -> StartTaskOutcome {
    StartTaskOutcome::Refused { reason }
}

impl Tasks {
    /// An agent asks to start `task` of the group `project`.
    pub(super) fn start_by_agent(&mut self, world: &World, request: &str, project: &str, task: &str, requested_by: Option<&str>, out: &mut Vec<Event>) {
        let no = |out: &mut Vec<Event>, title: Option<String>, reason| answer(out, request, project, title, refused(reason), None);
        let Some(group) = world.project(project) else { return no(out, None, StartRefusal::UnknownProject) };
        // Its list is not read yet: soon.
        let Some(board) = self.boards.get(project) else { return no(out, None, StartRefusal::AppBusy) };
        let Some(found) = board.list.as_ref().and_then(|l| l.tasks.iter().find(|t| t.removed.is_none() && names(t, task))).cloned() else {
            return no(out, None, StartRefusal::UnknownTask);
        };
        let title = Some(start::one_line(&found.title));
        let busy = self.agent_starts.contains_key(&found.id) || self.starts.contains_key(&found.id) || self.starter.as_ref().is_some_and(|s| s.task == found.id);
        if busy {
            return no(out, title, StartRefusal::AppBusy);
        }
        // Started before (it has a terminal): resuming it is the person's call.
        if found.session.is_some() || !matches!(start::row_action(&found, world), RowAction::Start | RowAction::Resume) {
            return no(out, title, StartRefusal::NotStartable);
        }
        if let Some(blocked) = self.start_blocked(world, project, &found.id) {
            return no(out, title, refusal_of(&blocked));
        }
        if start::task_template(group).is_none() {
            return no(out, title, StartRefusal::NoTaskCommand);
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
        let failed = |why: &str| (refused(StartRefusal::Failed), Some(why.to_string()));
        if a.card.is_some() {
            if now.duration_since(a.since) >= OPEN_LIMIT {
                let (outcome, why) = failed(t().dispatch_why_open_late);
                answer(out, &a.request, &a.project, Some(a.title), outcome, why);
            } else {
                self.agent_starts.insert(task.to_string(), a);
            }
            return;
        }
        // Turned off meanwhile: what is not launched yet does not go.
        if !world.settings.agents_start_tasks {
            return answer(out, &a.request, &a.project, Some(a.title), refused(StartRefusal::Disabled), None);
        }
        let found = self.boards.get(&a.project).and_then(|b| b.list.as_ref()).and_then(|l| find(&l.tasks, task)).filter(|t| t.removed.is_none()).cloned();
        let (Some(project), Some(found)) = (world.project(&a.project).cloned(), found) else {
            return answer(out, &a.request, &a.project, Some(a.title), refused(StartRefusal::UnknownTask), None);
        };
        let before = a.starter.folder_choice.clone();
        let mut p = self.prepare(&mut a.starter, &project, &found, out, now);
        // The folder was taken: the free one is asked for at once.
        if a.starter.folder_choice != before {
            p = self.prepare(&mut a.starter, &project, &found, out, now);
        }
        // Never the person's main checkout, even when the task names it as its worktree.
        let main_checkout = match &p.target {
            Target::Reuse { path, .. } => self.repos.get(&project.id).and_then(|r| r.as_ref()).is_some_and(|l| l.worktrees.iter().any(|w| w.main && start::same_path(&w.path, path))),
            _ => false,
        };
        let problem = p.plan.as_ref().and_then(|plan| plan.problems.iter().find(|q| !matches!(q, Problem::DestinationExists { .. }) || plan.free_folder.is_none()));
        let outcome = if p.template.is_none() {
            Some((refused(StartRefusal::NoTaskCommand), None))
        } else if p.target == Target::Plain {
            Some((refused(StartRefusal::NotAGitRepo), None))
        } else if matches!(p.branch, Some(Branch::Existing { .. })) {
            Some((refused(StartRefusal::BranchExists), None))
        } else if !p.waits.is_empty() {
            Some((refused(StartRefusal::NotStartable), None))
        } else if main_checkout || matches!(p.branch, Some(Branch::NoBase)) {
            Some((refused(StartRefusal::NeedsPerson), None))
        } else if let Some(problem) = problem {
            let (reason, why) = problem_refusal(problem);
            Some((refused(reason), why))
        } else if p.refused() {
            // A task command tcanvas refuses.
            Some((refused(StartRefusal::NeedsPerson), None))
        } else if p.ready() {
            match self.launch(&a.starter, &project, &found, &p, true, out) {
                Some(card) => {
                    a.card = Some(card);
                    None
                }
                None => Some((refused(StartRefusal::AppBusy), None)),
            }
        } else if now.duration_since(a.since) >= PLAN_LIMIT {
            Some(failed(t().dispatch_why_plan_late))
        } else {
            None
        };
        match outcome {
            Some((outcome, why)) => answer(out, &a.request, &a.project, Some(a.title), outcome, why),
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

    /// A task's card was asked for (`terminal_card` handled it first): the agent's start it was for
    /// is answered (`Started` only when the card really exists), and the task says who started it
    /// (a note).
    pub(super) fn agent_card_opened(&mut self, world: &World, card: &str, out: &mut Vec<Event>) {
        let Some(task) = self.agent_starts.iter().find(|(_, a)| a.card.as_deref() == Some(card)).map(|(task, _)| task.clone()) else { return };
        let a = self.agent_starts.remove(&task).expect("just found");
        if world.card(card).is_none() {
            return answer(out, &a.request, &a.project, Some(a.title), refused(StartRefusal::Failed), Some(t().dispatch_why_no_card.into()));
        }
        let note = TaskOp::AddNote { task: task.clone(), text: (t().dispatch_task_note)(a.requested_by.as_deref()), author: Author::Agent };
        self.send(&a.project, note, None, Pending::Silent, out);
        answer(out, &a.request, &a.project, Some(a.title), StartTaskOutcome::Started { session: format!("{SESSION_PREFIX}{card}") }, None);
    }

    /// The worktree of an agent's start was not created: refused, typed when the person must
    /// settle it, else a failure with its reason. Whether it was one.
    pub(super) fn agent_failed(&mut self, task: &str, problem: &Problem, out: &mut Vec<Event>) -> bool {
        let Some(a) = self.agent_starts.remove(task) else { return false };
        let (reason, why) = problem_refusal(problem);
        answer(out, &a.request, &a.project, Some(a.title), refused(reason), why);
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
        w.settings.agents_start_tasks = true;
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

    fn why(out: &[Event]) -> Option<String> {
        out.iter().find_map(|e| match e {
            Event::AgentStartAnswered { why, .. } => why.clone(),
            _ => None,
        })
    }

    fn planned_spec(out: &[Event]) -> crate::shell::event::TaskWorktreeSpec {
        out.iter()
            .find_map(|e| match e {
                Event::PlanTaskWorktree(s) => Some((**s).clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("planned: {out:?}"))
    }

    fn plan_of(spec: crate::shell::event::TaskWorktreeSpec) -> TaskWorktreePlan {
        TaskWorktreePlan {
            spec,
            branches: vec![LocalBranch { name: "main".into(), checked_out: Some("/home/me/shop".into()) }],
            default_branch: Some("main".into()),
            path: Some("/home/me/wt/x".into()),
            free_folder: None,
            exclude: None,
            problems: vec![],
            recipe: None,
        }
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
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::NoTaskCommand))));
        assert!(!slice.has_dialog() && !slice.starting(), "no dialog for an agent");
    }

    #[test]
    fn what_the_person_must_settle_is_typed() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        // Started before: it has a terminal.
        let mut linked = task("a", "k3f");
        linked.session = Some("tc_old".into());
        let (mut slice, mut w) = ready(vec![linked]);
        assert_eq!(answered(&ask(&mut slice, &mut w, "r", "k3f")), Some(("r".into(), refused(StartRefusal::NotStartable))));
        // The task names the person's main checkout as its worktree: never used.
        let mut main = task("m", "m11");
        main.worktree = Some("/home/me/shop".into());
        let (mut slice, mut w) = ready(vec![main]);
        let out = ask(&mut slice, &mut w, "r", "m11");
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::NeedsPerson))));
        assert!(!out.iter().any(|e| matches!(e, Event::NewTaskCard(_))));
        // A folder outside git.
        let (mut slice, mut w) = ready(vec![task("a", "k3f")]);
        slice.repos.insert("shop".into(), None);
        let out = ask(&mut slice, &mut w, "r", "k3f");
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::NotAGitRepo))));
        // A branch to check out again.
        let mut again = task("a", "k3f");
        again.branch = Some("task/old".into());
        let (mut slice, mut w) = ready(vec![again]);
        let spec = planned_spec(&ask(&mut slice, &mut w, "r", "k3f"));
        let plan = TaskWorktreePlan { branches: vec![LocalBranch { name: "task/old".into(), checked_out: None }], ..plan_of(spec) };
        let mut out = vec![];
        slice.handle(&Event::TaskWorktreePlanned(Box::new(plan)), &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r".into(), refused(StartRefusal::BranchExists))));
    }

    #[test]
    fn turning_the_setting_off_refuses_the_starts_not_launched_yet() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut slice, mut w) = ready(vec![task("a", "k3f")]);
        let out = ask(&mut slice, &mut w, "r1", "k3f");
        assert_eq!(answered(&out), None, "waits for its plan");
        w.settings.agents_start_tasks = false;
        let mut out = vec![];
        slice.agent_tick(&w, &mut out);
        assert_eq!(answered(&out), Some(("r1".into(), refused(StartRefusal::Disabled))));
        assert!(!slice.agent_starting("a"));
    }

    #[test]
    fn started_only_once_the_card_really_exists() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut b = task("b", "b22");
        b.worktree = Some("/home/me/wt/b".into());
        let (mut slice, mut w) = ready(vec![b]);
        let out = ask(&mut slice, &mut w, "r1", "b22");
        let card = out
            .iter()
            .find_map(|e| match e {
                Event::NewTaskCard(c) => Some(c.clone()),
                _ => None,
            })
            .expect("the card asked for");
        // `terminal_card` could not make it (its project went away meanwhile).
        let mut out = vec![];
        slice.handle(&Event::NewTaskCard(card), &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r1".into(), refused(StartRefusal::Failed))));
        assert_eq!(why(&out).as_deref(), Some(t().dispatch_why_no_card));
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
        // `terminal_card` made it first.
        let mut made = crate::shell::world::Card::with_id(card.card.clone(), Some(card.cwd.clone()));
        made.project = Some("shop".into());
        w.cards.push(made);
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
        let problem = protocol::Problem::DirNotFound { path: "/home/me/wt".into() };
        slice.handle(&Event::TaskWorktreeFailed { project: "shop".into(), task: "a".into(), problem: problem.clone() }, &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r1".into(), refused(StartRefusal::Failed))));
        assert_eq!(why(&out), Some(t().problem(&problem)), "the reason, for the toast");
        assert!(!slice.starting() && !slice.has_dialog(), "no start dialog opens for an agent's start");
        // A branch found taken: typed, for the person.
        let spec = planned_spec(&ask(&mut slice, &mut w, "r3", "k3f"));
        let mut out = vec![];
        slice.handle(&Event::TaskWorktreePlanned(Box::new(plan_of(spec))), &mut w, &mut out);
        let mut out = vec![];
        slice.handle(&Event::TaskWorktreeFailed { project: "shop".into(), task: "a".into(), problem: protocol::Problem::BranchExists { branch: "task/x".into() } }, &mut w, &mut out);
        assert_eq!(answered(&out), Some(("r3".into(), refused(StartRefusal::BranchExists))));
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
        assert_eq!(answered(&out), Some(("r2".into(), refused(StartRefusal::NotAGitRepo))));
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
