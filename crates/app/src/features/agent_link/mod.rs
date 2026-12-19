//! Link to `tcanvas-agent` in WSL: installation, launch, event reading, automatic restart.

pub mod install;

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, Hooks, Problem};

use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::launch;
use crate::shell::theme;
use crate::shell::widgets::{Notice, NoticeAction, NoticeKind};
use crate::shell::world::World;

const RETRY_AFTER: Duration = Duration::from_secs(10);
/// The agent repeats `TmuxMissing` every second while tmux is absent: the warning goes away
/// this long after the last one.
const TMUX_WARNING_FOR: Duration = Duration::from_secs(5);
/// A start longer than this is said in the status bar (the first one may boot WSL).
const SLOW_START: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AgentMode {
    Spawn,
    Disabled,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkState {
    Off,
    Starting,
    Connected { hooks: Hooks },
    Failed(String),
}

enum Msg {
    Event(Box<AgentEvent>),
    /// The agent stopped: the last line of its stderr, if any (translated on the UI thread, whose
    /// language is the chosen one).
    Closed(Option<String>),
    /// End of the self-installation (`Err`: why it failed).
    Installed(Result<(), String>),
}

/// Where the agent comes from before it can be launched.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Install {
    /// Nothing to install (Linux, `TCANVAS_AGENT`), or already checked this run.
    Ready,
    Needed,
    Running,
}

pub struct AgentLink {
    mode: AgentMode,
    ctx: egui::Context,
    state: LinkState,
    /// When the start in progress began.
    started: Instant,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    retry_at: Option<Instant>,
    /// Agent disabled (tests): commands are kept here instead of being sent.
    sent: Vec<AgentCmd>,
    install: Install,
    /// Last `TmuxMissing` reported by the agent (detail, when).
    tmux_missing: Option<(String, Instant)>,
    /// "Install" was clicked and the agent has not answered yet.
    hooks_pending: bool,
    /// With `Hooks::Missing`: only what an update adds is missing (`Hello::hooks_outdated`).
    hooks_outdated: bool,
    hooks_error: Option<String>,
}

impl AgentLink {
    pub fn new(ctx: egui::Context, mode: AgentMode) -> Self {
        let (tx, rx) = mpsc::channel();
        let install = if install::embedded().is_some() && std::env::var_os("TCANVAS_AGENT").is_none() { Install::Needed } else { Install::Ready };
        let mut link = Self {
            mode,
            ctx,
            state: LinkState::Off,
            started: Instant::now(),
            child: None,
            stdin: None,
            tx,
            rx,
            retry_at: None,
            sent: Vec::new(),
            install,
            tmux_missing: None,
            hooks_pending: false,
            hooks_outdated: false,
            hooks_error: None,
        };
        link.start();
        link
    }

    pub fn state(&self) -> &LinkState {
        &self.state
    }

