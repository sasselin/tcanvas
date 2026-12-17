//! Text the app sends to a session (`AgentCmd::SendText`), pasted through tmux.
//!
//! The text never goes through the app's tmux client (whose keys a pane in copy mode would take
//! as copy-mode commands): the agent loads it into a private tmux buffer by stdin, and has tmux
//! paste it into the pane. `paste-buffer -p` brackets the paste only when the pane's application
//! asked for bracketed paste, decided by tmux at the moment it pastes; tmux turns each LF into
//! CR, as the Enter key. The Enter follows as its own key, a moment later.
//!
//! Each step is one tmux command run by the server, which checks the pane and acts on it with no
//! window in between: `paste-buffer` into a dead pane crashes the whole tmux server (tmux 3.2a),
//! and keys sent to a pane showing a tmux screen act on that screen. A pane in copy mode (or view
//! mode) still gets the paste, as is; copy mode is left only before the Enter, by the same
//! command that presses it. Except for a text of several lines: tmux brackets no paste in copy
//! mode, and each line would be submitted on its own. Copy mode is left before that paste.
//!
//! A text sent `only_if_ready` is a message for a coding agent: it must reach neither a question
//! the agent asks (an Enter there usually means "Yes") nor the shell the agent left. Both are
//! checked before the paste and again before the Enter. First `ready_pane`: the process in the
//! foreground is the agent that wrote the pane's mark. Then, inside the tmux command that acts:
//! the mark still says `ready`, in that same pane, with a program of the same name in front, and
//! the window does not send its input to all its panes (`synchronize-panes`). The Enter goes only
//! to the pane and the agent that got the paste. The app names the agent its message is for
//! (`Request::agent`): another one, ready too, in another pane of the session or after a new
//! conversation, gets nothing.
//!
//! Such a message of several lines goes only where they arrive as one paste (`takes_lines`): a
//! program that has not asked for bracketed paste would read each line break as an Enter, and only
//! the last one is checked. tmux 3.7 tells (`#{bracket_paste_flag}`). Up to 3.3, tmux asks its
//! clients for bracketed paste exactly when the active pane's program did, so the app knows. From 3.4
//! to 3.6 it always asks them: nothing tells, and such a message is refused. Copy mode hides what
//! the program asked for, from the flag and from the clients: it is left first (the Enter leaves it
//! anyway), and where only the app knows, it is told to ask again (`Problem::ScrolledUp`).
//!
//! Two cases are known and accepted, where the process in the foreground is the one the mark
//! names although the agent no longer reads the terminal: a wrapper script that runs the agent in
//! its own process group and goes on once it quit (the script gets the text), and a program the
//! agent opens in its own process group, an editor say, without any hook telling (that program
//! gets it).

use std::collections::HashMap;
use std::io::{self, Write};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentEvent, Problem, SESSION_PREFIX, WaitingFor};

use super::{agent_hooks, status};

/// Between the paste and its Enter. Shells take the Enter right away, but a TUI application (a
/// coding agent's input box) may handle a paste asynchronously: an Enter in the same read can
/// land inside the paste as a line break, or before it is shown, instead of submitting it.
pub const ENTER_DELAY: Duration = Duration::from_millis(250);

/// End of a bracketed paste.
const PASTE_END: &str = "\x1b[201~";

/// One text to send.
pub struct Request {
    pub id: u64,
    pub session: String,
    pub text: String,
    pub enter: bool,
    /// Past this, the text is never pasted.
    pub deadline: Option<Instant>,
    /// Only to a coding agent that expects a message (`Problem::NotReady` otherwise).
    pub only_if_ready: bool,
    /// The only agent it is for (`agent_hooks::agent_key`); `None`: whichever expects a message.
    pub agent: Option<String>,
    /// Whether the app's client was asked for bracketed paste (see the module's doc).
    pub bracketed: Option<bool>,
}

