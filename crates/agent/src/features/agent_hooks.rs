//! Coding agents (Claude Code, Codex, Gemini CLI, Copilot CLI, Qwen Code) tell tcanvas when
//! they wait for the user, through their own lifecycle hooks.
//!
//! - Sink: `tcanvas-agent hook <event>` runs from any agent's hook. It sets the tmux pane
//!   option `@tc_agent` to `<working|ready|asking|background> <pid,pid,...>` (the hook's ancestors, so the
//!   status loop can check that the mark belongs to the process in the foreground), or unsets
//!   it when the session ends. `ready` (the turn is over, a message is expected) is only ever
//!   written when that is sure: text and Enter may be sent to such a pane, and an Enter on a
//!   permission prompt usually means "Yes". Anything else that needs the user is `asking`.
//!   `background` is a turn that is over while work the agent started still runs behind it
//!   (a subagent, a monitor...): nobody is asked anything yet, and nothing may be typed to it.
//!   Who has a question pending is kept apart (`QUESTION_OPTION`), so that a tool of the main
//!   agent that replaces a subagent's `asking` never turns its question into `background`.
//!   From the JSON payload on stdin it also keeps the agent's session id, transcript path and
//!   last prompt in pane options next to the mark (hex encoded, tagged with the same pids), set
//!   in the same `tmux` call. It only acts inside the tcanvas tmux server, prints `{}` (a valid
//!   "no decision" for every agent) and always exits 0: it can never block an agent.
//!   On a submitted prompt and on a turn end it also moves a mark (`PROMPTS_OPTION`,
//!   `TURNS_OPTION`) in that same call, with the commit checked out in the agent's folder at that
//!   moment (`git rev-parse`, bounded by `HEAD_WAIT`: a slow repository costs the head, never the
//!   hook's time).
//!   Prompts, tool calls and subagent starts and stops also go to the pane's activity journal
//!   (`activity`), once the mark is set: a channel of its own, which never changes the mark.
//! - Adapters: `install` writes one hook entry per useful event into each detected agent's
//!   config, merged with what is already there; `uninstall` removes only those entries.
//! - Task integration, opt-in and separate from the status hooks (`Part::Tasks`): for the agents
//!   whose session start hook output reaches the model, an entry running
//!   `tcanvas-agent task prime --hook <form>` (the open tasks, see `task_cli`) in the output form
//!   that agent reads, and for the agents that read skills from a folder the `tcanvas-tasks`
//!   skill (`task_skill`). An entry the user changed (a matcher, a timeout) is kept and counts;
//!   an edited skill is never overwritten nor removed.
//! - Each agent is handled on its own: a settings file that does not read stops that agent only.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use protocol::{TaskHooks, WaitingFor};
use serde_json::{Map, Value, json};

use super::status::{self, Foreground};
use super::task_cli::HookForm;
use super::task_skill::{self, SkillChange, SkillState};

/// What an agent is doing, as published by its hooks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentState {
    Working,
    /// Its turn is over: it expects a message.
    Ready,
    /// It asks for a permission or a choice, or for something unknown.
    Asking,
    /// Its turn is over, but work it started still runs behind it (a subagent, a monitor, a
    /// workflow, a teammate: never a plain shell command). It will come back by itself: the user
    /// is not expected, and no message is offered either (it is not `Ready`).
    Background,
}

/// What a hook event does to the mark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkChange {
    Clear,
    Set(AgentState),
    /// `Ready`, unless the mark says the agent is asking: decided by tmux, in the hook's own call.
    ReadyUnlessAsking,
    /// `Background`, unless the mark says the agent is asking: decided by tmux too.
    BackgroundUnlessAsking,
    /// `Asking`, unless the mark already says `ready` or `background` (it stays as it is):
    /// decided by tmux too.
    AskingUnlessReady,
}

/// A parsed `@tc_agent` value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AgentMark {
    pub state: AgentState,
    /// Ancestors of the hook process; one of them is the agent itself.
    pub pids: Vec<u32>,
}

pub const PANE_OPTION: &str = "@tc_agent";

/// Hook event name (any agent's casing) and its payload -> what becomes of the mark (`None`: not
/// an event of ours). An Enter on a question may approve it, while a message that is not offered
/// costs little: in doubt, `Asking`.
///
/// - A turn end is `Ready` when the agent says that nothing but shell commands still runs behind
///   it (they ask for no permission).
/// - With work of another kind that is active (`Behind::Active`) it is `Background`: that work
///   will report by itself. Its questions come as `PermissionRequest` or `Notification`
///   (`Asking`); a pending one stays at the turn end, even when a tool of the main agent replaced
///   the mark since (`QUESTION_OPTION`, decided by tmux in the hook's own call).
/// - With work of another kind that is surely finished or idle, or with a payload that says
///   nothing of it, a pending `Asking` stays, even when it was a permission the user refused: no
///   message is offered then, until the next prompt, tool or question answered.
/// - Any entry whose status is not known to be active, finished or idle (missing, new, not a
///   string), an entry that is not an object, or a list that is not one: `Asking`, as before
///   #106. A `ready` mark lets text and Enter through, so only what is sure is `Ready`.
/// - `idle_prompt` (nothing typed since the turn ended) only confirms `Ready` or `Background`:
///   after a turn that was interrupted it does not tell what is on screen.
/// - Any other notification, or a payload that did not read, is a question.
/// - `session_crons` (scheduled wakeups, a `/loop`) is left out on purpose: whether it alone means
///   `Background` or `Ready` is an open point of #107, settled by what real sessions show.
pub fn state_of(event: &str, payload: Option<&Value>) -> Option<MarkChange> {
    use AgentState::{Asking, Ready, Working};
    Some(match event.to_ascii_lowercase().as_str() {
        "userpromptsubmit" | "userpromptsubmitted" | "beforeagent" | "posttooluse" | "aftertool" => MarkChange::Set(Working),
        "stop" | "agentstop" | "afteragent" => match payload {
            None => MarkChange::Set(Asking),
            Some(p) => match p.get("background_tasks").map(behind) {
                None | Some(Behind::Inactive) => MarkChange::ReadyUnlessAsking,
                Some(Behind::Nothing) => MarkChange::Set(Ready),
                Some(Behind::Active) => MarkChange::BackgroundUnlessAsking,
                Some(Behind::Unknown) => MarkChange::Set(Asking),
            },
        },
        "notification" if notification_type(payload) == Some("idle_prompt") => MarkChange::AskingUnlessReady,
        "notification" | "permissionrequest" => MarkChange::Set(Asking),
        "sessionend" => MarkChange::Clear,
        _ => return None,
    })
}

/// The type of a notification: `notification_type` for every agent that has the event.
fn notification_type(payload: Option<&Value>) -> Option<&str> {
    payload?.get("notification_type")?.as_str()
}

/// What still runs behind a turn end, by its `background_tasks` (Claude Code, Qwen Code).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Behind {
    /// No entry, or only shell commands (whatever their status): they ask for no permission.
    Nothing,
    /// Entries of another kind (subagent, monitor, workflow, teammate, cloud session, MCP task,
    /// an unknown kind), all of them known, at least one active.
    Active,
    /// Entries of another kind, all of them surely finished or idle.
    Inactive,
    /// An entry whose status is not known (missing, new, not a string), an entry that is not an
    /// object, or `background_tasks` that is not a list: it may be showing a question.
    Unknown,
}

/// Statuses of a background task, compared without case. Only these are trusted: any other
/// status makes the turn end `Asking` (a wrong `ready` may have an Enter approve a question).
/// Claude Code documents `running` only; the lists are settled from real payloads in #107.
const ACTIVE_STATUSES: [&str; 2] = ["running", "pending"];
const INACTIVE_STATUSES: [&str; 8] = ["completed", "failed", "killed", "stopped", "cancelled", "canceled", "idle", "done"];

fn behind(tasks: &Value) -> Behind {
    let Some(all) = tasks.as_array() else { return Behind::Unknown };
    let is = |list: &[&str], status: &str| list.iter().any(|known| status.trim().eq_ignore_ascii_case(known));
    let (mut active, mut inactive) = (false, false);
    for task in all {
        let Some(task) = task.as_object() else { return Behind::Unknown };
        if task.get("type").and_then(Value::as_str).is_some_and(|t| t.trim().eq_ignore_ascii_case("shell")) {
            continue;
        }
        match task.get("status").and_then(Value::as_str) {
            Some(s) if is(&ACTIVE_STATUSES, s) => active = true,
            Some(s) if is(&INACTIVE_STATUSES, s) => inactive = true,
            _ => return Behind::Unknown,
        }
    }
    match (active, inactive) {
        (true, _) => Behind::Active,
        (false, true) => Behind::Inactive,
        (false, false) => Behind::Nothing,
    }
}

pub fn format_mark(state: AgentState, pids: &[u32]) -> String {
    let word = match state {
        AgentState::Working => "working",
        AgentState::Ready => "ready",
        AgentState::Asking => "asking",
        AgentState::Background => "background",
    };
    let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
    format!("{word} {}", pids.join(","))
}

pub fn parse_mark(value: &str) -> Option<AgentMark> {
    let (word, pids) = value.trim().split_once(' ').unwrap_or((value.trim(), ""));
    let state = match word {
        "working" => AgentState::Working,
        "ready" => AgentState::Ready,
        // `waiting`: written by a version that did not tell the two apart.
        "asking" | "waiting" => AgentState::Asking,
        "background" => AgentState::Background,
        _ => return None,
    };
    Some(AgentMark { state, pids: pids.split(',').filter_map(|p| p.parse().ok()).collect() })
}

/// The mark, if the process in the foreground is one of those that wrote it: an agent that quit
/// leaves its mark behind.
pub fn trusted_mark<'a>(mark: Option<&'a AgentMark>, fg: Option<&Foreground>) -> Option<&'a AgentMark> {
    let fg = fg?;
    mark.filter(|m| m.pids.contains(&fg.pid))
}

/// What the agent in the foreground waits for, by its own mark. A message only when nothing
/// suggests the agent is gone: a process without a command line is ending, and a shell at its
/// prompt would run the message.
pub fn waiting_for(mark: Option<&AgentMark>, fg: Option<&Foreground>) -> Option<WaitingFor> {
    match trusted_mark(mark, fg)?.state {
        AgentState::Working | AgentState::Background => None,
        AgentState::Asking => Some(WaitingFor::Choice),
        AgentState::Ready => fg.filter(|f| !f.cmdline.trim().is_empty() && !status::is_prompt_shell(&f.cmdline)).map(|_| WaitingFor::Message),
    }
}

/// What tells a coding agent from any other: its pane, its process, and its own session (another
/// conversation in the same process is another one to answer).
pub fn agent_key(pane_pid: u32, agent: u32, session_id: Option<&str>) -> String {
    format!("{pane_pid} {agent} {}", session_id.unwrap_or_default())
}

/// The processes a hook's mark names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Owners {
    /// Every ancestor of the hook: for a mark that only tells a status.
    all: Vec<u32>,
    /// For a `ready` mark, under which text may be typed: the ancestors up to the process in the
    /// terminal's foreground. Those above it (a shell started inside the pane's shell, say) are
    /// in the foreground again once the agent quits. `None`: what is typed in the pane may not
    /// reach the agent, which is never `ready` then.
    typed_to: Option<Vec<u32>>,
}

impl Owners {
    fn of_hook() -> Owners {
        let all = ancestors();
        // `$TMUX`: socket, server pid, session.
        let server = std::env::var("TMUX").ok().and_then(|t| t.rsplit(',').nth(1)?.parse().ok());
        let leader = all.iter().find_map(|&p| status::terminal_foreground(p));
        let typed_to = typed_to(&all, leader, server, status::terminal_of).filter(|pids| reads_terminal(pids));
        Owners { all, typed_to }
    }
}

/// `pids` (closest first) up to `leader`, the process in the foreground of the hook's terminal,
/// if that terminal is the pane's own: from `leader` up to the tmux `server`, every process is on
/// the same one. Anything unclear (a job in the background, a terminal inside the pane, a broken
/// chain) is `None`.
fn typed_to(pids: &[u32], leader: Option<u32>, server: Option<u32>, terminal_of: impl Fn(u32) -> Option<i64>) -> Option<Vec<u32>> {
    let leader_at = pids.iter().position(|&p| Some(p) == leader)?;
    let server_at = pids.iter().position(|&p| Some(p) == server)?;
    let terminal = terminal_of(pids[leader_at])?;
    let same = pids.get(leader_at..server_at)?.iter().all(|&p| terminal_of(p) == Some(terminal));
    same.then(|| pids[..=leader_at].to_vec())
}

/// Whether the agent running the hook (the closest coding agent in `pids`) can be typed to: one
/// run by another agent, or in a script, has no terminal as its input, and its turn end says
/// nothing of the agent on screen. No known agent in `pids`: nothing against it.
fn reads_terminal(pids: &[u32]) -> bool {
    let Some(agent) = pids.iter().find(|&&p| status::cmdline_of(p).is_some_and(|c| protocol::coding_agent::is_coding_agent(&c))) else { return true };
    fs::read_link(format!("/proc/{agent}/fd/0")).is_ok_and(|t| t.starts_with("/dev/pts") || t.starts_with("/dev/tty"))
}

/// Parent pids of the current process, closest first (stops at init).
fn ancestors() -> Vec<u32> {
    let mut pids = Vec::new();
    let mut pid = std::os::unix::process::parent_id();
    while pid > 1 && pids.len() < MAX_PIDS {
        pids.push(pid);
        pid = status::parent_of(pid).unwrap_or(0);
    }
    pids
}

