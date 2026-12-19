//! Main loop: observes the sessions every second and publishes changes on stdout.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use protocol::{AgentCmd, AgentEvent, Problem, SessionInfo, TermStatus};

use super::{activity, agent_hooks, changes, dispatch, hooks, kill, merge, send as send_text, status, tasks, timing, tmux, usage};

const POLL: Duration = Duration::from_secs(1);
const TAIL_LINES: usize = 3;

#[derive(Default)]
struct Tracked {
    /// The last screen capture.
    captured: Option<tmux::Capture>,
    tail: Vec<String>,
    last_sent: Option<SessionInfo>,
    /// Start of the current run of screen output (no pause over `BUSY_GAP_SECS`).
    busy_since: Option<Instant>,
    /// The last command, from the shell hooks' marks, of the pane whose shell is `pane_pid`.
    last_command: timing::LastCommand,
    pane_pid: u32,
    /// That pane's shell, which decides how its marks read.
    shell: Option<hooks::Shell>,
}

pub fn run() -> io::Result<()> {
    stop_on_signals();
    let result = serve();
    // The main loop ended (its output closed): a merge preparing aside is dropped, one applying ends first.
    merge::shutdown(Duration::from_secs(60));
    result
}

fn serve() -> io::Result<()> {
    // What the sessions are doing, for the merges (which never change files under a coding agent
    // at work): updated after each observation below.
    let sessions = merge::Sessions::default();
    // The changes thread also writes to stdout: one lock per message keeps lines whole.
    let watcher = changes::spawn(
        |ev| {
            if send(ev).is_err() {
                stop();
            }
        },
        sessions.clone(),
    );
    let sender = send_text::spawn(|ev| {
        if send(ev).is_err() {
            stop();
        }
    });
    let lists = tasks::spawn(|ev| {
        if send(ev).is_err() {
            stop();
        }
    });
    // Prunes the old journals once, then reads nothing until the app asks for the activity
    // (`AgentCmd::WatchActivity`).
    let activity = activity::spawn(|ev| {
        if send(ev).is_err() {
            stop();
        }
    });
    // Keeps the app's projects and answers the start requests of `task start`.
    let dispatcher = dispatch::watch::spawn(|ev| {
        if send(ev).is_err() {
            stop();
        }
    });
    let cmds = spawn_stdin_reader(watcher, sender, lists, activity, dispatcher);
    let (hooks, hooks_outdated) = hooks::state();
    send(&AgentEvent::Hello {
        version: env!("CARGO_PKG_VERSION").into(),
        hooks,
        hooks_outdated,
        send_text: true,
        tasks: true,
        task_hooks: Some(hooks::task_state()),
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: true,
        shell: hooks::user_shell_path().map(|p| protocol::ShellKind::from_path(&p)),
        usage: true,
        dispatch: true,
    })?;
    // After the hello: its events come after it.
    let usage_tx = usage::spawn(|ev| {
        if send(ev).is_err() {
            stop();
        }
    });
    // Merges the previous agent was running when it stopped: said, never undone here.
    for ev in merge::interrupted() {
        send(&ev)?;
    }

    let mut tracked: HashMap<String, Tracked> = HashMap::new();
    let mut clock = timing::ClockLog::default();
    loop {
        while let Ok(cmd) = cmds.try_recv() {
            match cmd {
                AgentCmd::Kill { session } => {
                    thread::spawn(move || kill::kill_session(&session));
                }
                // Forwarded straight to the changes thread by the stdin reader.
                AgentCmd::InstallHooks => match hooks::install() {
                    Ok(done) => {
                        let (hooks, hooks_outdated) = hooks::state();
                        send(&AgentEvent::HooksChanged { hooks, hooks_outdated })?;
                        // The agents that failed, while the others were done.
                        if let Some(detail) = agent_hooks::failures(&done.agents) {
                            send(&AgentEvent::Error { problem: Problem::HooksFailed { detail } })?;
                        }
                    }
                    Err(e) => send(&AgentEvent::Error { problem: Problem::HooksFailed { detail: e.to_string() } })?,
                },
                AgentCmd::SetTaskHooks { enabled } => {
                    let done = hooks::set_tasks(enabled);
                    let problem = agent_hooks::failures(&done).map(|detail| Problem::HooksFailed { detail });
                    send(&AgentEvent::TaskHooksChanged { task_hooks: hooks::task_state(), problem })?;
                }
                AgentCmd::Watch { .. }
                | AgentCmd::Unwatch { .. }
                | AgentCmd::Diff { .. }
                | AgentCmd::ShowCommit { .. }
                | AgentCmd::ListDir { .. }
                | AgentCmd::Cleanup { .. }
                | AgentCmd::WorktreeSizes { .. }
                | AgentCmd::PlanWorktree { .. }
                | AgentCmd::CreateWorktree { .. }
                | AgentCmd::RefreshWorktrees { .. }
                | AgentCmd::SendText { .. }
                | AgentCmd::WatchTasks { .. }
                | AgentCmd::UnwatchTasks { .. }
                | AgentCmd::EditTasks { .. }
                | AgentCmd::AdoptTasks { .. }
                | AgentCmd::Review { .. }
                | AgentCmd::ReviewFiles { .. }
                | AgentCmd::ReviewDiff { .. }
                | AgentCmd::Merge { .. }
                | AgentCmd::WatchActivity { .. }
                | AgentCmd::SetProjects { .. }
                | AgentCmd::StartTaskAnswer { .. }
                | AgentCmd::EnsureDispatcherFolder { .. } => {}
            }
        }

        let rows = match tmux::list_panes() {
            Ok(rows) => rows,
            Err(e) => {
                send(&AgentEvent::Error { problem: Problem::TmuxMissing { detail: e.to_string() } })?;
                Vec::new()
            }
        };
        let wall = unix_now();
        let mono = Instant::now();
        clock.record(mono, wall);
        let now = wall as u64;

        for row in &rows {
            let t = tracked.entry(row.session.clone()).or_default();
            let info = observe(row, t, now, mono, &clock);
            if t.last_sent.as_ref() != Some(&info) {
                send(&AgentEvent::Session(info.clone()))?;
                t.last_sent = Some(info);
            }
        }

        let gone: Vec<String> = tracked.iter().filter(|(s, t)| t.last_sent.is_some() && !rows.iter().any(|r| &r.session == *s)).map(|(s, _)| s.clone()).collect();
        for session in gone {
            tracked.remove(&session);
            send(&AgentEvent::Gone { session })?;
        }
        // The usage thread follows the sessions' coding agents (it reads their transcripts).
        let _ = usage_tx.try_send(tracked.values().filter_map(|t| t.last_sent.as_ref()).map(usage::Live::of).collect());
        if let Ok(mut shared) = sessions.lock() {
            *shared = Some(tracked.values().filter_map(|t| t.last_sent.clone()).collect());
        }

        thread::sleep(POLL);
    }
}