/// Why a send stopped; `pasted`: the text is in the pane already (only the Enter failed).
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub problem: Problem,
    pub pasted: bool,
}

/// The text as pasted: CRLF becomes LF (tmux then turns every LF into CR), and the end marker of
/// a bracketed paste is removed, again and again until none is left (removing one can join the
/// halves of another), so the text can never close the paste early.
pub fn paste_text(text: &str) -> String {
    let mut text = text.replace("\r\n", "\n");
    while text.contains(PASTE_END) {
        text = text.replace(PASTE_END, "");
    }
    text
}

/// Whether a paste holds line breaks.
fn text_has_lines(text: &str) -> bool {
    text.contains(['\n', '\r'])
}

type Reply = Arc<dyn Fn(&AgentEvent) + Send + Sync>;

/// The sending threads: one per session, so requests to a session are done one after the
/// other, in the order received (a second text never lands between the first one and its
/// Enter), while a slow session never delays another. Each is answered with
/// `AgentEvent::TextSent`.
pub fn spawn(reply: impl Fn(&AgentEvent) + Send + Sync + 'static) -> Sender<Request> {
    let delay = ENTER_DELAY;
    let reply: Reply = Arc::new(reply);
    let (tx, rx) = mpsc::channel::<Request>();
    thread::spawn(move || {
        let mut workers: HashMap<String, Sender<Request>> = HashMap::new();
        for r in rx {
            let worker = workers.entry(r.session.clone()).or_insert_with(|| worker(reply.clone(), delay));
            let _ = worker.send(r);
        }
    });
    tx
}

fn worker(reply: Reply, delay: Duration) -> Sender<Request> {
    let (tx, rx) = mpsc::channel::<Request>();
    thread::spawn(move || {
        for r in rx {
            let (problem, pasted) = match send(&r, delay) {
                Ok(()) => (None, false),
                Err(f) => (Some(f.problem), f.pasted),
            };
            reply(&AgentEvent::TextSent { id: r.id, session: r.session, problem, pasted });
        }
    });
    tx
}

fn tmux(args: &[&str]) -> io::Result<Output> {
    Command::new("tmux").arg("-L").arg(protocol::tmux_socket()).args(args).stdin(Stdio::null()).output()
}

