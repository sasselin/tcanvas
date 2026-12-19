//! What the coding agents of tcanvas's panes do, for the Activity view (#108).
//!
//! - Journal: `tcanvas-agent hook <event>` (`agent_hooks::hook_cli`) appends one
//!   `protocol::ActivityEvent` per line, for a submitted prompt, a tool call that ended, a subagent
//!   that starts or stops, to the pane's journal:
//!   `~/.local/state/tcanvas/activity/<socket>-<server pid>-<server start>/<pane number>.jsonl`
//!   (`TCANVAS_TEST_HOME` replaces the home; the start is field 22 of `/proc/<pid>/stat`, read by
//!   the hook and by `serve` alike). The tmux server names the folder: pane ids start again at `%0`
//!   with every server, another server's journals are never mixed in, and a pid used again by a
//!   later server (after a reboot) never finds the old journals. Only the event's kind, ids, the
//!   agent's folder, the tool's name, whether it failed and a short target are kept (`target_of`),
//!   with what looks like a secret masked (`redact`): never a tool's output nor a file's contents.
//!   Every event goes through `ActivityEvent::sanitize` before it is written. The journal is a
//!   channel of its own: it never changes the `@tc_agent` mark nor its rules, and a failure to
//!   write it (a lock held too long, a full disk) only loses that line, never the hook nor the agent.
//! - Size: past `MAX_JOURNAL_BYTES` a journal is rewritten with its last `KEEP_BYTES` of whole
//!   lines (temporary file and rename, under the journal's `flock`, so concurrent hooks never lose
//!   a line to the rewrite). The folder is 0700 and the files 0600: a command line may be private.
//! - Serve: on `AgentCmd::WatchActivity { on: true }` a thread lists the panes of tcanvas's own
//!   tmux server (`protocol::tmux_socket()`, `tc_*` sessions only) every `PANES_EVERY` (a failed
//!   listing keeps the last list), and every `TICK` reads what their journals gained, sanitized
//!   again (a journal is a file, not a promise): one `AgentEvent::Activity` per tick for all
//!   sessions, only when something happened (so four messages per second at most, `MAX_BATCH`
//!   events per journal in each). Every `on: true`, even while on, starts over with the last
//!   `BACKFILL_LINES` events of each journal, whatever their age (the app applies its own cutoff).
//!   Off, the thread waits for the next command and reads nothing.
//! - Pruning (`prune`), when `serve` starts and at every `on: true`: a journal untouched for
//!   `PRUNE_AFTER` goes, with its lock and temporary files (never before its journal), and so does
//!   the folder of a tmux server that is gone once all of it is that old.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use protocol::activity::{AGENT_ID_MAX_BYTES, HOST_MAX_BYTES, NAME_MAX_BYTES, PATH_MAX_CHARS, SESSION_ID_MAX_BYTES, TARGET_MAX_CHARS, is_hidden_char};
use protocol::{ActivityEvent, ActivityKind, ActivityTarget, AgentEvent, SESSION_PREFIX, SessionActivity};
use serde_json::Value;

use super::agent_hooks::typed_by_user;

/// The journals' folder, relative to the home.
pub const JOURNAL_DIR: &str = ".local/state/tcanvas/activity";
/// Past this size a journal is rewritten, keeping its last `KEEP_BYTES`.
pub const MAX_JOURNAL_BYTES: u64 = 256 * 1024;
pub const KEEP_BYTES: usize = 128 * 1024;
/// A longer line is never written, and never read.
pub const MAX_LINE_BYTES: usize = 4096;
/// Events of each journal sent when watching starts.
pub const BACKFILL_LINES: usize = 200;
/// Events per journal and per tick, at most: the rest waits for the next tick.
pub const MAX_BATCH: usize = 200;
const TICK: Duration = Duration::from_millis(250);
const PANES_EVERY: Duration = Duration::from_secs(1);
/// Journals untouched this long are removed (two days: "today" survives).
const PRUNE_AFTER: Duration = Duration::from_secs(2 * 86_400);
/// How long a hook waits for the journal's lock before giving the line up.
const LOCK_WAIT: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------------------------------
// Where the journals are

/// The home the journals live in: `TCANVAS_TEST_HOME`, else `HOME`.
pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("TCANVAS_TEST_HOME").ok().filter(|h| !h.is_empty()).or_else(|| std::env::var("HOME").ok()).unwrap_or_else(|| "/".into()))
}

pub fn journal_root(home: &Path) -> PathBuf {
    home.join(JOURNAL_DIR)
}

