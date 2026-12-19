//! The activity journal at its edges, against real throwaway tmux servers and a scratch home
//! (`HOME` and `TCANVAS_TEST_HOME`): many hooks at once, payloads too big or not text, a journal
//! deleted or rewritten while `serve` tails it, watching switched on and off quickly, and a tmux
//! server started again (pane ids start again at `%0`).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{ActivityEvent, ActivityKind, ActivityTarget, AgentCmd, AgentEvent};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");

struct Server {
    socket: String,
    home: PathBuf,
}

impl Server {
    /// A throwaway server (its name holds "tcanvas": the hook only acts inside one) with one card
    /// session, and its scratch home.
    fn start(name: &str, session: &str) -> Option<Server> {
        if !has("tmux") || !has("bash") {
            eprintln!("tmux or bash missing: test skipped");
            return None;
        }
        let socket = format!("tcanvas-actedge-{name}-{}", std::process::id());
        let home = std::env::temp_dir().join(format!("{socket}-home"));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("payloads")).unwrap();
        let server = Server { socket, home };
        server.new_session(session);
        Some(server)
    }
    fn new_session(&self, session: &str) {
        self.tmux(&["-f", "/dev/null", "new-session", "-d", "-s", session, "-x", "120", "-y", "20", "bash --norc --noprofile -i"]);
    }
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux").arg("-L").arg(&self.socket).args(args).env("HOME", &self.home).env("TCANVAS_TEST_HOME", &self.home).output().unwrap();
        assert!(out.status.success(), "tmux {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
    fn kill(&self) {
        let _ = Command::new("tmux").arg("-L").arg(&self.socket).arg("kill-server").status();
    }
    fn type_line(&self, session: &str, line: &str) {
        self.tmux(&["send-keys", "-t", session, "-l", line]);
        self.tmux(&["send-keys", "-t", session, "Enter"]);
    }
    fn journal(&self, session: &str) -> PathBuf {
        let pid = self.tmux(&["display", "-p", "#{pid}"]);
        let pane = self.tmux(&["display", "-p", "-t", session, "#{pane_id}"]);
        self.home.join(format!(".local/state/tcanvas/activity/{}-{pid}-{}/{}.jsonl", self.socket, start_time(&pid), pane.trim_start_matches('%')))
    }
    /// A payload file in the scratch home.
    fn payload(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.home.join("payloads").join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
    /// Runs `script` in the session's shell, then waits for it to end (it touches `done`).
    fn run(&self, session: &str, script: &str) {
        let done = self.home.join("payloads").join(format!("done-{}", rand_suffix()));
        let file = self.payload(&format!("script-{}.sh", rand_suffix()), format!("{script}\ntouch '{}'\n", done.display()).as_bytes());
        self.type_line(session, &format!("sh '{}'", file.display()));
        until("the script ends", Duration::from_secs(30), || done.exists());
    }
    fn agent(&self) -> Agent {
        let mut child = Command::new(AGENT)
            .env("TCANVAS_TMUX_SOCKET", &self.socket)
            .env("HOME", &self.home)
            .env("TCANVAS_TEST_HOME", &self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
            }
        });
        let agent = Agent { child, stdin, events };
        agent.wait("Hello", |ev| matches!(ev, AgentEvent::Hello { activity: true, .. }));
        agent
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
        let tmp = std::env::var("TMUX_TMPDIR").unwrap_or_else(|_| "/tmp".into());
        let _ = std::fs::remove_file(format!("{tmp}/tmux-{uid}/{}", self.socket));
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// When process `pid` started: field 22 of its stat, which names a server's folder with its pid.
fn start_time(pid: &str) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    stat.rsplit_once(')').unwrap().1.split_whitespace().nth(19).unwrap().parse().unwrap()
}

fn rand_suffix() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}

fn has(bin: &str) -> bool {
    Command::new(bin).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn until(what: &str, limit: Duration, ok: impl Fn() -> bool) {
    let deadline = Instant::now() + limit;
    while !ok() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_millis(30));
    }
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).map(|t| t.lines().map(String::from).collect()).unwrap_or_default()
}