// ---------------------------------------------------------------------------------------
// Payload: what the agent tells about itself on stdin

/// Pane options next to `@tc_agent`, as `<owner pids> <hex>` (see `encode_owned`).
pub const SESSION_OPTION: &str = "@tc_agent_session";
pub const TRANSCRIPT_OPTION: &str = "@tc_agent_transcript";
pub const PROMPT_OPTION: &str = "@tc_agent_prompt";
/// Longest prompt kept, in characters (the card shows one elided line of it).
pub const PROMPT_MAX_CHARS: usize = 500;
/// Longer session ids and transcript paths are dropped: hex doubles them, and the whole
/// `tmux` call (mark included) must stay far below tmux's command size limit.
const SESSION_ID_MAX_BYTES: usize = 512;
const TRANSCRIPT_MAX_BYTES: usize = 1024;
/// At most this many owner pids are recorded (in the mark and with each value).
const MAX_PIDS: usize = 16;

/// The useful part of a hook payload. Every field is optional: agents differ, and a
/// malformed payload simply gives nothing.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Payload {
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    /// Only on prompt-submit events, when the user typed it; already one line and truncated.
    pub prompt: Option<String>,
    /// What the event tells of the questions pending in the pane (`QUESTION_OPTION`).
    pub question: Option<QuestionChange>,
}

/// Pane option listing who has a question pending: `-<token>-` per agent (`asker_token`), set
/// by a permission request or an attention notification and kept until that very agent moves on
/// (a tool of it is over, so it was answered) or the user submits a prompt. A tool of the main
/// agent that replaces the `asking` mark meanwhile does not hide a subagent's question: a turn
/// end with work still active behind it reads this list too (`NOT_ASKING_NOR_ASKED`).
pub const QUESTION_OPTION: &str = "@tc_agent_question";
/// Longer agent ids are not trusted: such an asker is `UNKNOWN_ASKER`.
const AGENT_ID_MAX_BYTES: usize = 64;
/// The asker of a payload that did not read, or whose agent id is not usable: no event ever
/// names it again, so its question stays until the user submits a prompt.
const UNKNOWN_ASKER: &str = "x";

/// What an event does to the questions pending in the pane.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum QuestionChange {
    /// This agent (its token) asks something.
    Asked(String),
    /// This agent (its token) finished a tool: whatever it asked was answered.
    MovedOn(String),
    /// The user submitted a prompt: nothing is pending any more.
    Settled,
}

/// The token of the agent a payload comes from, as stored in `QUESTION_OPTION`: the hex of its
/// `agent_id` (Claude Code names the subagent that runs the hook this way), or of `main` when the
/// payload names none. `None` when the payload did not read or the id is not usable. Hex: nothing
/// in an id can then reach tmux's formats, nor end a token early.
fn asker_token(value: Option<&Value>) -> Option<String> {
    let obj = value?.as_object()?;
    match ["agent_id", "agentId"].iter().find_map(|n| obj.get(*n)) {
        None | Some(Value::Null) => Some(encode_value("main")),
        Some(id) => id.as_str().map(str::trim).filter(|id| !id.is_empty() && id.len() <= AGENT_ID_MAX_BYTES && !id.chars().any(is_hidden_char)).map(encode_value),
    }
}

/// What an event does to the pending questions (`None`: nothing).
fn question_of(event: &str, value: Option<&Value>) -> Option<QuestionChange> {
    if is_prompt_event(event) {
        // A prompt the agent submitted by itself (a finished task reporting) answers nothing.
        let obj = value?.as_object()?;
        let automatic = obj.get("prompt").and_then(Value::as_str).is_some_and(|p| !typed_by_user(p.trim()));
        return (!automatic).then_some(QuestionChange::Settled);
    }
    match state_of(event, value)? {
        MarkChange::Set(AgentState::Asking) if matches!(event.to_ascii_lowercase().as_str(), "notification" | "permissionrequest") => {
            Some(QuestionChange::Asked(asker_token(value).unwrap_or_else(|| UNKNOWN_ASKER.to_string())))
        }
        MarkChange::Set(AgentState::Working) => asker_token(value).map(QuestionChange::MovedOn),
        _ => None,
    }
}

/// Events that carry the prompt the user just submitted.
fn is_prompt_event(event: &str) -> bool {
    matches!(event.to_ascii_lowercase().as_str(), "userpromptsubmit" | "userpromptsubmitted" | "beforeagent")
}

/// Pane options marking the last prompt submitted and the last turn ended by a coding agent in the
/// pane: each event writes a new token (its time and the hook's pid), in the hook's single tmux
/// call (no read first: concurrent hooks never lose one). Never unset (not even at `SessionEnd`):
/// a reader tells a new prompt or a new turn end from a token that changed.
pub const PROMPTS_OPTION: &str = "@tc_agent_prompt_mark";
pub const TURNS_OPTION: &str = "@tc_agent_turn_mark";

/// The counter an event moves: a submitted prompt, or the end of a turn (the agent's reply is
/// over: `Stop`, `agentStop`, `AfterAgent`). Attention requests (`Notification`,
/// `PermissionRequest`) and tool events move none: the turn goes on.
pub fn counter_of(event: &str) -> Option<&'static str> {
    if is_prompt_event(event) {
        return Some(PROMPTS_OPTION);
    }
    matches!(event.to_ascii_lowercase().as_str(), "stop" | "agentstop" | "afteragent").then_some(TURNS_OPTION)
}

/// `; set -p -t <pane> <option> <token>`: the mark's new value, chained to the hook's call.
pub fn counter_args(pane: &str, option: &str, token: &str) -> Vec<String> {
    [";", "set", "-p", "-t", pane, option, token].map(String::from).to_vec()
}

/// A token no other hook writes: the time in nanoseconds and this process's id.
pub fn mark_token(nanos: u128, pid: u32) -> String {
    format!("{nanos}-{pid}")
}

/// A mark's option value: its token, then the commit checked out when it was written, if known.
pub fn mark_value(token: &str, head: Option<&str>) -> String {
    match head {
        Some(head) => format!("{token} {head}"),
        None => token.to_string(),
    }
}

/// A commit id as git prints it (SHA-1 or SHA-256, lowercase hex).
fn is_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A mark's option value read back: the mark (its token) and the head recorded with it. A value
/// of an older writer (the token alone) has no head; anything after the token that is not a
/// commit id is no head either.
pub fn split_mark(value: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else { return (None, None) };
    match value.split_once(' ') {
        Some((token, head)) => (Some(token.to_string()), Some(head.trim().to_string()).filter(|h| is_commit(h))),
        None => (Some(value.to_string()), None),
    }
}

/// How long a hook waits for the commit of its folder: past that, the mark goes without it.
pub const HEAD_WAIT: Duration = Duration::from_millis(250);