/// When process `pid` started (field 22 of `/proc/<pid>/stat`, in clock ticks since boot): with
/// the pid, names one process for good.
pub fn start_time(pid: u32) -> Option<u64> {
    parse_start_time(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// Field 22 of a `/proc/<pid>/stat` line. The command name (field 2) is in parentheses and may
/// hold spaces and parentheses itself: the fields are counted from the last `)`.
pub fn parse_start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

/// The folder of one tmux server's journals: `<socket>-<pid>-<start>`. A socket name with
/// anything but letters, digits, `.`, `_` and `-` (or starting with a dot) has none.
pub fn server_dir(socket: &str, server_pid: u32, start: u64) -> Option<String> {
    let fine = !socket.is_empty() && socket.len() <= 64 && !socket.starts_with('.') && socket.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    fine.then(|| format!("{socket}-{server_pid}-{start}"))
}

/// The folder of the running tmux server `server_pid` (`None`: not running, or no such folder).
pub fn live_server_dir(socket: &str, server_pid: u32) -> Option<String> {
    server_dir(socket, server_pid, start_time(server_pid)?)
}

/// Whether the server a journal folder is named after still runs (the same pid, started at the
/// same time).
fn server_alive(dir_name: &str) -> bool {
    let mut parts = dir_name.rsplitn(3, '-');
    let (Some(start), Some(pid), Some(_socket)) = (parts.next(), parts.next(), parts.next()) else { return false };
    match (start.parse::<u64>(), pid.parse::<u32>()) {
        (Ok(start), Ok(pid)) => start_time(pid) == Some(start),
        _ => false,
    }
}

/// A pane's journal file name: `%12` -> `12.jsonl`. Anything but a tmux pane id has none.
pub fn pane_file(pane: &str) -> Option<String> {
    let number = pane.strip_prefix('%')?;
    (!number.is_empty() && number.len() <= 10 && number.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{number}.jsonl"))
}

/// A pane's journal in the folder `server_dir` (`server_dir`'s name).
pub fn journal_path(home: &Path, server_dir: &str, pane: &str) -> Option<PathBuf> {
    Some(journal_root(home).join(server_dir).join(pane_file(pane)?))
}

/// The tmux server a hook runs under, from `$TMUX` (`<socket path>,<server pid>,<session>`): its
/// socket's name and its pid.
pub fn server_of(tmux: &str) -> Option<(String, u32)> {
    let mut fields = tmux.rsplitn(3, ',');
    let _session = fields.next()?;
    let pid = fields.next()?.parse().ok()?;
    let socket = fields.next()?.rsplit('/').next()?.to_string();
    Some((socket, pid))
}

// ---------------------------------------------------------------------------------------
// Hook side: one event per line

/// The activity a hook event reports (any agent's casing); `None`: not one of them.
pub fn kind_of(event: &str) -> Option<ActivityKind> {
    Some(match event.to_ascii_lowercase().as_str() {
        "userpromptsubmit" | "userpromptsubmitted" | "beforeagent" => ActivityKind::Prompt,
        "posttooluse" | "aftertool" => ActivityKind::Tool,
        "subagentstart" => ActivityKind::SubagentStart,
        "subagentstop" => ActivityKind::SubagentStop,
        _ => return None,
    })
}

/// The journal line of a hook event and its payload (`None`: nothing to write). Fields are read
/// under the names each agent uses (snake_case, or camelCase for Copilot CLI); whatever is too
/// long, empty or holds invisible characters is left out (`ActivityEvent::sanitize`).
pub fn event_of(event: &str, value: Option<&Value>, at_ms: u64) -> Option<ActivityEvent> {
    let kind = kind_of(event)?;
    let obj = value.and_then(Value::as_object);
    let field = |names: &[&str]| obj.and_then(|o| names.iter().find_map(|n| o.get(*n).and_then(Value::as_str))).map(str::trim).filter(|s| !s.is_empty());
    let id = |names: &[&str], max: usize| field(names).filter(|s| s.len() <= max).map(String::from);
    // A prompt the agent submitted by itself (a subagent or a task reporting) is no prompt of the user's.
    if kind == ActivityKind::Prompt && field(&["prompt"]).is_some_and(|p| !typed_by_user(p)) {
        return None;
    }
    let is_tool = kind == ActivityKind::Tool;
    let tool = is_tool.then(|| id(&["tool_name", "toolName"], NAME_MAX_BYTES)).flatten();
    let target = match (is_tool, obj) {
        (true, Some(o)) => {
            let input = ["tool_input", "toolInput", "toolArgs"].iter().find_map(|n| o.get(*n)).map(|v| match v {
                // Copilot CLI gives the arguments as a JSON text.
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                v => v.clone(),
            });
            input.and_then(|i| target_of(tool.as_deref().unwrap_or_default(), &i, field(&["cwd"])))
        }
        _ => None,
    };
    let failed = if is_tool { obj.and_then(|o| ["tool_response", "toolResponse", "toolResult"].iter().find_map(|n| o.get(*n))).and_then(failed_of) } else { None };
    let delegated = match (&tool, obj) {
        (Some(tool), Some(o)) => delegated_to(tool, o),
        _ => None,
    };
    let cwd = matches!(kind, ActivityKind::Prompt | ActivityKind::SubagentStart).then(|| field(&["cwd"]).and_then(|c| short_path(c, None))).flatten();
    let event = ActivityEvent {
        at_ms,
        kind,
        agent_session: id(&["session_id", "sessionId"], SESSION_ID_MAX_BYTES),
        subagent: id(&["agent_id", "agentId"], AGENT_ID_MAX_BYTES),
        subagent_type: id(&["agent_type", "agentType"], NAME_MAX_BYTES),
        cwd,
        tool,
        tool_use_id: if is_tool { id(&["tool_use_id", "toolUseId"], NAME_MAX_BYTES) } else { None },
        target,
        failed,
        delegated_to: delegated,
    };
    Some(event.sanitize())
}

/// The subagent a delegated task (`Task`, `Agent`) went to: the `agentId` of the tool's answer
/// (Claude Code gives it whether the subagent ran to its end or was launched in the background).
fn delegated_to(tool: &str, payload: &serde_json::Map<String, Value>) -> Option<String> {
    if !["Task", "Agent"].contains(&tool) {
        return None;
    }
    let response = ["tool_response", "toolResponse", "toolResult"].iter().find_map(|n| payload.get(*n))?;
    ["agentId", "agent_id"].iter().find_map(|n| response.get(*n).and_then(Value::as_str)).map(str::trim).filter(|s| !s.is_empty() && s.len() <= AGENT_ID_MAX_BYTES).map(String::from)
}

/// Whether a tool call failed, from what the tool answered, when it says so: an error flag
/// (`is_error`), an interruption, an exit code (Claude Code's `Bash`; Codex's when it gives one),
/// `success`. `None`: not said (a plain text, an object without any of these).
pub fn failed_of(response: &Value) -> Option<bool> {
    let o = response.as_object()?;
    let flag = |names: &[&str]| names.iter().find_map(|n| o.get(*n).and_then(Value::as_bool));
    let code = ["exit_code", "exitCode", "returnCode"].iter().find_map(|n| o.get(*n).and_then(Value::as_i64));
    let error = flag(&["is_error", "isError"]);
    let success = flag(&["success"]);
    if error == Some(true) || flag(&["interrupted"]) == Some(true) || code.is_some_and(|c| c != 0) || success == Some(false) {
        return Some(true);
    }
    // An interruption that did not happen says nothing about the command's own result.
    (code == Some(0) || error == Some(false) || success == Some(true)).then_some(false)
}

/// What a tool call was about, from its input: a delegated task's description (`Task`, `Agent`),
/// a file (`file_path`, `notebook_path`, `absolute_path`, the first file of a patch), a command's
/// first line, a URL's host, a search pattern or query, else a `path`. Texts are masked (`redact`).
pub fn target_of(tool: &str, input: &Value, cwd: Option<&str>) -> Option<ActivityTarget> {
    let text = |name: &str| input.get(name).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    if ["Task", "Agent"].contains(&tool)
        && let Some(description) = text("description")
    {
        return short_text(description, TARGET_MAX_CHARS).map(|text| ActivityTarget::Text { text });
    }
    if let Some(path) = ["file_path", "notebook_path", "absolute_path"].iter().find_map(|n| text(n)) {
        return short_path(path, cwd).map(|path| ActivityTarget::File { path });
    }
    if let Some(command) = command_of(input.get("command")) {
        // Codex's `apply_patch` gives the patch as its command.
        if tool.eq_ignore_ascii_case("apply_patch") || command.trim_start().starts_with("*** Begin Patch") {
            return patched_file(&command).and_then(|p| short_path(p, cwd)).map(|path| ActivityTarget::File { path });
        }
        return first_line(&command).map(|line| ActivityTarget::Command { line });
    }
    if let Some(url) = text("url") {
        return host_of(url).map(|host| ActivityTarget::Host { host });
    }
    if let Some(pattern) = text("pattern").or_else(|| text("query")) {
        return short_text(pattern, TARGET_MAX_CHARS).map(|pattern| ActivityTarget::Search { pattern });
    }
    text("path").and_then(|p| short_path(p, cwd)).map(|path| ActivityTarget::File { path })
}

/// A command as a string, or as a list of arguments (`["bash", "-lc", "cargo test"]`: the script).
fn command_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Array(args) => {
            let args: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
            match args.as_slice() {
                [shell, flag, script, ..] if ["bash", "sh", "zsh"].contains(&shell.rsplit('/').next().unwrap_or(shell)) && flag.starts_with('-') && flag.ends_with('c') => Some(script.to_string()),
                _ => Some(args.join(" ")),
            }
        }
        _ => None,
    }
}

/// The first file a patch (`*** Begin Patch` format) adds, updates or deletes.
fn patched_file(patch: &str) -> Option<&str> {
    patch.lines().find_map(|l| ["*** Add File: ", "*** Update File: ", "*** Delete File: "].iter().find_map(|p| l.strip_prefix(p))).map(str::trim).filter(|p| !p.is_empty())
}

/// Text on one line (whitespace runs become a space, invisible characters dropped), at most `max`
/// characters, cut at the end with an ellipsis.
pub fn cut(text: &str, max: usize) -> Option<String> {
    let line = text.chars().filter(|&c| c.is_whitespace() || !is_hidden_char(c)).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= max {
        return Some(line);
    }
    let mut short: String = line.chars().take(max - 1).collect();
    short.truncate(short.trim_end().len());
    short.push('…');
    Some(short)
}

/// A text kept as a target: invisible characters dropped, secrets masked, then cut.
pub fn short_text(text: &str, max: usize) -> Option<String> {
    let visible: String = text.chars().filter(|&c| c.is_whitespace() || !is_hidden_char(c)).collect();
    cut(&redact(&visible), max)
}

/// The first line of a command that is not blank, masked and at most `TARGET_MAX_CHARS`.
pub fn first_line(command: &str) -> Option<String> {
    command.lines().find(|l| !l.trim().is_empty()).and_then(|l| short_text(l, TARGET_MAX_CHARS))
}

// ---------------------------------------------------------------------------------------
// Masking secrets

/// The text, words joined by one space, with what looks like a secret replaced by `***`:
/// - the user and password of a URL (`https://me:pw@host` -> `https://***@host`);
/// - the value after `Authorization:`, `Bearer`, `Basic` or `Digest`, and after `token` when it
///   holds a digit;
/// - the value of `NAME=value` or `--name=value` when a part of the name (split at `_` and `-`)
///   is or ends with KEY, TOKEN, SECRET, PASS, PASSWORD, PASSWD, CREDENTIAL(S) or AUTH, and the
///   next word after such an option (`--password value`, `--api-key value`);
/// - `-p<value>` (MySQL's password, four characters or more), the password of `-u user:pass`;
/// - any run of base64 or hex-like characters holding 16 letters and digits in a row, both kinds,
///   and 24 characters in all (keys, tokens, long hashes).
///
/// A quoted value is masked up to its closing quote. Ordinary commands stay as they are.
pub fn redact(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // The next word is a value to mask (after a keyword); a user:password (after `-u`).
    let mut mask_next = false;
    let mut user_next = false;
    let mut token_next = false;
    // Inside a masked quoted value: the quote that closes it.
    let mut quoted: Option<char> = None;
    for word in text.split_whitespace() {
        if let Some(q) = quoted {
            if word.ends_with(q) {
                quoted = None;
            }
            continue;
        }
        let bare = word.trim_start_matches(['"', '\'']);
        let lower = bare.to_ascii_lowercase();
        if mask_next {
            mask_next = false;
            if ["bearer", "basic", "digest", "token"].contains(&lower.as_str()) {
                out.push(word.to_string());
                mask_next = true;
                continue;
            }
            if is_value(word) {
                let (masked, open) = mask_value(word);
                out.push(masked);
                quoted = open;
                continue;
            }
        }
        if token_next {
            token_next = false;
            if is_value(word) && word.bytes().any(|b| b.is_ascii_digit()) {
                let (masked, open) = mask_value(word);
                out.push(masked);
                quoted = open;
                continue;
            }
        }
        if user_next {
            user_next = false;
            if let Some((user, _)) = word.split_once(':') {
                out.push(format!("{user}:***"));
                continue;
            }
        }
        if let Some(at) = lower.find("authorization:") {
            let end = at + "authorization:".len();
            let rest = lower[end..].trim_end_matches(['"', '\'']);
            if rest.is_empty() || ["bearer", "basic", "digest", "token"].contains(&rest) {
                out.push(word.to_string());
                mask_next = true;
            } else {
                // The value right after the colon.
                let quote = word.chars().last().filter(|c| matches!(c, '"' | '\'')).map(String::from).unwrap_or_default();
                out.push(format!("{}***{quote}", &word[..word.len() - bare.len() + end]));
            }
            continue;
        }
        if ["bearer", "basic", "digest"].contains(&lower.as_str()) {
            out.push(word.to_string());
            mask_next = true;
            continue;
        }
        // `token` alone is also an ordinary word: what follows is masked when it holds a digit.
        if lower == "token" {
            out.push(word.to_string());
            token_next = true;
            continue;
        }
        if word == "-u" || word == "--user" {
            out.push(word.to_string());
            user_next = true;
            continue;
        }
        if let Some(rest) = word.strip_prefix("-u").filter(|r| !word.starts_with("--") && r.contains(':')) {
            let user = rest.split(':').next().unwrap_or_default();
            out.push(format!("-u{user}:***"));
            continue;
        }
        if word.starts_with("-p") && !word.starts_with("--") && word.len() >= 6 && !["-print", "-print0", "-printf", "-prune", "-path", "-perm", "-pthread", "-pedantic", "-pipe"].contains(&word) {
            out.push("-p***".into());
            continue;
        }
        if let Some((name, value)) = word.split_once('=') {
            let name_bare = name.trim_start_matches(['"', '\'']).trim_start_matches('-');
            if !value.is_empty() && name_bare.split(['_', '-']).any(secret_name) {
                let (masked, open) = mask_value(value);
                out.push(format!("{name}={masked}"));
                quoted = open;
                continue;
            }
        }
        if let Some(option) = word.strip_prefix('-')
            && !word.contains('=')
            && option.trim_start_matches('-').rsplit(['_', '-']).next().is_some_and(secret_name)
        {
            out.push(word.to_string());
            mask_next = true;
            continue;
        }
        out.push(mask_runs(&mask_userinfo(word)));
    }
    out.join(" ")
}

/// A part of a name that says its value is a secret.
fn secret_name(part: &str) -> bool {
    let part = part.to_ascii_uppercase();
    ["KEY", "TOKEN", "SECRET", "PASS", "PASSWORD", "PASSWD", "CREDENTIAL", "CREDENTIALS", "AUTH"].iter().any(|s| part.ends_with(s))
}

/// A word that can be an option's value: not another option, not a shell operator.
fn is_value(word: &str) -> bool {
    !word.starts_with('-') && !["|", "||", "&&", "&", ";", ">", ">>", "<", "2>", "2>&1"].contains(&word)
}

/// `***` in place of a value, its quotes kept; a quote left open: the quote that will close it.
fn mask_value(value: &str) -> (String, Option<char>) {
    match value.chars().next() {
        Some(q @ ('"' | '\'')) if value.len() > 1 && value.ends_with(q) => (format!("{q}***{q}"), None),
        Some(q @ ('"' | '\'')) => (format!("{q}***{q}"), Some(q)),
        _ => match value.chars().last() {
            Some(q @ ('"' | '\'')) => (format!("***{q}"), None),
            _ => ("***".into(), None),
        },
    }
}

/// A URL's user and password masked: `scheme://user:pass@host` -> `scheme://***@host`.
fn mask_userinfo(word: &str) -> String {
    let Some(at_scheme) = word.find("://") else { return word.to_string() };
    let rest = &word[at_scheme + 3..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    match authority.rfind('@') {
        Some(at) if authority[..at].contains(':') => format!("{}://***{}", &word[..at_scheme], &rest[at..]),
        _ => word.to_string(),
    }
}

/// Runs of base64 or hex-like characters (letters, digits, `+`, `=`, `_`, `-`) that look like a
/// key: 24 characters or more, with 16 letters and digits in a row, holding both.
fn mask_runs(word: &str) -> String {
    let in_run = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '=' | '_' | '-');
    let looks_random =
        |run: &str| run.len() >= 24 && run.split(|c: char| !c.is_ascii_alphanumeric()).any(|s| s.len() >= 16 && s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().any(|b| b.is_ascii_alphabetic()));
    let mut out = String::with_capacity(word.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        out.push_str(if looks_random(run) { "***" } else { run });
        run.clear();
    };
    for c in word.chars() {
        if in_run(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// A path relative to `cwd` when inside it, as given otherwise; at most `PATH_MAX_CHARS`, cut at
/// the start (the file name matters most).
pub fn short_path(path: &str, cwd: Option<&str>) -> Option<String> {
    let path = path.trim();
    let relative = cwd.map(|c| c.trim_end_matches('/')).filter(|c| !c.is_empty()).and_then(|c| match path.strip_prefix(c) {
        Some("") | Some("/") => Some("."),
        Some(rest) => rest.strip_prefix('/'),
        None => None,
    });
    let clean: String = relative.unwrap_or(path).chars().filter(|&c| !is_hidden_char(c)).collect();
    if clean.trim().is_empty() {
        return None;
    }
    let n = clean.chars().count();
    if n <= PATH_MAX_CHARS {
        return Some(clean);
    }
    Some(format!("…{}", clean.chars().skip(n - (PATH_MAX_CHARS - 1)).collect::<String>()))
}

/// The host of a URL, lowercase, without user, password nor port; `None` when there is no clean
/// one (no scheme, an odd character).
pub fn host_of(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = match host_port.strip_prefix('[') {
        Some(v6) => format!("[{}]", v6.split(']').next()?),
        None => host_port.split(':').next()?.to_string(),
    };
    let fine = !host.is_empty() && host.len() <= HOST_MAX_BYTES && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'[' | b']' | b':'));
    fine.then(|| host.to_ascii_lowercase())
}

/// Writes the event of a hook into its pane's journal, when it is one (`hook_cli`, inside a tcanvas
/// tmux server). Every failure is silent: the line is lost, nothing else.
pub fn record(event: &str, value: Option<&Value>, pane: &str) {
    let at_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let Some(line) = event_of(event, value, at_ms) else { return };
    let Some((socket, pid)) = std::env::var("TMUX").ok().as_deref().and_then(server_of) else { return };
    let Some(dir) = live_server_dir(&socket, pid) else { return };
    let Some(path) = journal_path(&home(), &dir, pane) else { return };
    let _ = append(&path, &line);
}

/// Appends `event` to the journal at `path` (folders made 0700, files 0600, links never
/// followed), under the journal's lock, then rewrites it when it got too long.
pub fn append(path: &Path, event: &ActivityEvent) -> io::Result<()> {
    let mut line = serde_json::to_string(event).map_err(io::Error::other)?;
    if line.len() > MAX_LINE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "activity line too long"));
    }
    line.push('\n');
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let _lock = lock(&path.with_extension("lock"))?;
    let mut file = OpenOptions::new().create(true).append(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
    file.write_all(line.as_bytes())?;
    if file.metadata()?.len() > MAX_JOURNAL_BYTES {
        rewrite(path, KEEP_BYTES)?;
    }
    Ok(())
}

