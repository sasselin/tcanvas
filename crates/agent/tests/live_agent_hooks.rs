//! Coding agent hooks against a real throwaway tmux server: `tcanvas-agent hook <event>`
//! run from inside a pane marks it, and the status loop trusts the mark only while the
//! process that set it is in the foreground.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentEvent, SessionInfo, TermStatus, WaitingFor};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");

struct Server {
    socket: String,
}

impl Server {
    /// A scratch home for what the hooks write outside tmux (the activity journals): the server
    /// gets it when the first call starts it, and every pane after.
    fn home(&self) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("{}-home", self.socket))
    }
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux").arg("-L").arg(&self.socket).args(args).env("TCANVAS_TEST_HOME", self.home()).output().unwrap();
        assert!(out.status.success(), "tmux {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
    /// The pane's `@tc_agent` mark, read through a format like the status loop does
    /// (`show -v` of an unset user option fails on recent tmux).
    fn mark(&self, session: &str) -> String {
        self.tmux(&["display", "-p", "-t", session, "#{@tc_agent}"])
    }
    fn type_line(&self, session: &str, line: &str) {
        self.tmux(&["send-keys", "-t", session, "-l", line]);
        self.tmux(&["send-keys", "-t", session, "Enter"]);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("tmux").arg("-L").arg(&self.socket).arg("kill-server").status();
        let _ = std::fs::remove_dir_all(self.home());
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
        let tmp = std::env::var("TMUX_TMPDIR").unwrap_or_else(|_| "/tmp".into());
        let _ = std::fs::remove_file(format!("{tmp}/tmux-{uid}/{}", self.socket));
    }
}

struct Agent {
    child: Child,
    events: Receiver<AgentEvent>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Agent {
    fn wait_status(&self, session: &str, what: &str, pred: impl Fn(&SessionInfo) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut seen = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(AgentEvent::Session(i)) if i.session == session && pred(&i) => return,
                Ok(ev) => seen.push(ev),
                Err(_) => break,
            }
        }
        panic!("expected: {what}\nreceived: {seen:#?}");
    }
}

