//! The dispatcher (#117): one coding agent that knows every project and starts tasks in them.
//!
//! This slice tells the agent the app's projects and their folders (`AgentCmd::SetProjects`: on
//! every `Hello` that says `dispatch`, then whenever they change, held a moment so that a burst of
//! changes goes as one). A start asked by an agent (`AgentEvent::StartTaskRequest`) is refused here
//! when the setting "Let agents start tasks" is off (`Disabled`, its default), when it does not
//! come from a terminal of the dispatcher's project (`NotDispatcher`: `requested_by` must be the
//! tmux session of one of its cards), when the project is unknown, or when `MAX_STARTS` were
//! accepted (or are under way) in the last hour; otherwise the `tasks` slice runs it
//! (`Event::StartTaskByAgent`) and says what became of it (`Event::AgentStartAnswered`), which goes
//! back to the agent, with a toast when it started or failed.
//!
//! "New dispatcher" (Settings > General) makes the dispatcher's project once: the agent makes its
//! folder and installs the dispatcher in it (`AgentCmd::EnsureDispatcherFolder`); once it says so,
//! a project named "Dispatcher" opens on it with a terminal running Claude Code, and the settings
//! remember it (`Settings::dispatcher`, by id) and turn "Let agents start tasks" on. When it
//! exists, the button goes to it.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, ProjectEntry, SESSION_PREFIX, StartRefusal, StartTaskOutcome, WorktreeList};

use crate::features::settings::Settings;

use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::world::{Project, ProjectId, World};

/// Where the dispatcher lives in WSL (the agent reads `~/` as its home).
pub const DISPATCHER_FOLDER: &str = "~/tcanvas-dispatcher";
/// What the dispatcher's terminal runs (its folder is ready: the agent installed it there).
pub const DISPATCHER_COMMAND: &str = "claude";
/// A change of the projects is sent once nothing changed for this long.
pub const SETTLE: Duration = Duration::from_millis(500);
/// At most this many starts asked by agents accepted (or under way) in `WINDOW`.
pub const MAX_STARTS: usize = 12;
pub const WINDOW: Duration = Duration::from_secs(3600);

/// The projects as the agent shows them: each with its folder, then its repository's main checkout
/// and its worktrees (those with a folder), once each, in that order.
pub fn entries(projects: &[Project], worktrees: &BTreeMap<ProjectId, Vec<String>>) -> Vec<ProjectEntry> {
    projects
        .iter()
        .map(|p| {
            let mut folders: Vec<String> = Vec::new();
            for f in p.cwd.iter().chain(worktrees.get(&p.id).into_iter().flatten()) {
                let f = f.trim();
                if !f.is_empty() && !folders.iter().any(|g| same_folder(g, f)) {
                    folders.push(f.to_string());
                }
            }
            ProjectEntry { id: p.id.clone(), name: p.name.clone(), folders }
        })
        .collect()
}

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The folders of a repository's list: the main checkout, then every worktree with a folder.
pub fn list_folders(list: &WorktreeList) -> Vec<String> {
    let mut folders: Vec<String> = list.repo.iter().cloned().collect();
    folders.extend(list.worktrees.iter().filter(|w| !w.bare && !w.prunable).map(|w| w.path.clone()));
    folders
}

/// The dispatcher's project: the one "New dispatcher" made (`Settings::dispatcher`), while it
/// exists.
pub fn dispatcher_project(world: &World) -> Option<&Project> {
    world.settings.dispatcher.as_deref().and_then(|id| world.project(id))
}

/// Whether a start asked from the tmux session `requested_by` comes from a terminal of the
/// dispatcher's project.
pub fn from_dispatcher(world: &World, requested_by: Option<&str>) -> bool {
    let Some(dispatcher) = dispatcher_project(world) else { return false };
    let card = requested_by.and_then(|s| s.strip_prefix(SESSION_PREFIX)).and_then(|id| world.card(id));
    card.is_some_and(|c| c.project.as_deref() == Some(dispatcher.id.as_str()))
}