    fn start(&mut self) {
        if self.mode == AgentMode::Disabled {
            self.state = LinkState::Off;
            return;
        }
        match self.install {
            Install::Ready => {}
            Install::Running => return,
            Install::Needed => return self.start_install(),
        }
        self.stop();
        let spawned = launch::agent(&[]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => return self.fail((t().agent_launch_failed)(&e.to_string())),
        };
        let (stdout, mut stderr) = (child.stdout.take().expect("stdout piped"), child.stderr.take().expect("stderr piped"));
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                match protocol::decode::<AgentEvent>(&line) {
                    Ok(ev) => {
                        let _ = tx.send(Msg::Event(Box::new(ev)));
                        ctx.request_repaint();
                    }
                    Err(e) => eprintln!("agent: ignored line ({e}): {line}"),
                }
            }
            let mut err = String::new();
            let _ = stderr.read_to_string(&mut err);
            let last = err.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string);
            let _ = tx.send(Msg::Closed(last));
            ctx.request_repaint();
        });
        self.stdin = child.stdin.take();
        self.child = Some(child);
        self.state = LinkState::Starting;
        self.started = Instant::now();
        self.retry_at = None;
    }

    /// Copies the embedded agent into WSL in the background (the first `wsl.exe` call may
    /// boot WSL), then launches it.
    fn start_install(&mut self) {
        let Some(agent) = install::embedded() else { return };
        self.install = Install::Running;
        self.state = LinkState::Starting;
        self.started = Instant::now();
        self.retry_at = None;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let result = install::ensure(agent.bytes, agent.id, None).map(|_| ());
            let _ = tx.send(Msg::Installed(result));
            ctx.request_repaint();
        });
    }

    fn stop(&mut self) {
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn fail(&mut self, why: String) {
        self.stop();
        self.state = LinkState::Failed(why);
        self.retry_at = Some(Instant::now() + RETRY_AFTER);
        self.ctx.request_repaint_after(RETRY_AFTER);
    }

    pub fn sent(&self) -> &[AgentCmd] {
        &self.sent
    }

    pub fn send(&mut self, cmd: &AgentCmd) {
        if self.mode == AgentMode::Disabled {
            self.sent.push(cmd.clone());
            return;
        }
        if let Some(stdin) = &mut self.stdin
            && stdin.write_all(protocol::encode(cmd).as_bytes()).and_then(|_| stdin.flush()).is_err()
        {
            self.stdin = None;
        }
    }

    pub fn poll(&mut self, events: &mut Vec<Event>) {
        if self.retry_at.is_some_and(|t| Instant::now() >= t) {
            self.start();
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Event(ev) => events.push(Event::Agent(*ev)),
                Msg::Closed(why) => {
                    self.fail(why.unwrap_or_else(|| t().agent_stopped.to_string()));
                    events.push(Event::AgentLost);
                }
                Msg::Installed(Ok(())) => {
                    self.install = Install::Ready;
                    self.start();
                }
                Msg::Installed(Err(why)) => {
                    self.install = Install::Needed;
                    self.fail((t().agent_install_failed)(&why));
                }
            }
        }
    }

    /// What is wrong, for the status bar: nothing while the agent works with all its hooks.
    pub fn notices(&mut self) -> Vec<Notice> {
        let mut out = Vec::new();
        self.tmux_missing.take_if(|(_, at)| at.elapsed() >= TMUX_WARNING_FOR);
        if let Some((detail, _)) = &self.tmux_missing {
            out.push(Notice { text: t().tmux_missing_label.into(), hint: (t().tmux_missing_hint)(detail), color: theme::FAILED, action: None });
            self.ctx.request_repaint_after(TMUX_WARNING_FOR);
        }
        match &self.state {
            LinkState::Off | LinkState::Connected { hooks: Hooks::Installed | Hooks::Unsupported } => {}
            LinkState::Starting => match SLOW_START.checked_sub(self.started.elapsed()) {
                Some(left) if !left.is_zero() => self.ctx.request_repaint_after(left),
                _ => out.push(Notice { text: t().agent_starting.into(), hint: t().agent_starting_hint.into(), color: theme::TEXT_DIM, action: None }),
            },
            LinkState::Connected { hooks: Hooks::Missing } => {
                // Outdated hooks get their own words: waits are noticed already.
                let (why, label) = if self.hooks_outdated { (t().hooks_outdated_hint, t().update_hooks) } else { (t().hooks_missing_hint, t().install_hooks) };
                let hint = match &self.hooks_error {
                    Some(e) => format!("{why}\n\n{}", (t().hooks_failed)(e)),
                    None => why.to_string(),
                };
                let action = NoticeAction { label, enabled: !self.hooks_pending, kind: NoticeKind::InstallHooks };
                out.push(Notice { text: t().hooks_missing.into(), hint, color: theme::WARNING, action: Some(action) });
            }
            LinkState::Failed(why) => {
                let action = NoticeAction { label: t().retry, enabled: true, kind: NoticeKind::RetryAgent };
                out.push(Notice { text: t().agent_missing.into(), hint: t().agent_missing_help(why), color: theme::FAILED, action: Some(action) });
            }
        }
        out
    }

    /// The button of a notice was clicked.
    pub fn act(&mut self, kind: NoticeKind) {
        match kind {
            NoticeKind::InstallHooks => {
                self.hooks_pending = true;
                self.hooks_error = None;
                self.send(&AgentCmd::InstallHooks);
            }
            NoticeKind::RetryAgent => self.start(),
        }
    }

    /// The agent could not start, for `why` (tests: there is none to fail).
    pub fn failed(&mut self, why: &str) {
        self.state = LinkState::Failed(why.into());
    }

    pub fn handle(&mut self, ev: &Event, _world: &mut World, _out: &mut Vec<Event>) {
        match ev {
            Event::ToAgent(cmd) => self.send(cmd),
            Event::Agent(AgentEvent::Hello { hooks, hooks_outdated, .. }) => {
                self.state = LinkState::Connected { hooks: *hooks };
                self.hooks_outdated = *hooks_outdated;
                self.hooks_pending = false;
            }
            Event::Agent(AgentEvent::HooksChanged { hooks, hooks_outdated }) => {
                self.hooks_pending = false;
                self.hooks_outdated = *hooks_outdated;
                if let LinkState::Connected { hooks: h } = &mut self.state {
                    *h = *hooks;
                }
            }
            Event::Agent(AgentEvent::Error { problem: Problem::HooksFailed { detail } }) => {
                self.hooks_pending = false;
                self.hooks_error = Some(detail.clone());
            }
            Event::Agent(AgentEvent::Error { problem: Problem::TmuxMissing { detail } }) => self.tmux_missing = Some((detail.clone(), Instant::now())),
            _ => {}
        }
    }
}

