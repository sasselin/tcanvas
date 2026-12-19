//! What the coding agents of tcanvas's panes do, for the Activity view (#108).
//!
//! - Journal: `tcanvas-agent hook <event>` (`agent_hooks::hook_cli`) appends one
//!   `protocol::ActivityEvent` per line, for a submitted prompt, a tool call that ended, a subagent
//!   that starts or stops, to the pane's journal:
//!   `~/.local/state/tcanvas/activity/<socket>-<server pid>/<pane number>.jsonl` (`TCANVAS_TEST_HOME`
//!   replaces the home). The tmux server's socket and pid name the folder: pane ids start again at
//!   `%0` with every server, and another server's journals are never mixed in. Only the event's
//!   kind, ids, the tool's name and a short target are kept (`target_of`): never a tool's output
//!   nor a file's contents. The journal is a channel of its own: it never changes the `@tc_agent`
//!   mark nor its rules, and a failure to write it (a lock held too long, a full disk) only loses
//!   that line, never the hook nor the agent.
//! - Size: past `MAX_JOURNAL_BYTES` a journal is rewritten with its last `KEEP_BYTES` of whole
//!   lines (temporary file and rename, under the journal's `flock`, so concurrent hooks never lose
//!   a line to the rewrite). The folder is 0700 and the files 0600: a command line may be private.
//! - Serve: on `AgentCmd::WatchActivity { on: true }` a thread lists the panes of tcanvas's own
//!   tmux server (`protocol::tmux_socket()`, `tc_*` sessions only) every `PANES_EVERY`, and every
//!   `TICK` reads what their journals gained, sent as `AgentEvent::Activity` per session (so at
//!   most four batches per second, `MAX_BATCH` events each). It starts with the last
//!   `BACKFILL_LINES` events of each journal. Off, the thread waits for the next command and reads
//!   nothing. Starting also removes journals untouched for `PRUNE_AFTER`.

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

use protocol::activity::{PATH_MAX_CHARS, TARGET_MAX_CHARS};
use protocol::{ActivityEvent, ActivityKind, ActivityTarget, AgentEvent, SESSION_PREFIX};
use serde_json::Value;

use super::agent_hooks::{is_hidden_char, typed_by_user};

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
/// Journals untouched this long are removed when watching starts (two days: "today" survives).
const PRUNE_AFTER: Duration = Duration::from_secs(2 * 86_400);
/// How long a hook waits for the journal's lock before giving the line up.
const LOCK_WAIT: Duration = Duration::from_millis(200);

const SESSION_ID_MAX_BYTES: usize = 512;
const AGENT_ID_MAX_BYTES: usize = 64;
const NAME_MAX_BYTES: usize = 128;
const HOST_MAX_BYTES: usize = 253;

// ---------------------------------------------------------------------------------------
// Where the journals are

/// The home the journals live in: `TCANVAS_TEST_HOME`, else `HOME`.
pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("TCANVAS_TEST_HOME").ok().filter(|h| !h.is_empty()).or_else(|| std::env::var("HOME").ok()).unwrap_or_else(|| "/".into()))
}

pub fn journal_root(home: &Path) -> PathBuf {
    home.join(JOURNAL_DIR)
}

/// The folder of one tmux server's journals: `<socket>-<pid>`. A socket name with anything but
/// letters, digits, `.`, `_` and `-` (or starting with a dot) has none.
pub fn server_dir(socket: &str, server_pid: u32) -> Option<String> {
    let fine = !socket.is_empty() && socket.len() <= 64 && !socket.starts_with('.') && socket.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    fine.then(|| format!("{socket}-{server_pid}"))
}

