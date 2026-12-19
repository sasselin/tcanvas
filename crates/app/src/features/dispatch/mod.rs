//! The dispatcher (#117): one coding agent that knows every project and starts tasks in them.
//!
//! This slice tells the agent the app's projects and their folders (`AgentCmd::SetProjects`: on
//! every `Hello` that says `dispatch`, then whenever they change, held a moment so that a burst of
//! changes goes as one). A start asked by an agent (`AgentEvent::StartTaskRequest`) is refused here
//! when the setting "Let agents start tasks" is off, the project is unknown or too many were asked
//! lately; otherwise the `tasks` slice runs it (`Event::StartTaskByAgent`) and says what became of
//! it (`Event::AgentStartAnswered`), which goes back to the agent, with a toast when it started.
//!
//! "New dispatcher" (Settings > General) makes the dispatcher's project once: the agent makes its
//! folder (`AgentCmd::EnsureDispatcherFolder`), then a project named "Dispatcher" opens on it with
//! a terminal that installs the dispatcher there and runs Claude Code. When it exists, the button
//! goes to it.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, ProjectEntry, StartRefusal, StartTaskOutcome, WorktreeList};

use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::world::{Project, ProjectId, World};

/// Where the dispatcher lives in WSL (the agent reads `~/` as its home).
pub const DISPATCHER_FOLDER: &str = "~/tcanvas-dispatcher";
/// The folder's name: a project whose folder ends with it is the dispatcher's.
const FOLDER_NAME: &str = "tcanvas-dispatcher";
/// Run first in the dispatcher's terminal, in its folder (the agent's own subcommand).
pub const INSTALL_COMMAND: &str = "tcanvas-agent install-dispatcher .";
/// What the dispatcher's terminal runs.
pub const DISPATCHER_COMMAND: &str = "claude";
/// A change of the projects is sent once nothing changed for this long.
pub const SETTLE: Duration = Duration::from_millis(500);
/// At most this many starts asked by agents in `WINDOW`.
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