struct Agent {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<AgentEvent>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Agent {
    fn send(&mut self, cmd: &AgentCmd) {
        self.stdin.write_all(protocol::encode(cmd).as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }
    fn wait(&self, what: &str, pred: impl Fn(&AgentEvent) -> bool) -> AgentEvent {
        let deadline = Instant::now() + Duration::from_secs(15);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return ev,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        panic!("expected: {what}");
    }
    /// The activity of `session` until `n` events came (failing on more, and on another session's).
    fn activity(&self, session: &str, n: usize) -> Vec<ActivityEvent> {
        let mut got = Vec::new();
        while got.len() < n {
            let AgentEvent::Activity { sessions } = self.wait(&format!("activity: {} of {n} so far", got.len()), |ev| matches!(ev, AgentEvent::Activity { .. })) else { unreachable!() };
            for s in sessions {
                assert_eq!(s.session, session, "{:?}", s.events);
                got.extend(s.events);
            }
        }
        assert_eq!(got.len(), n, "{got:#?}");
        got
    }
    /// Waits until the agent read every command sent so far (a listing asked last is answered once
    /// the commands before it went where they go).
    fn read_all(&mut self) {
        self.send(&AgentCmd::ListDir { path: "/".into() });
        self.wait("the listing after the commands", |ev| matches!(ev, AgentEvent::DirListing(_)));
    }
    /// Nothing about the activity for a while.
    fn no_activity(&self, for_: Duration) {
        let until = Instant::now() + for_;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if let Ok(ev @ AgentEvent::Activity { .. }) = self.events.recv_timeout(left) {
                panic!("unexpected: {ev:?}");
            }
        }
    }
}

fn bash_payload(n: usize) -> Vec<u8> {
    serde_json::json!({"session_id": "s1", "cwd": "/w", "tool_name": "Bash", "tool_use_id": format!("toolu_{n}"), "tool_input": {"command": format!("echo {n}")}}).to_string().into_bytes()
}

/// Forty hooks of one pane at once (Claude Code runs the hooks of parallel tool calls together):
/// one whole line each, none lost.
#[test]
fn many_hooks_at_once_write_one_line_each() {
    let Some(server) = Server::start("many", "tc_many") else { return };
    let mut script = String::new();
    for n in 0..40 {
        let file = server.payload(&format!("{n}.json"), &bash_payload(n));
        script.push_str(&format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null &\n", file.display()));
    }
    script.push_str("wait\n");
    server.run("tc_many", &script);
    let journal = server.journal("tc_many");
    let got = lines(&journal);
    assert_eq!(got.len(), 40, "{got:#?}");
    let mut ids: Vec<String> = got.iter().map(|l| serde_json::from_str::<ActivityEvent>(l).expect("a whole line").tool_use_id.unwrap()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 40);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&journal).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(journal.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
}

/// Payloads too big to read, not UTF-8, not JSON, empty, or never closed: the hook answers
/// quickly and the tool call still counts, with what could be read.
#[test]
fn odd_payloads_still_count_and_never_hold_the_hook() {
    let Some(server) = Server::start("odd", "tc_odd") else { return };
    let huge = serde_json::json!({"session_id": "big", "tool_name": "Write", "tool_input": {"file_path": "/w/a.txt", "content": "z".repeat(3 << 20)}}).to_string();
    let mut not_utf8 = br#"{"session_id":"bin","tool_name":"Bash","tool_input":{"command":"echo "#.to_vec();
    not_utf8.extend_from_slice(&[0xff, 0xfe, 0x80]);
    not_utf8.extend_from_slice(br#""}}"#);
    let mut utf8_in_strings = serde_json::json!({"session_id": "u", "tool_name": "Bash", "tool_input": {"command": "echo \u{e9}t\u{e9} \u{1F600}"}}).to_string().into_bytes();
    utf8_in_strings.push(b'\n');
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("huge", huge.into_bytes()),
        ("not-utf8", not_utf8),
        ("not-json", b"<html>nope</html>".to_vec()),
        ("empty", Vec::new()),
        ("two-values", br#"{"session_id":"first","tool_name":"Read","tool_input":{"file_path":"/w/x"}} {"session_id":"second"}"#.to_vec()),
        ("utf8", utf8_in_strings),
    ];
    let mut script = String::new();
    for (name, bytes) in &cases {
        let file = server.payload(&format!("{name}.json"), bytes);
        script.push_str(&format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null\n", file.display()));
    }
    // Stdin left open (a caller that never closes it): the hook gives up waiting for the payload.
    let timing = server.home.join("payloads/open.time");
    let fifo = server.home.join("payloads/open.fifo");
    script.push_str(&format!(
        "mkfifo '{f}'; sleep 30 > '{f}' & keep=$!; start=$(date +%s%N); '{AGENT}' hook PostToolUse <'{f}' >/dev/null; echo $(( ($(date +%s%N) - start) / 1000000 )) > '{t}'; kill $keep\n",
        f = fifo.display(),
        t = timing.display()
    ));
    server.run("tc_odd", &script);
    let got: Vec<ActivityEvent> = lines(&server.journal("tc_odd")).iter().map(|l| serde_json::from_str(l).expect("a whole line")).collect();
    assert_eq!(got.len(), cases.len() + 1, "{got:#?}");
    assert!(got.iter().all(|e| e.kind == ActivityKind::Tool));
    // Over the hook's 1 MiB of payload: nothing of it, but the call counts.
    assert_eq!((got[0].agent_session.as_deref(), got[0].tool.as_deref()), (None, None), "huge");
    assert_eq!((got[1].agent_session.as_deref(), got[1].target.as_ref()), (None, None), "not UTF-8: not JSON");
    assert_eq!(got[2].agent_session, None);
    assert_eq!(got[3].agent_session, None);
    assert_eq!((got[4].agent_session.as_deref(), got[4].target.as_ref()), (Some("first"), Some(&ActivityTarget::File { path: "/w/x".into() })), "the first value only");
    assert_eq!(got[5].target, Some(ActivityTarget::Command { line: "echo \u{e9}t\u{e9} \u{1F600}".into() }));
    let ms: u64 = std::fs::read_to_string(&timing).unwrap().trim().parse().unwrap();
    assert!(ms < 5_000, "the hook waited {ms} ms for a payload that never came");
}

/// While serve tails a journal, it is deleted, rewritten past its cap, and the watching switched
/// off and on in a burst: every new line is sent once, none twice.
#[test]
fn the_journal_moves_under_serve() {
    let Some(server) = Server::start("moves", "tc_moves") else { return };
    let journal = server.journal("tc_moves");
    let fire = |from: usize, to: usize| {
        let mut script = String::new();
        for n in from..to {
            let file = server.payload(&format!("{n}.json"), &bash_payload(n));
            script.push_str(&format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null\n", file.display()));
        }
        server.run("tc_moves", &script);
    };
    let ids = |events: &[ActivityEvent]| events.iter().map(|e| e.tool_use_id.clone().unwrap()).collect::<Vec<_>>();
    let range = |from: usize, to: usize| (from..to).map(|n| format!("toolu_{n}")).collect::<Vec<_>>();
    fire(0, 3);
    let mut agent = server.agent();

    // On, off, on in a burst: it ends on, each start sends the whole backfill (once or twice,
    // as the agent reads the burst), never a part of it nor a line twice in one start.
    agent.send(&AgentCmd::WatchActivity { on: true });
    agent.send(&AgentCmd::WatchActivity { on: false });
    agent.send(&AgentCmd::WatchActivity { on: true });
    assert_eq!(ids(&agent.activity("tc_moves", 3)), range(0, 3));
    agent.read_all();
    let mut again = Vec::new();
    while let Ok(ev) = agent.events.recv_timeout(Duration::from_millis(700)) {
        if let AgentEvent::Activity { sessions } = ev {
            again.extend(sessions.into_iter().flat_map(|s| s.events));
        }
    }
    assert!(again.is_empty() || ids(&again) == range(0, 3), "{again:#?}");
    // On again while on: it starts over (the app may have lost what it had), the backfill once.
    agent.send(&AgentCmd::WatchActivity { on: true });
    assert_eq!(ids(&agent.activity("tc_moves", 3)), range(0, 3));
    agent.no_activity(Duration::from_millis(700));

    // Deleted while tailed, then written again by the next hooks.
    std::fs::remove_file(&journal).unwrap();
    agent.no_activity(Duration::from_millis(500));
    fire(3, 5);
    assert_eq!(ids(&agent.activity("tc_moves", 2)), range(3, 5));
    agent.no_activity(Duration::from_millis(700));

    // Past its cap the journal is rewritten (a new file) by a hook: only what is new is sent.
    let filler = serde_json::json!({"at_ms": 1, "kind": "tool", "tool": "Bash", "target": {"kind": "Command", "line": "x".repeat(70)}}).to_string();
    // Grown by hand while serve is off, so that the next hook rewrites it.
    agent.send(&AgentCmd::WatchActivity { on: false });
    agent.read_all();
    let mut f = std::fs::OpenOptions::new().append(true).open(&journal).unwrap();
    while f.metadata().unwrap().len() < 256 * 1024 {
        writeln!(f, "{filler}").unwrap();
    }
    drop(f);
    agent.send(&AgentCmd::WatchActivity { on: true });
    // The backfill: the latest 200 lines, filler only.
    let got = agent.activity("tc_moves", 200);
    assert!(got.iter().all(|e| e.at_ms == 1));
    agent.no_activity(Duration::from_millis(500));
    let before = std::fs::metadata(&journal).unwrap().len();
    fire(5, 6);
    assert!(std::fs::metadata(&journal).unwrap().len() < before, "rewritten");
    assert_eq!(ids(&agent.activity("tc_moves", 1)), range(5, 6));
    fire(6, 8);
    assert_eq!(ids(&agent.activity("tc_moves", 2)), range(6, 8));
    agent.no_activity(Duration::from_millis(700));
}

/// A tmux server started again under the same name: its panes start again at `%0`, and their
/// journals are its own, never the earlier server's.
#[test]
fn a_server_started_again_keeps_its_own_journals() {
    let Some(server) = Server::start("restart", "tc_r") else { return };
    let first = server.journal("tc_r");
    let old = server.payload("old.json", &bash_payload(1));
    server.run("tc_r", &format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null", old.display()));
    assert_eq!(lines(&first).len(), 1);
    let mut agent = server.agent();
    agent.send(&AgentCmd::WatchActivity { on: true });
    assert_eq!(agent.activity("tc_r", 1)[0].tool_use_id.as_deref(), Some("toolu_1"));

    server.kill();
    until("the server is gone", Duration::from_secs(10), || Command::new("tmux").arg("-L").arg(&server.socket).arg("has-session").stderr(Stdio::null()).status().is_ok_and(|s| !s.success()));
    agent.no_activity(Duration::from_millis(1500));
    server.new_session("tc_r");
    let second = server.journal("tc_r");
    assert_ne!(first.parent(), second.parent(), "a folder per server");
    assert_eq!(first.file_name(), second.file_name(), "the same pane id again");
    // The earlier server's journal is never sent for the new pane.
    agent.no_activity(Duration::from_millis(1500));
    let new = server.payload("new.json", &bash_payload(2));
    server.run("tc_r", &format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null", new.display()));
    assert_eq!(agent.activity("tc_r", 1)[0].tool_use_id.as_deref(), Some("toolu_2"));
    agent.no_activity(Duration::from_millis(700));
    assert_eq!(lines(&first).len(), 1, "the earlier journal untouched");
}

/// A journal left by an earlier tmux server whose pid the new server got again (after a reboot or
/// `wsl --shutdown`, pids start low again) is never read as the new pane's: the folder holds the
/// server's start time too.
#[test]
fn a_journal_older_than_its_session_is_never_sent() {
    let Some(server) = Server::start("reused", "tc_reused") else { return };
    let journal = server.journal("tc_reused");
    let pid = server.tmux(&["display", "-p", "#{pid}"]);
    let start = start_time(&pid);
    // What an earlier server with the same pid wrote, a day ago: started at another time, or
    // named the way older agents did (socket and pid only).
    let day_ago = rand_suffix() as u64 / 1_000_000 - 86_400_000;
    let stale = serde_json::json!({"at_ms": day_ago, "kind": "tool", "agent_session": "old", "tool": "Bash"}).to_string();
    let root = journal.parent().unwrap().parent().unwrap();
    for earlier in [format!("{}-{pid}-{}", server.socket, start.saturating_sub(1)), format!("{}-{pid}", server.socket)] {
        let file = root.join(earlier).join(journal.file_name().unwrap());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("{stale}\n")).unwrap();
    }
    let mut agent = server.agent();
    agent.send(&AgentCmd::WatchActivity { on: true });
    agent.no_activity(Duration::from_millis(1500));
}

/// The real home is never written by these tests (nor by the hooks they run).
#[test]
fn the_real_home_is_left_alone() {
    let Some(server) = Server::start("home", "tc_home") else { return };
    let real = std::env::var("HOME").map(PathBuf::from).unwrap_or_default();
    let real_state = real.join(".local/state/tcanvas");
    let before = real_state.exists();
    let file = server.payload("p.json", &bash_payload(0));
    server.run("tc_home", &format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null", file.display()));
    assert_eq!(lines(&server.journal("tc_home")).len(), 1);
    assert!(server.journal("tc_home").starts_with(&server.home));
    assert_eq!(real_state.exists(), before, "nothing made under the real home");
}