/// The commit checked out in `dir`, through the agent's git helper (redirecting variables
/// removed, no optional locks), or `None` when git does not answer within `wait`, fails, or
/// `dir` is not in a repository. A git still running is killed.
pub fn head_of(dir: &Path, wait: Duration) -> Option<String> {
    let mut child = super::changes::git_command(dir)
        .args(["rev-parse", "-q", "--verify", "HEAD^{commit}"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let until = std::time::Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if std::time::Instant::now() >= until => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(out.trim().to_string()).filter(|h| is_commit(h))
}

/// The folder a hook works in: the payload's `cwd` (the agent's), else the hook's own.
pub fn hook_dir(value: Option<&Value>) -> Option<PathBuf> {
    let given = value.and_then(|v| v.get("cwd")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    given.filter(|p| p.is_absolute()).or_else(|| std::env::current_dir().ok())
}

/// First JSON value of `reader`, without waiting for the end of the stream (some callers
/// leave stdin open). `None` for empty or invalid input.
pub fn read_payload(reader: impl Read) -> Option<Value> {
    serde_json::Deserializer::from_reader(io::BufReader::new(reader)).into_iter::<Value>().next()?.ok()
}

/// Fields of a payload, under the names each agent uses (snake_case for Claude Code, Codex,
/// Gemini CLI and Qwen Code; camelCase for Copilot CLI).
pub fn payload_of(event: &str, value: Option<&Value>) -> Payload {
    let question = question_of(event, value);
    let Some(obj) = value.and_then(Value::as_object) else { return Payload { question, ..Payload::default() } };
    let field = |names: &[&str]| names.iter().find_map(|n| obj.get(*n).and_then(Value::as_str)).map(str::trim).filter(|s| !s.is_empty());
    let bounded = |max: usize| move |s: &str| Some(s.to_string()).filter(|s| s.len() <= max && !s.chars().any(is_hidden_char));
    Payload {
        session_id: field(&["session_id", "sessionId"]).and_then(bounded(SESSION_ID_MAX_BYTES)),
        transcript: field(&["transcript_path", "transcriptPath"]).and_then(bounded(TRANSCRIPT_MAX_BYTES)),
        prompt: if is_prompt_event(event) { field(&["prompt"]).filter(|p| typed_by_user(p)).and_then(one_line) } else { None },
        question,
    }
}

/// Claude Code also submits, as prompts, what its own agents and background tasks report. They
/// start a turn like any other, but are not what the user asked: the last prompt stays.
pub fn typed_by_user(prompt: &str) -> bool {
    const AUTOMATIC: [&str; 5] = ["<agent-message ", "<teammate-message ", "<task-notification>", "Another Claude session sent a message:", "[SYSTEM NOTIFICATION"];
    !AUTOMATIC.iter().any(|start| prompt.starts_with(start))
}

/// Control characters and Unicode bidi controls (marks, embeddings, overrides, isolates):
/// invisible, and able to reorder the text drawn around them.
pub fn is_hidden_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The prompt on one line (any run of whitespace becomes a space, control and bidi
/// characters are dropped), at most `PROMPT_MAX_CHARS` characters with an ellipsis when cut.
pub fn one_line(text: &str) -> Option<String> {
    let visible: String = text.chars().filter(|&c| c.is_whitespace() || !is_hidden_char(c)).collect();
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= PROMPT_MAX_CHARS {
        return Some(line);
    }
    let mut cut: String = line.chars().take(PROMPT_MAX_CHARS - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    Some(cut)
}

/// Hex of the UTF-8 bytes: nothing a prompt contains (tabs, newlines, `#{...}`) can then
/// break the `list-panes` rows or be expanded by tmux.
pub fn encode_value(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

/// Inverse of `encode_value`; `None` for an empty, malformed or non UTF-8 value.
pub fn decode_value(hex: &str) -> Option<String> {
    let hex = hex.trim();
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..hex.len()).step_by(2).map(|i| hex.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect();
    String::from_utf8(bytes?).ok()
}

/// A stored payload value and its owner: the ancestors of the hook that wrote it, as in
/// the mark. Another agent started later in the same pane is not among them, so it never
/// inherits a prompt or a transcript it did not send (with or without a session id).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Owned {
    pub pids: Vec<u32>,
    pub text: String,
}

impl Owned {
    pub fn owned_by(&self, pid: u32) -> bool {
        self.pids.contains(&pid)
    }
}

/// The text of a stored value if `agent_pid` (the foreground process, when it holds a
/// trusted mark) wrote it; `None` otherwise.
pub fn trusted(value: Option<&Owned>, agent_pid: Option<u32>) -> Option<String> {
    let pid = agent_pid?;
    value.filter(|v| v.owned_by(pid)).map(|v| v.text.clone())
}

/// `<pid,pid,...> <hex>`.
pub fn encode_owned(pids: &[u32], text: &str) -> String {
    let pids: Vec<String> = pids.iter().take(MAX_PIDS).map(u32::to_string).collect();
    format!("{} {}", pids.join(","), encode_value(text))
}

/// Inverse of `encode_owned`; `None` without an owner or with a malformed value.
pub fn decode_owned(value: &str) -> Option<Owned> {
    let (pids, hex) = value.trim().split_once(' ')?;
    let pids: Vec<u32> = pids.split(',').filter_map(|p| p.parse().ok()).collect();
    if pids.is_empty() {
        return None;
    }
    Some(Owned { pids, text: decode_value(hex)? })
}

/// True (tmux format) unless the pane's mark says its agent is asking (`waiting`: see
/// `parse_mark`).
const NOT_ASKING: &str = "#{?#{||:#{m:asking *,#{@tc_agent}},#{m:waiting *,#{@tc_agent}}},0,1}";
/// True (tmux format) unless the pane's mark says its agent is ready, or that its turn is over
/// with work still running behind it: an idle notification changes neither.
const NOT_READY: &str = "#{?#{||:#{m:ready *,#{@tc_agent}},#{m:background *,#{@tc_agent}}},0,1}";
/// True (tmux format) unless the pane's mark says its agent is asking, or some agent of it has a
/// question pending (`QUESTION_OPTION` not empty).
const NOT_ASKING_NOR_ASKED: &str = "#{?#{||:#{||:#{m:asking *,#{@tc_agent}},#{m:waiting *,#{@tc_agent}}},#{@tc_agent_question}},0,1}";

/// Arguments of the single `tmux` call a hook makes (commands chained with `;`):
/// set the mark and whatever the payload brings, or unset all of it on `SessionEnd`.
pub fn tmux_args(pane: &str, change: MarkChange, owners: &Owners, payload: &Payload) -> Vec<String> {
    let mut args = Vec::new();
    let mut sets: Vec<(&str, Option<String>)> = Vec::new();
    let pids = &owners.all;
    // The mark, the condition tmux checks first, and the mark written when it is false (none:
    // the mark stays as it is).
    let (state, condition, otherwise) = match change {
        MarkChange::Clear => (None, None, None),
        MarkChange::Set(state) => (Some(state), None, None),
        MarkChange::ReadyUnlessAsking => (Some(AgentState::Ready), Some(NOT_ASKING), None),
        MarkChange::BackgroundUnlessAsking => (Some(AgentState::Background), Some(NOT_ASKING_NOR_ASKED), Some(AgentState::Asking)),
        MarkChange::AskingUnlessReady => (Some(AgentState::Asking), Some(NOT_READY), None),
    };
    match state {
        Some(state) => {
            // An agent that cannot be typed to is never ready, whatever the mark was.
            let (mark, condition) = match (state, &owners.typed_to) {
                (AgentState::Ready, Some(typed_to)) => (format_mark(state, typed_to), condition),
                (AgentState::Ready, None) => (format_mark(AgentState::Asking, pids), None),
                _ => (format_mark(state, pids), condition),
            };
            // The pane id and the marks hold nothing tmux would read otherwise in quotes.
            let set_mark = |mark: &str| format!("set -p -t '{pane}' {PANE_OPTION} '{mark}'");
            match condition {
                Some(condition) => {
                    args.extend(["if-shell", "-F", "-t", pane, condition, &set_mark(&mark)].map(String::from));
                    if let Some(otherwise) = otherwise {
                        args.push(set_mark(&format_mark(otherwise, pids)));
                    }
                }
                None => sets.push((PANE_OPTION, Some(mark))),
            }
            // These stay set until `SessionEnd` or the pane closes (an agent killed without its
            // hooks cannot clear them), so readers trust them only under a trusted mark and
            // when their owner pids include the process in the foreground.
            let fields = [(SESSION_OPTION, &payload.session_id), (TRANSCRIPT_OPTION, &payload.transcript), (PROMPT_OPTION, &payload.prompt)];
            sets.extend(fields.into_iter().filter_map(|(option, v)| v.as_deref().map(|v| (option, Some(encode_owned(pids, v))))));
        }
        None => sets.extend([PANE_OPTION, SESSION_OPTION, TRANSCRIPT_OPTION, PROMPT_OPTION, QUESTION_OPTION].map(|o| (o, None))),
    }
    // Tokens are hex (or `UNKNOWN_ASKER`): nothing in them is read by tmux's formats or regex.
    let questions = match (state, &payload.question) {
        (None, _) | (_, None) => None,
        (Some(_), Some(QuestionChange::Settled)) => Some(None),
        (Some(_), Some(QuestionChange::Asked(token))) => Some(Some(format!("#{{s/-{token}-//:{QUESTION_OPTION}}}-{token}-"))),
        (Some(_), Some(QuestionChange::MovedOn(token))) => Some(Some(format!("#{{s/-{token}-//:{QUESTION_OPTION}}}"))),
    };
    for (option, value) in sets {
        if !args.is_empty() {
            args.push(";".to_string());
        }
        match value {
            Some(v) => args.extend(["set", "-p", "-t", pane, option, &v].map(String::from)),
            None => args.extend(["set", "-p", "-u", "-t", pane, option].map(String::from)),
        }
    }
    if let Some(value) = questions {
        if !args.is_empty() {
            args.push(";".to_string());
        }
        match value {
            // `-F`: the list is changed by tmux itself, without a read first.
            Some(format) => args.extend(["set", "-p", "-F", "-t", pane, QUESTION_OPTION, &format].map(String::from)),
            None => args.extend(["set", "-p", "-u", "-t", pane, QUESTION_OPTION].map(String::from)),
        }
    }
    args
}

fn run_tmux(args: &[String]) -> bool {
    // Plain `tmux` talks to the server named by $TMUX, the one this pane belongs to.
    Command::new("tmux").args(args).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

/// `tcanvas-agent hook <event>`.
pub fn hook_cli(event: Option<&str>) -> io::Result<()> {
    // Agents pipe a JSON payload on stdin: read it so they never hit a closed pipe, but
    // never wait long for it (Codex-style callers may leave stdin open).
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock().take(1 << 20);
        let _ = tx.send(read_payload(&mut stdin));
        let _ = io::copy(&mut stdin, &mut io::sink());
    });

    let in_tcanvas = std::env::var("TMUX").is_ok_and(|t| t.contains("tcanvas"));
    if let (true, Some(event), Ok(pane)) = (in_tcanvas, event, std::env::var("TMUX_PANE"))
        && (state_of(event, None).is_some() || super::activity::kind_of(event).is_some())
    {
        let value = rx.recv_timeout(Duration::from_millis(300)).ok().flatten();
        if state_of(event, None).is_some() {
            mark(event, value.as_ref(), &pane);
        }
        // The activity journal is a channel of its own, written once the mark is set: whatever
        // happens to it (even a panic) loses its line only, never the mark nor the hook's answer.
        let _ = std::panic::catch_unwind(|| super::activity::record(event, value.as_ref(), &pane));
    } else {
        let value = rx.recv_timeout(Duration::from_millis(300)).ok().flatten();
        // A model request's tokens (Codex): a file of their own, never the mark.
        if let (true, Some(event), Ok(pane)) = (in_tcanvas, event, std::env::var("TMUX_PANE"))
            && super::usage::codex::is_model_request(event)
        {
            super::usage::codex::record(value.as_ref(), &pane);
        }
    }
    let mut out = io::stdout().lock();
    let _ = out.write_all(b"{}\n");
    let _ = out.flush();
    Ok(())
}

/// Sets the pane's mark (and what the payload brings) for a hook event of the mark's.
fn mark(event: &str, value: Option<&Value>, pane: &str) {
    let change = state_of(event, value).unwrap_or(MarkChange::Set(AgentState::Asking));
    let payload = payload_of(event, value);
    let owners = if change == MarkChange::Clear { Owners { all: Vec::new(), typed_to: None } } else { Owners::of_hook() };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    // Only a prompt or a turn end costs a `git rev-parse` (never a tool call).
    let count = counter_of(event)
        .map(|option| {
            let head = hook_dir(value).and_then(|dir| head_of(&dir, HEAD_WAIT));
            counter_args(pane, option, &mark_value(&mark_token(nanos, std::process::id()), head.as_deref()))
        })
        .unwrap_or_default();
    let with_count = |mut args: Vec<String>| {
        args.extend(count.iter().cloned());
        args
    };
    // The payload must never cost the mark: if the combined call fails, set the mark alone.
    if !run_tmux(&with_count(tmux_args(pane, change, &owners, &payload))) && payload != Payload::default() {
        run_tmux(&with_count(tmux_args(pane, change, &owners, &Payload { question: payload.question.clone(), ..Payload::default() })));
    }
}

// ---------------------------------------------------------------------------------------
// Adapters

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    /// `{"hooks": {"Event": [{"matcher": "...", "hooks": [{"type": "command", "command": ...}]}]}}`
    /// (Claude Code, Codex, Gemini CLI, Qwen Code), merged into a shared file.
    Grouped { timeout: u64 },
    /// `{"version": 1, "hooks": {"event": [{"type": "command", "bash": ...}]}}` (Copilot CLI),
    /// in a file of its own.
    Flat,
}

#[derive(Clone, Copy, Debug)]
pub struct Adapter {
    pub name: &'static str,
    /// Config dir, relative to the home directory: its presence means the agent is installed.
    dir: &'static str,
    /// Hooks file, relative to the home directory.
    file: &'static str,
    format: Format,
    /// (event, matcher)
    events: &'static [(&'static str, Option<&'static str>)],
    /// The session start event whose output the model reads, and the form it reads it in: runs
    /// `task prime`. `None`: no such hook known for sure.
    session_start: Option<(&'static str, HookForm)>,
    /// The agent's skills folder, relative to the home directory (the `tcanvas-tasks` skill goes
    /// in a folder of that name in it). `None`: none known for sure.
    skills: Option<&'static str>,
}

/// Claude Code notifications that mean "the user must act"; others (auth, quota...) do not.
const CLAUDE_ATTENTION: &str = "permission_prompt|idle_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input";

pub const ADAPTERS: &[Adapter] = &[
    Adapter {
        name: "Claude Code",
        dir: ".claude",
        file: ".claude/settings.json",
        format: Format::Grouped { timeout: 10 },
        // `SubagentStart` and `SubagentStop` only feed the activity journal: they never move the
        // mark (whether `SubagentStop` or `TeammateIdle` could end `background` before the next
        // turn end is left to real payloads, #107).
        events: &[
            ("UserPromptSubmit", None),
            ("PostToolUse", None),
            ("PermissionRequest", None),
            ("Notification", Some(CLAUDE_ATTENTION)),
            ("Stop", None),
            ("SessionEnd", None),
            ("SubagentStart", None),
            ("SubagentStop", None),
        ],
        // Plain stdout of a `SessionStart` hook is added to the context.
        session_start: Some(("SessionStart", HookForm::Plain)),
        skills: Some(".claude/skills"),
    },
    Adapter {
        name: "Codex",
        dir: ".codex",
        file: ".codex/hooks.json",
        format: Format::Grouped { timeout: 10 },
        // `SubagentStart` and `SubagentStop`: the activity journal only, as for Claude Code.
        // `PostModelRequest`: each model request's tokens (`usage::codex`); it never moves the mark.
        events: &[
            ("UserPromptSubmit", None),
            ("PostToolUse", None),
            ("PermissionRequest", None),
            ("Stop", None),
            ("SessionEnd", None),
            ("SubagentStart", None),
            ("SubagentStop", None),
            ("PostModelRequest", None),
        ],
        // Plain stdout of a `SessionStart` hook is added as developer context; user skills are
        // read from `~/.agents/skills`.
        session_start: Some(("SessionStart", HookForm::Plain)),
        skills: Some(".agents/skills"),
    },
    Adapter {
        name: "Gemini CLI",
        dir: ".gemini",
        file: ".gemini/settings.json",
        // Milliseconds for Gemini.
        format: Format::Grouped { timeout: 10_000 },
        events: &[("BeforeAgent", None), ("AfterTool", None), ("Notification", None), ("AfterAgent", None), ("SessionEnd", None)],
        // Hook stdout must be JSON: `hookSpecificOutput.additionalContext` reaches the model.
        session_start: Some(("SessionStart", HookForm::Json)),
        skills: None,
    },
    Adapter {
        name: "Qwen Code",
        dir: ".qwen",
        file: ".qwen/settings.json",
        format: Format::Grouped { timeout: 10 },
        events: &[("UserPromptSubmit", None), ("PostToolUse", None), ("PermissionRequest", None), ("Notification", None), ("Stop", None), ("SessionEnd", None)],
        // Plain stdout of a `SessionStart` hook is added to the context.
        session_start: Some(("SessionStart", HookForm::Plain)),
        skills: None,
    },
    Adapter {
        name: "Copilot CLI",
        dir: ".copilot",
        file: ".copilot/hooks/tcanvas.json",
        format: Format::Flat,
        events: &[("userPromptSubmitted", None), ("postToolUse", None), ("permissionRequest", None), ("notification", None), ("agentStop", None), ("sessionEnd", None)],
        // Only a top-level `additionalContext` of the JSON output is used.
        session_start: Some(("sessionStart", HookForm::JsonFlat)),
        skills: None,
    },
];

/// Shell command an agent runs for `event`. The guard keeps agents quiet if tcanvas is
/// removed; `; true` keeps the exit code at 0 whatever happens.
pub fn hook_command(exe: &str, event: &str) -> String {
    let q = shell_quote(exe);
    format!("[ -x {q} ] && {q} hook {event}; true")
}

/// Shell command a session start hook runs: the open tasks, in the form the agent reads.
pub fn prime_command(exe: &str, form: HookForm) -> String {
    let q = shell_quote(exe);
    format!("[ -x {q} ] && {q} task prime --hook {}; true", form.arg())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Which of our entries: the status hooks (`hook <event>`), or the task integration (the
/// session start entry running `task prime`, and the skill), installed separately.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Status,
    Tasks,
}

impl Part {
    /// Our entries are recognized by their command, whatever path the binary had then and
    /// whatever the user added around them.
    fn owns(self, command: &str) -> bool {
        command.contains("tcanvas-agent")
            && match self {
                Part::Status => command.contains(" hook "),
                Part::Tasks => command.contains(" task prime"),
            }
    }
}

fn entry_command(entry: &Value) -> Option<&str> {
    entry.get("command").or_else(|| entry.get("bash")).and_then(Value::as_str)
}

impl Adapter {
    pub fn detected(&self, home: &Path) -> bool {
        home.join(self.dir).is_dir()
    }

    fn our_entry(&self, command: String, matcher: Option<&str>) -> Value {
        match self.format {
            Format::Grouped { timeout } => {
                let mut group = Map::new();
                if let Some(m) = matcher {
                    group.insert("matcher".into(), json!(m));
                }
                group.insert("hooks".into(), json!([{ "type": "command", "command": command, "timeout": timeout }]));
                Value::Object(group)
            }
            Format::Flat => json!({ "type": "command", "bash": command, "timeoutSec": 10 }),
        }
    }

    /// The hook entries of `config` (inside their groups for the grouped format).
    fn entries<'a>(&self, config: &'a Value) -> Vec<&'a Value> {
        let lists = config.get("hooks").and_then(Value::as_object).into_iter().flat_map(|h| h.values()).filter_map(Value::as_array).flatten();
        match self.format {
            Format::Grouped { .. } => lists.filter_map(|g| g.get("hooks").and_then(Value::as_array)).flatten().collect(),
            Format::Flat => lists.collect(),
        }
    }

    /// Removes the entries of `part` (or of both) from `config`; returns whether anything changed.
    fn strip(&self, config: &mut Value, part: Option<Part>) -> bool {
        let ours = |h: &Value| entry_command(h).is_some_and(|c| part.map_or(Part::Status.owns(c) || Part::Tasks.owns(c), |p| p.owns(c)));
        let Some(hooks) = config.get_mut("hooks").and_then(Value::as_object_mut) else { return false };
        let mut changed = false;
        for list in hooks.values_mut().filter_map(Value::as_array_mut) {
            let before = list.len();
            match self.format {
                Format::Grouped { .. } => {
                    for group in list.iter_mut() {
                        if let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                            let n = inner.len();
                            inner.retain(|h| !ours(h));
                            changed |= inner.len() != n;
                        }
                    }
                    list.retain(|g| !g.get("hooks").and_then(Value::as_array).is_some_and(Vec::is_empty));
                }
                Format::Flat => list.retain(|h| !ours(h)),
            }
            changed |= list.len() != before;
        }
        hooks.retain(|_, list| !list.as_array().is_some_and(Vec::is_empty));
        if hooks.is_empty() {
            config.as_object_mut().expect("has hooks, so an object").remove("hooks");
        }
        changed
    }

    /// `config` with exactly our status entries for `exe` (the task entries left as they are).
    fn merged(&self, config: Value, exe: &str) -> Value {
        self.merged_for(config, exe, self.events.iter().copied())
    }

    /// `config` with exactly our status entries for `exe` and `events`.
    fn merged_for<'e>(&self, mut config: Value, exe: &str, events: impl Iterator<Item = (&'e str, Option<&'e str>)>) -> Value {
        self.strip(&mut config, Some(Part::Status));
        if self.format == Format::Flat {
            config.as_object_mut().expect("object").entry("version").or_insert(json!(1));
        }
        let hooks = config.as_object_mut().expect("object").entry("hooks").or_insert_with(|| json!({}));
        for (event, matcher) in events {
            let list = hooks.as_object_mut().expect("hooks is an object").entry(event).or_insert_with(|| json!([]));
            if let Some(list) = list.as_array_mut() {
                list.push(self.our_entry(hook_command(exe, event), matcher));
            }
        }
        config
    }

    /// `config` with a session start entry: kept as it is when there is one in any form (a
    /// matcher or fields the user added stay), added otherwise.
    fn with_tasks(&self, mut config: Value, exe: &str) -> Value {
        let Some((event, form)) = self.session_start else { return config };
        if self.has_task_entry(&config) {
            return config;
        }
        if self.format == Format::Flat {
            config.as_object_mut().expect("object").entry("version").or_insert(json!(1));
        }
        let hooks = config.as_object_mut().expect("object").entry("hooks").or_insert_with(|| json!({}));
        if let Some(list) = hooks.as_object_mut().and_then(|h| h.entry(event).or_insert_with(|| json!([])).as_array_mut()) {
            list.push(self.our_entry(prime_command(exe, form), None));
        }
        config
    }

    /// None of our entries: the user's own settings, worth a backup before our first write.
    fn pristine(&self, config: &Value) -> bool {
        !self.entries(config).into_iter().any(|e| entry_command(e).is_some_and(|c| Part::Status.owns(c) || Part::Tasks.owns(c)))
    }

    fn has_task_entry(&self, config: &Value) -> bool {
        self.entries(config).into_iter().any(|e| entry_command(e).is_some_and(|c| Part::Tasks.owns(c)))
    }

    /// The `tcanvas-tasks` skill's folder, if this agent reads skills.
    fn skill_dir(&self, home: &Path) -> Option<PathBuf> {
        self.skills.map(|s| home.join(s).join(task_skill::SKILL_NAME))
    }

    /// Whether our status hooks for `exe` are all there, or those of the mark with only some of
    /// the others (an install from an older version), or not.
    pub fn state_in(&self, home: &Path, exe: &str) -> AgentHooks {
        let Ok(Some(config)) = read_config(&home.join(self.file)) else { return AgentHooks::Missing };
        if self.merged(config.clone(), exe) == config {
            return AgentHooks::Installed;
        }
        // Outdated: the mark's events are all there, with only some of the others (an install from
        // before the activity journal's events or the model requests', in any order of versions).
        let others: Vec<_> = self.events.iter().copied().filter(|(e, _)| state_of(e, None).is_none()).collect();
        let outdated = (0..1u32 << others.len()).any(|kept| {
            let events = self.events.iter().copied().filter(|ev| others.iter().position(|o| o == ev).is_none_or(|i| kept & (1 << i) != 0));
            self.merged_for(config.clone(), exe, events) == config
        });
        if outdated { AgentHooks::Outdated } else { AgentHooks::Missing }
    }

    /// The task integration is there: a session start entry in any form, and the skill
    /// (edited or not) for the agents that read skills.
    pub fn tasks_installed_in(&self, home: &Path) -> bool {
        let entry = self.session_start.is_none() || matches!(read_config(&home.join(self.file)), Ok(Some(c)) if self.has_task_entry(&c));
        entry && self.skill_dir(home).is_none_or(|d| task_skill::state_in(&d, "") != SkillState::Missing)
    }

    /// Writes our status entries.
    pub fn install_in(&self, home: &Path, exe: &str) -> io::Result<Change> {
        let path = home.join(self.file);
        let config = read_config(&path)?.unwrap_or_else(|| json!({}));
        let merged = self.merged(config.clone(), exe);
        let settings = merged != config;
        if settings {
            write_config(&path, &merged, self.pristine(&config))?;
        }
        Ok(Change { agent: self.name, settings, skill: None })
    }

    /// Writes the task integration: the session start entry (if none is there) and the skill.
    pub fn install_tasks_in(&self, home: &Path, exe: &str) -> io::Result<Change> {
        let path = home.join(self.file);
        let config = read_config(&path)?.unwrap_or_else(|| json!({}));
        let merged = self.with_tasks(config.clone(), exe);
        let settings = merged != config;
        if settings {
            write_config(&path, &merged, self.pristine(&config))?;
        }
        let skill = self.skill_dir(home).map(|d| task_skill::install_in(&d, exe)).transpose()?;
        Ok(Change { agent: self.name, settings, skill })
    }

    /// Removes our entries of `part` (or all of ours), and with the task integration the skill
    /// unless it was edited. The settings are read first: a file that does not read stops here,
    /// with nothing removed. A settings file that only we wrote (no backup of an original) and
    /// that is left empty is removed, and so are the skills folders left empty.
    pub fn uninstall_in(&self, home: &Path, part: Option<Part>) -> io::Result<Change> {
        let path = home.join(self.file);
        let mut settings = false;
        if let Some(mut config) = read_config(&path)?
            && self.strip(&mut config, part)
        {
            let ours_alone = config == json!({}) && !backup_path(&fs::canonicalize(&path).unwrap_or_else(|_| path.clone())).exists();
            let empty_flat = self.format == Format::Flat && config.get("hooks").is_none();
            if ours_alone || empty_flat {
                fs::remove_file(&path)?;
            } else {
                write_config(&path, &config, false)?;
            }
            settings = true;
        }
        let skill = match (part, self.skill_dir(home)) {
            (Some(Part::Status), _) | (_, None) => None,
            (_, Some(dir)) => {
                let change = task_skill::uninstall_in(&dir)?;
                // The skills folders we may have created, if nothing else is in them.
                let mut p = dir.parent().map(Path::to_path_buf);
                while let Some(d) = p.filter(|d| d.starts_with(home) && *d != home && *d != home.join(self.dir)) {
                    if fs::remove_dir(&d).is_err() {
                        break;
                    }
                    p = d.parent().map(Path::to_path_buf);
                }
                Some(change)
            }
        };
        Ok(Change { agent: self.name, settings, skill })
    }
}

/// What an install or an uninstall did for one agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Change {
    pub agent: &'static str,
    /// Its hooks settings were written.
    pub settings: bool,
    /// What happened to its skill (`None`: not concerned, or no skills folder).
    pub skill: Option<SkillChange>,
}