/// The app's own session names (`tc_` + letters, digits, `_`): they go into tmux commands as is.
fn session_is_plain(session: &str) -> bool {
    session.starts_with(SESSION_PREFIX) && session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A private buffer name, never used twice by this agent (nor by another agent: its pid).
fn buffer_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("tcanvas-send-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst))
}

/// What a guarded command printed: the last `tcanvas-*` line.
#[derive(Debug, PartialEq, Eq)]
enum Mark {
    /// The target is not this session (it does not exist).
    Gone,
    Dead,
    /// A tmux screen other than copy or view mode.
    Busy(String),
    /// No coding agent expects a message there any more.
    NotReady,
    Done,
}

fn mark(stdout: &str) -> Option<Mark> {
    let line = stdout.lines().rev().find(|l| l.starts_with("tcanvas-"))?;
    Some(match line.split_once(' ').map_or((line, ""), |(a, b)| (a, b)) {
        ("tcanvas-gone", _) => Mark::Gone,
        ("tcanvas-dead", _) => Mark::Dead,
        ("tcanvas-busy", mode) => Mark::Busy(mode.to_string()),
        ("tcanvas-notready", _) => Mark::NotReady,
        ("tcanvas-done", _) => Mark::Done,
        _ => return None,
    })
}

/// A pane in copy mode or view mode (scrolled up, selecting, or showing a command's output).
const COPYISH: &str = "#{||:#{==:#{pane_mode},copy-mode},#{==:#{pane_mode},view-mode}}";

/// A pane whose foreground process was the coding agent that marked it `ready`.
#[derive(Debug, PartialEq, Eq)]
pub struct ReadyPane {
    pane_pid: u32,
    /// The process in its foreground.
    agent: u32,
    /// The foreground program as tmux names it, when that name can go in a format as is.
    program: Option<String>,
    /// Who it is (`agent_hooks::agent_key`).
    key: String,
    /// `#{bracket_paste_flag}`: empty when this tmux has none.
    bracket_flag: String,
    /// The version of the tmux server.
    version: String,
    /// `#{pane_mode}`: empty when the pane shows its program.
    mode: String,
    /// The text has several lines: tmux brackets no paste while the pane is scrolled up.
    lines: bool,
}

/// A text of several lines may go to `pane`: only where they arrive as one (the module's doc).
fn check_lines(session: &str, pane: ReadyPane, client: Option<bool>, check: impl Fn() -> Result<Option<ReadyPane>, Problem>) -> Result<Option<ReadyPane>, Problem> {
    let told = |pane: &ReadyPane, client| takes_lines(&pane.bracket_flag, &pane.version, client);
    // Nothing would tell, scrolled up or not.
    if told(&pane, client).is_none() {
        return Err(Problem::SeveralLines { known: false });
    }
    if pane.mode.is_empty() {
        return if told(&pane, client) == Some(true) { Ok(Some(ReadyPane { lines: true, ..pane })) } else { Err(Problem::SeveralLines { known: true }) };
    }
    let busy = |mode: &str| Err(Problem::PaneBusy { session: session.to_string(), mode: mode.to_string() });
    if !matches!(pane.mode.as_str(), "copy-mode" | "view-mode") {
        return busy(&pane.mode);
    }
    run_guarded(session, &leave_copy_mode(session, &pane))?;
    if pane.bracket_flag.is_empty() {
        return Err(Problem::ScrolledUp);
    }
    match check()? {
        Some(now) if !now.mode.is_empty() => busy(&now.mode),
        Some(now) if told(&now, None) != Some(true) => Err(Problem::SeveralLines { known: true }),
        now => Ok(now.map(|pane| ReadyPane { lines: true, ..pane })),
    }
}

/// Whether the lines of a paste arrive as one text in a pane: `flag` is its `#{bracket_paste_flag}`
/// (empty before tmux 3.7), `client` what the app's client was asked. `None`: this tmux cannot tell.
fn takes_lines(flag: &str, version: &str, client: Option<bool>) -> Option<bool> {
    match flag {
        "1" => return Some(true),
        "0" => return Some(false),
        _ => {}
    }
    // "3.2a", "3.4"; a development version ("next-3.4", "openbsd-7.1") tells nothing.
    let (major, minor) = version.split_once('.')?;
    let minor: String = minor.chars().take_while(char::is_ascii_digit).collect();
    let mirrored = (major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?) < (3, 4);
    client.filter(|_| mirrored)
}

impl ReadyPane {
    /// True (tmux format) while the pane still is as it was found: tmux reads the mark and the
    /// foreground program again when it runs the command.
    fn condition(&self) -> String {
        let pane = format!("#{{&&:#{{m:ready *,#{{{}}}}},#{{&&:#{{==:#{{pane_pid}},{}}},#{{?#{{pane_synchronized}},0,1}}}}}}", agent_hooks::PANE_OPTION, self.pane_pid);
        let pane = match &self.program {
            Some(program) => format!("#{{&&:{pane},#{{==:#{{pane_current_command}},{program}}}}}"),
            None => pane,
        };
        if self.lines { format!("#{{&&:{pane},#{{?#{{pane_in_mode}},0,1}}}}") } else { pane }
    }
}

/// The active pane of `session`, if the process in its foreground is a coding agent that expects
/// a message, by its own mark.
fn ready_pane(session: &str) -> Result<ReadyPane, Problem> {
    let target = format!("={session}:");
    let format = format!(
        "#{{session_name}} #{{pane_dead}} #{{pane_pid}} #{{{}}}|#{{{}}}|#{{bracket_paste_flag}}|#{{version}}|#{{pane_mode}}|#{{pane_current_command}}",
        agent_hooks::PANE_OPTION,
        agent_hooks::SESSION_OPTION
    );
    let out = tmux(&["display-message", "-p", "-t", &target, &format]).map_err(|e| Problem::SendFailed { detail: e.to_string() })?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut parts = stdout.splitn(6, '|');
    let mut part = || parts.next().unwrap_or_default();
    let (pane, session_id, bracket_flag, version, mode, program) = (part(), part(), part(), part(), part(), part());
    let mut fields = pane.splitn(4, ' ');
    if fields.next() != Some(session) {
        return Err(Problem::SessionNotFound { session: session.to_string() });
    }
    if fields.next() == Some("1") {
        return Err(Problem::PaneDead { session: session.to_string() });
    }
    let pane_pid: u32 = fields.next().and_then(|p| p.parse().ok()).ok_or(Problem::NotReady)?;
    let mark = fields.next().and_then(agent_hooks::parse_mark);
    let fg = status::foreground(pane_pid).ok_or(Problem::NotReady)?;
    if agent_hooks::waiting_for(mark.as_ref(), Some(&fg)) != Some(WaitingFor::Message) {
        return Err(Problem::NotReady);
    }
    let program = Some(program.trim_end_matches('\n').to_string()).filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)));
    let session_id = agent_hooks::trusted(agent_hooks::decode_owned(session_id).as_ref(), Some(fg.pid));
    let key = agent_hooks::agent_key(pane_pid, fg.pid, session_id.as_deref());
    Ok(ReadyPane { pane_pid, agent: fg.pid, program, key, bracket_flag: bracket_flag.into(), version: version.into(), mode: mode.into(), lines: false })
}