/// An exclusive `flock` on `path`, held until the file is dropped; given up after `LOCK_WAIT`.
fn lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
    let until = Instant::now() + LOCK_WAIT;
    // SAFETY: a plain `flock` on a descriptor this function owns.
    while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        if Instant::now() >= until {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "activity journal locked"));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(file)
}

/// Replaces the journal with its last `keep` bytes of whole lines (temporary file, rename).
/// Called under the journal's lock.
pub fn rewrite(path: &Path, keep: usize) -> io::Result<()> {
    let mut bytes = Vec::new();
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(path)?.read_to_end(&mut bytes)?;
    let kept = last_whole_lines(&bytes, keep);
    let tmp = path.with_extension("jsonl.tmp");
    let written = (|| {
        let mut out = OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&tmp)?;
        out.write_all(kept)?;
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// The end of `bytes`, at most `keep` long, starting at a line's start.
fn last_whole_lines(bytes: &[u8], keep: usize) -> &[u8] {
    if bytes.len() <= keep {
        return bytes;
    }
    let tail = &bytes[bytes.len() - keep..];
    match tail.iter().position(|&b| b == b'\n') {
        Some(i) => &tail[i + 1..],
        None => &[],
    }
}

// ---------------------------------------------------------------------------------------
// Serve side: tailing the journals

/// Where the reading of one journal stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tail {
    dev: u64,
    ino: u64,
    /// Bytes read so far (always at a line's end).
    offset: u64,
    /// The last line read: found again after a rewrite, so nothing is sent twice.
    last: Option<Vec<u8>>,
}

/// The events `path` gained since `tail` (`None`: never read: its last `BACKFILL_LINES`), at most
/// `MAX_BATCH`, sanitized, and where the reading stands now. Lines that do not read are skipped; a
/// line still being written waits.
pub fn read_journal(path: &Path, tail: Option<&Tail>) -> (Vec<ActivityEvent>, Option<Tail>) {
    let Ok(mut file) = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) else { return (Vec::new(), tail.cloned()) };
    let Ok(meta) = file.metadata() else { return (Vec::new(), tail.cloned()) };
    if !meta.is_file() || meta.len() > 4 * MAX_JOURNAL_BYTES {
        return (Vec::new(), tail.cloned());
    }
    // The same file, never shorter than what was read, still ending there with the last line read
    // (a file truncated in place and written again up to that point is another journal).
    let same = tail.filter(|t| t.dev == meta.dev() && t.ino == meta.ino() && t.offset <= meta.len() && ends_with_last(&mut file, t));
    let (start, backfill) = match (tail, same) {
        (_, Some(t)) => (t.offset, false),
        (None, None) => (0, true),
        // Rewritten (or replaced): read it all, and go on after the last line already sent.
        (Some(_), None) => (0, false),
    };
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.take(4 * MAX_JOURNAL_BYTES).read_to_end(&mut bytes).is_err() {
        return (Vec::new(), tail.cloned());
    }
    // Only whole lines.
    let whole = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let mut lines: Vec<&[u8]> = bytes[..whole].split_inclusive(|&b| b == b'\n').collect();
    let mut skipped = 0usize;
    if let (Some(t), None) = (tail, same) {
        match t.last.as_ref().and_then(|last| lines.iter().rposition(|l| l.strip_suffix(b"\n") == Some(last.as_slice()))) {
            Some(i) => skipped = i + 1,
            None => skipped = lines.len().saturating_sub(BACKFILL_LINES),
        }
    } else if backfill {
        skipped = lines.len().saturating_sub(BACKFILL_LINES);
    }
    let skipped_bytes: usize = lines[..skipped].iter().map(|l| l.len()).sum();
    lines.drain(..skipped);
    lines.truncate(MAX_BATCH);
    let read_bytes: usize = lines.iter().map(|l| l.len()).sum();
    // Nothing new: the last line read stays the one to find again (after a rewrite too).
    let last = lines.last().map(|l| l.strip_suffix(b"\n").unwrap_or(l).to_vec()).or_else(|| tail.and_then(|t| t.last.clone()));
    let events = lines.iter().filter(|l| l.len() <= MAX_LINE_BYTES + 1).filter_map(|l| serde_json::from_slice::<ActivityEvent>(l).ok()).map(ActivityEvent::sanitize).collect();
    let tail = Tail { dev: meta.dev(), ino: meta.ino(), offset: start + (skipped_bytes + read_bytes) as u64, last };
    (events, Some(tail))
}

/// Whether the bytes of `file` just before `tail.offset` are the last line read, with its end.
fn ends_with_last(file: &mut File, tail: &Tail) -> bool {
    let Some(last) = &tail.last else { return true };
    let n = last.len() as u64 + 1;
    if tail.offset < n {
        return false;
    }
    let mut bytes = vec![0; n as usize];
    file.seek(SeekFrom::Start(tail.offset - n)).is_ok() && file.read_exact(&mut bytes).is_ok() && bytes[..last.len()] == last[..] && bytes[last.len()] == b'\n'
}

/// A pane of tcanvas's tmux server: its id and its session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pane {
    pub id: String,
    pub session: String,
}

/// `list-panes` rows (`<server pid>\t<pane id>\t<session>`): the server's pid and the panes of
/// tcanvas's `tc_*` sessions.
pub fn parse_panes(out: &str) -> Option<(u32, Vec<Pane>)> {
    let mut pid = None;
    let mut panes = Vec::new();
    for line in out.lines() {
        let mut f = line.splitn(3, '\t');
        let (Some(p), Some(id), Some(session)) = (f.next(), f.next(), f.next()) else { continue };
        let Ok(p) = p.parse::<u32>() else { continue };
        pid = Some(p);
        if session.starts_with(SESSION_PREFIX) && pane_file(id).is_some() {
            panes.push(Pane { id: id.to_string(), session: session.to_string() });
        }
    }
    Some((pid?, panes))
}

/// The journal folder of tcanvas's tmux server and its panes; `None`: the listing failed.
fn list_panes() -> Option<(Option<String>, Vec<Pane>)> {
    let socket = protocol::tmux_socket();
    let out = Command::new("tmux").arg("-L").arg(&socket).args(["list-panes", "-a", "-F", "#{pid}\t#{pane_id}\t#{session_name}"]).output().ok()?;
    if !out.status.success() {
        // No server (nothing to list) is no failure; anything else keeps the last list.
        let stderr = String::from_utf8_lossy(&out.stderr);
        return (stderr.contains("no server running") || stderr.contains("error connecting")).then(|| (None, Vec::new()));
    }
    let (pid, panes) = parse_panes(&String::from_utf8_lossy(&out.stdout))?;
    Some((live_server_dir(&socket, pid), panes))
}

/// Our files in a journal folder: journals, their locks and temporary files.
fn ours(name: &str) -> bool {
    name.ends_with(".jsonl") || name.ends_with(".lock") || name.ends_with(".jsonl.tmp")
}

/// The journal a lock or temporary file goes with (`3.lock`, `3.jsonl.tmp` -> `3.jsonl`).
fn journal_of(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".lock").or_else(|| name.strip_suffix(".jsonl.tmp"))?;
    Some(format!("{stem}.jsonl"))
}