/// `now`: wall clock (s), the clock of tmux and of the shell hooks; `mono`: the same moment
/// on the monotonic clock, for durations the agent measures itself; `clock`: the wall clock
/// steps seen so far.
fn observe(row: &tmux::PaneRow, t: &mut Tracked, now: u64, mono: Instant, clock: &timing::ClockLog) -> SessionInfo {
    if !tmux::capture_is_current(t.captured, row.activity, now) {
        t.tail = tmux::capture_tail(&row.session, TAIL_LINES);
        t.captured = Some(tmux::Capture { activity: row.activity, at: now });
    }

    let fg = if row.dead { None } else { status::foreground(row.pane_pid) };

    // Output stamped after `now` (the clock stepped back) is recent output.
    let (busy_since, busy_secs) = status::busy_run(t.busy_since, mono, now.saturating_sub(row.activity));
    t.busy_since = busy_since;

    // Only the session's active pane is read: another pane's marks start a new history.
    if t.pane_pid != row.pane_pid {
        t.pane_pid = row.pane_pid;
        t.shell = shell_of(row.pane_pid);
        t.last_command = timing::LastCommand::default();
    }
    let marks = timing::Marks { started: row.started, ended: row.ended, exit: row.exit };
    let last = t.last_command.observe(marks, t.shell, fg.is_some(), mono, clock);

    // A mark left by an agent that has since quit names other processes: ignored. The payload
    // values need a trusted mark too, and must have been written by the same foreground agent.
    let mark = agent_hooks::trusted_mark(row.agent.as_ref(), fg.as_ref());
    let agent_pid = mark.and(fg.as_ref().map(|f| f.pid));
    let obs = status::Observation {
        now,
        dead: row.dead,
        alternate: row.alternate,
        fg_running: fg.is_some(),
        activity: row.activity,
        last_line: t.tail.last().map(String::as_str),
        last_exit: last.and_then(|l| l.exit),
        agent: mark.map(|m| m.state),
        coding_agent: fg.as_ref().is_some_and(|f| protocol::coding_agent::is_coding_agent(&f.cmdline)),
        busy_secs,
        was_waiting: t.last_sent.as_ref().is_some_and(|i| i.status == TermStatus::WaitingInput),
    };
    let status = status::classify(&obs);
    let waiting_for = agent_hooks::waiting_for(row.agent.as_ref(), fg.as_ref()).filter(|_| status == TermStatus::WaitingInput);

    let agent_session_id = agent_hooks::trusted(row.agent_session.as_ref(), agent_pid);
    let message_to = agent_pid.filter(|_| waiting_for == Some(protocol::WaitingFor::Message)).map(|pid| agent_hooks::agent_key(row.pane_pid, pid, agent_session_id.as_deref()));

    let (prompt_mark, prompt_head) = agent_hooks::split_mark(row.prompts.as_deref());
    let (turn_mark, turn_head) = agent_hooks::split_mark(row.turns.as_deref());
    SessionInfo {
        session: row.session.clone(),
        status,
        waiting_for,
        background: obs.agent == Some(agent_hooks::AgentState::Background) && status == TermStatus::Running,
        message_to,
        command: fg.map(|f| f.cmdline).filter(|_| status != TermStatus::Dead),
        cwd: Some(row.path.clone()).filter(|p| !p.is_empty()),
        last_exit: last.and_then(|l| l.exit),
        last_duration_secs: last.and_then(|l| l.secs),
        tail: t.tail.clone(),
        agent_session_id,
        agent_transcript: agent_hooks::trusted(row.transcript.as_ref(), agent_pid),
        last_prompt: agent_hooks::trusted(row.prompt.as_ref(), agent_pid),
        agent_prompt_mark: prompt_mark,
        agent_turn_mark: turn_mark,
        agent_prompt_head: prompt_head,
        agent_turn_head: turn_head,
    }
}