/// A pane's journal file name: `%12` -> `12.jsonl`. Anything but a tmux pane id has none.
pub fn pane_file(pane: &str) -> Option<String> {
    let number = pane.strip_prefix('%')?;
    (!number.is_empty() && number.len() <= 10 && number.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{number}.jsonl"))
}

pub fn journal_path(home: &Path, socket: &str, server_pid: u32, pane: &str) -> Option<PathBuf> {
    Some(journal_root(home).join(server_dir(socket, server_pid)?).join(pane_file(pane)?))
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
/// long, empty or holds invisible characters is left out.
pub fn event_of(event: &str, value: Option<&Value>, at_ms: u64) -> Option<ActivityEvent> {
    let kind = kind_of(event)?;
    let obj = value.and_then(Value::as_object);
    let field = |names: &[&str]| obj.and_then(|o| names.iter().find_map(|n| o.get(*n).and_then(Value::as_str))).map(str::trim).filter(|s| !s.is_empty());
    let id = |names: &[&str], max: usize| field(names).filter(|s| s.len() <= max && !s.chars().any(is_hidden_char)).map(String::from);
    // A prompt the agent submitted by itself (a subagent or a task reporting) is no prompt of the user's.
    if kind == ActivityKind::Prompt && field(&["prompt"]).is_some_and(|p| !typed_by_user(p)) {
        return None;
    }
    let tool = (kind == ActivityKind::Tool).then(|| id(&["tool_name", "toolName"], NAME_MAX_BYTES)).flatten();
    let target = match (kind, obj) {
        (ActivityKind::Tool, Some(o)) => {
            let input = ["tool_input", "toolInput", "toolArgs"].iter().find_map(|n| o.get(*n)).map(|v| match v {
                // Copilot CLI gives the arguments as a JSON text.
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                v => v.clone(),
            });
            input.and_then(|i| target_of(tool.as_deref().unwrap_or_default(), &i, field(&["cwd"])))
        }
        _ => None,
    };
    Some(ActivityEvent {
        at_ms,
        kind,
        agent_session: id(&["session_id", "sessionId"], SESSION_ID_MAX_BYTES),
        subagent: id(&["agent_id", "agentId"], AGENT_ID_MAX_BYTES),
        subagent_type: id(&["agent_type", "agentType"], NAME_MAX_BYTES),
        tool,
        tool_use_id: if kind == ActivityKind::Tool { id(&["tool_use_id", "toolUseId"], NAME_MAX_BYTES) } else { None },
        target,
    })
}

/// What a tool call was about, from its input: a file (`file_path`, `notebook_path`,
/// `absolute_path`, the first file of a patch), a command's first line, a URL's host, a search
/// pattern or query, else a `path`.
pub fn target_of(tool: &str, input: &Value, cwd: Option<&str>) -> Option<ActivityTarget> {
    let text = |name: &str| input.get(name).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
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
        return cut(pattern, TARGET_MAX_CHARS).map(|pattern| ActivityTarget::Search { pattern });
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

/// The first line of a command that is not blank, at most `TARGET_MAX_CHARS`.
pub fn first_line(command: &str) -> Option<String> {
    command.lines().find(|l| !l.trim().is_empty()).and_then(|l| cut(l, TARGET_MAX_CHARS))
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
    let Some(path) = journal_path(&home(), &socket, pid, pane) else { return };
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
/// `MAX_BATCH`, and where the reading stands now. Lines that do not read are skipped; a line
/// still being written waits.
pub fn read_journal(path: &Path, tail: Option<&Tail>) -> (Vec<ActivityEvent>, Option<Tail>) {
    let Ok(mut file) = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) else { return (Vec::new(), tail.cloned()) };
    let Ok(meta) = file.metadata() else { return (Vec::new(), tail.cloned()) };
    if !meta.is_file() || meta.len() > 4 * MAX_JOURNAL_BYTES {
        return (Vec::new(), tail.cloned());
    }
    let same = tail.filter(|t| t.dev == meta.dev() && t.ino == meta.ino() && t.offset <= meta.len());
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
    let last = lines.last().map(|l| l.strip_suffix(b"\n").unwrap_or(l).to_vec()).or_else(|| same.and_then(|t| t.last.clone()));
    let events = lines.iter().filter(|l| l.len() <= MAX_LINE_BYTES + 1).filter_map(|l| serde_json::from_slice::<ActivityEvent>(l).ok()).collect();
    let tail = Tail { dev: meta.dev(), ino: meta.ino(), offset: start + (skipped_bytes + read_bytes) as u64, last };
    (events, Some(tail))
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

fn list_panes() -> Option<(u32, Vec<Pane>)> {
    let out = Command::new("tmux").arg("-L").arg(protocol::tmux_socket()).args(["list-panes", "-a", "-F", "#{pid}\t#{pane_id}\t#{session_name}"]).output().ok()?;
    out.status.success().then(|| parse_panes(&String::from_utf8_lossy(&out.stdout))).flatten()
}

/// Removes the journals (and lock files) under `root` untouched since `max_age`, and the folders
/// left empty. Links are never followed.
pub fn prune(root: &Path, max_age: Duration) {
    let now = SystemTime::now();
    let old = |m: &fs::Metadata| m.modified().ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > max_age);
    let Ok(dirs) = fs::read_dir(root) else { return };
    for dir in dirs.flatten() {
        if !dir.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if let Ok(files) = fs::read_dir(dir.path()) {
            for file in files.flatten() {
                let name = file.file_name();
                let ours = name.to_str().is_some_and(|n| n.ends_with(".jsonl") || n.ends_with(".lock") || n.ends_with(".jsonl.tmp"));
                if ours && file.file_type().is_ok_and(|t| t.is_file()) && file.metadata().is_ok_and(|m| old(&m)) {
                    let _ = fs::remove_file(file.path());
                }
            }
        }
        let _ = fs::remove_dir(dir.path());
    }
}

/// The thread that sends the activity while it is asked for: `true` starts, `false` stops.
pub fn spawn(send: impl Fn(&AgentEvent) + Send + 'static) -> Sender<bool> {
    let (tx, rx) = mpsc::channel::<bool>();
    thread::spawn(move || {
        let mut on = false;
        let mut tails: HashMap<PathBuf, Tail> = HashMap::new();
        let mut panes: Option<(Instant, u32, Vec<Pane>)> = None;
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
                if wanted != on {
                    on = wanted;
                    tails.clear();
                    panes = None;
                    if on {
                        prune(&journal_root(&home()), PRUNE_AFTER);
                    }
                }
            }
            if !on {
                continue;
            }
            if panes.as_ref().is_none_or(|(at, _, _)| at.elapsed() >= PANES_EVERY) {
                panes = list_panes().map(|(pid, list)| (Instant::now(), pid, list)).or(Some((Instant::now(), 0, Vec::new())));
            }
            let Some((_, pid, list)) = panes.as_ref() else { continue };
            let socket = protocol::tmux_socket();
            let home = home();
            let mut batches: BTreeMap<&str, Vec<ActivityEvent>> = BTreeMap::new();
            for pane in list {
                let Some(path) = journal_path(&home, &socket, *pid, &pane.id) else { continue };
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
            tails.retain(|path, _| list.iter().any(|p| journal_path(&home, &socket, *pid, &p.id).as_deref() == Some(path.as_path())));
            for (session, mut events) in batches {
                events.sort_by_key(|e| e.at_ms);
                send(&AgentEvent::Activity { session: session.to_string(), events });
            }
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
        assert_eq!(server_dir("tcanvas", 9).as_deref(), Some("tcanvas-9"));
        for bad in ["", "..", ".hidden", "a/b", "a b"] {
            assert_eq!(server_dir(bad, 9), None, "{bad}");
        }
        let home = Path::new("/home/me");
        assert_eq!(journal_path(home, "tcanvas", 9, "%3").unwrap(), Path::new("/home/me/.local/state/tcanvas/activity/tcanvas-9/3.jsonl"));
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
                tool: Some("Edit".into()),
                tool_use_id: Some("toolu_01ABC".into()),
                target: Some(ActivityTarget::File { path: "src/pdf.rs".into() }),
            }
        );
        let line = serde_json::to_string(&e).unwrap();
        assert!(!line.contains("secret") && !line.contains("success"), "never the input's contents nor the output: {line}");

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
        let stop = json!({"session_id": "4f1c", "hook_event_name": "SubagentStop", "agent_id": "a1b2c3", "agent_type": "general-purpose", "agent_transcript_path": "/x/agent-a1b2c3.jsonl", "last_assistant_message": "private"});
        let e = event_of("SubagentStop", Some(&stop), 2).unwrap();
        assert_eq!((e.kind, e.subagent.as_deref()), (ActivityKind::SubagentStop, Some("a1b2c3")));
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
        assert_eq!((e.kind, e.agent_session.as_deref(), e.target.as_ref()), (ActivityKind::Prompt, Some("4f1c"), None));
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
        assert_eq!(target_of("Task", &json!({"description": "x", "prompt": "y"}), None), None);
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
            tool: Some("Bash".into()),
            tool_use_id: None,
            target: Some(ActivityTarget::Command { line: "x".repeat(60) }),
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

    #[test]
    fn panes_of_tcanvas_sessions_only() {
        let out = "77\t%0\ttc_a\n77\t%1\tmine\n77\t%2\ttc_b\tx\nbad line\n";
        let (pid, panes) = parse_panes(out).unwrap();
        assert_eq!(pid, 77);
        assert_eq!(panes, vec![Pane { id: "%0".into(), session: "tc_a".into() }, Pane { id: "%2".into(), session: "tc_b\tx".into() }]);
        assert_eq!(parse_panes(""), None);
    }

    #[test]
    fn old_journals_are_pruned() {
        let dir = scratch("prune");
        let server = dir.0.join("tcanvas-1");
        append(&server.join("1.jsonl"), &tool(1)).unwrap();
        fs::write(server.join("notes.txt"), "kept").unwrap();
        prune(&dir.0, Duration::from_secs(3600));
        assert!(server.join("1.jsonl").exists(), "recent: kept");
        let long_ago = SystemTime::now() - Duration::from_secs(3 * 3600);
        for name in ["1.jsonl", "1.lock", "notes.txt"] {
            File::options().write(true).open(server.join(name)).unwrap().set_modified(long_ago).unwrap();
        }
        prune(&dir.0, Duration::from_secs(3600));
        assert!(!server.join("1.jsonl").exists() && !server.join("1.lock").exists());
        assert!(server.join("notes.txt").exists(), "only our files");
        fs::remove_file(server.join("notes.txt")).unwrap();
        prune(&dir.0, Duration::from_secs(3600));
        assert!(!server.exists(), "an empty folder goes");
    }
}