/// Who asked for a start, as a toast says it: the dispatcher, else the terminal's title and its
/// project.
pub fn requester(world: &World, requested_by: Option<&str>) -> Option<String> {
    if from_dispatcher(world, requested_by) {
        return None;
    }
    let card = requested_by.and_then(|s| s.strip_prefix(SESSION_PREFIX)).and_then(|id| world.card(id))?;
    let project = card.project.as_deref().and_then(|p| world.project(p)).map(|p| p.name.clone());
    Some(match project {
        Some(project) => format!("{} ({project})", card.title()),
        None => card.title(),
    })
}

/// What to send the agent, held until the projects settle: a change replaces the one waiting and
/// starts the wait over; nothing is sent when it comes back to what the agent has.
#[derive(Default, Debug)]
pub struct Settle {
    /// What the agent was last sent (`None`: nothing yet, or another agent since).
    pub sent: Option<Vec<ProjectEntry>>,
    waiting: Option<(Vec<ProjectEntry>, Instant)>,
}

impl Settle {
    /// The projects now: what to send, if it is time.
    pub fn offer(&mut self, now_entries: Vec<ProjectEntry>, now: Instant) -> Option<Vec<ProjectEntry>> {
        if self.sent.as_ref() == Some(&now_entries) {
            self.waiting = None;
            return None;
        }
        match &self.waiting {
            Some((w, _)) if *w == now_entries => {}
            _ => self.waiting = Some((now_entries, now)),
        }
        let (entries, since) = self.waiting.as_ref().expect("just set");
        if now.duration_since(*since) < SETTLE {
            return None;
        }
        let entries = entries.clone();
        self.waiting = None;
        self.sent = Some(entries.clone());
        Some(entries)
    }

    /// Something waits to be sent.
    pub fn waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Sent at once (a new agent).
    pub fn sent_now(&mut self, entries: Vec<ProjectEntry>) {
        self.waiting = None;
        self.sent = Some(entries);
    }
}

/// Starts accepted lately, for the limit: a refused one does not count.
#[derive(Default, Debug)]
pub struct Limit {
    accepted: VecDeque<Instant>,
}

impl Limit {
    /// Whether one more start may go now, with `under_way` starts not answered yet.
    pub fn allows(&mut self, now: Instant, under_way: usize) -> bool {
        while self.accepted.front().is_some_and(|at| now.duration_since(*at) >= WINDOW) {
            self.accepted.pop_front();
        }
        self.accepted.len() + under_way < MAX_STARTS
    }

    /// A start went through.
    pub fn accepted(&mut self, now: Instant) {
        self.accepted.push_back(now);
    }
}

/// A start handed to the `tasks` slice, until it is answered.
#[derive(Debug)]
struct UnderWay {
    requested_by: Option<String>,
}

#[derive(Default)]
pub struct Dispatch {
    /// The agent takes `SetProjects` and asks for starts.
    capable: bool,
    settle: Settle,
    /// Each group's repository folders, as the agent listed them.
    worktrees: BTreeMap<ProjectId, Vec<String>>,
    /// What the projects were last computed from: (`World::revision`, number of projects, worktree
    /// lists received).
    seen: Option<(u64, usize, u64)>,
    lists: u64,
    limit: Limit,
    /// Starts handed to `tasks`, by request id.
    under_way: HashMap<String, UnderWay>,
    /// "New dispatcher" waits for its folder.
    making: bool,
}