/// Removes, under `root`, the journals untouched since `max_age`, their lock and temporary files
/// (only once their journal is that old or gone, and they are too), the folders of tmux servers
/// that are gone once all our files in them are that old, and the folders left empty. Links are
/// never followed; files that are not ours stay.
pub fn prune(root: &Path, max_age: Duration) {
    let now = SystemTime::now();
    let old = |m: &fs::Metadata| m.modified().ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > max_age);
    let Ok(dirs) = fs::read_dir(root) else { return };
    for dir in dirs.flatten() {
        if !dir.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir.path()) else { continue };
        // Our files and whether each is old.
        let files: Vec<(String, PathBuf, bool)> = entries
            .flatten()
            .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|f| {
                let name = f.file_name().into_string().ok().filter(|n| ours(n))?;
                Some((name, f.path(), f.metadata().is_ok_and(|m| old(&m))))
            })
            .collect();
        let gone = files.iter().all(|(_, _, old)| *old) && !server_alive(&dir.file_name().to_string_lossy());
        let journal_old = |journal: &str| files.iter().find(|(n, _, _)| n == journal).is_none_or(|(_, _, old)| *old);
        for (name, path, is_old) in &files {
            let remove = gone
                || match journal_of(name) {
                    Some(journal) => *is_old && journal_old(&journal),
                    None => *is_old,
                };
            if remove {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir(dir.path());
    }
}