/// The agent stops (its input or output closed, or a termination signal): a merge still preparing
/// its result aside is dropped (nothing of the user's was touched); one applying it ends first.
fn stop() -> ! {
    merge::shutdown(Duration::from_secs(60));
    std::process::exit(0)
}

static SIGNALED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SIGNALED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// SIGTERM and SIGHUP (the app closing, its terminal gone) stop the agent through `stop`.
fn stop_on_signals() {
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores into an atomic, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGHUP, handler);
    }
    thread::spawn(|| {
        while !SIGNALED.load(std::sync::atomic::Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
        stop();
    });
}

fn send(ev: &AgentEvent) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(protocol::encode(ev).as_bytes())?;
    out.flush()
}

/// Reads the app's commands. End of stdin (app closed) stops the agent.
/// Change-tracking commands go straight to their thread (no waiting for diffs), and so do text
/// to send (no waiting for the next poll), task list commands, the activity's on and off and the
/// dispatcher's commands.
fn spawn_stdin_reader(
    watcher: Sender<changes::Cmd>,
    sender: Sender<send_text::Request>,
    lists: Sender<tasks::Cmd>,
    activity: Sender<bool>,
    dispatcher: Sender<dispatch::watch::Cmd>,
) -> Receiver<AgentCmd> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match protocol::decode::<AgentCmd>(&line) {
                Ok(AgentCmd::Watch { key, path }) => {
                    let _ = watcher.send(changes::Cmd::Watch { key, path });
                }
                Ok(AgentCmd::Unwatch { key }) => {
                    let _ = watcher.send(changes::Cmd::Unwatch { key });
                }
                Ok(AgentCmd::Diff { key, file }) => {
                    let _ = watcher.send(changes::Cmd::Diff { key, file });
                }
                Ok(AgentCmd::ShowCommit { key, sha }) => {
                    let _ = watcher.send(changes::Cmd::ShowCommit { key, sha });
                }
                Ok(AgentCmd::ListDir { path }) => {
                    let _ = watcher.send(changes::Cmd::List { path });
                }
                Ok(AgentCmd::Cleanup { key, action }) => {
                    let _ = watcher.send(changes::Cmd::Cleanup { key, action });
                }
                Ok(AgentCmd::WorktreeSizes { key, paths }) => {
                    let _ = watcher.send(changes::Cmd::Sizes { key, paths });
                }
                Ok(AgentCmd::PlanWorktree { id, key, folder, location }) => {
                    let _ = watcher.send(changes::Cmd::PlanWorktree { id, key, folder, location });
                }
                Ok(AgentCmd::CreateWorktree { id, key, request }) => {
                    let _ = watcher.send(changes::Cmd::CreateWorktree { id, key, request });
                }
                Ok(AgentCmd::RefreshWorktrees { key, seq }) => {
                    let _ = watcher.send(changes::Cmd::Refresh { key, seq });
                }
                Ok(cmd @ (AgentCmd::Review { .. } | AgentCmd::ReviewFiles { .. } | AgentCmd::ReviewDiff { .. })) => {
                    if let Some(request) = changes::Cmd::review(cmd) {
                        let _ = watcher.send(request);
                    }
                }
                Ok(cmd @ AgentCmd::Merge { .. }) => {
                    if let Some(request) = changes::Cmd::merge(cmd) {
                        let _ = watcher.send(request);
                    }
                }
                Ok(AgentCmd::SendText { id, session, text, enter, limit_ms, only_if_ready, agent, bracketed }) => {
                    // Measured from now, on this machine's monotonic clock.
                    let deadline = limit_ms.map(|ms| std::time::Instant::now() + Duration::from_millis(ms));
                    let _ = sender.send(send_text::Request { id, session, text, enter, deadline, only_if_ready, agent, bracketed });
                }
                Ok(AgentCmd::WatchActivity { on }) => {
                    let _ = activity.send(on);
                }
                Ok(AgentCmd::SetProjects { projects }) => {
                    let _ = dispatcher.send(dispatch::watch::Cmd::Projects(projects));
                }
                Ok(AgentCmd::StartTaskAnswer { id, outcome }) => {
                    let _ = dispatcher.send(dispatch::watch::Cmd::Answer { id, outcome });
                }
                Ok(AgentCmd::EnsureDispatcherFolder { path }) => {
                    let _ = dispatcher.send(dispatch::watch::Cmd::EnsureFolder { path });
                }
                Ok(AgentCmd::WatchTasks { key, path }) => {
                    let _ = lists.send(tasks::Cmd::Watch { key, path });
                }
                Ok(AgentCmd::UnwatchTasks { key }) => {
                    let _ = lists.send(tasks::Cmd::Unwatch { key });
                }
                Ok(AgentCmd::EditTasks { id, key, op, expect, list }) => {
                    if lists.send(tasks::Cmd::Edit { id, key: key.clone(), op, expect, list }).is_err() {
                        tasks_gone(id, key);
                    }
                }
                Ok(AgentCmd::AdoptTasks { id, key, from, merge, list }) => {
                    if lists.send(tasks::Cmd::Adopt { id, key: key.clone(), from, merge, list }).is_err() {
                        tasks_gone(id, key);
                    }
                }
                Ok(cmd) => {
                    if tx.send(cmd).is_err() {
                        break;
                    }
                }
                // The type only: the rest may hold task text.
                Err(e) => eprintln!("ignored command ({e}): type {}", command_type(&line)),
            }
        }
        stop();
    });
    rx
}

/// The `type` of a command line that did not decode, for the log.
fn command_type(line: &str) -> String {
    serde_json::from_str::<serde_json::Value>(line).ok().and_then(|v| v.get("type").and_then(|t| t.as_str()).map(String::from)).unwrap_or_else(|| "unknown".into())
}

/// The task lists' thread stopped: changes are answered with a failure rather than never.
fn tasks_gone(id: u64, key: String) {
    let problem = Problem::TasksFailed { detail: "the task list thread stopped".into() };
    if send(&AgentEvent::TasksEdited { id, key, task: None, problem: Some(problem), content_rev: None }).is_err() {
        stop();
    }
}

/// The shell running as `pid` (a pane's first process), from its process name.
fn shell_of(pid: u32) -> Option<hooks::Shell> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().and_then(|name| hooks::Shell::from_path(name.trim()))
}

/// Wall clock, in seconds since the epoch.
fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