/// One tmux command, run by the server as a whole: against the active pane of `session`, prints
/// `tcanvas-gone` (no such session), `tcanvas-dead` (dead pane), `tcanvas-busy <mode>` (a tmux
/// screen other than copy or view mode), `tcanvas-notready` (`ready` given, and no longer true),
/// or runs `act`. `cleanup` runs first on refusal. The commands are tmux syntax: blocks in braces, formats in single quotes (none holds a quote), the
/// session plain (`session_is_plain`).
fn guarded(session: &str, ready: Option<&ReadyPane>, cleanup: &str, act: &str) -> Vec<String> {
    let t = format!("={session}:");
    let refuse = |what: &str| format!("{cleanup}display-message -p -t '{t}' '{what}'");
    let act = match ready {
        Some(ready) => format!("if-shell -F -t '{t}' '{}' {{ {act} }} {{ {} }}", ready.condition(), refuse("tcanvas-notready")),
        None => act.to_string(),
    };
    let busy = format!("#{{&&:#{{pane_in_mode}},#{{?{COPYISH},0,1}}}}");
    let inner = format!("if-shell -F -t '{t}' '#{{pane_dead}}' {{ {} }} {{ if-shell -F -t '{t}' '{busy}' {{ {} }} {{ {act} }} }}", refuse("tcanvas-dead"), refuse("tcanvas-busy #{pane_mode}"));
    // Outside the target (no such session), the format is read elsewhere: the name tells.
    ["if-shell", "-F", "-t", &t, &format!("#{{!=:#{{session_name}},{session}}}"), &format!("{cleanup}display-message -p tcanvas-gone"), &inner].map(String::from).to_vec()
}