impl Change {
    pub fn any(&self) -> bool {
        self.settings || self.skill == Some(SkillChange::Changed)
    }
}

/// One agent's outcome: each agent is handled on its own, a failure stops only that one.
pub type Outcome = (&'static str, io::Result<Change>);

/// `None` if the file does not exist; an error if it is not a JSON object (never overwritten).
fn read_config(path: &Path) -> io::Result<Option<Value>> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if text.trim().is_empty() {
        return Ok(Some(json!({})));
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => Ok(Some(v)),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("{}: not a JSON object", path.display()))),
        Err(e) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))),
    }
}

/// Atomic write through the symlink (dotfile managers), keeping the file's permissions (it may
/// hold secrets), with a one-time backup of the original when installing (`backup`).
fn write_config(path: &Path, config: &Value, backup: bool) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    let mode = fs::metadata(&target).ok().map(|m| m.permissions());
    let saved = backup_path(&target);
    if backup && target.exists() && !saved.exists() {
        fs::copy(&target, &saved)?;
    }
    let tmp = target.with_extension("tcanvas-tmp");
    let mut text = serde_json::to_string_pretty(config).map_err(io::Error::other)?;
    text.push('\n');
    let written = (|| {
        fs::write(&tmp, text)?;
        if let Some(mode) = mode {
            fs::set_permissions(&tmp, mode)?;
        }
        fs::rename(&tmp, &target)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tcanvas.bak");
    path.with_file_name(name)
}

/// Absolute path of this binary, as the agents' hooks will call it.
pub fn current_exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "tcanvas-agent".into())
}

pub fn detected(home: &Path) -> impl Iterator<Item = &'static Adapter> + '_ {
    ADAPTERS.iter().filter(move |a| a.detected(home))
}

/// The status hooks of one coding agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentHooks {
    Installed,
    /// Those that set the mark are there, not the activity's (an install from an older version):
    /// waits are noticed, the activity is not recorded.
    Outdated,
    Missing,
}

/// The status hooks of every detected agent, the worst first: `Missing`, else `Outdated`, else
/// `Installed`. `None` if no agent is detected.
pub fn all_state(home: &Path, exe: &str) -> Option<AgentHooks> {
    let mut worst = None;
    for a in detected(home) {
        let state = a.state_in(home, exe);
        worst = Some(match (worst, state) {
            (_, AgentHooks::Missing) | (Some(AgentHooks::Missing), _) => AgentHooks::Missing,
            (_, AgentHooks::Outdated) | (Some(AgentHooks::Outdated), _) => AgentHooks::Outdated,
            _ => AgentHooks::Installed,
        });
    }
    worst
}

/// Every detected agent has our status hooks for `exe`. `None` if no agent is detected.
#[cfg(test)]
pub fn all_installed(home: &Path, exe: &str) -> Option<bool> {
    all_state(home, exe).map(|s| s == AgentHooks::Installed)
}

/// The task integration's state: installed when every detected agent has it.
pub fn tasks_state(home: &Path) -> TaskHooks {
    let mut found = detected(home).peekable();
    if found.peek().is_none() {
        return TaskHooks::Unsupported;
    }
    if found.all(|a| a.tasks_installed_in(home)) { TaskHooks::Installed } else { TaskHooks::Missing }
}

/// Installs every detected agent's status hooks.
pub fn install_all(home: &Path, exe: &str) -> Vec<Outcome> {
    detected(home).map(|a| (a.name, a.install_in(home, exe))).collect()
}

/// Installs every detected agent's task integration.
pub fn install_tasks_all(home: &Path, exe: &str) -> Vec<Outcome> {
    detected(home).map(|a| (a.name, a.install_tasks_in(home, exe))).collect()
}

/// Removes ours (`part`, or everything) from every agent, detected or not.
pub fn uninstall_all(home: &Path, part: Option<Part>) -> Vec<Outcome> {
    ADAPTERS.iter().map(|a| (a.name, a.uninstall_in(home, part))).collect()
}

/// Names of the agents where something changed.
pub fn changed(outcomes: &[Outcome]) -> Vec<&'static str> {
    outcomes.iter().filter(|(_, r)| r.as_ref().is_ok_and(Change::any)).map(|(name, _)| *name).collect()
}

