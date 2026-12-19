//! The activity journal against a real throwaway tmux server, with a scratch home
//! (`HOME` and `TCANVAS_TEST_HOME`): `tcanvas-agent hook <event>` run in a pane writes the pane's
//! journal, and `tcanvas-agent serve` sends it as `AgentEvent::Activity` only while asked to.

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
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux").arg("-L").arg(&self.socket).args(args).env("HOME", &self.home).env("TCANVAS_TEST_HOME", &self.home).output().unwrap();
        assert!(out.status.success(), "tmux {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
    fn type_line(&self, session: &str, line: &str) {
        self.tmux(&["send-keys", "-t", session, "-l", line]);
        self.tmux(&["send-keys", "-t", session, "Enter"]);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("tmux").arg("-L").arg(&self.socket).arg("kill-server").status();
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
        let tmp = std::env::var("TMUX_TMPDIR").unwrap_or_else(|_| "/tmp".into());
        let _ = std::fs::remove_file(format!("{tmp}/tmux-{uid}/{}", self.socket));
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

struct Agent {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<AgentEvent>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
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
    /// The activity of `session` until `n` events came (failing on more).
    fn activity(&self, session: &str, n: usize) -> Vec<ActivityEvent> {
        let mut got = Vec::new();
        while got.len() < n {
            let AgentEvent::Activity { events, .. } = self.wait("activity", |ev| matches!(ev, AgentEvent::Activity { session: s, .. } if s == session)) else { unreachable!() };
            got.extend(events);
        }
        assert_eq!(got.len(), n, "{got:#?}");
        got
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

fn has(bin: &str) -> bool {
    Command::new(bin).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

/// Waits until `path` has `n` lines.
fn wait_lines(path: &Path, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let lines = std::fs::read_to_string(path).map(|t| t.lines().count()).unwrap_or(0);
        if lines >= n {
            assert_eq!(lines, n, "{}", std::fs::read_to_string(path).unwrap_or_default());
            return;
        }
        assert!(Instant::now() < deadline, "{} has {lines} lines, not {n}", path.display());
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn hook_events_reach_the_app_only_while_it_watches() {
    if !has("tmux") || !has("bash") {
        eprintln!("tmux or bash missing: test skipped");
        return;
    }
    // The name contains "tcanvas": the hook only acts inside a tcanvas server.
    let socket = format!("tcanvas-activity-{}", std::process::id());
    let home = std::env::temp_dir().join(format!("{socket}-home"));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let server = Server { socket: socket.clone(), home: home.clone() };
    let session = "tc_act";
    server.tmux(&["-f", "/dev/null", "new-session", "-d", "-s", session, "-x", "120", "-y", "20", "bash --norc --noprofile -i"]);
    // A session that is not one of tcanvas's cards, on the same server.
    server.tmux(&["new-session", "-d", "-s", "mine", "-x", "120", "-y", "20", "bash --norc --noprofile -i"]);
    let server_pid = server.tmux(&["display", "-p", "#{pid}"]);
    let pane = server.tmux(&["display", "-p", "-t", session, "#{pane_id}"]);
    let other_pane = server.tmux(&["display", "-p", "-t", "mine", "#{pane_id}"]);
    let journal = |pane: &str| home.join(format!(".local/state/tcanvas/activity/{socket}-{server_pid}/{}.jsonl", pane.trim_start_matches('%')));

    // Payloads: a prompt, a tool of the main agent, a subagent that runs a command, and stops.
    let dir = home.join("payloads");
    std::fs::create_dir_all(&dir).unwrap();
    let payloads = [
        ("UserPromptSubmit", serde_json::json!({"session_id": "s1", "cwd": "/home/me/api", "prompt": "add the taxes"})),
        (
            "PostToolUse",
            serde_json::json!({"session_id": "s1", "cwd": "/home/me/api", "tool_name": "Edit", "tool_use_id": "toolu_1", "tool_input": {"file_path": "/home/me/api/src/pdf.rs", "new_string": "private"}, "tool_response": {"ok": true}}),
        ),
        ("SubagentStart", serde_json::json!({"session_id": "s1", "agent_id": "a1", "agent_type": "Explore"})),
        (
            "PostToolUse",
            serde_json::json!({"session_id": "s1", "cwd": "/home/me/api", "agent_id": "a1", "agent_type": "Explore", "tool_name": "Bash", "tool_input": {"command": "cargo test\nsecond line"}}),
        ),
        ("SubagentStop", serde_json::json!({"session_id": "s1", "agent_id": "a1", "agent_type": "Explore", "last_assistant_message": "private"})),
    ];
    let mut script = String::new();
    for (i, (event, payload)) in payloads.iter().enumerate() {
        let file = dir.join(format!("{i}.json"));
        std::fs::write(&file, payload.to_string()).unwrap();
        script.push_str(&format!("'{AGENT}' hook {event} <'{}' >/dev/null\n", file.display()));
    }
    std::fs::write(dir.join("fire.sh"), &script).unwrap();
    let later = dir.join("later.json");
    std::fs::write(&later, serde_json::json!({"session_id": "s1", "cwd": "/w", "tool_name": "WebFetch", "tool_input": {"url": "https://user:pw@docs.rs/x"}}).to_string()).unwrap();

    server.type_line(session, &format!("sh '{}'", dir.join("fire.sh").display()));
    wait_lines(&journal(&pane), payloads.len());
    let text = std::fs::read_to_string(journal(&pane)).unwrap();
    assert!(!text.contains("private") && !text.contains("taxes") && !text.contains("second line"), "never contents: {text}");
    // The subagent's events left the mark to the tool calls.
    assert!(server.tmux(&["display", "-p", "-t", session, "#{@tc_agent}"]).starts_with("working "));
    // The other session's pane writes its own journal, never sent.
    server.type_line("mine", &format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null", later.display()));
    wait_lines(&journal(&other_pane), 1);

    let mut child = Command::new(AGENT).env("TCANVAS_TMUX_SOCKET", &socket).env("HOME", &home).env("TCANVAS_TEST_HOME", &home).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let mut agent = Agent { child, stdin, events };
    agent.wait("Hello with the activity", |ev| matches!(ev, AgentEvent::Hello { activity: true, .. }));
    agent.no_activity(Duration::from_millis(800));

    agent.send(&AgentCmd::WatchActivity { on: true });
    let got = agent.activity(session, payloads.len());
    let kinds: Vec<ActivityKind> = got.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [ActivityKind::Prompt, ActivityKind::Tool, ActivityKind::SubagentStart, ActivityKind::Tool, ActivityKind::SubagentStop]);
    assert_eq!(got[1].target, Some(ActivityTarget::File { path: "src/pdf.rs".into() }));
    assert_eq!((got[1].subagent.as_deref(), got[1].tool_use_id.as_deref()), (None, Some("toolu_1")));
    assert_eq!((got[3].subagent.as_deref(), got[3].subagent_type.as_deref()), (Some("a1"), Some("Explore")));
    assert_eq!(got[3].target, Some(ActivityTarget::Command { line: "cargo test".into() }));
    assert!(got.iter().all(|e| e.agent_session.as_deref() == Some("s1")));

    // A new event: sent once, alone.
    server.type_line(session, &format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null", later.display()));
    let got = agent.activity(session, 1);
    assert_eq!(got[0].target, Some(ActivityTarget::Host { host: "docs.rs".into() }));
    agent.no_activity(Duration::from_millis(800));

    // Stopped: nothing more is sent.
    agent.send(&AgentCmd::WatchActivity { on: false });
    thread::sleep(Duration::from_millis(400));
    server.type_line(session, &format!("'{AGENT}' hook PostToolUse <'{}' >/dev/null", later.display()));
    wait_lines(&journal(&pane), payloads.len() + 2);
    agent.no_activity(Duration::from_millis(1200));

    // Watching again starts with the journal's latest events, those written meanwhile included.
    agent.send(&AgentCmd::WatchActivity { on: true });
    let got = agent.activity(session, payloads.len() + 2);
    assert_eq!(got.last().unwrap().target, Some(ActivityTarget::Host { host: "docs.rs".into() }));
    agent.no_activity(Duration::from_millis(800));
}