/// The paste: `paste-buffer -p -d` (the buffer goes once pasted, or is deleted on refusal). `lines`:
/// the text has several of them, which tmux never brackets in copy mode: each would be submitted on
/// its own. Copy mode is left first, unless that uncovers another tmux screen.
pub fn paste_command(session: &str, buffer: &str, ready: Option<&ReadyPane>, lines: bool) -> Vec<String> {
    let t = format!("={session}:");
    let cleanup = format!("delete-buffer -b {buffer} ; ");
    let mut act = format!("paste-buffer -p -d -b {buffer} -t '{t}' ; display-message -p tcanvas-done");
    // A message for a coding agent left it before its checks (`check_lines`).
    if lines && ready.is_none() {
        act = format!(
            "if-shell -F -t '{t}' '#{{pane_in_mode}}' {{ send-keys -t '{t}' -X cancel }} ; if-shell -F -t '{t}' '#{{pane_in_mode}}' {{ {cleanup}display-message -p -t '{t}' 'tcanvas-busy #{{pane_mode}}' }} {{ {act} }}"
        );
    }
    guarded(session, ready, &cleanup, &act)
}

/// Copy mode (or view mode) left, while the pane still is as it was found.
fn leave_copy_mode(session: &str, ready: &ReadyPane) -> Vec<String> {
    let t = format!("={session}:");
    let act = format!("if-shell -F -t '{t}' '#{{pane_in_mode}}' {{ send-keys -t '{t}' -X cancel }} ; display-message -p tcanvas-done");
    guarded(session, Some(ready), "", &act)
}

/// The Enter: copy mode (or view mode) left first, then Enter, unless that uncovers another tmux
/// screen (modes stack: copy mode over the clock), which would take it.
pub fn enter_command(session: &str, ready: Option<&ReadyPane>) -> Vec<String> {
    let t = format!("={session}:");
    let act = format!(
        "if-shell -F -t '{t}' '#{{pane_in_mode}}' {{ send-keys -t '{t}' -X cancel }} ; if-shell -F -t '{t}' '#{{pane_in_mode}}' {{ display-message -p -t '{t}' 'tcanvas-busy #{{pane_mode}}' }} {{ send-keys -t '{t}' Enter ; display-message -p tcanvas-done }}"
    );
    guarded(session, ready, "", &act)
}

/// Runs a guarded command: `Ok(())` when it acted.
fn run_guarded(session: &str, args: &[String]) -> Result<(), Problem> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = tmux(&args).map_err(|e| Problem::SendFailed { detail: e.to_string() })?;
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    match mark(&String::from_utf8_lossy(&out.stdout)) {
        Some(Mark::Done) => Ok(()),
        Some(Mark::Gone) => Err(Problem::SessionNotFound { session: session.to_string() }),
        Some(Mark::Dead) => Err(Problem::PaneDead { session: session.to_string() }),
        Some(Mark::NotReady) => Err(Problem::NotReady),
        Some(Mark::Busy(mode)) => Err(Problem::PaneBusy { session: session.to_string(), mode }),
        None if stderr.contains("no server running") || stderr.contains("error connecting") || stderr.contains("can't find") => Err(Problem::SessionNotFound { session: session.to_string() }),
        None => Err(Problem::SendFailed { detail: stderr }),
    }
}