impl Drop for AgentLink {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n::{self, Lang};

    fn texts(link: &mut AgentLink) -> Vec<String> {
        link.notices().into_iter().map(|n| n.text).collect()
    }

    #[test]
    fn only_problems_are_said() {
        i18n::set(Lang::En);
        let mut link = AgentLink::new(egui::Context::default(), AgentMode::Disabled);
        for hooks in [Hooks::Installed, Hooks::Unsupported] {
            link.state = LinkState::Connected { hooks };
            assert!(link.notices().is_empty(), "all is well: {hooks:?}");
        }
        link.state = LinkState::Starting;
        link.started = Instant::now();
        assert!(link.notices().is_empty(), "a start takes a moment");
        link.started = Instant::now().checked_sub(SLOW_START).expect("up for longer than that");
        assert_eq!(texts(&mut link), [t().agent_starting]);

        link.state = LinkState::Failed("no WSL".into());
        link.tmux_missing = Some(("not found".into(), Instant::now()));
        assert_eq!(texts(&mut link), ["tmux missing", "agent missing"]);
        let retry = link.notices().pop().and_then(|n| n.action).expect("a button");
        assert_eq!((retry.label, retry.kind), ("Retry", NoticeKind::RetryAgent));
        link.tmux_missing = Some(("not found".into(), Instant::now().checked_sub(TMUX_WARNING_FOR).expect("up for longer than that")));
        assert_eq!(texts(&mut link), ["agent missing"], "tmux came back");
    }

    #[test]
    fn hooks_are_installed_once_per_click_and_a_failure_is_explained() {
        i18n::set(Lang::En);
        let mut link = AgentLink::new(egui::Context::default(), AgentMode::Disabled);
        link.state = LinkState::Connected { hooks: Hooks::Missing };
        let enabled = |link: &mut AgentLink| link.notices()[0].action.as_ref().is_some_and(|a| a.enabled);
        assert!(enabled(&mut link));
        link.act(NoticeKind::InstallHooks);
        assert_eq!(link.sent(), [AgentCmd::InstallHooks]);
        assert!(!enabled(&mut link), "being installed");
        let failed = Event::Agent(AgentEvent::Error { problem: Problem::HooksFailed { detail: "read-only".into() } });
        link.handle(&failed, &mut World::default(), &mut vec![]);
        assert!(enabled(&mut link) && link.notices()[0].hint.contains("read-only"));
    }