/// The dispatcher's project: the one whose folder is the dispatcher's.
pub fn dispatcher_project(world: &World) -> Option<&Project> {
    world.projects.iter().find(|p| p.cwd.as_deref().is_some_and(|c| c.trim_end_matches('/').rsplit('/').next() == Some(FOLDER_NAME)))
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

/// Starts asked lately, for the limit.
#[derive(Default, Debug)]
pub struct Limit {
    asked: VecDeque<Instant>,
}

impl Limit {
    /// One more start asked now: `false` when over the limit (not counted then).
    pub fn take(&mut self, now: Instant) -> bool {
        while self.asked.front().is_some_and(|at| now.duration_since(*at) >= WINDOW) {
            self.asked.pop_front();
        }
        if self.asked.len() >= MAX_STARTS {
            return false;
        }
        self.asked.push_back(now);
        true
    }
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
            Event::AgentLost => (self.capable, self.making, self.settle) = (false, false, Settle::default()),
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
                } else if world.project(project).is_none() {
                    out.push(refuse(StartRefusal::UnknownProject));
                } else if !self.limit.take(Instant::now()) {
                    out.push(refuse(StartRefusal::RateLimited));
                } else {
                    out.push(Event::StartTaskByAgent { request: id.clone(), project: project.clone(), task: task.clone(), requested_by: requested_by.clone() });
                }
            }
            Event::AgentStartAnswered { request, project, title, outcome } => {
                if let (StartTaskOutcome::Started { .. }, Some(group)) = (outcome, world.project(project)) {
                    let body = (t().dispatch_started)(title.as_deref().unwrap_or_default(), &group.name);
                    out.push(Event::GroupNotice { project: project.clone(), title: t().dispatch_started_title.into(), body });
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
                out.push(Event::EnterSpace(id.clone()));
                // In its folder: the dispatcher installed first, Claude Code only if that went through.
                out.push(Event::NewCard { project: Some(id), command: Some(DISPATCHER_COMMAND.into()), setup: Some(INSTALL_COMMAND.into()), cwd: None });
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
        Event::Agent(AgentEvent::StartTaskRequest { id: id.into(), project: project.into(), task: "3".into(), requested_by: None })
    }

    fn refusal(out: &[Event]) -> Option<StartRefusal> {
        out.iter().find_map(|e| match e {
            Event::ToAgent(AgentCmd::StartTaskAnswer { outcome: StartTaskOutcome::Refused { reason }, .. }) => Some(*reason),
            _ => None,
        })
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
    fn requests_are_refused_when_disabled_unknown_or_too_many() {
        let mut d = Dispatch::default();
        let mut w = world_with(vec![project("web", Some("~/web"))]);
        capable(&mut d, &mut w);
        w.settings.agents_start_tasks = false;
        let mut out = Vec::new();
        d.handle(&request("r1", "web"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::Disabled));
        assert!(!out.iter().any(|e| matches!(e, Event::StartTaskByAgent { .. })));
        w.settings.agents_start_tasks = true;
        let mut out = Vec::new();
        d.handle(&request("r2", "nope"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::UnknownProject));
        for n in 0..MAX_STARTS {
            let mut out = Vec::new();
            d.handle(&request(&format!("ok{n}"), "web"), &mut w, &mut out);
            assert!(matches!(&out[..], [Event::StartTaskByAgent { project, task, .. }] if project == "web" && task == "3"));
        }
        let mut out = Vec::new();
        d.handle(&request("late", "web"), &mut w, &mut out);
        assert_eq!(refusal(&out), Some(StartRefusal::RateLimited));
    }

    #[test]
    fn the_limit_forgets_old_starts() {
        let mut l = Limit::default();
        let t0 = Instant::now();
        for _ in 0..MAX_STARTS {
            assert!(l.take(t0));
        }
        assert!(!l.take(t0 + Duration::from_secs(10)));
        assert!(l.take(t0 + WINDOW));
    }

    #[test]
    fn a_start_answered_goes_back_to_the_agent_with_a_toast() {
        i18n::set(Lang::Fr);
        let mut d = Dispatch::default();
        let mut w = world_with(vec![project("web", Some("~/web"))]);
        let mut out = Vec::new();
        let outcome = StartTaskOutcome::Started { session: "tc_1".into() };
        d.handle(&Event::AgentStartAnswered { request: "r".into(), project: "web".into(), title: Some("Fix".into()), outcome: outcome.clone() }, &mut w, &mut out);
        assert!(matches!(&out[0], Event::GroupNotice { project, body, .. } if project == "web" && body == "Le dispatcher a démarré « Fix » dans web"));
        assert!(matches!(&out[1], Event::ToAgent(AgentCmd::StartTaskAnswer { id, outcome: o }) if id == "r" && *o == outcome));
        let mut out = Vec::new();
        let outcome = StartTaskOutcome::Refused { reason: StartRefusal::UnknownTask };
        d.handle(&Event::AgentStartAnswered { request: "r".into(), project: "web".into(), title: None, outcome }, &mut w, &mut out);
        assert_eq!(out.len(), 1);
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
        let mut out = Vec::new();
        d.handle(&Event::Agent(AgentEvent::DispatcherFolderReady { path: "/home/me/tcanvas-dispatcher".into(), ok: true }), &mut w, &mut out);
        assert_eq!(w.projects.len(), 1);
        let id = w.projects[0].id.clone();
        assert_eq!(w.projects[0].name, "Dispatcher");
        assert!(matches!(&out[0], Event::SetProjectCwd(p, Some(path)) if *p == id && path == "/home/me/tcanvas-dispatcher"));
        assert!(matches!(&out[1], Event::EnterSpace(p) if *p == id));
        assert!(matches!(&out[2], Event::NewCard { project: Some(p), command: Some(c), setup: Some(s), cwd: None } if *p == id && c == "claude" && s == INSTALL_COMMAND));
        // An answer nobody asked for makes nothing.
        let mut out = Vec::new();
        d.handle(&Event::Agent(AgentEvent::DispatcherFolderReady { path: "/x/tcanvas-dispatcher".into(), ok: true }), &mut w, &mut out);
        assert!(out.is_empty());
        // Once it exists: the button goes to it.
        w.projects[0].cwd = Some("/home/me/tcanvas-dispatcher".into());
        let mut out = Vec::new();
        d.handle(&Event::NewDispatcher, &mut w, &mut out);
        assert!(matches!(&out[0], Event::EnterSpace(p) if *p == id));
        assert!(matches!(&out[1], Event::NewCard { command: Some(c), setup: None, .. } if c == "claude"));
    }
}