/// Pastes the text into the active pane of the session, then presses Enter after `delay` when
/// asked. Nothing is pasted once the deadline has passed.
pub fn send(r: &Request, delay: Duration) -> Result<(), Failure> {
    let session = r.session.as_str();
    let not_sent = |problem| Failure { problem, pasted: false };
    if !session_is_plain(session) {
        return Err(not_sent(Problem::SessionNotFound { session: session.to_string() }));
    }
    let expired = || r.deadline.is_some_and(|d| Instant::now() >= d);
    // Right before each tmux command that acts.
    let check = || {
        if !r.only_if_ready {
            return Ok(None);
        }
        let ready = ready_pane(session)?;
        if r.agent.as_ref().is_some_and(|agent| *agent != ready.key) { Err(Problem::NotReady) } else { Ok(Some(ready)) }
    };
    let lines = |ready: Option<ReadyPane>| match &ready {
        Some(_) if text_has_lines(&r.text) => check_lines(session, ready.expect("some"), r.bracketed, check),
        _ => Ok(ready),
    };
    if expired() {
        return Err(not_sent(Problem::Expired));
    }
    let text = paste_text(&r.text);
    let pasted = !text.is_empty();
    let mut pasted_in = None;
    if pasted {
        let buffer = buffer_name();
        load_buffer(&buffer, text.as_bytes()).map_err(not_sent)?;
        if expired() {
            let _ = tmux(&["delete-buffer", "-b", &buffer]);
            return Err(not_sent(Problem::Expired));
        }
        match check().and_then(lines).and_then(|ready| run_guarded(session, &paste_command(session, &buffer, ready.as_ref(), text_has_lines(&r.text))).map(|()| ready)) {
            Ok(ready) => pasted_in = ready,
            Err(problem) => {
                // Refused (by the command: buffer deleted there), or tmux failed: never left behind.
                let _ = tmux(&["delete-buffer", "-b", &buffer]);
                return Err(not_sent(problem));
            }
        }
    }
    if r.enter {
        thread::sleep(delay);
        // Another pane or another agent, ready too, may hold a draft of its own.
        let same = |ready: &Option<ReadyPane>| match (&pasted_in, ready) {
            (Some(before), Some(now)) => (before.pane_pid, before.agent) == (now.pane_pid, now.agent),
            _ => true,
        };
        check()
            .and_then(|ready| if same(&ready) { Ok(ready) } else { Err(Problem::NotReady) })
            .and_then(|ready| run_guarded(session, &enter_command(session, ready.as_ref())))
            .map_err(|problem| Failure { problem, pasted })?;
    }
    Ok(())
}