/// The thread that sends the activity while it is asked for: `true` starts (or starts over),
/// `false` stops. It prunes the journals once when it starts.
pub fn spawn(send: impl Fn(&AgentEvent) + Send + 'static) -> Sender<bool> {
    let (tx, rx) = mpsc::channel::<bool>();
    thread::spawn(move || {
        prune(&journal_root(&home()), PRUNE_AFTER);
        let mut on = false;
        let mut tails: HashMap<PathBuf, Tail> = HashMap::new();
        // When the panes were last listed, the server's journal folder, its panes.
        let mut panes: Option<(Instant, Option<String>, Vec<Pane>)> = None;
        loop {
            let asked = if on {
                match rx.recv_timeout(TICK) {
                    Ok(v) => Some(v),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(v) => Some(v),
                    Err(_) => return,
                }
            };
            if let Some(mut wanted) = asked {
                while let Ok(v) = rx.try_recv() {
                    wanted = v;
                }
                // Every `on: true` starts over: the app may have lost what it had.
                on = wanted;
                tails.clear();
                panes = None;
                if on {
                    prune(&journal_root(&home()), PRUNE_AFTER);
                }
            }
            if !on {
                continue;
            }
            if panes.as_ref().is_none_or(|(at, _, _)| at.elapsed() >= PANES_EVERY) {
                panes = match (list_panes(), panes.take()) {
                    (Some((dir, list)), _) => Some((Instant::now(), dir, list)),
                    // A failed listing keeps the panes known so far.
                    (None, Some((_, dir, list))) => Some((Instant::now(), dir, list)),
                    (None, None) => Some((Instant::now(), None, Vec::new())),
                };
            }
            let Some((_, Some(dir), list)) = panes.as_ref() else { continue };
            let home = home();
            let mut batches: BTreeMap<&str, Vec<ActivityEvent>> = BTreeMap::new();
            for pane in list {
                let Some(path) = journal_path(&home, dir, &pane.id) else { continue };
                let (events, tail) = read_journal(&path, tails.get(&path));
                match tail {
                    Some(t) => tails.insert(path, t),
                    None => tails.remove(&path),
                };
                if !events.is_empty() {
                    batches.entry(pane.session.as_str()).or_default().extend(events);
                }
            }
            // Journals of panes gone are forgotten.
            tails.retain(|path, _| list.iter().any(|p| journal_path(&home, dir, &p.id).as_deref() == Some(path.as_path())));
            if batches.is_empty() {
                continue;
            }
            let sessions = batches
                .into_iter()
                .map(|(session, mut events)| {
                    events.sort_by_key(|e| e.at_ms);
                    SessionActivity { session: session.to_string(), events }
                })
                .collect();
            send(&AgentEvent::Activity { sessions });
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn journals_are_named_by_server_and_pane() {
        assert_eq!(server_of("/tmp/tmux-1000/tcanvas,4242,0"), Some(("tcanvas".into(), 4242)));
        assert_eq!(server_of("/tmp/odd,dir/tmux-1000/tcanvas-e2e-7,12,3"), Some(("tcanvas-e2e-7".into(), 12)));
        assert_eq!(server_of("garbage"), None);
        assert_eq!(pane_file("%12").as_deref(), Some("12.jsonl"));
        for bad in ["12", "%", "%1/../x", "%-1", "%12a", "%99999999999"] {
            assert_eq!(pane_file(bad), None, "{bad}");
        }
        assert_eq!(server_dir("tcanvas", 9, 1234).as_deref(), Some("tcanvas-9-1234"));
        for bad in ["", "..", ".hidden", "a/b", "a b"] {
            assert_eq!(server_dir(bad, 9, 1), None, "{bad}");
        }
        let home = Path::new("/home/me");
        assert_eq!(journal_path(home, "tcanvas-9-1234", "%3").unwrap(), Path::new("/home/me/.local/state/tcanvas/activity/tcanvas-9-1234/3.jsonl"));
    }

    /// A server's folder holds its start time: a pid used again by a later server (a reboot)
    /// names another folder, and the old journals are never sent for the new panes.
    #[test]
    fn a_server_is_its_pid_and_its_start() {
        let stat = "4242 (tmux: server) S 1 4242 4242 0 -1 4194624 1 0 0 0 0 0 0 0 20 0 1 0 987654 1000 100";
        assert_eq!(parse_start_time(stat), Some(987654));
        // A command name with spaces and parentheses.
        assert_eq!(parse_start_time("7 (a) b (c)) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 55 1 1"), Some(55));
        assert_eq!(parse_start_time("garbage"), None);
        let me = std::process::id();
        let start = start_time(me).expect("this process has a start time");
        let dir = live_server_dir("tcanvas", me).unwrap();
        assert_eq!(dir, format!("tcanvas-{me}-{start}"));
        assert!(server_alive(&dir));
        assert!(!server_alive(&format!("tcanvas-{me}-{}", start + 1)), "same pid, another start: another server");
        assert!(!server_alive(&format!("tcanvas-{me}")), "a folder of the older form is never a live server");
        assert_eq!(start_time(u32::MAX), None);
    }

    #[test]
    fn a_delegated_task_names_the_subagent_it_went_to() {
        let task = |response: Value| {
            let payload =
                json!({"session_id": "4f1c", "hook_event_name": "PostToolUse", "tool_name": "Task", "tool_input": {"description": "Find callers", "prompt": "private"}, "tool_response": response});
            event_of("PostToolUse", Some(&payload), 1).unwrap()
        };
        // In the background (answered at once) or to its end: Claude Code names it either way.
        let e = task(json!({"status": "async_launched", "agentId": "a2443dd0c69f190b1", "isAsync": true, "prompt": "private"}));
        assert_eq!((e.delegated_to.as_deref(), e.subagent.as_deref()), (Some("a2443dd0c69f190b1"), None));
        assert_eq!(task(json!({"status": "completed", "agentId": "a9", "content": [{"type": "text", "text": "private"}]})).delegated_to.as_deref(), Some("a9"));
        let line = serde_json::to_string(&task(json!({"agentId": "a9", "prompt": "private"}))).unwrap();
        assert!(!line.contains("private"), "{line}");
        // Unnamed, too long, invisible, or another tool: none.
        assert_eq!(task(json!({"status": "completed"})).delegated_to, None);
        assert_eq!(task(json!({"agentId": "a".repeat(AGENT_ID_MAX_BYTES + 1)})).delegated_to, None);
        assert_eq!(task(json!({"agentId": "a\u{202e}b"})).delegated_to, None);
        assert_eq!(task(json!("plain text")).delegated_to, None);
        let bash = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {"agentId": "a9"}});
        assert_eq!(event_of("PostToolUse", Some(&bash), 1).unwrap().delegated_to, None);
    }

    #[test]
    fn claude_codes_agent_tool_is_read_as_a_delegated_task() {
        // Claude Code names its `Task` tool `Agent`: the same description, the same subagent's id.
        let payload = json!({
            "session_id": "4f1c", "hook_event_name": "PostToolUse", "tool_name": "Agent", "tool_use_id": "toolu_01",
            "tool_input": {"description": "Resolve PR 111 merge conflicts", "prompt": "private", "subagent_type": "general-purpose"},
            "tool_response": {"status": "async_launched", "agentId": "a635a14931b98a474", "prompt": "private"}
        });
        let line = serde_json::to_string(&event_of("PostToolUse", Some(&payload), 1).unwrap()).unwrap();
        assert!(line.contains(r#""tool":"Agent","tool_use_id":"toolu_01","target":{"kind":"Text","text":"Resolve PR 111 merge conflicts"},"delegated_to":"a635a14931b98a474"}"#), "{line}");
        assert!(!line.contains("private"), "{line}");
    }

    #[test]
    fn claude_code_tool_calls_with_and_without_a_subagent() {
        let main = json!({
            "session_id": "4f1c", "transcript_path": "/home/me/.claude/projects/x/4f1c.jsonl", "cwd": "/home/me/api", "hook_event_name": "PostToolUse",
            "tool_name": "Edit", "tool_input": {"file_path": "/home/me/api/src/pdf.rs", "old_string": "secret contents", "new_string": "more"},
            "tool_response": {"filePath": "/home/me/api/src/pdf.rs", "success": true}, "tool_use_id": "toolu_01ABC"
        });
        let e = event_of("PostToolUse", Some(&main), 7).unwrap();
        assert_eq!(
            e,
            ActivityEvent {
                at_ms: 7,
                kind: ActivityKind::Tool,
                agent_session: Some("4f1c".into()),
                subagent: None,
                subagent_type: None,
                cwd: None,
                tool: Some("Edit".into()),
                tool_use_id: Some("toolu_01ABC".into()),
                target: Some(ActivityTarget::File { path: "src/pdf.rs".into() }),
                failed: Some(false),
                delegated_to: None,
            }
        );
        let line = serde_json::to_string(&e).unwrap();
        assert!(!line.contains("secret") && !line.contains("success") && !line.contains("/home/me/api\""), "never the input's contents nor the output: {line}");

        let mut sub = main.clone();
        sub["agent_id"] = json!("a1b2c3");
        sub["agent_type"] = json!("Explore");
        sub["tool_name"] = json!("Bash");
        sub["tool_input"] = json!({"command": "cargo test --workspace\necho done", "description": "Run the tests"});
        let e = event_of("PostToolUse", Some(&sub), 8).unwrap();
        assert_eq!((e.subagent.as_deref(), e.subagent_type.as_deref()), (Some("a1b2c3"), Some("Explore")));
        assert_eq!(e.target, Some(ActivityTarget::Command { line: "cargo test --workspace".into() }));
    }

    #[test]
    fn subagents_start_and_stop() {
        let start = json!({"session_id": "4f1c", "cwd": "/home/me/api", "hook_event_name": "SubagentStart", "agent_id": "a1b2c3", "agent_type": "general-purpose"});
        let e = event_of("SubagentStart", Some(&start), 1).unwrap();
        assert_eq!((e.kind, e.subagent.as_deref(), e.subagent_type.as_deref(), e.tool, e.target), (ActivityKind::SubagentStart, Some("a1b2c3"), Some("general-purpose"), None, None));
        assert_eq!(e.cwd.as_deref(), Some("/home/me/api"), "the folder ties a closed terminal's subagent to its project");
        let stop = json!({"session_id": "4f1c", "hook_event_name": "SubagentStop", "agent_id": "a1b2c3", "agent_type": "general-purpose", "agent_transcript_path": "/x/agent-a1b2c3.jsonl", "last_assistant_message": "private"});
        let e = event_of("SubagentStop", Some(&stop), 2).unwrap();
        assert_eq!((e.kind, e.subagent.as_deref(), e.cwd.as_deref()), (ActivityKind::SubagentStop, Some("a1b2c3"), None));
        assert!(!serde_json::to_string(&e).unwrap().contains("private"));
        // Codex: the same events, its parent's session id, a turn id.
        let codex = json!({"session_id": "019a-codex", "turn_id": "t1", "cwd": "/home/me/api", "hook_event_name": "SubagentStart", "agent_id": "c9", "agent_type": "worker", "permission_mode": "default", "model": "gpt-5"});
        let e = event_of("SubagentStart", Some(&codex), 3).unwrap();
        assert_eq!((e.agent_session.as_deref(), e.subagent.as_deref(), e.subagent_type.as_deref()), (Some("019a-codex"), Some("c9"), Some("worker")));
    }

    #[test]
    fn codex_tool_calls() {
        let shell = json!({"session_id": "019a", "turn_id": "t", "cwd": "/home/me/api", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "call_1", "tool_input": {"command": "rg -n total src"}, "tool_response": "lots of output"});
        let e = event_of("PostToolUse", Some(&shell), 1).unwrap();
        assert_eq!((e.tool.as_deref(), e.tool_use_id.as_deref(), e.subagent), (Some("Bash"), Some("call_1"), None));
        assert_eq!(e.target, Some(ActivityTarget::Command { line: "rg -n total src".into() }));
        let patch = json!({"session_id": "019a", "cwd": "/home/me/api", "tool_name": "apply_patch", "tool_input": {"command": "*** Begin Patch\n*** Update File: src/pdf.rs\n@@\n-old secret\n+new\n*** End Patch\n"}});
        let e = event_of("PostToolUse", Some(&patch), 1).unwrap();
        assert_eq!(e.target, Some(ActivityTarget::File { path: "src/pdf.rs".into() }));
        assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
        let argv = json!({"tool_name": "shell", "tool_input": {"command": ["bash", "-lc", "cargo build"]}});
        assert_eq!(event_of("PostToolUse", Some(&argv), 1).unwrap().target, Some(ActivityTarget::Command { line: "cargo build".into() }));
    }

    #[test]
    fn other_agents_and_odd_payloads() {
        // Copilot CLI: camelCase, arguments as a JSON text.
        let copilot = json!({"sessionId": "cp", "toolName": "view", "toolArgs": "{\"path\":\"/w/README.md\"}", "cwd": "/w"});
        let e = event_of("postToolUse", Some(&copilot), 1).unwrap();
        assert_eq!((e.agent_session.as_deref(), e.tool.as_deref(), e.target), (Some("cp"), Some("view"), Some(ActivityTarget::File { path: "README.md".into() })));
        // Gemini CLI.
        let gemini = json!({"session_id": "g", "tool_name": "read_file", "tool_input": {"absolute_path": "/elsewhere/a.txt"}, "cwd": "/w"});
        assert_eq!(event_of("AfterTool", Some(&gemini), 1).unwrap().target, Some(ActivityTarget::File { path: "/elsewhere/a.txt".into() }));
        // No payload: the event still counts, with nothing more.
        let e = event_of("PostToolUse", None, 5).unwrap();
        assert_eq!((e.kind, e.tool, e.agent_session), (ActivityKind::Tool, None, None));
        // Unusable ids are left out.
        let odd = json!({"session_id": "a\u{202e}b", "agent_id": "x".repeat(65), "tool_name": 3});
        let e = event_of("PostToolUse", Some(&odd), 1).unwrap();
        assert_eq!((e.agent_session, e.subagent, e.tool), (None, None, None));
        // Events of no activity.
        for ev in ["Stop", "Notification", "PermissionRequest", "SessionEnd", "PreToolUse"] {
            assert_eq!(event_of(ev, Some(&json!({})), 1), None, "{ev}");
        }
    }

    #[test]
    fn prompts_are_the_users_only_and_carry_no_text() {
        let typed = json!({"session_id": "4f1c", "prompt": "add the taxes to the PDF total"});
        let e = event_of("UserPromptSubmit", Some(&typed), 1).unwrap();
        assert_eq!((e.kind, e.agent_session.as_deref(), e.target.as_ref(), e.cwd.as_deref()), (ActivityKind::Prompt, Some("4f1c"), None, None));
        let with_cwd = json!({"session_id": "4f1c", "cwd": "/home/me/api", "prompt": "go"});
        assert_eq!(event_of("UserPromptSubmit", Some(&with_cwd), 1).unwrap().cwd.as_deref(), Some("/home/me/api"));
        assert!(!serde_json::to_string(&e).unwrap().contains("taxes"));
        let automatic = json!({"session_id": "4f1c", "prompt": "<task-notification>done</task-notification>"});
        assert_eq!(event_of("UserPromptSubmit", Some(&automatic), 1), None);
    }

    #[test]
    fn targets_are_short() {
        assert_eq!(short_path("/home/me/api/src/a.rs", Some("/home/me/api/")).as_deref(), Some("src/a.rs"));
        assert_eq!(short_path("/home/me/api", Some("/home/me/api")).as_deref(), Some("."));
        assert_eq!(short_path("/home/me/apiary/x", Some("/home/me/api")).as_deref(), Some("/home/me/apiary/x"), "a sibling is not inside");
        let long = format!("/{}/name.rs", "d".repeat(300));
        let short = short_path(&long, None).unwrap();
        assert_eq!(short.chars().count(), PATH_MAX_CHARS);
        assert!(short.starts_with('…') && short.ends_with("/name.rs"));
        assert_eq!(first_line("\n\n  cargo   test\t--all \nsecond").as_deref(), Some("cargo test --all"));
        let line = first_line(&"x".repeat(200)).unwrap();
        assert_eq!(line.chars().count(), TARGET_MAX_CHARS);
        assert!(line.ends_with('…'));
        assert_eq!(first_line("echo \u{202e}evil\u{7}").as_deref(), Some("echo evil"));
        assert_eq!(host_of("https://user:pw@Docs.RS:443/tcanvas?q=1").as_deref(), Some("docs.rs"));
        assert_eq!(host_of("http://[::1]:8080/x").as_deref(), Some("[::1]"));
        assert_eq!(host_of("docs.rs/x"), None);
        assert_eq!(host_of("https://bad host/"), None);
        let web = json!({"url": "https://token@example.com/path?secret=1", "prompt": "summarize"});
        assert_eq!(target_of("WebFetch", &web, None), Some(ActivityTarget::Host { host: "example.com".into() }));
        assert_eq!(target_of("Grep", &json!({"pattern": "fn total", "path": "/w/src"}), Some("/w")), Some(ActivityTarget::Search { pattern: "fn total".into() }));
        assert_eq!(target_of("WebSearch", &json!({"query": "egui painter"}), None), Some(ActivityTarget::Search { pattern: "egui painter".into() }));
        assert_eq!(target_of("LS", &json!({"path": "/w/src"}), Some("/w")), Some(ActivityTarget::File { path: "src".into() }));
        assert_eq!(target_of("Task", &json!({"description": "Find the PDF code", "prompt": "long private brief"}), None), Some(ActivityTarget::Text { text: "Find the PDF code".into() }));
        assert_eq!(target_of("Agent", &json!({"description": "Check with key sk-ant-api03-AbC1234567890defGhi"}), None), Some(ActivityTarget::Text { text: "Check with key ***".into() }));
        let long = target_of("Task", &json!({"description": "word ".repeat(40)}), None).unwrap();
        assert!(matches!(&long, ActivityTarget::Text { text } if text.chars().count() == TARGET_MAX_CHARS), "{long:?}");
        // Another tool's description is no target.
        assert_eq!(target_of("Bash", &json!({"description": "x"}), None), None);
    }

    #[test]
    fn a_tool_call_says_whether_it_failed_when_its_answer_does() {
        let call = |response: Value| event_of("PostToolUse", Some(&json!({"tool_name": "Bash", "tool_input": {"command": "x"}, "tool_response": response})), 1).unwrap().failed;
        // Claude Code's Bash.
        assert_eq!(call(json!({"stdout": "", "stderr": "", "interrupted": true})), Some(true));
        assert_eq!(call(json!({"stdout": "", "stderr": "boom", "interrupted": false})), None, "not interrupted says nothing of the result");
        assert_eq!(call(json!({"stdout": "", "exit_code": 2})), Some(true));
        assert_eq!(call(json!({"stdout": "", "exit_code": 0})), Some(false));
        assert_eq!(call(json!({"is_error": true})), Some(true));
        assert_eq!(call(json!({"success": true})), Some(false));
        assert_eq!(call(json!({"success": false})), Some(true));
        // Codex: an exit code when it gives one, else nothing said.
        assert_eq!(call(json!({"exitCode": 1})), Some(true));
        assert_eq!(call(json!("plain output")), None);
        assert_eq!(event_of("PostToolUse", Some(&json!({"tool_name": "Bash"})), 1).unwrap().failed, None);
        // Never on other events.
        assert_eq!(event_of("SubagentStop", Some(&json!({"tool_response": {"is_error": true}})), 1).unwrap().failed, None);
    }

    #[test]
    fn secrets_are_masked() {
        let cases = [
            ("git clone https://me:hunter2@example.com/r.git", "git clone https://***@example.com/r.git"),
            ("curl -H 'Authorization: Bearer abc.def' https://x", "curl -H 'Authorization: Bearer ***' https://x"),
            ("curl -H \"Authorization: token abc\" x", "curl -H \"Authorization: token ***\" x"),
            ("curl -H 'Authorization:Basic dXNlcjpwYXNz' x", "curl -H 'Authorization:Basic ***' x"),
            ("curl -H 'authorization:abc' x", "curl -H 'authorization:***' x"),
            ("http GET x Bearer abc", "http GET x Bearer ***"),
            ("gh auth login --with-token token 1234abcd", "gh auth login --with-token token ***"),
            ("API_KEY=abc cargo run", "API_KEY=*** cargo run"),
            ("export GITHUB_TOKEN=ghp_1", "export GITHUB_TOKEN=***"),
            ("PGPASSWORD='a b c' psql", "PGPASSWORD='***' psql"),
            ("env aws_secret_access_key=\"x\" y", "env aws_secret_access_key=\"***\" y"),
            ("tool --password=pw --user me", "tool --password=*** --user me"),
            ("tool --password pw next", "tool --password *** next"),
            ("tool --api-key \"k1 k2\" next", "tool --api-key \"***\" next"),
            ("mysql -uroot -psecretpw db", "mysql -uroot -p*** db"),
            ("curl -u admin:pw https://x", "curl -u admin:*** https://x"),
            ("curl -uadmin:pw https://x", "curl -uadmin:*** https://x"),
            ("CREDENTIALS=a OAUTH_TOKEN=b AUTH=c x", "CREDENTIALS=*** OAUTH_TOKEN=*** AUTH=*** x"),
            ("echo eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0", "echo ***.***"),
            ("git show 3f2a9c1d8e7b6a5f4e3d2c1b0a9f8e7d6c5b4a39", "git show ***"),
            ("use sk-ant-api03-AbC1234567890defGhi-xyz", "use ***"),
            ("cat /home/me/x/AKIAIOSFODNN7EXAMPLEKEYS99/conf", "cat /home/me/x/***/conf"),
        ];
        for (raw, masked) in cases {
            assert_eq!(redact(raw), masked, "{raw}");
        }
        // Ordinary commands stay readable.
        for plain in [
            "cargo test --workspace -p tcanvas-agent",
            "git commit -m \"fix: refresh the token list\"",
            "rg -n 'fn total' src/features/activity.rs",
            "mkdir -p a/b && cp -pr a c",
            "find . -name '*.rs' -print -prune -path x",
            "ssh -p 2222 me@host",
            "git log --author=me --since=2.days",
            "export PATH=$PATH:/home/me/.cargo/bin RUST_LOG=debug",
            "curl https://docs.rs/tcanvas?q=1",
            "ls -la /home/me/projects/some-long-directory-name-here",
            "cargo test test_some_very_long_function_name_2",
            "npm run build -- --max-tokens 100",
            "docker run 550e8400-e29b-41d4-a716-446655440000",
            "git checkout feature/internationalization-of-the-ui",
            "gcc -pthread -pedantic -pipe x.c",
            "sort -u file",
        ] {
            assert_eq!(redact(plain), plain);
        }
        // Through the targets: before the cut, so that a cut never leaves half a secret.
        let long = format!("{}TOKEN=abcdefghijklmnop", "x ".repeat(35));
        assert!(first_line(&long).unwrap().ends_with("TOKEN=***"), "{:?}", first_line(&long));
        assert_eq!(target_of("Grep", &json!({"pattern": "password=hunter2"}), None), Some(ActivityTarget::Search { pattern: "password=***".into() }));
        assert_eq!(first_line("echo API_\u{200b}KEY=abc").as_deref(), Some("echo API_KEY=***"), "an invisible character hides nothing");
    }

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn scratch(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("tcanvas-activity-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Scratch(dir)
    }
    fn tool(at_ms: u64) -> ActivityEvent {
        ActivityEvent {
            at_ms,
            kind: ActivityKind::Tool,
            agent_session: Some("s".into()),
            subagent: None,
            subagent_type: None,
            cwd: None,
            tool: Some("Bash".into()),
            tool_use_id: None,
            target: Some(ActivityTarget::Command { line: "x".repeat(60) }),
            failed: None,
            delegated_to: None,
        }
    }

    #[test]
    fn the_journal_is_capped_and_rewritten_whole() {
        let dir = scratch("cap");
        let path = dir.0.join("tcanvas-1/3.jsonl");
        let line_len = serde_json::to_string(&tool(1_000_000)).unwrap().len() as u64 + 1;
        let n = MAX_JOURNAL_BYTES / line_len + 50;
        for i in 0..n {
            append(&path, &tool(1_000_000 + i)).unwrap();
        }
        let size = fs::metadata(&path).unwrap().len();
        assert!(size <= MAX_JOURNAL_BYTES, "{size}");
        let text = fs::read_to_string(&path).unwrap();
        let events: Vec<ActivityEvent> = text.lines().map(|l| serde_json::from_str(l).expect("only whole lines")).collect();
        assert_eq!(events.last().unwrap().at_ms, 1_000_000 + n - 1, "the newest kept");
        assert!(events.windows(2).all(|w| w[1].at_ms == w[0].at_ms + 1), "nothing lost in between");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(!path.with_extension("jsonl.tmp").exists());
        // A link in place of the journal is never followed.
        let link = dir.0.join("tcanvas-1/4.jsonl");
        std::os::unix::fs::symlink(dir.0.join("elsewhere"), &link).unwrap();
        assert!(append(&link, &tool(1)).is_err());
        assert!(!dir.0.join("elsewhere").exists());
    }

    #[test]
    fn whole_lines_are_kept() {
        assert_eq!(last_whole_lines(b"aa\nbb\ncc\n", 100), b"aa\nbb\ncc\n");
        assert_eq!(last_whole_lines(b"aa\nbb\ncc\n", 5), b"cc\n");
        assert_eq!(last_whole_lines(b"aaaaaa\n", 3), b"");
    }

    #[test]
    fn tailing_sends_each_line_once_even_across_a_rewrite() {
        let dir = scratch("tail");
        let path = dir.0.join("tcanvas-1/0.jsonl");
        // Nothing yet.
        let (events, tail) = read_journal(&path, None);
        assert!(events.is_empty() && tail.is_none());
        for i in 0..(BACKFILL_LINES as u64 + 10) {
            append(&path, &tool(i)).unwrap();
        }
        // The first reading: the latest lines only.
        let (events, tail) = read_journal(&path, None);
        assert_eq!(events.len(), BACKFILL_LINES);
        assert_eq!(events[0].at_ms, 10);
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert!(events.is_empty());
        // A line half written waits for its end.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(br#"{"at_ms":500,"kind":"to"#).unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert!(events.is_empty());
        f.write_all(b"ol\"}\nnot json\n").unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), vec![500]);
        // Rewritten (a new file), then a new line: only the new one is sent.
        rewrite(&path, 2000).unwrap();
        append(&path, &tool(600)).unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), vec![600]);
        // Many new lines come in batches.
        for i in 0..(MAX_BATCH as u64 + 5) {
            append(&path, &tool(1000 + i)).unwrap();
        }
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert_eq!(events.len(), MAX_BATCH);
        let (events, _) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), (1000 + MAX_BATCH as u64..1000 + MAX_BATCH as u64 + 5).collect::<Vec<_>>());
    }

    /// What is read back from a journal is sanitized again: anyone of the user's could have
    /// written the file.
    #[test]
    fn what_a_journal_holds_is_sanitized_when_read() {
        let dir = scratch("read-sanitize");
        let path = dir.0.join("tcanvas-1-1/0.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let forged = format!(
            "{}\n{}\n",
            json!({"at_ms": 1, "kind": "tool", "tool": "Bash\u{202e}", "agent_session": "s".repeat(600), "target": {"kind": "Command", "line": "x".repeat(500)}, "cwd": "/w\u{7}"}),
            json!({"at_ms": 2, "kind": "tool", "tool": "Edit", "target": {"kind": "File", "path": "src/a.rs"}})
        );
        fs::write(&path, forged).unwrap();
        let (events, _) = read_journal(&path, None);
        assert_eq!(events.len(), 2);
        assert_eq!((events[0].tool.as_ref(), events[0].agent_session.as_ref(), events[0].target.as_ref(), events[0].cwd.as_ref()), (None, None, None, None));
        assert_eq!(events[1].target, Some(ActivityTarget::File { path: "src/a.rs".into() }));
    }

    #[test]
    fn panes_of_tcanvas_sessions_only() {
        let out = "77\t%0\ttc_a\n77\t%1\tmine\n77\t%2\ttc_b\tx\nbad line\n";
        let (pid, panes) = parse_panes(out).unwrap();
        assert_eq!(pid, 77);
        assert_eq!(panes, vec![Pane { id: "%0".into(), session: "tc_a".into() }, Pane { id: "%2".into(), session: "tc_b\tx".into() }]);
        assert_eq!(parse_panes(""), None);
    }

    fn age(path: &Path, secs: u64) {
        File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn old_journals_are_pruned() {
        let dir = scratch("prune");
        let hour = Duration::from_secs(3600);
        // A live server (this process stands for it): its journals go one by one.
        let server = dir.0.join(live_server_dir("tcanvas", std::process::id()).unwrap());
        append(&server.join("1.jsonl"), &tool(1)).unwrap();
        fs::write(server.join("notes.txt"), "kept").unwrap();
        prune(&dir.0, hour);
        assert!(server.join("1.jsonl").exists(), "recent: kept");
        for name in ["1.jsonl", "1.lock", "notes.txt"] {
            age(&server.join(name), 3 * 3600);
        }
        prune(&dir.0, hour);
        assert!(!server.join("1.jsonl").exists() && !server.join("1.lock").exists());
        assert!(server.join("notes.txt").exists(), "only our files");
        fs::remove_file(server.join("notes.txt")).unwrap();
        prune(&dir.0, hour);
        assert!(!server.exists(), "an empty folder goes");

        // A lock or a temporary file never goes before its journal, even old.
        append(&server.join("2.jsonl"), &tool(1)).unwrap();
        fs::write(server.join("2.jsonl.tmp"), "").unwrap();
        age(&server.join("2.lock"), 3 * 3600);
        age(&server.join("2.jsonl.tmp"), 3 * 3600);
        prune(&dir.0, hour);
        assert!(server.join("2.lock").exists() && server.join("2.jsonl.tmp").exists(), "its journal is recent");
        // A recent lock stays even without its journal: a hook may be about to write it.
        fs::remove_file(server.join("2.jsonl")).unwrap();
        fs::remove_file(server.join("2.jsonl.tmp")).unwrap();
        fs::write(server.join("2.lock"), "").unwrap();
        prune(&dir.0, hour);
        assert!(server.join("2.lock").exists(), "a recent lock stays");
        age(&server.join("2.lock"), 3 * 3600);
        prune(&dir.0, hour);
        assert!(!server.exists(), "an old lock without its journal goes");

        // A server that is gone (or a folder of the older form): all of it goes once it is old.
        for name in ["tcanvas-1-1", "tcanvas-77"] {
            let gone = dir.0.join(name);
            append(&gone.join("3.jsonl"), &tool(1)).unwrap();
            prune(&dir.0, hour);
            assert!(gone.join("3.jsonl").exists(), "{name}: recent");
            age(&gone.join("3.jsonl"), 3 * 3600);
            age(&gone.join("3.lock"), 3 * 3600);
            prune(&dir.0, hour);
            assert!(!gone.exists(), "{name}: old and gone");
        }
        // A link in place of a folder is never followed.
        let elsewhere = dir.0.join("elsewhere");
        append(&elsewhere.join("4.jsonl"), &tool(1)).unwrap();
        age(&elsewhere.join("4.jsonl"), 3 * 3600);
        let root = dir.0.join("root");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("tcanvas-5-5")).unwrap();
        prune(&root, hour);
        assert!(elsewhere.join("4.jsonl").exists());
    }

    // -----------------------------------------------------------------------------------
    // Payloads as the coding agents send them

    /// A Claude Code `PostToolUse` payload for `tool` with `input`, in a subagent when `agent` is given.
    fn claude(tool: &str, input: Value, agent: Option<(&str, &str)>) -> Value {
        let mut v = json!({
            "session_id": "9b2e4c1a-7f3d-4e8a-b1c6-2d5f8a9e0b13",
            "transcript_path": "/home/me/.claude/projects/-home-me-api/9b2e4c1a-7f3d-4e8a-b1c6-2d5f8a9e0b13.jsonl",
            "cwd": "/home/me/api",
            "permission_mode": "acceptEdits",
            "hook_event_name": "PostToolUse",
            "tool_name": tool,
            "tool_input": input,
            "tool_response": {"stdout": "secret output", "stderr": "", "interrupted": false, "isImage": false},
            "tool_use_id": "toolu_01Hx3vQ9kZ"
        });
        if let Some((id, kind)) = agent {
            v["agent_id"] = json!(id);
            v["agent_type"] = json!(kind);
        }
        v
    }

    #[test]
    fn claude_code_tools_as_sent_inside_and_outside_a_subagent() {
        let file = |path: &str| Some(ActivityTarget::File { path: path.into() });
        let cases: Vec<(&str, Value, Option<ActivityTarget>)> = vec![
            ("Edit", json!({"file_path": "/home/me/api/src/pdf.rs", "old_string": "secret a", "new_string": "secret b", "replace_all": false}), file("src/pdf.rs")),
            ("MultiEdit", json!({"file_path": "/home/me/api/src/lib.rs", "edits": [{"old_string": "secret", "new_string": "x"}]}), file("src/lib.rs")),
            ("Write", json!({"file_path": "/home/me/api/notes/new.md", "content": "secret\ncontents"}), file("notes/new.md")),
            ("Read", json!({"file_path": "/etc/hosts", "offset": 1, "limit": 20}), file("/etc/hosts")),
            ("NotebookEdit", json!({"notebook_path": "/home/me/api/a.ipynb", "new_source": "secret", "cell_id": "c1"}), file("a.ipynb")),
            (
                "Bash",
                json!({"command": "cd /home/me/api && cargo test -p api 2>&1 | tail -20", "description": "Run tests", "timeout": 120000}),
                Some(ActivityTarget::Command { line: "cd /home/me/api && cargo test -p api 2>&1 | tail -20".into() }),
            ),
            ("Bash", json!({"command": "cat <<'EOF' > x\nsecret heredoc\nEOF", "run_in_background": true}), Some(ActivityTarget::Command { line: "cat <<'EOF' > x".into() })),
            ("Grep", json!({"pattern": "fn total\\(", "path": "/home/me/api/src", "output_mode": "content", "-n": true}), Some(ActivityTarget::Search { pattern: "fn total\\(".into() })),
            ("Glob", json!({"pattern": "**/*.rs", "path": "/home/me/api"}), Some(ActivityTarget::Search { pattern: "**/*.rs".into() })),
            ("WebFetch", json!({"url": "https://docs.rs/egui/latest/egui/struct.Painter.html?secret=1", "prompt": "secret question"}), Some(ActivityTarget::Host { host: "docs.rs".into() })),
            ("WebSearch", json!({"query": "egui additive blending", "allowed_domains": ["docs.rs"]}), Some(ActivityTarget::Search { pattern: "egui additive blending".into() })),
            ("Task", json!({"description": "Find callers", "prompt": "secret instructions", "subagent_type": "Explore"}), Some(ActivityTarget::Text { text: "Find callers".into() })),
            ("TodoWrite", json!({"todos": [{"content": "secret", "status": "pending", "activeForm": "x"}]}), None),
            ("mcp__github__get_issue", json!({"owner": "me", "repo": "api", "issue_number": 7}), None),
        ];
        for (tool, input, target) in cases {
            for agent in [None, Some(("a7f3c2e91b", "Explore"))] {
                let payload = claude(tool, input.clone(), agent);
                let e = event_of("PostToolUse", Some(&payload), 42).unwrap_or_else(|| panic!("{tool}"));
                assert_eq!(e.kind, ActivityKind::Tool);
                assert_eq!(e.tool.as_deref(), Some(tool));
                assert_eq!(e.tool_use_id.as_deref(), Some("toolu_01Hx3vQ9kZ"));
                assert_eq!(e.agent_session.as_deref(), Some("9b2e4c1a-7f3d-4e8a-b1c6-2d5f8a9e0b13"));
                assert_eq!(e.subagent.as_deref(), agent.map(|a| a.0), "{tool}");
                assert_eq!(e.subagent_type.as_deref(), agent.map(|a| a.1), "{tool}");
                assert_eq!(e.target, target, "{tool}");
                let line = serde_json::to_string(&e).unwrap();
                assert!(!line.contains("secret") && !line.contains("transcript"), "{tool}: {line}");
                assert!(line.len() < MAX_LINE_BYTES);
            }
        }
    }

    #[test]
    fn codex_tools_as_sent() {
        let codex = |tool: &str, input: Value| {
            json!({
                "session_id": "0199a6c2-5e1b-7c40-9d2f-3a8b7e6c1d05", "turn_id": "0199a6c2-turn-3",
                "transcript_path": null, "cwd": "/home/me/api", "hook_event_name": "PostToolUse", "model": "gpt-5-codex",
                "permission_mode": "default", "tool_name": tool, "tool_use_id": "call_Zk81", "tool_input": input,
                "tool_response": "secret output"
            })
        };
        let cases: Vec<(&str, Value, ActivityTarget)> = vec![
            ("Bash", json!({"command": "cargo fmt --check"}), ActivityTarget::Command { line: "cargo fmt --check".into() }),
            ("Bash", json!({"command": ["bash", "-lc", "rg -n 'needle' src\nsecond"]}), ActivityTarget::Command { line: "rg -n 'needle' src".into() }),
            ("Bash", json!({"command": ["/bin/zsh", "-c", "ls"]}), ActivityTarget::Command { line: "ls".into() }),
            ("Bash", json!({"command": ["git", "status", "--short"]}), ActivityTarget::Command { line: "git status --short".into() }),
            (
                "apply_patch",
                json!({"command": "*** Begin Patch\n*** Add File: docs/new.md\n+secret\n*** Update File: src/pdf.rs\n@@\n-a\n+b\n*** End Patch"}),
                ActivityTarget::File { path: "docs/new.md".into() },
            ),
            ("apply_patch", json!({"command": "*** Begin Patch\n*** Delete File: /home/me/api/old.rs\n*** End Patch"}), ActivityTarget::File { path: "old.rs".into() }),
            // A patch run through the shell tool is still a file.
            ("Bash", json!({"command": "*** Begin Patch\n*** Update File: a.rs\n*** End Patch"}), ActivityTarget::File { path: "a.rs".into() }),
        ];
        for (tool, input, target) in cases {
            let e = event_of("PostToolUse", Some(&codex(tool, input)), 1).unwrap();
            assert_eq!((e.tool.as_deref(), e.tool_use_id.as_deref(), e.subagent.as_deref()), (Some(tool), Some("call_Zk81"), None));
            assert_eq!(e.target, Some(target), "{tool}");
            assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
        }
        // A patch with no file header has no target, never the patch's text.
        let e = event_of("PostToolUse", Some(&codex("apply_patch", json!({"command": "*** Begin Patch\nsecret\n*** End Patch"}))), 1).unwrap();
        assert_eq!(e.target, None);
        // A Codex subagent's tool call, when it carries `agent_id`.
        let mut sub = codex("Bash", json!({"command": "ls"}));
        sub["agent_id"] = json!("0199a6c2-sub-1");
        sub["agent_type"] = json!("worker");
        let e = event_of("PostToolUse", Some(&sub), 1).unwrap();
        assert_eq!((e.subagent.as_deref(), e.subagent_type.as_deref()), (Some("0199a6c2-sub-1"), Some("worker")));
    }

    #[test]
    fn odd_payloads_never_panic_and_stay_short() {
        let huge = "y".repeat(2_000_000);
        let cases = [
            json!({"tool_name": "Write", "tool_input": {"file_path": huge.clone(), "content": huge.clone()}}),
            json!({"tool_name": "Bash", "tool_input": {"command": huge.clone()}}),
            json!({"tool_name": "Bash", "tool_input": {"command": format!("{huge}\nls")}}),
            json!({"tool_name": "Bash", "tool_input": {"command": [[["nested"]], {"a": 1}, 3, null]}}),
            json!({"tool_name": "Bash", "tool_input": {"command": ["bash", "-c"]}}),
            json!({"tool_name": "Bash", "tool_input": {"command": []}}),
            json!({"tool_name": "Bash", "tool_input": {"command": "   \n\t\n"}}),
            json!({"tool_name": "Bash", "tool_input": {"command": {"nested": "object"}}}),
            json!({"tool_name": "Read", "tool_input": {"file_path": 42}}),
            json!({"tool_name": "Read", "tool_input": {"file_path": "\u{202e}\u{7}"}}),
            json!({"tool_name": "WebFetch", "tool_input": {"url": format!("https://{}.com/", "h".repeat(400))}}),
            json!({"tool_name": "WebFetch", "tool_input": {"url": "https://"}}),
            json!({"tool_name": "WebFetch", "tool_input": {"url": "https://[::1"}}),
            json!({"tool_name": "Grep", "tool_input": {"pattern": huge.clone()}}),
            json!({"tool_name": "Edit", "tool_input": "not an object"}),
            json!({"tool_name": "Edit", "tool_input": [1, 2, 3]}),
            json!({"tool_name": "Edit", "tool_input": null}),
            json!({"tool_name": "x", "toolArgs": "{not json"}),
            json!({"tool_name": "x", "toolArgs": huge.clone()}),
            json!({"session_id": ["a"], "agent_id": {"x": 1}, "agent_type": 7, "tool_use_id": true, "cwd": 3, "tool_input": {"path": "/w"}}),
            json!({"session_id": "s".repeat(SESSION_ID_MAX_BYTES + 1), "tool_name": "t".repeat(NAME_MAX_BYTES + 1), "tool_use_id": "u".repeat(NAME_MAX_BYTES + 1), "agent_type": "a".repeat(NAME_MAX_BYTES + 1)}),
            json!([1, 2, 3]),
            json!("just text"),
            json!(null),
        ];
        for payload in &cases {
            let e = event_of("PostToolUse", Some(payload), 1).expect("a tool call counts whatever its payload");
            let line = serde_json::to_string(&e).unwrap();
            assert!(line.len() <= MAX_LINE_BYTES, "{} bytes", line.len());
            if let Some(ActivityTarget::Command { line } | ActivityTarget::Search { pattern: line }) = &e.target {
                assert!(line.chars().count() <= TARGET_MAX_CHARS);
            }
            if let Some(ActivityTarget::File { path }) = &e.target {
                assert!(path.chars().count() <= PATH_MAX_CHARS);
            }
        }
        // Over-long fields are left out, not cut.
        let e = event_of("PostToolUse", Some(&cases[20]), 1).unwrap();
        assert_eq!((e.agent_session, e.tool, e.tool_use_id, e.subagent_type), (None, None, None, None));
        // A command line of a huge first line is cut, its second line never shows.
        let e = event_of("PostToolUse", Some(&cases[2]), 1).unwrap();
        assert!(matches!(e.target, Some(ActivityTarget::Command { ref line }) if line.ends_with('…') && !line.contains("ls")));
        // Other events take any payload too.
        for event in ["UserPromptSubmit", "SubagentStart", "SubagentStop"] {
            for payload in &cases {
                let _ = event_of(event, Some(payload), 1);
            }
            assert!(event_of(event, Some(&json!({"prompt": 3})), 1).is_some(), "{event}");
        }
    }

    #[test]
    fn the_longest_event_still_fits_on_a_line() {
        // Every field at its longest, with the characters JSON escapes the most.
        let quotes = |n: usize| "\"".repeat(n);
        let payload = json!({
            "session_id": quotes(SESSION_ID_MAX_BYTES),
            "agent_id": quotes(AGENT_ID_MAX_BYTES),
            "agent_type": quotes(NAME_MAX_BYTES),
            "tool_name": quotes(NAME_MAX_BYTES),
            "tool_use_id": quotes(NAME_MAX_BYTES),
            "tool_input": {"file_path": "\u{1F600}\"".repeat(400)},
        });
        let e = event_of("PostToolUse", Some(&payload), u64::MAX).unwrap();
        assert!(e.agent_session.is_some() && e.subagent.is_some() && e.tool.is_some() && e.target.is_some());
        let dir = scratch("longest");
        let path = dir.0.join("tcanvas-1/0.jsonl");
        append(&path, &e).expect("the longest event is written");
        // A delegated task's, with the subagent it went to.
        let task = json!({
            "session_id": quotes(SESSION_ID_MAX_BYTES),
            "agent_id": quotes(AGENT_ID_MAX_BYTES),
            "agent_type": quotes(NAME_MAX_BYTES),
            "tool_name": "Task",
            "tool_use_id": quotes(NAME_MAX_BYTES),
            "tool_input": {"description": "\u{1F600}\"".repeat(400)},
            "tool_response": {"agentId": quotes(AGENT_ID_MAX_BYTES)},
        });
        let t = event_of("PostToolUse", Some(&task), u64::MAX).unwrap();
        assert!(t.delegated_to.is_some() && t.target.is_some());
        append(&path, &t).expect("the longest task is written");
        let (events, _) = read_journal(&path, None);
        assert_eq!(events, vec![e, t], "and read back");
    }

    #[test]
    fn hook_event_names_of_every_agent() {
        for (name, kind) in [
            ("UserPromptSubmit", ActivityKind::Prompt),
            ("userPromptSubmitted", ActivityKind::Prompt),
            ("BeforeAgent", ActivityKind::Prompt),
            ("PostToolUse", ActivityKind::Tool),
            ("postToolUse", ActivityKind::Tool),
            ("AfterTool", ActivityKind::Tool),
            ("SubagentStart", ActivityKind::SubagentStart),
            ("SubagentStop", ActivityKind::SubagentStop),
        ] {
            assert_eq!(kind_of(name), Some(kind), "{name}");
        }
        for name in ["", "PreToolUse", "Stop", "SessionStart", "PostToolUseFailure", "posttooluse "] {
            assert_eq!(kind_of(name), None, "{name}");
        }
    }

    // -----------------------------------------------------------------------------------
    // The journal under concurrent hooks and a moving file

    #[test]
    fn concurrent_appends_across_rewrites_keep_whole_lines_and_the_newest() {
        let dir = scratch("concurrent");
        let path = dir.0.join("tcanvas-1/5.jsonl");
        let threads = 8u64;
        let per = 1000u64;
        // Enough to rewrite the journal several times.
        let line_len = serde_json::to_string(&tool(0)).unwrap().len() as u64;
        assert!(threads * per * line_len > 3 * MAX_JOURNAL_BYTES);
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let path = path.clone();
                thread::spawn(move || {
                    let mut written = Vec::new();
                    for i in 0..per {
                        let at = t * 1_000_000 + i;
                        if append(&path, &tool(at)).is_ok() {
                            written.push(at);
                        }
                    }
                    written
                })
            })
            .collect();
        let written: Vec<Vec<u64>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let text = fs::read(&path).unwrap();
        assert!(text.len() as u64 <= MAX_JOURNAL_BYTES);
        assert!(text.ends_with(b"\n"));
        let events: Vec<ActivityEvent> = text.split(|&b| b == b'\n').filter(|l| !l.is_empty()).map(|l| serde_json::from_slice(l).expect("only whole lines")).collect();
        for t in 0..threads {
            let mine: Vec<u64> = events.iter().map(|e| e.at_ms).filter(|at| at / 1_000_000 == t).collect();
            assert!(mine.windows(2).all(|w| w[0] < w[1]), "thread {t}: in order, once each");
            // Whatever a thread wrote after the journal's oldest kept line is still there.
            let kept_from = mine.first().copied().unwrap_or(u64::MAX);
            let expected: Vec<u64> = written[t as usize].iter().copied().filter(|&at| at >= kept_from).collect();
            assert_eq!(mine, expected, "thread {t}: nothing lost in between");
            assert_eq!(written[t as usize].len() as u64, per, "thread {t}: no hook gave its line up");
        }
        assert!(text.len() >= KEEP_BYTES - line_len as usize, "at least what a rewrite keeps: {}", text.len());
        assert!(!path.with_extension("jsonl.tmp").exists());
    }

    #[test]
    fn a_reader_meanwhile_sees_every_line_once() {
        // Hooks append (and rewrite) while serve tails: every line read is whole, none twice.
        let dir = scratch("reader");
        let path = dir.0.join("tcanvas-1/6.jsonl");
        append(&path, &tool(0)).unwrap();
        let (first, mut tail) = read_journal(&path, None);
        let mut seen: Vec<u64> = first.iter().map(|e| e.at_ms).collect();
        let writer = {
            let path = path.clone();
            thread::spawn(move || {
                for i in 1..4000u64 {
                    append(&path, &tool(i)).unwrap();
                    if i % 50 == 0 {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            })
        };
        loop {
            let done = writer.is_finished();
            let (events, next) = read_journal(&path, tail.as_ref());
            tail = next;
            seen.extend(events.iter().map(|e| e.at_ms));
            if done && events.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        writer.join().unwrap();
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "never twice, never out of order");
        assert_eq!(seen.last(), Some(&3999));
        assert_eq!(seen.first(), Some(&0));
    }

    #[test]
    fn a_journal_deleted_or_truncated_while_tailed() {
        let dir = scratch("deleted");
        let path = dir.0.join("tcanvas-1/7.jsonl");
        for i in 0..5 {
            append(&path, &tool(i)).unwrap();
        }
        let (events, tail) = read_journal(&path, None);
        assert_eq!(events.len(), 5);
        // Deleted: nothing, and the reading keeps its place.
        fs::remove_file(&path).unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert!(events.is_empty() && tail.is_some());
        // Made again by the next hook: its lines are all new.
        for i in 10..13 {
            append(&path, &tool(i)).unwrap();
        }
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), vec![10, 11, 12]);
        // Truncated in place (same file, shorter): what comes next is read.
        OpenOptions::new().write(true).truncate(true).open(&path).unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert!(events.is_empty());
        append(&path, &tool(20)).unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), vec![20]);
        drop(tail);
        // A folder or a link in place of the journal is never read.
        let link = dir.0.join("tcanvas-1/8.jsonl");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read_journal(&link, None), (Vec::new(), None));
        let folder = dir.0.join("tcanvas-1/9.jsonl");
        fs::create_dir(&folder).unwrap();
        assert_eq!(read_journal(&folder, None), (Vec::new(), None));
    }

    /// After a rewrite with nothing new, the reading keeps its last line: the next rewrite sends
    /// nothing old again.
    #[test]
    fn two_rewrites_in_a_row_send_nothing_twice() {
        let dir = scratch("rewrites");
        let path = dir.0.join("tcanvas-1/1.jsonl");
        for i in 0..10 {
            append(&path, &tool(i)).unwrap();
        }
        let (_, tail) = read_journal(&path, None);
        rewrite(&path, 100_000).unwrap();
        let (events, tail) = read_journal(&path, tail.as_ref());
        assert!(events.is_empty());
        append(&path, &tool(10)).unwrap();
        rewrite(&path, 100_000).unwrap();
        let (events, _) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), vec![10]);
    }

    /// A journal truncated in place and written again up to where the reading stood before the
    /// next tick is another journal: what was written meanwhile is sent.
    #[test]
    fn a_journal_truncated_then_refilled_before_a_tick() {
        let dir = scratch("refilled");
        let path = dir.0.join("tcanvas-1/2.jsonl");
        append(&path, &tool(20)).unwrap();
        let (_, tail) = read_journal(&path, None);
        OpenOptions::new().write(true).truncate(true).open(&path).unwrap();
        append(&path, &tool(30)).unwrap();
        let (events, _) = read_journal(&path, tail.as_ref());
        assert_eq!(events.iter().map(|e| e.at_ms).collect::<Vec<_>>(), vec![30]);
    }

    /// A lock file's time never changes (`flock` writes nothing): pruning keeps the lock of a
    /// journal still in use, else two hooks could hold "the" lock at once.
    #[test]
    fn pruning_keeps_the_lock_of_a_live_journal() {
        let dir = scratch("prune-lock");
        let server = dir.0.join("tcanvas-1");
        append(&server.join("1.jsonl"), &tool(1)).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(3 * 3600);
        File::options().write(true).open(server.join("1.lock")).unwrap().set_modified(long_ago).unwrap();
        append(&server.join("1.jsonl"), &tool(2)).unwrap();
        prune(&dir.0, Duration::from_secs(3600));
        assert!(server.join("1.jsonl").exists());
        assert!(server.join("1.lock").exists(), "the lock of a journal written just now");
    }
}