impl Dispatch {
    /// Every frame: the projects sent once they settle.
    pub fn poll(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        if !self.capable {
            return;
        }
        let mark = (world.revision, world.projects.len(), self.lists);
        if self.seen == Some(mark) && !self.settle.waiting() {
            return;
        }
        self.seen = Some(mark);
        if let Some(projects) = self.settle.offer(entries(&world.projects, &self.worktrees), Instant::now()) {
            events.push(Event::ToAgent(AgentCmd::SetProjects { projects }));
        }
        if self.settle.waiting() {
            ctx.request_repaint_after(SETTLE);
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::Agent(AgentEvent::Hello { dispatch, .. }) => {
                (self.capable, self.making, self.settle) = (*dispatch, false, Settle::default());
                if *dispatch {
                    let projects = entries(&world.projects, &self.worktrees);
                    self.settle.sent_now(projects.clone());
                    out.push(Event::ToAgent(AgentCmd::SetProjects { projects }));
                }
            }
            Event::AgentLost => {
                (self.capable, self.making, self.settle) = (false, false, Settle::default());
                self.under_way.clear();
            }
            Event::Agent(AgentEvent::Worktrees(list)) => {
                let folders = list_folders(list);
                if self.worktrees.get(&list.key) != Some(&folders) {
                    self.worktrees.insert(list.key.clone(), folders);
                    self.lists += 1;
                }
            }
            Event::SetProjectCwd(id, _) | Event::RemoveProject(id) => {
                if self.worktrees.remove(id).is_some() {
                    self.lists += 1;
                }
            }
            Event::Agent(AgentEvent::StartTaskRequest { id, project, task, requested_by }) => {
                let refuse = |reason| Event::ToAgent(AgentCmd::StartTaskAnswer { id: id.clone(), outcome: StartTaskOutcome::Refused { reason } });
                if !world.settings.agents_start_tasks {
                    out.push(refuse(StartRefusal::Disabled));
                } else if !from_dispatcher(world, requested_by.as_deref()) {
                    out.push(refuse(StartRefusal::NotDispatcher));
                } else if world.project(project).is_none() {
                    out.push(refuse(StartRefusal::UnknownProject));
                } else if self.under_way.contains_key(id) || !self.limit.allows(Instant::now(), self.under_way.len()) {
                    out.push(refuse(StartRefusal::RateLimited));
                } else {
                    self.under_way.insert(id.clone(), UnderWay { requested_by: requested_by.clone() });
                    out.push(Event::StartTaskByAgent { request: id.clone(), project: project.clone(), task: task.clone(), requested_by: requested_by.clone() });
                }
            }
            Event::AgentStartAnswered { request, project, title, outcome, why } => {
                let asked = self.under_way.remove(request);
                let title = title.as_deref().unwrap_or_default();
                let group = world.project(project).map(|g| g.name.clone()).unwrap_or_else(|| project.clone());
                match outcome {
                    StartTaskOutcome::Started { .. } => {
                        self.limit.accepted(Instant::now());
                        let body = match requester(world, asked.and_then(|a| a.requested_by).as_deref()) {
                            None => (t().dispatch_started)(title, &group),
                            Some(by) => (t().dispatch_started_by)(&by, title, &group),
                        };
                        out.push(Event::GroupNotice { project: project.clone(), title: t().dispatch_started_title.into(), body });
                    }
                    StartTaskOutcome::Refused { reason: StartRefusal::Failed } => {
                        let why = why.as_deref().unwrap_or_default();
                        out.push(Event::GroupNotice { project: project.clone(), title: t().dispatch_failed_title.into(), body: (t().dispatch_failed)(title, &group, why) });
                    }
                    StartTaskOutcome::Refused { .. } => {}
                }
                out.push(Event::ToAgent(AgentCmd::StartTaskAnswer { id: request.clone(), outcome: outcome.clone() }));
            }
            Event::NewDispatcher => {
                if let Some(p) = dispatcher_project(world) {
                    let id = p.id.clone();
                    let empty = p.tiles.is_empty();
                    out.push(Event::EnterSpace(id.clone()));
                    // Its terminal was closed: Claude Code again (the dispatcher is installed).
                    if empty {
                        out.push(Event::NewCard { project: Some(id), command: Some(DISPATCHER_COMMAND.into()), setup: None, cwd: None });
                    }
                } else if !self.capable {
                    out.push(Event::Inform { title: t().dispatch_title.into(), body: t().dispatch_agent_needed.into() });
                } else if !self.making {
                    self.making = true;
                    out.push(Event::ToAgent(AgentCmd::EnsureDispatcherFolder { path: DISPATCHER_FOLDER.into() }));
                }
            }
            Event::Agent(AgentEvent::DispatcherFolderReady { path, ok }) if self.making => {
                self.making = false;
                if !*ok {
                    out.push(Event::Inform { title: t().dispatch_title.into(), body: (t().dispatch_folder_failed)(path) });
                    return;
                }
                // Made meanwhile (another click went through): it is the one.
                if let Some(p) = dispatcher_project(world) {
                    out.push(Event::EnterSpace(p.id.clone()));
                    return;
                }
                let id = world.new_project(t().dispatch_project_name.into());
                out.push(Event::SetProjectCwd(id.clone(), Some(path.clone())));
                // Remembered by id; its terminals may now start tasks.
                out.push(Event::SetSettings(Settings { dispatcher: Some(id.clone()), agents_start_tasks: true, ..world.settings.clone() }));
                out.push(Event::EnterSpace(id.clone()));
                // The agent installed the dispatcher in its folder: Claude Code at once.
                out.push(Event::NewCard { project: Some(id), command: Some(DISPATCHER_COMMAND.into()), setup: None, cwd: None });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n::{self, Lang};

    fn project(id: &str, cwd: Option<&str>) -> Project {
        let mut w = World::default();
        w.new_project(id.into());
        let mut p = w.projects.remove(0);
        p.id = id.into();
        p.cwd = cwd.map(String::from);
        p
    }

    fn world_with(projects: Vec<Project>) -> World {
        let mut w = World::default();
        w.projects = projects;
        w
    }

    fn capable(d: &mut Dispatch, w: &mut World) -> Vec<Event> {
        let mut out = Vec::new();
        d.handle(&hello(true), w, &mut out);
        out
    }

    fn hello(dispatch: bool) -> Event {
        Event::Agent(AgentEvent::Hello {
            version: "1".into(),
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks: None,
            task_links: true,
            shell: None,
            worktree_refresh: true,
            review: true,
            merge: true,
            usage: true,
            activity: true,
            hooks_outdated: false,
            dispatch,
        })
    }

    fn request(id: &str, project: &str) -> Event {
        asked_by(id, project, Some("tc_d1"))
    }

    fn asked_by(id: &str, project: &str, by: Option<&str>) -> Event {
        Event::Agent(AgentEvent::StartTaskRequest { id: id.into(), project: project.into(), task: "3".into(), requested_by: by.map(String::from) })
    }

    fn refusal(out: &[Event]) -> Option<StartRefusal> {
        out.iter().find_map(|e| match e {
            Event::ToAgent(AgentCmd::StartTaskAnswer { outcome: StartTaskOutcome::Refused { reason }, .. }) => Some(*reason),
            _ => None,
        })
    }

    fn card(w: &mut World, id: &str, project: &str, name: &str) {
        let mut c = crate::shell::world::Card::with_id(id.into(), None);
        c.project = Some(project.into());
        c.name = Some(name.into());
        w.cards.push(c);
    }

    /// A world with the project `web` and the dispatcher's project `disp`, whose terminal is
    /// `tc_d1`, starts by agents on; `tc_w1` is a terminal of `web`.
    fn with_dispatcher() -> World {
        let mut w = world_with(vec![project("web", Some("~/web")), project("disp", Some("/home/me/tcanvas-dispatcher"))]);
        w.settings.dispatcher = Some("disp".into());
        w.settings.agents_start_tasks = true;
        card(&mut w, "d1", "disp", "claude");
        card(&mut w, "w1", "web", "vim");
        w
    }

    fn answered(request: &str, title: Option<&str>, outcome: StartTaskOutcome, why: Option<&str>) -> Event {
        Event::AgentStartAnswered { request: request.into(), project: "web".into(), title: title.map(String::from), outcome, why: why.map(String::from) }
    }

    #[test]
    fn entries_list_each_folder_once() {
        let projects = vec![project("web", Some("/home/me/web/")), project("notes", None)];
        let mut worktrees = BTreeMap::new();
        worktrees.insert("web".to_string(), vec!["/home/me/web".to_string(), "/home/me/web-wt/fix".to_string()]);
        let e = entries(&projects, &worktrees);
        assert_eq!(e[0], ProjectEntry { id: "web".into(), name: "web".into(), folders: vec!["/home/me/web/".into(), "/home/me/web-wt/fix".into()] });
        assert_eq!(e[1].folders, Vec::<String>::new());
    }

    #[test]
    fn changes_are_sent_once_settled_and_only_real_ones() {
        let mut s = Settle::default();
        let t0 = Instant::now();
        let a = vec![ProjectEntry { id: "a".into(), name: "A".into(), folders: vec![] }];
        s.sent_now(a.clone());
        // The same: nothing.
        assert_eq!(s.offer(a.clone(), t0), None);
        assert!(!s.waiting());
        let b = vec![ProjectEntry { id: "a".into(), name: "B".into(), folders: vec![] }];
        assert_eq!(s.offer(b.clone(), t0), None);
        assert!(s.waiting());
        // Another change starts the wait over.
        let c = vec![ProjectEntry { id: "a".into(), name: "C".into(), folders: vec![] }];
        assert_eq!(s.offer(c.clone(), t0 + SETTLE), None);
        assert_eq!(s.offer(c.clone(), t0 + SETTLE * 2), Some(c.clone()));
        assert_eq!(s.offer(c, t0 + SETTLE * 3), None);
        // Back to what the agent has, before the wait is over: nothing sent.
        assert_eq!(s.offer(b, t0 + SETTLE * 4), None);
        assert!(s.waiting());
        let c = vec![ProjectEntry { id: "a".into(), name: "C".into(), folders: vec![] }];
        assert_eq!(s.offer(c, t0 + SETTLE * 4), None);
        assert!(!s.waiting());
    }

    #[test]
    fn a_dispatch_hello_sends_the_projects_at_once_and_another_sends_none() {
        let mut d = Dispatch::default();
        let mut w = world_with(vec![project("web", Some("~/web"))]);
        let out = capable(&mut d, &mut w);
        assert!(matches!(&out[..], [Event::ToAgent(AgentCmd::SetProjects { projects })] if projects[0].folders == ["~/web"]));
        let mut d = Dispatch::default();
        let mut out = Vec::new();
        d.handle(&hello(false), &mut w, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn only_the_dispatchers_terminals_may_start_tasks_and_only_when_turned_on() {
        let mut d = Dispatch::default();
        let mut w = with_dispatcher();
        capable(&mut d, &mut w);
        w.settings.agents_start_tasks = false;
        let mut out = Vec::new();
        d.handle(&request("r1", "web"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::Disabled));
        assert!(!out.iter().any(|e| matches!(e, Event::StartTaskByAgent { .. })));
        w.settings.agents_start_tasks = true;
        // Another project's terminal, a session tcanvas does not know, none, or a stale id.
        for by in [Some("tc_w1"), Some("tc_zz"), Some("d1"), None] {
            let mut out = Vec::new();
            d.handle(&asked_by("r2", "web", by), &mut w, &mut out);
            assert_eq!(refusal(&out), Some(StartRefusal::NotDispatcher), "{by:?}");
        }
        // A project named like the dispatcher's folder is not the dispatcher: only the id counts.
        let mut other = with_dispatcher();
        other.settings.dispatcher = Some("gone".into());
        let mut out = Vec::new();
        d.handle(&request("r3", "web"), &mut other, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::NotDispatcher));
        let mut out = Vec::new();
        d.handle(&request("r4", "nope"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::UnknownProject));
        let mut out = Vec::new();
        d.handle(&request("r5", "web"), &mut w, &mut out);
        assert!(matches!(&out[..], [Event::StartTaskByAgent { project, task, requested_by: Some(by), .. }] if project == "web" && task == "3" && by == "tc_d1"));
    }

    #[test]
    fn the_hourly_limit_counts_accepted_and_pending_starts_only() {
        let mut d = Dispatch::default();
        let mut w = with_dispatcher();
        capable(&mut d, &mut w);
        // Refused by the tasks slice: not counted.
        for n in 0..MAX_STARTS * 2 {
            let mut out = Vec::new();
            d.handle(&request(&format!("no{n}"), "web"), &mut w, &mut out);
            assert!(matches!(&out[..], [Event::StartTaskByAgent { .. }]), "{n}");
            d.handle(&answered(&format!("no{n}"), None, StartTaskOutcome::Refused { reason: StartRefusal::NoTaskCommand }, None), &mut w, &mut Vec::new());
        }
        // Under way: counted until answered.
        for n in 0..MAX_STARTS {
            let mut out = Vec::new();
            d.handle(&request(&format!("ok{n}"), "web"), &mut w, &mut out);
            assert!(matches!(&out[..], [Event::StartTaskByAgent { .. }]), "{n}");
        }
        let mut out = Vec::new();
        d.handle(&request("late", "web"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::RateLimited));
        // One refused frees its place; the others started fill the hour.
        d.handle(&answered("ok0", None, StartTaskOutcome::Refused { reason: StartRefusal::AppBusy }, None), &mut w, &mut Vec::new());
        for n in 1..MAX_STARTS {
            d.handle(&answered(&format!("ok{n}"), Some("t"), StartTaskOutcome::Started { session: "tc_x".into() }, None), &mut w, &mut Vec::new());
        }
        let mut out = Vec::new();
        d.handle(&request("one-more", "web"), &mut w, &mut out);
        assert!(matches!(&out[..], [Event::StartTaskByAgent { .. }]));
        d.handle(&answered("one-more", Some("t"), StartTaskOutcome::Started { session: "tc_y".into() }, None), &mut w, &mut Vec::new());
        let mut out = Vec::new();
        d.handle(&request("full", "web"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::RateLimited));
    }

    #[test]
    fn the_limit_forgets_old_starts() {
        let mut l = Limit::default();
        let t0 = Instant::now();
        for _ in 0..MAX_STARTS {
            assert!(l.allows(t0, 0));
            l.accepted(t0);
        }
        assert!(!l.allows(t0 + Duration::from_secs(10), 0));
        assert!(l.allows(t0 + WINDOW, 0));
        assert!(!l.allows(t0 + WINDOW, MAX_STARTS));
    }

    #[test]
    fn a_start_answered_goes_back_to_the_agent_with_a_toast() {
        i18n::set(Lang::Fr);
        let mut d = Dispatch::default();
        let mut w = with_dispatcher();
        capable(&mut d, &mut w);
        d.handle(&request("r", "web"), &mut w, &mut Vec::new());
        let mut out = Vec::new();
        let outcome = StartTaskOutcome::Started { session: "tc_1".into() };
        d.handle(&answered("r", Some("Fix"), outcome.clone(), None), &mut w, &mut out);
        assert!(matches!(&out[0], Event::GroupNotice { project, body, .. } if project == "web" && body == "Le dispatcher a démarré « Fix » dans web"), "{out:?}");
        assert!(matches!(&out[1], Event::ToAgent(AgentCmd::StartTaskAnswer { id, outcome: o }) if id == "r" && *o == outcome));
        // A refusal goes back without a toast; a failure says why.
        let mut out = Vec::new();
        d.handle(&answered("r", None, StartTaskOutcome::Refused { reason: StartRefusal::UnknownTask }, None), &mut w, &mut out);
        assert_eq!(out.len(), 1);
        let mut out = Vec::new();
        d.handle(&answered("r", Some("Fix"), StartTaskOutcome::Refused { reason: StartRefusal::Failed }, Some("le dossier existe déjà.")), &mut w, &mut out);
        assert!(
            matches!(&out[0], Event::GroupNotice { title, body, .. } if title == "Une tâche demandée par un agent n'a pas démarré" && body == "« Fix » dans web : le dossier existe déjà."),
            "{out:?}"
        );
        assert!(matches!(&out[1], Event::ToAgent(AgentCmd::StartTaskAnswer { .. })));
    }

    #[test]
    fn a_toast_names_another_requester_by_its_terminal() {
        i18n::set(Lang::En);
        let w = with_dispatcher();
        assert_eq!(requester(&w, Some("tc_d1")), None, "the dispatcher");
        assert_eq!(requester(&w, Some("tc_w1")).as_deref(), Some("vim (web)"));
        assert_eq!(requester(&w, None), None);
        assert_eq!((t().dispatch_started_by)("vim (web)", "Fix", "web"), "vim (web) started \u{201c}Fix\u{201d} in web");
        i18n::set(Lang::Fr);
    }

    #[test]
    fn new_dispatcher_makes_its_folder_then_its_project_once() {
        i18n::set(Lang::Fr);
        let mut d = Dispatch::default();
        let mut w = world_with(vec![]);
        // Without an agent able to make it: said.
        let mut out = Vec::new();
        d.handle(&Event::NewDispatcher, &mut w, &mut out);
        assert!(matches!(&out[..], [Event::Inform { .. }]));
        capable(&mut d, &mut w);
        let mut out = Vec::new();
        d.handle(&Event::NewDispatcher, &mut w, &mut out);
        d.handle(&Event::NewDispatcher, &mut w, &mut out);
        assert!(matches!(&out[..], [Event::ToAgent(AgentCmd::EnsureDispatcherFolder { path })] if path == DISPATCHER_FOLDER));
        // Not ready: nothing opens, it is said.
        let mut out = Vec::new();
        d.handle(&Event::Agent(AgentEvent::DispatcherFolderReady { path: "~/tcanvas-dispatcher".into(), ok: false }), &mut w, &mut out);
        assert!(matches!(&out[..], [Event::Inform { .. }]) && w.projects.is_empty());
        d.handle(&Event::NewDispatcher, &mut w, &mut Vec::new());
        let mut out = Vec::new();
        d.handle(&Event::Agent(AgentEvent::DispatcherFolderReady { path: "~/tcanvas-dispatcher".into(), ok: true }), &mut w, &mut out);
        assert_eq!(w.projects.len(), 1);
        let id = w.projects[0].id.clone();
        assert_eq!(w.projects[0].name, "Dispatcher");
        assert!(matches!(&out[0], Event::SetProjectCwd(p, Some(path)) if *p == id && path == "~/tcanvas-dispatcher"));
        assert!(matches!(&out[1], Event::SetSettings(s) if s.dispatcher.as_ref() == Some(&id) && s.agents_start_tasks));
        assert!(matches!(&out[2], Event::EnterSpace(p) if *p == id));
        // Installed by the agent already: Claude Code at once, no setup step.
        assert!(matches!(&out[3], Event::NewCard { project: Some(p), command: Some(c), setup: None, cwd: None } if *p == id && c == "claude"));
        // An answer nobody asked for makes nothing.
        let mut out = Vec::new();
        d.handle(&Event::Agent(AgentEvent::DispatcherFolderReady { path: "/x/tcanvas-dispatcher".into(), ok: true }), &mut w, &mut out);
        assert!(out.is_empty());
        // Once it exists (the settings name it): the button goes to it.
        w.settings.dispatcher = Some(id.clone());
        let mut out = Vec::new();
        d.handle(&Event::NewDispatcher, &mut w, &mut out);
        assert!(matches!(&out[0], Event::EnterSpace(p) if *p == id));
        assert!(matches!(&out[1], Event::NewCard { command: Some(c), setup: None, .. } if c == "claude"));
        // Its folder's name alone makes no project the dispatcher.
        w.settings.dispatcher = None;
        assert!(dispatcher_project(&w).is_none());
    }
}