/// Loads a tmux buffer from stdin: the text never travels on a command line.
fn load_buffer(name: &str, bytes: &[u8]) -> Result<(), Problem> {
    let failed = |e: io::Error| Problem::SendFailed { detail: e.to_string() };
    let mut child = Command::new("tmux")
        .arg("-L")
        .arg(protocol::tmux_socket())
        .args(["load-buffer", "-b", name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let written = child.stdin.take().expect("piped stdin").write_all(bytes);
    let out = child.wait_with_output().map_err(failed)?;
    written.map_err(failed)?;
    if out.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(Problem::SendFailed { detail })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(session: &str, enter: bool, deadline: Option<Instant>) -> Request {
        Request { id: 1, session: session.into(), text: "x".into(), enter, deadline, only_if_ready: false, agent: None, bracketed: None }
    }

    #[test]
    fn the_pasted_text_cannot_close_the_paste() {
        assert_eq!(paste_text("echo one\r\necho two\n"), "echo one\necho two\n");
        assert_eq!(paste_text("a\x1b[201~b"), "ab");
        assert_eq!(paste_text("a\x1b[20\x1b[201~1~b"), "ab", "no marker left once one is removed");
        assert_eq!(paste_text("\x1b[2\x1b[20\x1b[201~1~01~"), "");
        assert_eq!(paste_text("café 日本 \t🎉"), "café 日本 \t🎉");
        assert_eq!(paste_text("lone\rcr"), "lone\rcr", "a lone CR stays (what Enter sends)");
    }

    #[test]
    fn only_the_apps_own_session_names() {
        for bad in ["main", "tc_x:1", "tc_x.0", "tc_x y", "tc_'x", "tc_{x}", "tc_x;y", ""] {
            assert_eq!(send(&request(bad, false, None), Duration::ZERO), Err(Failure { problem: Problem::SessionNotFound { session: bad.into() }, pasted: false }), "{bad:?}");
        }
        assert!(session_is_plain("tc_ab12_cd"));
    }

    #[test]
    fn an_expired_request_is_never_pasted() {
        let past = Instant::now() - Duration::from_millis(1);
        assert_eq!(send(&request("tc_x", true, Some(past)), Duration::ZERO), Err(Failure { problem: Problem::Expired, pasted: false }));
    }

    #[test]
    fn buffer_names_are_never_reused() {
        let (a, b) = (buffer_name(), buffer_name());
        assert_ne!(a, b);
        assert!(a.starts_with(&format!("tcanvas-send-{}-", std::process::id())));
    }

    #[test]
    fn the_checks_and_the_action_are_one_tmux_command() {
        let paste = paste_command("tc_x", "b1", None, false);
        assert_eq!(paste[..6], ["if-shell", "-F", "-t", "=tc_x:", "#{!=:#{session_name},tc_x}", "delete-buffer -b b1 ; display-message -p tcanvas-gone"]);
        assert_eq!(paste.len(), 7, "{paste:?}");
        let inner = &paste[6];
        assert!(inner.starts_with("if-shell -F -t '=tc_x:' '#{pane_dead}' { delete-buffer -b b1 ; display-message"), "{inner}");
        assert!(inner.ends_with("{ paste-buffer -p -d -b b1 -t '=tc_x:' ; display-message -p tcanvas-done } }"), "{inner}");
        assert!(!inner.contains("cancel"), "copy mode is kept for the paste");
        let enter = enter_command("tc_x", None);
        assert!(enter[6].contains("send-keys -t '=tc_x:' -X cancel } ; if-shell -F -t '=tc_x:' '#{pane_in_mode}'"), "{}", enter[6]);
        assert!(enter[6].contains("send-keys -t '=tc_x:' Enter ; display-message -p tcanvas-done"));
    }

    #[test]
    fn the_ready_check_is_in_the_command_that_acts() {
        let ready =
            ReadyPane { pane_pid: 42, agent: 43, program: Some("claude".into()), key: "42 43 s".into(), bracket_flag: String::new(), version: "3.2a".into(), mode: String::new(), lines: false };
        let cond = "'#{&&:#{&&:#{m:ready *,#{@tc_agent}},#{&&:#{==:#{pane_pid},42},#{?#{pane_synchronized},0,1}}},#{==:#{pane_current_command},claude}}'";
        let paste = &paste_command("tc_x", "b1", Some(&ready), true)[6];
        assert!(paste.contains(&format!("if-shell -F -t '=tc_x:' {cond} {{ paste-buffer -p -d -b b1 -t '=tc_x:' ; display-message -p tcanvas-done }} {{ delete-buffer -b b1 ; display-message -p -t '=tc_x:' 'tcanvas-notready' }}")), "{paste}");
        let enter = &enter_command("tc_x", Some(&ready))[6];
        let at = enter.find(cond).expect("checked");
        assert!(at < enter.find("cancel").unwrap() && at < enter.find("Enter").unwrap(), "{enter}");
        assert!(!ReadyPane { program: None, ..ready }.condition().contains("pane_current_command"));
    }

    #[test]
    fn marks() {
        assert_eq!(mark("tcanvas-done\n"), Some(Mark::Done));
        assert_eq!(mark("tcanvas-busy clock-mode\n"), Some(Mark::Busy("clock-mode".into())));
        assert_eq!(mark("noise\ntcanvas-dead\n"), Some(Mark::Dead));
        assert_eq!(mark("tcanvas-gone"), Some(Mark::Gone));
        assert_eq!(mark("tcanvas-notready\n"), Some(Mark::NotReady));
        assert_eq!(mark(""), None);
    }

    #[test]
    fn several_lines_need_a_tmux_that_tells_they_arrive_as_one_text() {
        assert_eq!([takes_lines("1", "3.7", None), takes_lines("0", "3.7", Some(true))], [Some(true), Some(false)], "tmux tells");
        for version in ["3.2a", "3.3", "3.3a", "2.9"] {
            assert_eq!([Some(true), Some(false), None].map(|client| takes_lines("", version, client)), [Some(true), Some(false), None], "{version}: its client knows");
        }
        for version in ["3.4", "3.5a", "3.6", "3.10", "4.0", "next-3.4", "openbsd-7.1", ""] {
            assert_eq!(takes_lines("", version, Some(true)), None, "{version}");
        }
    }
}