fn has(bin: &str) -> bool {
    Command::new(bin).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

#[test]
fn hooks_mark_the_pane_while_their_agent_runs() {
    if !has("tmux") || !has("bash") {
        eprintln!("tmux or bash missing: test skipped");
        return;
    }
    // The name contains "tcanvas": the hook only acts inside a tcanvas server.
    let server = Server { socket: format!("tcanvas-agenthooks-{}", std::process::id()) };
    let session = "tc_agent";
    server.tmux(&["new-session", "-d", "-s", session, "-x", "100", "-y", "20", "bash --norc --noprofile -i"]);
    thread::sleep(Duration::from_millis(300));

    let mut child = Command::new(AGENT)
        .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
        .env("TCANVAS_TMUX_SOCKET", &server.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let agent = Agent { child, events };
    agent.wait_status(session, "Idle", |i| i.status == TermStatus::Idle);

    // A fake agent: turn done (waiting), then the user answers (working).
    let fake = format!("sh -c '{AGENT} hook Stop </dev/null >/dev/null; sleep 3; echo x | {AGENT} hook UserPromptSubmit >/dev/null; sleep 30'");
    server.type_line(session, &fake);
    agent.wait_status(session, "WaitingInput from the Stop hook", |i| i.status == TermStatus::WaitingInput);
    agent.wait_status(session, "Running from UserPromptSubmit", |i| i.status == TermStatus::Running);
    assert!(server.mark(session).starts_with("working "));
    server.tmux(&["send-keys", "-t", session, "C-c"]);
    agent.wait_status(session, "Idle after the first agent", |i| i.status == TermStatus::Idle);

    // Another one quits while waiting; the next command must not inherit its mark.
    server.type_line(session, &format!("sh -c '{AGENT} hook Stop </dev/null >/dev/null; sleep 30'"));
    agent.wait_status(session, "WaitingInput from the second agent", |i| i.status == TermStatus::WaitingInput);
    server.tmux(&["send-keys", "-t", session, "C-c"]);
    agent.wait_status(session, "Idle at the prompt", |i| i.status == TermStatus::Idle);
    server.type_line(session, "sleep 30");
    agent.wait_status(session, "Running, not WaitingInput", |i| i.command.as_deref() == Some("sleep 30") && i.status == TermStatus::Running);
    assert!(server.mark(session).starts_with("asking "), "the leftover mark is still there");
    server.tmux(&["send-keys", "-t", session, "C-c"]);

    // SessionEnd removes the mark; outside a tcanvas server the hook does nothing.
    server.type_line(session, &format!("{AGENT} hook SessionEnd </dev/null"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !server.mark(session).is_empty() {
        assert!(Instant::now() < deadline, "SessionEnd did not clear the mark");
        thread::sleep(Duration::from_millis(100));
    }
    let out = Command::new(AGENT).args(["hook", "Stop"]).env("TMUX", "/tmp/tmux-1000/default,1,0").env("TMUX_PANE", "%0").stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "{}\n", "a valid 'no decision' for every agent");
}

#[test]
fn a_prompt_sent_to_the_hook_is_reported_with_the_session() {
    if !has("tmux") || !has("bash") {
        eprintln!("tmux or bash missing: test skipped");
        return;
    }
    let server = Server { socket: format!("tcanvas-agentprompt-{}", std::process::id()) };
    let session = "tc_prompt";
    server.tmux(&["new-session", "-d", "-s", session, "-x", "100", "-y", "20", "bash --norc --noprofile -i"]);
    thread::sleep(Duration::from_millis(300));

    // A prompt holding what could break the pane listing or be expanded by tmux.
    let dir = TempDir(std::env::temp_dir().join(format!("tcanvas-agentprompt-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let payload_file = dir.0.join("payload.json");
    let payload = serde_json::json!({
        "session_id": "4f1c-session",
        "transcript_path": "/home/me/.claude/projects/-home-me-api/4f1c-session.jsonl",
        "cwd": "/home/me/api",
        "hook_event_name": "UserPromptSubmit",
        "prompt": "add the total\twith taxes\nto the PDF #{session_name} \u{e9}t\u{e9}",
    });
    std::fs::write(&payload_file, payload.to_string()).unwrap();

    let mut child = Command::new(AGENT)
        .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
        .env("TCANVAS_TMUX_SOCKET", &server.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let agent = Agent { child, events };
    agent.wait_status(session, "Idle", |i| i.status == TermStatus::Idle);

    let expected = "add the total with taxes to the PDF #{session_name} \u{e9}t\u{e9}";
    let fake = format!("sh -c '{AGENT} hook UserPromptSubmit <{} >/dev/null; sleep 30'", payload_file.display());
    server.type_line(session, &fake);
    agent.wait_status(session, "the prompt from the hook payload", |i| {
        i.last_prompt.as_deref() == Some(expected)
            && i.agent_session_id.as_deref() == Some("4f1c-session")
            && i.agent_transcript.as_deref() == Some("/home/me/.claude/projects/-home-me-api/4f1c-session.jsonl")
    });

    // The agent quits (without SessionEnd): its prompt is no longer reported.
    server.tmux(&["send-keys", "-t", session, "C-c"]);
    agent.wait_status(session, "no prompt once the agent is gone", |i| i.status == TermStatus::Idle && i.last_prompt.is_none() && i.agent_session_id.is_none());

    // Another agent starts in the same pane; its hook brings no prompt nor transcript. It owns
    // the mark now, but must not be credited with the first agent's prompt and transcript.
    let other_file = dir.0.join("other.json");
    std::fs::write(&other_file, r#"{"sessionId":"other"}"#).unwrap();
    server.type_line(session, &format!("sh -c '{AGENT} hook agentStop <{} >/dev/null; sleep 30'", other_file.display()));
    agent.wait_status(session, "the second agent, without the first one's prompt", |i| {
        i.status == TermStatus::WaitingInput && i.agent_session_id.as_deref() == Some("other") && i.last_prompt.is_none() && i.agent_transcript.is_none()
    });
    server.tmux(&["send-keys", "-t", session, "C-c"]);
    agent.wait_status(session, "Idle again", |i| i.status == TermStatus::Idle);

    // SessionEnd clears what the hooks kept.
    let kept = |s: &Server| s.tmux(&["display", "-p", "-t", session, "#{@tc_agent_session}#{@tc_agent_transcript}#{@tc_agent_prompt}"]);
    assert!(!kept(&server).is_empty());
    server.type_line(session, &format!("{AGENT} hook SessionEnd </dev/null"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !kept(&server).is_empty() {
        assert!(Instant::now() < deadline, "SessionEnd did not clear the payload");
        thread::sleep(Duration::from_millis(100));
    }
}

/// Removed even when an assertion fails.
struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `git` in `dir`, seeing neither the user's nor the system's configuration.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn prompt_and_turn_end_marks_carry_the_commit_of_the_agents_folder() {
    if !has("tmux") || !has("bash") || !has("git") {
        eprintln!("tmux, bash or git missing: test skipped");
        return;
    }
    let server = Server { socket: format!("tcanvas-agenthead-{}", std::process::id()) };
    let session = "tc_head";
    server.tmux(&["new-session", "-d", "-s", session, "-x", "100", "-y", "20", "bash --norc --noprofile -i"]);
    thread::sleep(Duration::from_millis(300));
    let dir = TempDir(std::env::temp_dir().join(format!("tcanvas-agenthead-{}", std::process::id())));
    let repo = dir.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let commit = |n: u32| {
        git(&repo, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", &format!("c{n}")]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let first = commit(1);
    // The payload names the agent's folder; the hook itself runs elsewhere.
    let payload = dir.0.join("payload.json");
    std::fs::write(&payload, serde_json::json!({ "session_id": "s", "cwd": repo.display().to_string() }).to_string()).unwrap();
    let outside = dir.0.join("outside.json");
    std::fs::write(&outside, serde_json::json!({ "session_id": "s", "cwd": dir.0.display().to_string() }).to_string()).unwrap();

    let mut child = Command::new(AGENT)
        .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
        .env("TCANVAS_TMUX_SOCKET", &server.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let agent = Agent { child, events };
    agent.wait_status(session, "Idle", |i| i.status == TermStatus::Idle);

    // A prompt, a commit, a turn end: each mark with the head of its moment.
    server.type_line(session, &format!("cd /; {AGENT} hook UserPromptSubmit <{} >/dev/null", payload.display()));
    agent.wait_status(session, "the prompt's head", |i| i.agent_prompt_mark.is_some() && i.agent_prompt_head.as_deref() == Some(first.as_str()));
    let second = commit(2);
    server.type_line(session, &format!("{AGENT} hook Stop <{} >/dev/null", payload.display()));
    agent.wait_status(session, "the turn end's head", |i| {
        i.agent_turn_mark.is_some() && i.agent_turn_head.as_deref() == Some(second.as_str()) && i.agent_prompt_head.as_deref() == Some(first.as_str())
    });
    // One option per mark, the head in its value (set by the hook's single tmux call).
    let raw = server.tmux(&["display", "-p", "-t", session, "#{@tc_agent_turn_mark}"]);
    assert!(raw.ends_with(&format!(" {second}")), "{raw}");
    // Outside a repository: the mark moves, without a head.
    server.type_line(session, &format!("{AGENT} hook UserPromptSubmit <{} >/dev/null", outside.display()));
    agent.wait_status(session, "a prompt outside any repository", |i| i.agent_prompt_mark.is_some() && i.agent_prompt_head.is_none());
}

#[test]
fn an_idle_notification_never_hides_a_pending_choice() {
    if !has("tmux") || !has("bash") {
        eprintln!("tmux or bash missing: test skipped");
        return;
    }
    let server = Server { socket: format!("tcanvas-agentidle-{}", std::process::id()) };
    let session = "tc_idle";
    server.tmux(&["-f", "/dev/null", "new-session", "-d", "-s", session, "-x", "100", "-y", "20", "bash --norc --noprofile -i"]);
    let dir = TempDir(std::env::temp_dir().join(format!("tcanvas-agentidle-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let write = |name: &str, json: &str| std::fs::write(dir.0.join(name), json).unwrap();
    write("idle", r#"{"session_id":"idle","notification_type":"idle_prompt"}"#);
    write("ask", r#"{"session_id":"ask","notification_type":"permission_prompt"}"#);
    write("turn", r#"{"session_id":"turn","background_tasks":[]}"#);
    write("behind", r#"{"session_id":"behind","background_tasks":[{"id":"0","type":"shell","status":"running"},{"id":"1","type":"subagent","status":"running"}]}"#);
    write("shell", r#"{"session_id":"shell","background_tasks":[{"id":"0","type":"shell","status":"running"}]}"#);
    write("idler", r#"{"session_id":"idler","background_tasks":[{"id":"0","type":"shell","status":"running"},{"id":"1","type":"teammate","status":"idle"}]}"#);
    write("odd", r#"{"session_id":"odd","background_tasks":[{"id":"1","type":"subagent","status":"blocked"}]}"#);
    write("subask", r#"{"session_id":"subask","agent_id":"a1b2","agent_type":"general-purpose","tool_name":"Bash"}"#);
    write("subtool", r#"{"session_id":"subtool","agent_id":"a1b2","agent_type":"general-purpose","tool_name":"Bash"}"#);
    write("plain", r#"{"session_id":"plain"}"#);
    // A stand-in agent: each line it gets is a hook it runs.
    std::fs::write(
        dir.0.join("agent.sh"),
        format!("cd {}\nwhile read event file; do if [ $event = Nested ]; then sh ./claude </dev/null; else {AGENT} hook $event <$file >/dev/null; fi; done\n", dir.0.display()),
    )
    .unwrap();
    // Another agent, run by the first one without a terminal (`claude -p`).
    std::fs::write(dir.0.join("claude"), format!("{AGENT} hook Stop <turn >/dev/null\n:\n")).unwrap();
    server.type_line(session, &format!("sh {}", dir.0.join("agent.sh").display()));

    let mut child = Command::new(AGENT)
        .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
        .env("TCANVAS_TMUX_SOCKET", &server.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let agent = Agent { child, events };
    // The session id of the payload tells that the hook ran, even when the mark must not move.
    let run = |event: &str, file: &str, want: Option<WaitingFor>| {
        server.type_line(session, &format!("{event} {file}"));
        let status = if want.is_some() { TermStatus::WaitingInput } else { TermStatus::Running };
        agent.wait_status(session, &format!("{event} {file}: {want:?}"), |i| i.agent_session_id.as_deref() == Some(file) && i.waiting_for == want && i.status == status && !i.background);
    };
    let (message, choice) = (Some(WaitingFor::Message), Some(WaitingFor::Choice));
    run("Stop", "turn", message);
    run("Notification", "idle", message);
    run("PermissionRequest", "ask", choice);
    run("Notification", "idle", choice);
    let token = |s: &Server| s.tmux(&["display", "-p", "-t", session, "#{@tc_agent_turn_mark}"]);
    // Work still running behind a turn end never hides a pending question.
    let before = token(&server);
    run("Stop", "behind", choice);
    assert_ne!(token(&server), before, "the turn end is still counted");
    // Otherwise the agent is running in the background: nothing is expected from the user, and
    // nothing may be typed to it.
    let background = |what: &str, file: &str| {
        agent.wait_status(session, what, |i| i.agent_session_id.as_deref() == Some(file) && i.status == TermStatus::Running && i.background && i.waiting_for.is_none() && i.message_to.is_none())
    };
    run("UserPromptSubmit", "turn", None);
    let before = token(&server);
    server.type_line(session, "Stop behind");
    background("a turn end with a subagent running", "behind");
    assert_ne!(token(&server), before, "counted as a turn end");
    assert!(server.mark(session).starts_with("background "), "{}", server.mark(session));
    server.type_line(session, "Notification idle");
    background("an idle notification changes nothing", "idle");
    // A question of that work, then the agent woken when the work is over.
    run("PermissionRequest", "ask", choice);
    run("UserPromptSubmit", "turn", None);
    run("Stop", "turn", message);
    // A subagent's question, hidden by a tool of the main agent, whose turn then ends with the
    // subagent still running: the question may still be on screen.
    run("UserPromptSubmit", "turn", None);
    run("PermissionRequest", "subask", choice);
    run("PostToolUse", "turn", None);
    run("Stop", "behind", choice);
    // That subagent's next tool: its question was answered, the next turn end is background.
    run("PostToolUse", "subtool", None);
    server.type_line(session, "Stop behind");
    background("a subagent's question answered", "behind");
    // A question of the main agent, answered when its own tool is over.
    run("UserPromptSubmit", "turn", None);
    run("PermissionRequest", "ask", choice);
    run("PostToolUse", "turn", None);
    server.type_line(session, "Stop behind");
    background("a question of the main agent answered", "behind");
    run("PostToolUse", "turn", None);
    run("Notification", "idle", choice);
    // A subagent's question is settled by a prompt the user submits.
    run("PermissionRequest", "subask", choice);
    run("UserPromptSubmit", "turn", None);
    server.type_line(session, "Stop behind");
    background("a question settled by a prompt", "behind");
    // Only idle work behind: a turn end, unless a question is pending.
    run("UserPromptSubmit", "turn", None);
    run("Stop", "idler", message);
    run("PermissionRequest", "ask", choice);
    run("Stop", "idler", choice);
    // Work in a state not known: maybe a question, never `ready`.
    run("UserPromptSubmit", "turn", None);
    run("Stop", "odd", choice);
    // A command in the background asks nothing, and no agent is left to: a turn end again.
    run("Stop", "shell", message);
    // An agent that says nothing of its background tasks: a pending question stays.
    run("PermissionRequest", "ask", choice);
    run("Stop", "plain", choice);
    run("UserPromptSubmit", "turn", None);
    run("Stop", "plain", message);
    // Interrupted (no turn end): what is on screen is not known.
    run("UserPromptSubmit", "turn", None);
    run("Notification", "idle", choice);
    // The end of an agent it runs says nothing of its own turn.
    run("UserPromptSubmit", "idle", None);
    run("Nested", "turn", choice);
    run("Stop", "turn", message);
    // A mark left by a version that had one word for both.
    let old = server.mark(session).replace("ready", "waiting");
    server.tmux(&["set", "-p", "-t", session, "@tc_agent", &old]);
    agent.wait_status(session, "the old word", |i| i.waiting_for == choice);
    server.type_line(session, "Stop plain");
    agent.wait_status(session, "kept", |i| i.agent_session_id.as_deref() == Some("plain") && i.waiting_for == choice);
    assert_eq!(server.mark(session), old);
}

/// Background work, then a turn end with nothing active behind: a plain wait for a message again,
/// whatever the payload says of what is left (nothing, idle work, commands, nothing at all), and
/// each turn end moves the turn mark the app tells waits apart with.
#[test]
fn background_work_ends_in_a_wait_for_a_message() {
    if !has("tmux") || !has("bash") {
        eprintln!("tmux or bash missing: test skipped");
        return;
    }
    let server = Server { socket: format!("tcanvas-agentbg-{}", std::process::id()) };
    let session = "tc_bg";
    server.tmux(&["-f", "/dev/null", "new-session", "-d", "-s", session, "-x", "100", "-y", "20", "bash --norc --noprofile -i"]);
    let dir = TempDir(std::env::temp_dir().join(format!("tcanvas-agentbg-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let write = |name: &str, json: &str| std::fs::write(dir.0.join(name), json).unwrap();
    write("work", r#"{"session_id":"work"}"#);
    write("idle", r#"{"session_id":"idle","notification_type":"idle_prompt"}"#);
    write("ask", r#"{"session_id":"ask","notification_type":"permission_prompt"}"#);
    write("turn", r#"{"session_id":"turn","background_tasks":[]}"#);
    write("behind", r#"{"session_id":"behind","background_tasks":[{"id":"1","type":"monitor","status":"Running"}]}"#);
    write("later", r#"{"session_id":"later","background_tasks":[{"id":"1","type":"workflow","status":"pending"},{"id":"2","type":"shell"}]}"#);
    write("idler", r#"{"session_id":"idler","background_tasks":[{"id":"1","type":"teammate","status":"idle"},{"id":"2","type":"subagent","status":"completed"}]}"#);
    write("shell", r#"{"session_id":"shell","background_tasks":[{"id":"0","type":"shell","status":"running"}]}"#);
    write("plain", r#"{"session_id":"plain"}"#);
    std::fs::write(dir.0.join("agent.sh"), format!("cd {}\nwhile read event file; do {AGENT} hook $event <$file >/dev/null; done\n", dir.0.display())).unwrap();
    server.type_line(session, &format!("sh {}", dir.0.join("agent.sh").display()));

    let mut child = Command::new(AGENT).env("TCANVAS_TMUX_SOCKET", &server.socket).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let _stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let agent = Agent { child, events };
    let token = |s: &Server| s.tmux(&["display", "-p", "-t", session, "#{@tc_agent_turn_mark}"]);
    let ready = |file: &str| {
        let before = token(&server);
        server.type_line(session, &format!("Stop {file}"));
        agent.wait_status(session, &format!("Stop {file}: a wait for a message"), |i| {
            i.agent_session_id.as_deref() == Some(file) && i.status == TermStatus::WaitingInput && i.waiting_for == Some(WaitingFor::Message) && !i.background && i.message_to.is_some()
        });
        assert_ne!(token(&server), before, "Stop {file}: a new turn mark");
    };
    let background = |file: &str| {
        let before = token(&server);
        server.type_line(session, &format!("Stop {file}"));
        agent.wait_status(session, &format!("Stop {file}: in background"), |i| {
            i.agent_session_id.as_deref() == Some(file) && i.status == TermStatus::Running && i.background && i.waiting_for.is_none() && i.message_to.is_none()
        });
        assert_ne!(token(&server), before, "Stop {file}: a new turn mark");
        assert!(server.mark(session).starts_with("background "), "{}", server.mark(session));
    };
    server.type_line(session, "UserPromptSubmit work");
    agent.wait_status(session, "working", |i| i.agent_session_id.as_deref() == Some("work") && i.status == TermStatus::Running && !i.background);
    // Background, then the next turn end without a prompt in between: each payload says what is left.
    for left in ["turn", "idler", "shell", "plain"] {
        background("behind");
        ready(left);
    }
    // Two turn ends in background in a row: still background, each one counted.
    background("behind");
    background("later");
    // An idle notification while in background, then a question of that work, then the agent
    // woken by the end of the work.
    server.type_line(session, "Notification idle");
    agent.wait_status(session, "idle: still in background", |i| i.agent_session_id.as_deref() == Some("idle") && i.background && i.status == TermStatus::Running);
    server.type_line(session, "Notification ask");
    agent.wait_status(session, "a question of the work", |i| i.agent_session_id.as_deref() == Some("ask") && !i.background && i.waiting_for == Some(WaitingFor::Choice));
    server.type_line(session, "UserPromptSubmit work");
    agent.wait_status(session, "woken", |i| i.agent_session_id.as_deref() == Some("work") && i.status == TermStatus::Running && !i.background);
    ready("turn");
    // Back at the shell with a background mark left over: no agent, no background.
    background("behind");
    server.tmux(&["send-keys", "-t", session, "C-c"]);
    agent.wait_status(session, "the shell, without its agent", |i| i.status != TermStatus::Running && !i.background && i.waiting_for.is_none());
}

/// An agent in a terminal of its own inside the pane (`script`, then the agent): its status is
/// known, but the pane's foreground process is not the agent, so no message is ever offered.
#[test]
fn an_agent_in_a_terminal_inside_the_pane_keeps_its_status() {
    if !has("tmux") || !has("bash") || !has("script") {
        eprintln!("tmux, bash or script missing: test skipped");
        return;
    }
    let server = Server { socket: format!("tcanvas-agentpty-{}", std::process::id()) };
    let session = "tc_pty";
    server.tmux(&["-f", "/dev/null", "new-session", "-d", "-s", session, "-x", "100", "-y", "20", "bash --norc --noprofile -i"]);
    let dir = TempDir(std::env::temp_dir().join(format!("tcanvas-agentpty-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = |name: &str| dir.0.join(name).display().to_string();
    std::fs::write(path("turn"), r#"{"session_id":"inner","background_tasks":[]}"#).unwrap();
    std::fs::write(path("agent.sh"), format!("{AGENT} hook UserPromptSubmit <{0} >/dev/null; read x; {AGENT} hook Stop <{0} >/dev/null; read x\n", path("turn"))).unwrap();

    let mut child = Command::new(AGENT)
        .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
        .env("TCANVAS_TMUX_SOCKET", &server.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
        }
    });
    let agent = Agent { child, events };
    server.type_line(session, &format!("script -q -c 'bash --norc --noprofile -i' {}", path("typescript")));
    server.type_line(session, &format!("sh {}", path("agent.sh")));
    agent.wait_status(session, "working", |i| i.status == TermStatus::Running && i.agent_session_id.as_deref() == Some("inner"));
    server.type_line(session, "");
    agent.wait_status(session, "waiting", |i| {
        assert_ne!(i.waiting_for, Some(WaitingFor::Message));
        i.status == TermStatus::WaitingInput && i.agent_session_id.as_deref() == Some("inner") && i.waiting_for == Some(WaitingFor::Choice)
    });
    assert!(server.mark(session).starts_with("asking "), "{}", server.mark(session));
}