/// The failures, one per agent (`Claude Code: <error>; Codex: <error>`); `None` when none.
pub fn failures(outcomes: &[Outcome]) -> Option<String> {
    let failed: Vec<String> = outcomes.iter().filter_map(|(name, r)| r.as_ref().err().map(|e| format!("{name}: {e}"))).collect();
    (!failed.is_empty()).then(|| failed.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/home/me/.local/bin/tcanvas-agent";

    fn temp_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tcanvas-agent-hooks-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn events_of_every_agent_map_to_a_state() {
        for e in ["UserPromptSubmit", "userPromptSubmitted", "BeforeAgent", "PostToolUse", "AfterTool", "postToolUse"] {
            assert_eq!(state_of(e, None), Some(MarkChange::Set(AgentState::Working)), "{e}");
        }
        assert_eq!(state_of("SessionEnd", None), Some(MarkChange::Clear));
        assert_eq!(state_of("sessionEnd", None), Some(MarkChange::Clear));
        assert_eq!(state_of("PreCompact", None), None);
        // Every installed event is understood by the sink: by the mark, by the activity journal, or
        // as a model request (which neither touches the mark nor goes to the journal).
        for a in ADAPTERS {
            for (e, _) in a.events {
                let (mark, journal, request) = (state_of(e, None).is_some(), super::super::activity::kind_of(e).is_some(), super::super::usage::codex::is_model_request(e));
                assert!(mark || journal || request, "{} {e}", a.name);
                assert!(!(request && (mark || journal)), "{} {e}", a.name);
            }
            let mut names: Vec<_> = a.events.iter().map(|(e, _)| e.to_ascii_lowercase()).collect();
            names.sort();
            names.dedup();
            assert_eq!(names.len(), a.events.len(), "{}: no event twice", a.name);
        }
    }

    /// Owners that can be typed to, as they all are.
    fn owners(pids: &[u32]) -> Owners {
        Owners { all: pids.to_vec(), typed_to: Some(pids.to_vec()) }
    }

    #[test]
    fn a_turn_end_is_ready() {
        for tasks in [json!([]), json!([{"id": "a", "type": "shell"}, {"id": "b", "type": "shell", "status": "running"}])] {
            assert_eq!(state_of("Stop", Some(&json!({"background_tasks": tasks}))), Some(MarkChange::Set(AgentState::Ready)), "{tasks}");
        }
        // Nothing said of background agents: a pending question stays.
        for e in ["Stop", "agentStop", "AfterAgent"] {
            assert_eq!(state_of(e, Some(&json!({"session_id": "s"}))), Some(MarkChange::ReadyUnlessAsking), "{e}");
        }
    }

    fn turn_end(tasks: Value) -> Option<MarkChange> {
        state_of("Stop", Some(&json!({"session_id": "s", "background_tasks": tasks})))
    }

    #[test]
    fn a_turn_end_with_active_work_behind_is_background() {
        let background = Some(MarkChange::BackgroundUnlessAsking);
        for kind in ["subagent", "monitor", "workflow", "teammate", "cloud session", "MCP task", "something_new"] {
            assert_eq!(turn_end(json!([{"id": "1", "type": kind, "status": "running", "description": "x"}])), background, "{kind}");
        }
        for status in ["running", "Running", " RUNNING ", "pending"] {
            assert_eq!(turn_end(json!([{"type": "subagent", "status": status}])), background, "{status}");
        }
        // One active entry is enough, whatever the others are.
        let mixed = json!([{"type": "shell", "status": "running"}, {"type": "subagent", "status": "completed"}, {"type": "monitor", "status": "running"}]);
        assert_eq!(turn_end(mixed), background);
        assert_eq!(turn_end(json!([{"status": "running"}])), background, "no type: not a shell");
        for e in ["agentStop", "AfterAgent"] {
            assert_eq!(state_of(e, Some(&json!({"background_tasks": [{"type": "subagent", "status": "running"}]}))), background, "{e}");
        }
    }

    #[test]
    fn a_turn_end_with_only_idle_or_finished_work_behind_is_ready_unless_asking() {
        let unless = Some(MarkChange::ReadyUnlessAsking);
        for status in ["idle", "completed", "failed", "killed", "stopped", "cancelled", "canceled", "done", "Completed", " IDLE "] {
            assert_eq!(turn_end(json!([{"type": "subagent", "status": status}])), unless, "{status}");
        }
        assert_eq!(turn_end(json!([{"type": "shell", "status": "running"}, {"type": "subagent", "status": "idle"}])), unless, "a running shell is no work of an agent");
        assert_eq!(turn_end(json!([{"type": "shell", "status": "something_new"}, {"type": "teammate", "status": "done"}])), unless, "a shell is ignored, whatever its status");
        assert_eq!(turn_end(json!([{"type": "Shell", "status": "?"}, {"type": " SHELL "}])), Some(MarkChange::Set(AgentState::Ready)), "the kind without case");
        // `session_crons` alone is left out of the decision (#107).
        let crons = json!({"background_tasks": [], "session_crons": [{"id": "c1", "cron": "*/5 * * * *"}]});
        assert_eq!(state_of("Stop", Some(&crons)), Some(MarkChange::Set(AgentState::Ready)));
    }

    #[test]
    fn odd_background_entries_are_read_one_by_one() {
        let (background, asking) = (Some(MarkChange::BackgroundUnlessAsking), Some(MarkChange::Set(AgentState::Asking)));
        // An entry that is not an object is not known: in doubt, a question, active entries or not.
        let mixed = json!(["shell", 3, null, [], {"type": "subagent", "status": "running"}]);
        assert_eq!(turn_end(mixed), asking);
        assert_eq!(turn_end(json!([null, 3, {"running": true}])), asking);
        // A `type` that is not the string "shell" is another kind of work.
        assert_eq!(turn_end(json!([{"type": 5, "status": "running"}])), background);
        assert_eq!(turn_end(json!([{"type": null, "status": "pending"}])), background);
        // Statuses: case and surrounding blanks do not matter, anything else is not known.
        for status in ["PENDING", "\tPending\n", "Running "] {
            assert_eq!(turn_end(json!([{"type": "monitor", "status": status}])), background, "{status}");
        }
        for status in ["run", "running!", "not running", "runningg", "pending_approval", "in progress"] {
            assert_eq!(turn_end(json!([{"type": "monitor", "status": status}])), asking, "{status}");
        }
        // The status of the entry itself, never one nested deeper.
        assert_eq!(turn_end(json!([{"type": "subagent", "status": {"status": "running"}}])), asking);
        // Extra fields change nothing.
        assert_eq!(turn_end(json!([{"type": "subagent", "status": "running", "id": 7, "extra": [1, 2]}])), background);
    }

    #[test]
    fn huge_background_lists_are_read_whole() {
        let (background, unless) = (Some(MarkChange::BackgroundUnlessAsking), Some(MarkChange::ReadyUnlessAsking));
        let shells: Vec<Value> = (0..20_000).map(|i| json!({"id": i.to_string(), "type": "shell", "status": "running"})).collect();
        assert_eq!(turn_end(Value::Array(shells.clone())), Some(MarkChange::Set(AgentState::Ready)), "only commands");
        let mut last_active = shells.clone();
        last_active.push(json!({"type": "subagent", "status": "running"}));
        assert_eq!(turn_end(Value::Array(last_active)), background, "the one active entry is the last");
        let idle: Vec<Value> = (0..20_000).map(|_| json!({"type": "teammate", "status": "idle"})).collect();
        assert_eq!(turn_end(Value::Array(idle)), unless);
    }

    #[test]
    fn a_turn_end_that_does_not_read_is_asking() {
        let asking = Some(MarkChange::Set(AgentState::Asking));
        for tasks in [json!("odd"), json!(null), json!({"type": "subagent", "status": "running"})] {
            assert_eq!(turn_end(tasks.clone()), asking, "{tasks}");
        }
        // A status not known to be active, finished or idle may be a question on screen: an
        // Enter sent to a `ready` mark could approve it.
        for status in [json!("something_new"), json!("waiting"), json!(""), json!(null), json!(1), json!(["running"])] {
            assert_eq!(turn_end(json!([{"type": "subagent", "status": status}])), asking, "{status}");
        }
        assert_eq!(turn_end(json!([{"type": "teammate"}])), asking, "no status");
        assert_eq!(turn_end(json!(["shell"])), asking, "not an object");
        assert_eq!(turn_end(json!([{"type": "shell"}, 3])), asking, "not an object, next to a shell");
        // An unknown entry wins over an active one: it may be the one asking.
        assert_eq!(turn_end(json!([{"type": "monitor", "status": "running"}, {"type": "subagent", "status": "blocked"}])), asking);
        assert_eq!(state_of("Stop", None), asking, "payload not read");
    }

    #[test]
    fn a_permission_request_is_asking() {
        for e in ["PermissionRequest", "permissionRequest"] {
            assert_eq!(state_of(e, Some(&json!({"tool_name": "Bash"}))), Some(MarkChange::Set(AgentState::Asking)), "{e}");
            assert_eq!(state_of(e, Some(&json!({"notification_type": "idle_prompt"}))), Some(MarkChange::Set(AgentState::Asking)), "{e}");
        }
    }

    #[test]
    fn an_unknown_notification_is_asking() {
        let asking = Some(MarkChange::Set(AgentState::Asking));
        for kind in ["permission_prompt", "ToolPermission", "elicitation_dialog", "agent_needs_input", "agent_idle", "agent_completed", "something_new", "Idle_Prompt", ""] {
            assert_eq!(state_of("Notification", Some(&json!({"notification_type": kind}))), asking, "{kind}");
        }
        for odd in [json!({}), json!({"type": "idle_prompt"}), json!({"message": "idle_prompt"}), json!({"notification_type": ["idle_prompt"]}), json!("idle_prompt")] {
            assert_eq!(state_of("notification", Some(&odd)), asking, "{odd}");
        }
        assert_eq!(state_of("Notification", None), asking, "payload not read");
        assert_eq!(state_of("Notification", Some(&json!({"notification_type": "idle_prompt"}))), Some(MarkChange::AskingUnlessReady));
    }

    #[test]
    fn background_is_no_wait_and_is_never_typed_to() {
        let fg = Foreground { pid: 42, cmdline: "claude".into() };
        assert_eq!(waiting_for(parse_mark("background 42,7").as_ref(), Some(&fg)), None);
        // Written with every owner (it is not `ready`), and only over what is not a question.
        let o = Owners { all: vec![9, 8, 7], typed_to: Some(vec![9, 8]) };
        let args = tmux_args("%3", MarkChange::BackgroundUnlessAsking, &o, &Payload::default());
        assert_eq!(args, ["if-shell", "-F", "-t", "%3", NOT_ASKING_NOR_ASKED, "set -p -t '%3' @tc_agent 'background 9,8,7'", "set -p -t '%3' @tc_agent 'asking 9,8,7'"]);
        let o = Owners { typed_to: None, ..o };
        assert_eq!(tmux_args("%3", MarkChange::BackgroundUnlessAsking, &o, &Payload::default()), args, "the same when it cannot be typed to");
        // An idle notification leaves it as it is; any other attention request is a question.
        assert_eq!(state_of("Notification", Some(&json!({"notification_type": "idle_prompt"}))), Some(MarkChange::AskingUnlessReady));
        assert!(NOT_READY.contains("m:background *") && NOT_READY.contains("m:ready *"));
        assert_eq!(state_of("PermissionRequest", Some(&json!({"tool_name": "Bash"}))), Some(MarkChange::Set(AgentState::Asking)));
        assert_eq!(state_of("Notification", Some(&json!({"notification_type": "permission_prompt"}))), Some(MarkChange::Set(AgentState::Asking)));
        // A new prompt (the agent woken by its finished work) or a tool: working again.
        assert_eq!(state_of("UserPromptSubmit", Some(&json!({"prompt": "<task-notification>"}))), Some(MarkChange::Set(AgentState::Working)));
        assert_eq!(state_of("PostToolUse", None), Some(MarkChange::Set(AgentState::Working)));
        // Still the end of a turn: the turn mark moves.
        assert_eq!(counter_of("Stop"), Some(TURNS_OPTION));
    }

    #[test]
    fn the_old_waiting_word_counts_as_asking() {
        assert_eq!(parse_mark("waiting 42,7"), Some(AgentMark { state: AgentState::Asking, pids: vec![42, 7] }));
    }

    #[test]
    fn a_message_is_expected_only_from_the_agent_in_the_foreground() {
        let fg = |pid, cmdline: &str| Foreground { pid, cmdline: cmdline.into() };
        let of = |mark: &str, f: Option<Foreground>| waiting_for(parse_mark(mark).as_ref(), f.as_ref());
        assert_eq!(of("ready 42,7", Some(fg(42, "claude"))), Some(WaitingFor::Message));
        assert_eq!(of("asking 42,7", Some(fg(42, "claude"))), Some(WaitingFor::Choice));
        assert_eq!(of("waiting 42,7", Some(fg(42, "claude"))), Some(WaitingFor::Choice));
        assert_eq!(of("working 42,7", Some(fg(42, "claude"))), None);
        assert_eq!(of("", Some(fg(42, "claude"))), None, "no mark");
        assert_eq!(of("ready", Some(fg(42, "claude"))), None, "a mark naming nobody");
        assert_eq!(of("ready 42,7", Some(fg(43, "claude"))), None, "another agent");
        assert_eq!(of("ready 42,7", None), None, "the shell");
        assert_eq!(of("ready 42,7", Some(fg(42, "bash --norc"))), None, "a shell inside the shell");
        assert_eq!(of("ready 42,7", Some(fg(42, ""))), None, "a process ending");
    }

    #[test]
    fn a_ready_mark_names_nobody_above_the_foreground_process() {
        // The hook's shell (no terminal of its own matters), the agent, two shells, the server.
        let pids = [90, 80, 70, 60, 50, 40];
        let terminal = |p: u32| Some(if p <= 50 { 0 } else { 7 });
        assert_eq!(typed_to(&pids, Some(80), Some(50), terminal), Some(vec![90, 80]));
        assert_eq!(typed_to(&pids, Some(80), Some(50), |p| if p == 90 { Some(0) } else { terminal(p) }), Some(vec![90, 80]), "a hook detached from the terminal");
        assert_eq!(typed_to(&pids, Some(80), Some(50), |p| if p == 80 || p == 70 { Some(8) } else { terminal(p) }), None, "a terminal inside the pane");
        assert_eq!(typed_to(&pids, Some(80), Some(50), |_| None), None);
        assert_eq!(typed_to(&pids, Some(55), Some(50), terminal), None, "another job in front");
        assert_eq!(typed_to(&pids, None, Some(50), terminal), None, "no terminal");
        assert_eq!(typed_to(&pids, Some(80), Some(51), terminal), None, "a chain that does not reach the server");
        assert_eq!(typed_to(&pids, Some(80), None, terminal), None);
    }

    #[test]
    fn an_agent_that_cannot_be_typed_to_is_never_ready() {
        let o = Owners { all: vec![9, 8, 7], typed_to: None };
        for change in [MarkChange::Set(AgentState::Ready), MarkChange::ReadyUnlessAsking] {
            assert_eq!(tmux_args("%3", change, &o, &Payload::default()).join(" "), "set -p -t %3 @tc_agent asking 9,8,7");
        }
        assert_eq!(tmux_args("%3", MarkChange::Set(AgentState::Working), &o, &Payload::default()).join(" "), "set -p -t %3 @tc_agent working 9,8,7");
        // One that can: only a ready mark leaves out the processes above it, not the payload.
        let o = Owners { typed_to: Some(vec![9, 8]), ..o };
        let p = Payload { session_id: Some("s1".into()), ..Payload::default() };
        assert_eq!(tmux_args("%3", MarkChange::Set(AgentState::Ready), &o, &p).join(" "), "set -p -t %3 @tc_agent ready 9,8 ; set -p -t %3 @tc_agent_session 9,8,7 7331");
        assert_eq!(tmux_args("%3", MarkChange::Set(AgentState::Asking), &o, &Payload::default()).join(" "), "set -p -t %3 @tc_agent asking 9,8,7");
    }

    #[test]
    fn marks_round_trip() {
        for (state, text) in [(AgentState::Working, "working 42,7"), (AgentState::Ready, "ready 42,7"), (AgentState::Asking, "asking 42,7"), (AgentState::Background, "background 42,7")] {
            let v = format_mark(state, &[42, 7]);
            assert_eq!(v, text);
            assert_eq!(parse_mark(&v), Some(AgentMark { state, pids: vec![42, 7] }));
        }
        assert_eq!(parse_mark("working"), Some(AgentMark { state: AgentState::Working, pids: vec![] }));
        assert_eq!(parse_mark(""), None);
        assert_eq!(parse_mark("bogus 1"), None);
    }

    fn payload(event: &str, stdin: &str) -> Payload {
        payload_of(event, read_payload(stdin.as_bytes()).as_ref())
    }

    #[test]
    fn payload_fields_of_each_agent() {
        // Claude Code, Codex and Qwen Code: snake_case, `prompt` on UserPromptSubmit.
        let claude = r#"{"session_id":"abc-123","transcript_path":"/home/me/.claude/projects/-home-me-api/abc-123.jsonl","cwd":"/home/me/api","hook_event_name":"UserPromptSubmit","prompt":"add the total with taxes to the PDF"}"#;
        assert_eq!(
            payload("UserPromptSubmit", claude),
            Payload {
                session_id: Some("abc-123".into()),
                transcript: Some("/home/me/.claude/projects/-home-me-api/abc-123.jsonl".into()),
                prompt: Some("add the total with taxes to the PDF".into()),
                question: Some(QuestionChange::Settled),
            }
        );
        // Gemini CLI: same names, the prompt comes with BeforeAgent.
        let gemini = r#"{"session_id":"g1","transcript_path":"/tmp/g1.json","cwd":"/","hook_event_name":"BeforeAgent","timestamp":"2026-01-01T00:00:00Z","prompt":"fix the build"}"#;
        assert_eq!(payload("BeforeAgent", gemini).prompt.as_deref(), Some("fix the build"));
        // Copilot CLI: camelCase, maybe no session id at all.
        let copilot = r#"{"timestamp":1704614600000,"cwd":"/home/me","prompt":"explain this repo"}"#;
        assert_eq!(payload("userPromptSubmitted", copilot), Payload { session_id: None, transcript: None, prompt: Some("explain this repo".into()), question: Some(QuestionChange::Settled) });
        let main = Some(QuestionChange::MovedOn(encode_value("main")));
        assert_eq!(
            payload("postToolUse", r#"{"sessionId":"c9","transcriptPath":"/t.jsonl"}"#),
            Payload { session_id: Some("c9".into()), transcript: Some("/t.jsonl".into()), prompt: None, question: main }
        );
    }

    #[test]
    fn prompt_is_only_taken_from_prompt_events() {
        let p = payload("PostToolUse", r#"{"session_id":"s","prompt":"not a user prompt","tool_input":{"prompt":"nested"}}"#);
        assert_eq!(p, Payload { session_id: Some("s".into()), transcript: None, prompt: None, question: Some(QuestionChange::MovedOn(encode_value("main"))) });
    }

    #[test]
    fn missing_or_odd_fields_give_nothing() {
        assert_eq!(payload("Stop", r#"{"hook_event_name":"Stop"}"#), Payload::default());
        assert_eq!(payload("UserPromptSubmit", r#"{"session_id":null,"transcript_path":42,"prompt":"   \n\t "}"#), Payload { question: Some(QuestionChange::Settled), ..Payload::default() });
        assert_eq!(payload("UserPromptSubmit", r#"["not", "an", "object"]"#), Payload::default());
        let long_id = format!(r#"{{"session_id":"{}"}}"#, "x".repeat(SESSION_ID_MAX_BYTES + 1));
        assert_eq!(payload("Stop", &long_id), Payload::default());
        let long_path = format!(r#"{{"transcript_path":"/{}"}}"#, "x".repeat(TRANSCRIPT_MAX_BYTES));
        assert_eq!(payload("Stop", &long_path), Payload::default());
        let at_bounds = format!(r#"{{"session_id":"{}","transcript_path":"{}"}}"#, "x".repeat(SESSION_ID_MAX_BYTES), "y".repeat(TRANSCRIPT_MAX_BYTES));
        assert!(payload("Stop", &at_bounds).session_id.is_some() && payload("Stop", &at_bounds).transcript.is_some());
        assert_eq!(payload("Stop", "{\"session_id\":\"a\\u202eb\"}"), Payload::default(), "bidi controls in an id");
    }

    #[test]
    fn the_worst_case_tmux_call_stays_far_below_tmux_limits() {
        // tmux packs the whole command line in one message of at most 16 KiB.
        let worst = Payload {
            session_id: Some("x".repeat(SESSION_ID_MAX_BYTES)),
            transcript: Some("y".repeat(TRANSCRIPT_MAX_BYTES)),
            prompt: one_line(&"\u{1f600}".repeat(PROMPT_MAX_CHARS * 2)),
            question: Some(QuestionChange::Asked(encode_value(&"z".repeat(AGENT_ID_MAX_BYTES)))),
        };
        assert_eq!(payload_of("UserPromptSubmit", Some(&json!({"session_id": worst.session_id, "transcript_path": worst.transcript}))).session_id, worst.session_id, "the worst case is accepted");
        let pids = vec![u32::MAX; MAX_PIDS];
        for change in [MarkChange::ReadyUnlessAsking, MarkChange::BackgroundUnlessAsking, MarkChange::Set(AgentState::Asking)] {
            let args = tmux_args("%4294967295", change, &owners(&pids), &worst);
            let size: usize = args.iter().map(|a| a.len() + 1).sum();
            assert!(size <= 10 * 1024, "{change:?}: {size} bytes");
        }
    }

    #[test]
    fn invalid_or_empty_stdin_gives_nothing() {
        assert_eq!(read_payload(&b""[..]), None);
        assert_eq!(read_payload(&b"x\n"[..]), None);
        assert_eq!(read_payload(&b"{ \"session_id\": "[..]), None);
        assert_eq!(payload("UserPromptSubmit", "{ oops"), Payload::default());
        assert_eq!(payload_of("UserPromptSubmit", None), Payload::default());
        // A complete value is enough: the rest of the stream is not waited for.
        assert_eq!(read_payload(&b"{\"prompt\":\"hi\"}\n{ garbage"[..]), Some(json!({"prompt": "hi"})));
    }

    #[test]
    fn what_an_agent_or_a_background_task_reports_is_not_the_users_prompt() {
        let of = |prompt: &str| payload_of("UserPromptSubmit", Some(&json!({"session_id": "s", "prompt": prompt})));
        for automatic in [
            "<agent-message from=\"a1b2\">\n[Subagent hand-back] The text below",
            "<teammate-message teammate_id=\"lead\">done</teammate-message>",
            "  <task-notification>\n<task-id>b1</task-id>",
            "Another Claude session sent a message:\n<agent-message from=\"a1b2\">",
            "[SYSTEM NOTIFICATION - NOT USER INPUT]\nThis is",
        ] {
            assert_eq!(of(automatic), Payload { session_id: Some("s".into()), ..Payload::default() }, "{automatic}");
        }
        for typed in ["<div> is not closed, fix it", "why does <task-notification> show here?", "another Claude session"] {
            assert_eq!(of(typed).prompt.as_deref(), Some(typed));
        }
    }

    #[test]
    fn prompts_become_one_bounded_line() {
        let p = payload("UserPromptSubmit", r#"{"prompt":"first line\n\n  second\tline\r\nthird  "}"#);
        assert_eq!(p.prompt.as_deref(), Some("first line second line third"));

        let long = "word ".repeat(300);
        let cut = one_line(&long).unwrap();
        assert_eq!(cut.chars().count(), PROMPT_MAX_CHARS);
        assert!(cut.ends_with("word…"));
        let at_space = format!("{} {}", "a".repeat(PROMPT_MAX_CHARS - 2), "b".repeat(10));
        assert_eq!(one_line(&at_space), Some(format!("{}…", "a".repeat(PROMPT_MAX_CHARS - 2))), "no space before the ellipsis");

        // Non-ASCII text is cut on a character boundary.
        let accents = "\u{e9}".repeat(PROMPT_MAX_CHARS + 50);
        let cut = one_line(&accents).unwrap();
        assert_eq!(cut.chars().count(), PROMPT_MAX_CHARS);
        assert!(cut.starts_with('\u{e9}') && cut.ends_with('…'));
        let emoji = "\u{1f600} r\u{e9}sum\u{e9} \u{65e5}\u{672c}";
        assert_eq!(one_line(emoji).as_deref(), Some(emoji));
        let exact = "a".repeat(PROMPT_MAX_CHARS);
        assert_eq!(one_line(&exact), Some(exact));

        // Control and bidi characters are dropped; whitespace controls still separate words.
        let hidden = "fix\u{7}\u{1b}[31m the\u{202e}gnp.exe\u{2066} bug\u{200f}\u{0}\nnow\u{85}ok";
        assert_eq!(one_line(hidden).as_deref(), Some("fix[31m thegnp.exe bug now ok"));
        assert_eq!(one_line("\u{202a}\u{2069}\u{7}"), None);
    }

    #[test]
    fn stored_values_round_trip_through_hex() {
        for text in ["", "plain", "tab\tnew\nline", "#{session_name} #(rm -rf /) ;", "\u{e9}t\u{e9} \u{1f600}"] {
            let hex = encode_value(text);
            assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()), "{hex}");
            assert_eq!(decode_value(&hex), Some(text.to_string()).filter(|t| !t.is_empty()));
        }
        assert_eq!(encode_value("Hi"), "4869");
        assert_eq!(decode_value("486"), None, "odd length");
        assert_eq!(decode_value("zz"), None, "not hex");
        assert_eq!(decode_value("ff"), None, "not UTF-8");
        assert_eq!(decode_value("\u{e9}9"), None, "not ASCII");
    }

    #[test]
    fn stored_values_carry_their_owner() {
        let v = encode_owned(&[42, 7], "Hi");
        assert_eq!(v, "42,7 4869");
        let owned = decode_owned(&v).unwrap();
        assert_eq!(owned, Owned { pids: vec![42, 7], text: "Hi".into() });
        assert!(owned.owned_by(7) && !owned.owned_by(8), "another agent in the pane does not own it");
        assert_eq!(decode_owned("4869"), None, "no owner: never trusted");
        assert_eq!(decode_owned(" 4869"), None);
        assert_eq!(decode_owned("x,y 4869"), None);
        assert_eq!(decode_owned("42 zz"), None);
        assert_eq!(decode_owned(""), None);
    }

    #[test]
    fn only_the_agent_that_wrote_a_value_gets_it() {
        // Agent A (pids 42, 7) submitted a prompt, then quit without SessionEnd.
        let prompt = decode_owned(&encode_owned(&[42, 7], "old prompt"));
        assert_eq!(trusted(prompt.as_ref(), Some(42)).as_deref(), Some("old prompt"));
        // Agent B (pid 99) now holds the mark: A's prompt is not reported as B's.
        assert_eq!(trusted(prompt.as_ref(), Some(99)), None);
        // No trusted mark at all: nothing.
        assert_eq!(trusted(prompt.as_ref(), None), None);
        assert_eq!(trusted(None, Some(42)), None);
    }

    #[test]
    fn one_tmux_call_sets_the_mark_and_the_payload() {
        let p = Payload { session_id: Some("s1".into()), transcript: None, prompt: Some("Hi".into()), question: None };
        let args = tmux_args("%3", MarkChange::Set(AgentState::Working), &owners(&[9, 8]), &p);
        assert_eq!(args.join(" "), "set -p -t %3 @tc_agent working 9,8 ; set -p -t %3 @tc_agent_session 9,8 7331 ; set -p -t %3 @tc_agent_prompt 9,8 4869");
        // Nothing new in the payload: only the mark, as before.
        assert_eq!(tmux_args("%3", MarkChange::Set(AgentState::Asking), &owners(&[9]), &Payload::default()).join(" "), "set -p -t %3 @tc_agent asking 9");
        // Decided by tmux, in the same call as the rest.
        let args = tmux_args("%3", MarkChange::ReadyUnlessAsking, &owners(&[9, 8]), &Payload { session_id: Some("s1".into()), ..Payload::default() });
        assert_eq!(args[..6], ["if-shell", "-F", "-t", "%3", NOT_ASKING, "set -p -t '%3' @tc_agent 'ready 9,8'"]);
        assert_eq!(args[6..].join(" "), "; set -p -t %3 @tc_agent_session 9,8 7331");
        assert_eq!(tmux_args("%3", MarkChange::AskingUnlessReady, &owners(&[9]), &Payload::default()), ["if-shell", "-F", "-t", "%3", NOT_READY, "set -p -t '%3' @tc_agent 'asking 9'"]);
        // SessionEnd clears everything.
        assert_eq!(
            tmux_args("%3", MarkChange::Clear, &owners(&[]), &p).join(" "),
            "set -p -u -t %3 @tc_agent ; set -p -u -t %3 @tc_agent_session ; set -p -u -t %3 @tc_agent_transcript ; set -p -u -t %3 @tc_agent_prompt ; set -p -u -t %3 @tc_agent_question"
        );
    }

    #[test]
    fn questions_are_kept_per_agent_until_that_agent_moves_on() {
        let sub = encode_value("a1b2");
        let main = encode_value("main");
        let q = |event: &str, v: Value| payload_of(event, Some(&v)).question;
        // A question of a subagent (named by its id), of the main agent, or of an agent unknown.
        assert_eq!(q("PermissionRequest", json!({"agent_id": "a1b2", "agent_type": "Explore", "tool_name": "Bash"})), Some(QuestionChange::Asked(sub.clone())));
        assert_eq!(q("Notification", json!({"notification_type": "permission_prompt"})), Some(QuestionChange::Asked(main.clone())));
        assert_eq!(payload_of("PermissionRequest", None).question, Some(QuestionChange::Asked(UNKNOWN_ASKER.into())), "a payload that did not read");
        for odd in [json!(42), json!(""), json!("a\u{202e}b"), json!("x".repeat(AGENT_ID_MAX_BYTES + 1))] {
            assert_eq!(q("PermissionRequest", json!({"agent_id": odd})), Some(QuestionChange::Asked(UNKNOWN_ASKER.into())), "{odd}");
            assert_eq!(q("PostToolUse", json!({"agent_id": odd})), None, "{odd}: nobody moved on");
        }
        assert_eq!(q("Notification", json!({"notification_type": "idle_prompt"})), None, "nothing typed since the turn end is no question");
        // The same agent's next tool: what it asked was answered.
        assert_eq!(q("PostToolUse", json!({"agent_id": "a1b2"})), Some(QuestionChange::MovedOn(sub.clone())));
        assert_eq!(q("AfterTool", json!({"session_id": "s"})), Some(QuestionChange::MovedOn(main.clone())));
        assert_eq!(payload_of("PostToolUse", None).question, None);
        // A prompt the user submitted settles them all; one the agent submitted by itself does not.
        assert_eq!(q("UserPromptSubmit", json!({"prompt": "go on"})), Some(QuestionChange::Settled));
        assert_eq!(q("UserPromptSubmit", json!({"prompt": "<task-notification>\n<task-id>b1</task-id>"})), None);
        assert_eq!(payload_of("UserPromptSubmit", None).question, None, "a prompt that did not read");
        assert_eq!(q("Stop", json!({"background_tasks": [{"type": "subagent", "status": "running"}]})), None);

        // In the hook's single tmux call, kept and changed by tmux itself.
        let with = |question| Payload { question: Some(question), ..Payload::default() };
        let args = tmux_args("%3", MarkChange::Set(AgentState::Asking), &owners(&[9]), &with(QuestionChange::Asked(sub.clone())));
        assert_eq!(args.join(" "), format!("set -p -t %3 @tc_agent asking 9 ; set -p -F -t %3 @tc_agent_question #{{s/-{sub}-//:@tc_agent_question}}-{sub}-"));
        let args = tmux_args("%3", MarkChange::Set(AgentState::Working), &owners(&[9]), &with(QuestionChange::MovedOn(sub.clone())));
        assert_eq!(args.join(" "), format!("set -p -t %3 @tc_agent working 9 ; set -p -F -t %3 @tc_agent_question #{{s/-{sub}-//:@tc_agent_question}}"));
        let args = tmux_args("%3", MarkChange::Set(AgentState::Working), &owners(&[9]), &with(QuestionChange::Settled));
        assert_eq!(args.join(" "), "set -p -t %3 @tc_agent working 9 ; set -p -u -t %3 @tc_agent_question");
        // A turn end with work active behind: background, unless something is asked.
        assert!(NOT_ASKING_NOR_ASKED.contains("#{@tc_agent_question}") && NOT_ASKING_NOR_ASKED.contains("m:asking *"));
    }

    #[test]
    fn hook_command_is_guarded_and_quoted() {
        assert_eq!(hook_command(EXE, "Stop"), "[ -x '/home/me/.local/bin/tcanvas-agent' ] && '/home/me/.local/bin/tcanvas-agent' hook Stop; true");
        assert_eq!(shell_quote("/a b/it's"), r"'/a b/it'\''s'");
        assert!(Part::Status.owns(&hook_command(EXE, "Stop")) && !Part::Tasks.owns(&hook_command(EXE, "Stop")));
        assert!(Part::Tasks.owns(&prime_command(EXE, HookForm::Plain)) && !Part::Status.owns(&prime_command(EXE, HookForm::Plain)));
        assert!(!Part::Status.owns("notify-send done"));
        assert!(!Part::Tasks.owns("my-script task prime"), "not ours without our binary");
    }

    fn ok(outcomes: Vec<Outcome>) -> Vec<Change> {
        outcomes.into_iter().map(|(_, r)| r.unwrap()).collect()
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn claude_install_keeps_the_user_settings_and_is_idempotent() {
        let home = temp_home("claude");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let user = r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}]}, "theme": "dark"}"#;
        fs::write(home.join(".claude/settings.json"), user).unwrap();
        assert_eq!(all_installed(&home, EXE), Some(false));

        assert_eq!(changed(&install_all(&home, EXE)), vec!["Claude Code"]);
        assert_eq!(all_installed(&home, EXE), Some(true));
        let v = read_json(&home.join(".claude/settings.json"));
        assert_eq!(v["model"], "opus");
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "hooks", "theme"], "key order kept");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "notify-send done");
        assert_eq!(stop[1]["hooks"][0]["command"], hook_command(EXE, "Stop"));
        assert_eq!(v["hooks"]["Notification"][0]["matcher"], CLAUDE_ATTENTION);
        assert!(v["hooks"].get("SessionStart").is_none(), "the task integration is separate");
        assert!(!home.join(".claude/skills").exists());
        assert_eq!(fs::read_to_string(home.join(".claude/settings.json.tcanvas.bak")).unwrap(), user, "backup of the original");

        assert!(changed(&install_all(&home, EXE)).is_empty(), "second install: no change");
        // A new binary path replaces our entries instead of adding more.
        assert_eq!(all_installed(&home, "/opt/tcanvas/tcanvas-agent"), Some(false));
        ok(install_all(&home, "/opt/tcanvas/tcanvas-agent"));
        assert_eq!(read_json(&home.join(".claude/settings.json"))["hooks"]["Stop"].as_array().unwrap().len(), 2);

        assert_eq!(changed(&uninstall_all(&home, None)), vec!["Claude Code"]);
        assert_eq!(read_json(&home.join(".claude/settings.json")), serde_json::from_str::<Value>(user).unwrap(), "uninstall gives the user's settings back");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn one_bad_settings_file_stops_only_its_agent() {
        let home = temp_home("invalid");
        for dir in [".claude", ".codex", ".copilot"] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::write(home.join(".claude/settings.json"), "{ oops").unwrap();
        let done = install_all(&home, EXE);
        assert!(done[0].1.is_err() && done[1].1.is_ok() && done[2].1.is_ok(), "{done:?}");
        assert_eq!(changed(&done), vec!["Codex", "Copilot CLI"]);
        assert!(failures(&done).unwrap().starts_with("Claude Code: "), "{:?}", failures(&done));
        assert_eq!(fs::read_to_string(home.join(".claude/settings.json")).unwrap(), "{ oops", "never overwritten");
        let done = install_tasks_all(&home, EXE);
        assert!(done[0].1.is_err());
        assert!(!home.join(".claude/skills").exists(), "nothing done for an agent whose settings do not read");
        assert_eq!(changed(&done), vec!["Codex", "Copilot CLI"]);

        let done = uninstall_all(&home, None);
        assert_eq!(changed(&done), vec!["Codex", "Copilot CLI"]);
        assert!(failures(&done).unwrap().starts_with("Claude Code: "));
        assert!(!home.join(".codex/hooks.json").exists() && !home.join(".agents").exists(), "the others fully uninstalled");
        // The skill is never removed while the settings do not read: no half uninstall.
        fs::write(home.join(".claude/settings.json"), "{}").unwrap();
        ok(install_tasks_all(&home, EXE));
        fs::write(home.join(".claude/settings.json"), "{ oops").unwrap();
        assert!(uninstall_all(&home, None)[0].1.is_err());
        assert!(home.join(".claude/skills/tcanvas-tasks/SKILL.md").exists());
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn only_detected_agents_get_hooks() {
        let home = temp_home("detect");
        assert_eq!(all_installed(&home, EXE), None, "no agent at all");
        assert_eq!(tasks_state(&home), TaskHooks::Unsupported);
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".copilot")).unwrap();
        assert_eq!(changed(&install_all(&home, EXE)), vec!["Codex", "Copilot CLI"]);
        assert!(!home.join(".claude/settings.json").exists());
        assert!(!home.join(".gemini").exists());

        let codex = read_json(&home.join(".codex/hooks.json"));
        assert_eq!(codex["hooks"]["PermissionRequest"][0]["hooks"][0]["command"], hook_command(EXE, "PermissionRequest"));
        let copilot = read_json(&home.join(".copilot/hooks/tcanvas.json"));
        assert_eq!(copilot["version"], 1);
        assert_eq!(copilot["hooks"]["agentStop"][0]["bash"], hook_command(EXE, "agentStop"));
        assert_eq!(all_installed(&home, EXE), Some(true));

        ok(uninstall_all(&home, None));
        assert!(!home.join(".copilot/hooks/tcanvas.json").exists(), "our own file is removed");
        assert!(!home.join(".codex/hooks.json").exists(), "a file only we wrote is removed");
        assert!(!home.join(".codex/hooks.json.tcanvas.bak").exists());
        let _ = fs::remove_dir_all(home);
    }

    /// The session start entries (their commands) in an agent's config.
    fn prime_commands(a: &Adapter, config: &Value) -> Vec<String> {
        a.entries(config).into_iter().filter_map(entry_command).filter(|c| c.contains("task prime")).map(String::from).collect()
    }

    #[test]
    fn the_session_start_entry_runs_prime_in_each_agents_form() {
        assert_eq!(prime_command(EXE, HookForm::Plain), "[ -x '/home/me/.local/bin/tcanvas-agent' ] && '/home/me/.local/bin/tcanvas-agent' task prime --hook plain; true");
        let forms: Vec<_> = ADAPTERS.iter().map(|a| (a.name, a.session_start, a.skills)).collect();
        assert_eq!(
            forms,
            [
                ("Claude Code", Some(("SessionStart", HookForm::Plain)), Some(".claude/skills")),
                ("Codex", Some(("SessionStart", HookForm::Plain)), Some(".agents/skills")),
                ("Gemini CLI", Some(("SessionStart", HookForm::Json)), None),
                ("Qwen Code", Some(("SessionStart", HookForm::Plain)), None),
                ("Copilot CLI", Some(("sessionStart", HookForm::JsonFlat)), None),
            ]
        );
    }

    /// Every agent: a settings file with the user's own hooks (a session start one included),
    /// status hooks, then the task integration, then removing each: the user's settings come
    /// back, the skill goes.
    #[test]
    fn install_and_uninstall_round_trip_every_agent() {
        for a in ADAPTERS {
            let home = temp_home(&format!("round-{}", a.dir.trim_start_matches('.')));
            fs::create_dir_all(home.join(a.dir)).unwrap();
            let path = home.join(a.file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let (event, form) = a.session_start.unwrap();
            let user = match a.format {
                Format::Grouped { .. } => {
                    json!({"theme": "dark", "hooks": {event: [{"hooks": [{"type": "command", "command": "echo hello"}]}], "PreCompact": [{"hooks": [{"type": "command", "command": "true"}]}]}, "zeta": 1})
                }
                Format::Flat => json!({"version": 1, "hooks": {event: [{"type": "command", "bash": "echo hello"}]}}),
            };
            fs::write(&path, serde_json::to_string_pretty(&user).unwrap()).unwrap();
            assert_eq!((all_installed(&home, EXE), tasks_state(&home)), (Some(false), TaskHooks::Missing), "{}", a.name);

            assert_eq!(changed(&install_all(&home, EXE)), vec![a.name]);
            assert!(prime_commands(a, &read_json(&path)).is_empty(), "{}: status hooks only", a.name);
            assert_eq!((all_installed(&home, EXE), tasks_state(&home)), (Some(true), TaskHooks::Missing), "{}", a.name);

            assert_eq!(changed(&install_tasks_all(&home, EXE)), vec![a.name]);
            let v = read_json(&path);
            assert_eq!(prime_commands(a, &v), vec![prime_command(EXE, form)], "{}", a.name);
            assert_eq!(v["hooks"][event].as_array().unwrap().len(), 2, "{}: the user's entry stays", a.name);
            assert_eq!((all_installed(&home, EXE), tasks_state(&home)), (Some(true), TaskHooks::Installed), "{}", a.name);
            if let Some(dir) = a.skill_dir(&home) {
                assert_eq!(fs::read_to_string(dir.join(task_skill::SKILL_FILE)).unwrap(), task_skill::render(EXE));
            }
            assert!(changed(&install_tasks_all(&home, EXE)).is_empty(), "{}: idempotent", a.name);
            assert!(changed(&install_all(&home, EXE)).is_empty(), "{}: the status install keeps the task entry", a.name);
            assert_eq!(prime_commands(a, &read_json(&path)).len(), 1);

            // Removing the task integration only.
            assert_eq!(changed(&uninstall_all(&home, Some(Part::Tasks))), vec![a.name]);
            assert!(prime_commands(a, &read_json(&path)).is_empty());
            assert_eq!((all_installed(&home, EXE), tasks_state(&home)), (Some(true), TaskHooks::Missing), "{}", a.name);
            if let Some(dir) = a.skill_dir(&home) {
                assert!(!dir.exists() && !dir.parent().unwrap().exists(), "{}: the skill and the skills folder we made go", a.name);
            }

            ok(install_tasks_all(&home, EXE));
            assert_eq!(changed(&uninstall_all(&home, None)), vec![a.name]);
            assert_eq!(read_json(&path), user, "{}: the user's settings back", a.name);
            let _ = fs::remove_dir_all(home);
        }
    }

    #[test]
    fn an_older_install_still_reads_as_installed() {
        let home = temp_home("older");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let claude = &ADAPTERS[0];
        let before = claude.merged(json!({"model": "opus"}), EXE);
        fs::write(home.join(".claude/settings.json"), serde_json::to_string_pretty(&before).unwrap()).unwrap();
        assert_eq!(all_installed(&home, EXE), Some(true), "status hooks unchanged: still installed");
        assert_eq!(tasks_state(&home), TaskHooks::Missing, "the task integration is opt-in");
        let _ = fs::remove_dir_all(home);
    }

    /// An install from before the activity journal (no subagent events) or before the model
    /// requests (no `PostModelRequest` for Codex) reads as outdated, so the app offers to update
    /// the hooks (waits are noticed meanwhile); installing adds the events in place, and
    /// uninstalling removes them with the others.
    #[test]
    fn an_install_without_the_subagent_events_is_offered_again() {
        let cases: [(usize, &[&str]); 5] = [
            (0, &["SubagentStart", "SubagentStop"]),
            (1, &["SubagentStart", "SubagentStop"]),
            (1, &["PostModelRequest"]),
            (1, &["SubagentStart", "SubagentStop", "PostModelRequest"]),
            (1, &["SubagentStop"]),
        ];
        for (n, (i, missing)) in cases.into_iter().enumerate() {
            let a = &ADAPTERS[i];
            let home = temp_home(&format!("subagents-{n}"));
            fs::create_dir_all(home.join(a.dir)).unwrap();
            let path = home.join(a.file);
            let user = json!({"model": "opus", "hooks": {"SubagentStop": [{"hooks": [{"type": "command", "command": "notify-send sub"}]}]}});
            let mut older = a.merged(user.clone(), EXE);
            for event in missing {
                let list = older["hooks"][*event].as_array_mut().unwrap();
                list.retain(|g| !g["hooks"][0]["command"].as_str().unwrap().contains(" hook "));
                if list.is_empty() {
                    older["hooks"].as_object_mut().unwrap().remove(*event);
                }
            }
            fs::write(&path, serde_json::to_string_pretty(&older).unwrap()).unwrap();
            assert_eq!(all_installed(&home, EXE), Some(false), "{} {missing:?}: to be installed again", a.name);
            assert_eq!(all_state(&home, EXE), Some(AgentHooks::Outdated), "{} {missing:?}: the mark's hooks are there", a.name);
            // Another binary's install is missing, not outdated.
            assert_eq!(all_state(&home, "/elsewhere/tcanvas-agent"), Some(AgentHooks::Missing), "{}", a.name);

            assert_eq!(changed(&install_all(&home, EXE)), vec![a.name]);
            let v = read_json(&path);
            assert_eq!(v["hooks"]["SubagentStart"][0]["hooks"][0]["command"], hook_command(EXE, "SubagentStart"), "{}", a.name);
            let stop = v["hooks"]["SubagentStop"].as_array().unwrap();
            assert_eq!(stop.len(), 2, "{}: the user's entry stays", a.name);
            assert_eq!(stop[1]["hooks"][0]["command"], hook_command(EXE, "SubagentStop"));
            assert_eq!(all_installed(&home, EXE), Some(true));
            assert!(changed(&install_all(&home, EXE)).is_empty(), "{}: idempotent", a.name);

            ok(uninstall_all(&home, None));
            assert_eq!(read_json(&path), user, "{}: the user's settings back", a.name);
            let _ = fs::remove_dir_all(home);
        }
        // The other agents have no subagent hooks.
        for a in &ADAPTERS[2..] {
            assert!(!a.events.iter().any(|(e, _)| e.to_ascii_lowercase().starts_with("subagent")), "{}", a.name);
        }
    }

    /// Without one of the mark's own events, an install is missing, whatever else is there.
    #[test]
    fn an_install_without_a_mark_event_is_missing() {
        let a = &ADAPTERS[1];
        let home = temp_home("mark-event-gone");
        fs::create_dir_all(home.join(a.dir)).unwrap();
        let mut config = a.merged(json!({}), EXE);
        config["hooks"].as_object_mut().unwrap().remove("Stop");
        fs::write(home.join(a.file), serde_json::to_string_pretty(&config).unwrap()).unwrap();
        assert_eq!(a.state_in(&home, EXE), AgentHooks::Missing);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn subagent_events_never_move_the_mark() {
        for event in ["SubagentStart", "SubagentStop"] {
            let payload = json!({"session_id": "s", "agent_id": "a1", "agent_type": "Explore"});
            assert_eq!(state_of(event, Some(&payload)), None, "{event}");
            assert_eq!(counter_of(event), None, "{event}");
            assert_eq!(payload_of(event, Some(&payload)).question, None, "{event}");
        }
    }

    #[test]
    fn a_session_start_entry_the_user_changed_is_kept_and_counts() {
        let home = temp_home("user-edited-entry");
        fs::create_dir_all(home.join(".claude")).unwrap();
        ok(install_all(&home, EXE));
        ok(install_tasks_all(&home, EXE));
        let path = home.join(".claude/settings.json");
        let mut v = read_json(&path);
        v["hooks"]["SessionStart"][0]["matcher"] = json!("startup");
        v["hooks"]["SessionStart"][0]["hooks"][0]["timeout"] = json!(3);
        fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        assert_eq!(tasks_state(&home), TaskHooks::Installed, "any form counts");
        assert_eq!(all_installed(&home, EXE), Some(true));
        ok(install_tasks_all(&home, "/opt/tcanvas-agent"));
        let after = read_json(&path);
        assert_eq!(after["hooks"]["SessionStart"], v["hooks"]["SessionStart"], "the user's edit is kept");
        ok(install_all(&home, EXE));
        assert_eq!(read_json(&path)["hooks"]["SessionStart"], v["hooks"]["SessionStart"], "kept by the status install too");
        // An edited skill counts too, and stays.
        let skill = home.join(".claude/skills/tcanvas-tasks/SKILL.md");
        let edited = task_skill::render(EXE).replace("Append, never rewrite", "Append, and say why");
        fs::write(&skill, &edited).unwrap();
        assert_eq!(tasks_state(&home), TaskHooks::Installed);
        let done = ok(install_tasks_all(&home, EXE));
        assert_eq!(done[0].skill, Some(SkillChange::KeptEdited));
        let done = ok(uninstall_all(&home, Some(Part::Tasks)));
        assert_eq!((done[0].settings, done[0].skill), (true, Some(SkillChange::KeptEdited)));
        assert_eq!(fs::read_to_string(&skill).unwrap(), edited, "kept");
        assert_eq!(tasks_state(&home), TaskHooks::Missing, "no entry any more");
        // The skill alone missing: not installed.
        fs::remove_file(&skill).unwrap();
        ok(install_tasks_all(&home, EXE));
        fs::remove_file(&skill).unwrap();
        assert_eq!(tasks_state(&home), TaskHooks::Missing);
        let _ = fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn settings_keep_their_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("modes");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let path = home.join(".claude/settings.json");
        for mode in [0o600, 0o640, 0o444] {
            fs::write(&path, "{\"apiKeyHelper\": \"secret\"}").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            ok(install_all(&home, EXE));
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, mode, "install, {mode:o}");
            ok(uninstall_all(&home, None));
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, mode, "uninstall, {mode:o}");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let _ = fs::remove_file(home.join(".claude/settings.json.tcanvas.bak"));
        }
        let _ = fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn writes_go_through_symlinks() {
        let home = temp_home("symlink");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::create_dir_all(home.join("dotfiles")).unwrap();
        fs::write(home.join("dotfiles/claude.json"), "{}").unwrap();
        std::os::unix::fs::symlink(home.join("dotfiles/claude.json"), home.join(".claude/settings.json")).unwrap();
        ok(install_all(&home, EXE));
        ok(install_tasks_all(&home, EXE));
        assert!(fs::symlink_metadata(home.join(".claude/settings.json")).unwrap().file_type().is_symlink());
        assert!(fs::read_to_string(home.join("dotfiles/claude.json")).unwrap().contains("task prime"));
        ok(uninstall_all(&home, None));
        assert!(fs::symlink_metadata(home.join(".claude/settings.json")).unwrap().file_type().is_symlink(), "still a link");
        assert_eq!(read_json(&home.join("dotfiles/claude.json")), json!({}));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn prompts_and_turn_ends_are_counted_attention_requests_are_not() {
        for e in ["UserPromptSubmit", "userPromptSubmitted", "BeforeAgent"] {
            assert_eq!(counter_of(e), Some(PROMPTS_OPTION), "{e}");
        }
        for e in ["Stop", "agentStop", "AfterAgent"] {
            assert_eq!(counter_of(e), Some(TURNS_OPTION), "{e}");
        }
        for e in ["Notification", "PermissionRequest", "permissionRequest", "PostToolUse", "AfterTool", "SessionEnd", "SessionStart"] {
            assert_eq!(counter_of(e), None, "{e}");
        }
        // Every agent has both: its prompts and its turn ends are counted.
        for a in ADAPTERS {
            assert!(a.events.iter().any(|(e, _)| counter_of(e) == Some(PROMPTS_OPTION)), "{}", a.name);
            assert!(a.events.iter().any(|(e, _)| counter_of(e) == Some(TURNS_OPTION)), "{}", a.name);
        }
        assert_eq!(counter_args("%3", TURNS_OPTION, "17-42").join(" "), "; set -p -t %3 @tc_agent_turn_mark 17-42");
        // One tmux call per event: the mark goes with the state, in the same argument list.
        let mut one = tmux_args("%3", MarkChange::Set(AgentState::Ready), &owners(&[9]), &Payload::default());
        one.extend(counter_args("%3", TURNS_OPTION, &mark_token(17, 42)));
        assert_eq!(one.join(" "), "set -p -t %3 @tc_agent ready 9 ; set -p -t %3 @tc_agent_turn_mark 17-42");
        // Concurrent hooks (same instant, other processes) and a restarted agent (time goes on)
        // write other tokens: none is lost, none repeats.
        assert_ne!(mark_token(17, 42), mark_token(17, 43));
        assert_ne!(mark_token(17, 42), mark_token(18, 42));
        // The head goes with the mark, in the same argument (still one tmux call).
        let head = "a".repeat(40);
        assert_eq!(counter_args("%3", TURNS_OPTION, &mark_value("17-42", Some(&head))), [";", "set", "-p", "-t", "%3", TURNS_OPTION, &format!("17-42 {head}")]);
        assert_eq!(split_mark(Some(&format!("17-42 {head}"))), (Some("17-42".into()), Some(head.clone())));
        assert_eq!(split_mark(Some("17-42")), (Some("17-42".into()), None), "an older writer's mark: no head");
        assert_eq!(split_mark(Some("17-42 nothex")), (Some("17-42".into()), None));
        assert_eq!(split_mark(Some("  ")), (None, None));
        assert_eq!(split_mark(None), (None, None));
        // `SessionEnd` unsets the mark and the payload, never the counters.
        assert!(!tmux_args("%3", MarkChange::Clear, &owners(&[]), &Payload::default()).iter().any(|a| a == PROMPTS_OPTION || a == TURNS_OPTION));
    }
}