    /// Hooks from an older version (only the activity's events miss) say so, not that waits go
    /// unnoticed, and their button updates them with the same install.
    #[test]
    fn outdated_hooks_are_offered_as_an_update() {
        for (lang, label) in [(Lang::En, "Update"), (Lang::Fr, "Mettre à jour")] {
            i18n::set(lang);
            let mut link = AgentLink::new(egui::Context::default(), AgentMode::Disabled);
            let hello = |hooks_outdated| {
                Event::Agent(AgentEvent::Hello {
                    dispatch: false,
                    version: "1".into(),
                    hooks: Hooks::Missing,
                    send_text: true,
                    tasks: true,
                    task_hooks: None,
                    task_links: true,
                    worktree_refresh: true,
                    review: true,
                    merge: true,
                    activity: true,
                    hooks_outdated,
                    shell: None,
                    usage: true,
                })
            };
            link.handle(&hello(true), &mut World::default(), &mut vec![]);
            let notice = link.notices().pop().expect("a notice");
            assert_eq!((notice.text.as_str(), notice.hint.as_str()), (t().hooks_missing, t().hooks_outdated_hint));
            let action = notice.action.expect("a button");
            assert_eq!((action.label, action.kind), (label, NoticeKind::InstallHooks));
            link.act(action.kind);
            assert_eq!(link.sent(), [AgentCmd::InstallHooks]);
            // Still outdated after the install (a file that could not be written): the same words.
            link.handle(&Event::Agent(AgentEvent::HooksChanged { hooks: Hooks::Missing, hooks_outdated: true }), &mut World::default(), &mut vec![]);
            assert_eq!(link.notices()[0].hint, t().hooks_outdated_hint);
            // An agent from before the flag: the whole hint.
            link.handle(&hello(false), &mut World::default(), &mut vec![]);
            let notice = link.notices().pop().expect("a notice");
            assert_eq!((notice.hint.as_str(), notice.action.map(|a| a.label)), (t().hooks_missing_hint, Some(t().install_hooks)));
            link.handle(&Event::Agent(AgentEvent::HooksChanged { hooks: Hooks::Installed, hooks_outdated: false }), &mut World::default(), &mut vec![]);
            assert!(link.notices().is_empty());
        }
    }

    /// The stop is sent without its text (`Msg::Closed(None)`) and said in the language of the thread
    /// that polls, the UI's; a line the agent wrote last is kept as it is.
    #[test]
    fn the_stop_without_stderr_is_said_in_the_ui_threads_language() {
        for (ui, worker) in [(Lang::Fr, Lang::En), (Lang::En, Lang::Fr)] {
            i18n::set(ui);
            let mut link = AgentLink::new(egui::Context::default(), AgentMode::Disabled);
            let tx = link.tx.clone();
            thread::spawn(move || {
                i18n::set(worker);
                let _ = tx.send(Msg::Closed(None));
            })
            .join()
            .unwrap();
            let mut events = Vec::new();
            link.poll(&mut events);
            assert_eq!(link.state, LinkState::Failed(i18n::texts(ui).agent_stopped.to_string()), "{ui:?}");
            assert!(events.iter().any(|e| matches!(e, Event::AgentLost)));
            // What the agent said last is kept as it is.
            link.tx.send(Msg::Closed(Some("tmux: no server".into()))).unwrap();
            link.poll(&mut events);
            assert_eq!(link.state, LinkState::Failed("tmux: no server".into()));
        }
    }
}
