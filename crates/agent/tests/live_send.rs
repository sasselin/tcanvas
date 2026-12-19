//! Live test: text sent through the real `tcanvas-agent` binary to sessions of a throwaway tmux
//! server, with bash (then zsh) in a scratch `HOME`. Skipped cleanly without tmux.
//!
//! Checks: a two-line text and Enter at a prompt with bracketed paste is one input; a pane in
//! copy mode gets the paste and stays in copy mode without Enter, and with Enter is left and gets
//! the text exactly once; `cat` gets the lines as typed lines; a dead pane is refused and the
//! server (every other session) survives; a pane showing a tmux screen is refused, and a paste
//! whose Enter would land in one is reported as pasted, not submitted; a missing session and a
//! session that is not the canvas's are refused, without leaving a buffer behind; an expired
//! request is never delivered; sends are ordered per session, and a busy session does not delay
//! another; a text of 300 KB arrives whole.
//!
//! `only_if_ready` (`a_message_reaches_only_an_agent_that_expects_one` and the next ones): stand-in
//! agents that mark their pane through the real hook get the text only while `ready`, checked
//! again between the paste and the Enter; a shell left by its agent never runs it.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, Problem};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");

/// A throwaway tmux server whose shells live in a scratch `HOME`, removed even on failure. It
/// reads no tmux configuration (`-f /dev/null`).
struct Server {
    socket: String,
    home: PathBuf,
    shell: String,
}

impl Server {
    fn new(name: &str, shell: &str) -> Self {
        let home = std::env::temp_dir().join(format!("tcanvas-live-send-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // One line per prompt, one file per pane (tc_a is %0): tells one input from several. A
        // stray end of input never closes bash.
        std::fs::write(home.join(".bashrc"), "PS1='$ '\nIGNOREEOF=9\nPROMPT_COMMAND='echo p >> ~/prompts$TMUX_PANE.txt'\n").unwrap();
        std::fs::write(home.join(".bash_profile"), ". ~/.bashrc\n").unwrap();
        std::fs::write(home.join(".zshrc"), "PS1='%% '\nprecmd() { echo p >> ~/prompts$TMUX_PANE.txt; }\n").unwrap();
        let server = Self { socket: format!("tcanvas-live-send-{name}-{}", std::process::id()), home, shell: shell.into() };
        for session in ["tc_a", "tc_b", "tc_c", "other"] {
            server.new_session(session, None);
        }
        server
    }

    fn new_session(&self, session: &str, command: Option<&str>) {
        let mut cmd = Command::new("tmux");
        cmd.args(["-f", "/dev/null", "-L", &self.socket, "new-session", "-d", "-s", session, "-x", "100", "-y", "30", "-c"]).arg(&self.home).env("HOME", &self.home).env("SHELL", &self.shell);
        cmd.args(command);
        assert!(cmd.status().unwrap().success());
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux").arg("-L").arg(&self.socket).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn alive(&self, session: &str) -> bool {
        Command::new("tmux").args(["-L", &self.socket, "has-session", "-t", &format!("={session}")]).output().unwrap().status.success()
    }

    fn mode(&self, session: &str) -> String {
        self.tmux(&["display-message", "-p", "-t", &format!("={session}:"), "#{pane_in_mode} #{pane_mode}"])
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }

    fn prompts(&self) -> usize {
        self.file("prompts%0.txt").lines().count()
    }

    /// Waits up to 15 s for `cond`.
    fn wait(&self, what: &str, cond: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !cond(self) {
            assert!(Instant::now() < deadline, "timed out: {what}\nscreen:\n{}", self.tmux(&["capture-pane", "-p", "-t", "=tc_a:"]));
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_file(&self, name: &str, want: &str) {
        self.wait(&format!("{name} = {want:?} (has {:?})", self.file(name)), |s| s.file(name) == want);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("tmux").args(["-L", &self.socket, "kill-server"]).output();
        let _ = Command::new("sh").args(["-c", &format!("rm -f \"${{TMUX_TMPDIR:-/tmp}}/tmux-$(id -u)/{}\"", self.socket)]).status();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// An answer: (request, problem, pasted).
type Answer = (u64, Option<Problem>, bool);

struct Agent {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<AgentEvent>,
}

impl Agent {
    fn spawn(socket: &str) -> Self {
        let mut child = Command::new(AGENT)
            .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
            .env("TCANVAS_TMUX_SOCKET", socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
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
        Agent { child, stdin, events }
    }

    fn send_limited(&mut self, id: u64, session: &str, text: &str, enter: bool, limit_ms: Option<u64>) {
        self.command(&AgentCmd::SendText { id, session: session.into(), text: text.into(), enter, limit_ms, only_if_ready: false, agent: None, bracketed: None });
    }

    fn command(&mut self, cmd: &AgentCmd) {
        self.stdin.write_all(protocol::encode(cmd).as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    /// A message (then Enter) for a coding agent only.
    fn message(&mut self, id: u64, session: &str, text: &str) -> (Option<Problem>, bool) {
        self.command(&AgentCmd::SendText { id, session: session.into(), text: text.into(), enter: true, limit_ms: None, only_if_ready: true, agent: None, bracketed: None });
        let (_, problem, pasted) = self.answers(&[id]).remove(0);
        (problem, pasted)
    }

    /// The same for the agent `key` names (`SessionInfo::message_to`), from an app whose client was
    /// asked for bracketed paste or not.
    fn message_to(&mut self, id: u64, session: &str, text: &str, key: Option<&str>, bracketed: Option<bool>) -> (Option<Problem>, bool) {
        self.command(&AgentCmd::SendText { id, session: session.into(), text: text.into(), enter: true, limit_ms: None, only_if_ready: true, agent: key.map(String::from), bracketed });
        let (_, problem, pasted) = self.answers(&[id]).remove(0);
        (problem, pasted)
    }

    /// The agent that expects a message in `session`, other than `not`.
    fn key_of(&self, session: &str, not: Option<&str>) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("an agent that expects a message") {
                AgentEvent::Session(info) if info.session == session && info.message_to.is_some() && info.message_to.as_deref() != not => return info.message_to.unwrap(),
                _ => {}
            }
        }
    }

    fn send(&mut self, id: u64, session: &str, text: &str, enter: bool) {
        self.send_limited(id, session, text, enter, None);
    }

    /// The answers to the given ids, in the order they came.
    fn answers(&self, ids: &[u64]) -> Vec<Answer> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut got = Vec::new();
        while got.len() < ids.len() {
            let left = deadline.checked_duration_since(Instant::now()).expect("answers in time");
            if let Ok(AgentEvent::TextSent { id, problem, pasted, .. }) = self.events.recv_timeout(left)
                && ids.contains(&id)
            {
                got.push((id, problem, pasted));
            }
        }
        got
    }

    fn answer(&mut self, id: u64, session: &str, text: &str, enter: bool) -> (Option<Problem>, bool) {
        self.send(id, session, text, enter);
        let (_, problem, pasted) = self.answers(&[id]).remove(0);
        (problem, pasted)
    }

    fn sent(&mut self, id: u64, session: &str, text: &str, enter: bool) -> Option<Problem> {
        let (problem, pasted) = self.answer(id, session, text, enter);
        assert!(!pasted || problem.is_none(), "{problem:?}");
        problem
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn shell_path(name: &str) -> Option<String> {
    ["/usr/bin/", "/bin/"].iter().map(|d| format!("{d}{name}")).find(|p| Path::new(p).exists())
}

#[test]
fn text_is_pasted_through_tmux() {
    if !Command::new("tmux").arg("-V").output().is_ok_and(|o| o.status.success()) {
        eprintln!("tmux missing: test skipped");
        return;
    }
    for name in ["bash", "zsh"] {
        let Some(shell) = shell_path(name) else {
            eprintln!("{name} missing: skipped");
            continue;
        };
        let server = Server::new(name, &shell);
        server.wait("first prompt", |s| s.prompts() >= 1);
        let mut agent = Agent::spawn(&server.socket);
        let hello = agent.events.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(hello, AgentEvent::Hello { send_text: true, .. }), "{hello:?}");
        let session = || "tc_a";

        // 1. Two lines and Enter at a prompt: one input (one new prompt), both lines run.
        let before = server.prompts();
        assert_eq!(agent.sent(1, session(), "echo one >> m.txt\r\necho two >> m.txt", true), None);
        server.wait_file("m.txt", "one\ntwo\n");
        server.wait("the next prompt", |s| s.prompts() > before);
        thread::sleep(Duration::from_millis(500));
        assert_eq!(server.prompts(), before + 1, "{name}: one input, not one per line");

        // 2. Scrolled up (copy mode). Without Enter: pasted, the user's scroll position kept.
        server.tmux(&["copy-mode", "-t", "=tc_a:"]);
        assert_eq!(server.mode("tc_a"), "1 copy-mode");
        assert_eq!(agent.sent(2, session(), "echo kept >> cm.txt", false), None);
        assert_eq!(server.mode("tc_a"), "1 copy-mode", "still scrolled up");
        // With Enter: copy mode left, the line submitted once.
        assert_eq!(agent.sent(3, session(), "; echo scrolled >> cm.txt", true), None);
        server.wait_file("cm.txt", "kept\nscrolled\n");
        assert_eq!(server.mode("tc_a"), "0");
        // vi keys in copy mode: still left, nothing taken as a copy-mode command.
        server.tmux(&["set", "-g", "mode-keys", "vi"]);
        server.tmux(&["copy-mode", "-t", "=tc_a:"]);
        assert_eq!(agent.sent(4, session(), "echo vi >> cm.txt", true), None);
        server.wait_file("cm.txt", "kept\nscrolled\nvi\n");

        // Several lines, scrolled up: one input all the same (tmux brackets no paste in copy mode).
        server.tmux(&["set", "-g", "mode-keys", "emacs"]);
        server.wait("the prompt", |s| s.prompts() > 0);
        thread::sleep(Duration::from_millis(300));
        let before = server.prompts();
        server.tmux(&["copy-mode", "-t", "=tc_a:"]);
        assert_eq!(agent.sent(40, session(), "echo 1 >> up.txt\necho 2 >> up.txt", true), None);
        server.wait_file("up.txt", "1\n2\n");
        server.wait("the next prompt", |s| s.prompts() > before);
        thread::sleep(Duration::from_millis(500));
        assert_eq!((server.prompts(), server.mode("tc_a")), (before + 1, "0".into()), "{name}: one input, not one per line");

        // 3. `cat` (no bracketed paste): each line once, as typed lines.
        let before = server.prompts();
        assert_eq!(agent.sent(5, session(), "cat > cat.txt", true), None);
        thread::sleep(Duration::from_millis(500));
        assert_eq!(agent.sent(6, session(), "line one\nline two", true), None);
        server.wait_file("cat.txt", "line one\nline two\n");
        server.tmux(&["send-keys", "-t", "=tc_a:", "C-c"]);
        server.wait("back at the prompt", |s| s.prompts() > before);

        // 4. A dead pane (its program exited, kept by `remain-on-exit`): refused before any
        //    paste, which would crash the whole server. Every other session lives on.
        server.tmux(&["set", "-g", "remain-on-exit", "on"]);
        server.new_session("tc_dead", Some("true"));
        server.wait("dead pane", |s| s.tmux(&["display-message", "-p", "-t", "=tc_dead:", "#{pane_dead}"]) == "1");
        assert_eq!(agent.sent(7, "tc_dead", "x", true), Some(Problem::PaneDead { session: "tc_dead".into() }));
        assert_eq!(agent.sent(8, "tc_dead", "", true), Some(Problem::PaneDead { session: "tc_dead".into() }), "nor an Enter");
        assert!(server.alive("tc_a") && server.alive("tc_dead"), "the server survives");
        assert_eq!(server.tmux(&["list-buffers"]), "", "no buffer left behind");

        // 5. A tmux screen other than copy mode: refused, nothing pasted, no key sent to it.
        server.tmux(&["clock-mode", "-t", "=tc_b:"]);
        assert_eq!(agent.sent(9, "tc_b", "echo clock >> clock.txt", true), Some(Problem::PaneBusy { session: "tc_b".into(), mode: "clock-mode".into() }));
        assert_eq!(server.mode("tc_b"), "1 clock-mode");
        // Copy mode over the clock: pasted (the shell has it), but leaving copy mode uncovers the
        // clock, which would take the Enter: pasted, not submitted.
        server.tmux(&["clock-mode", "-t", "=tc_c:"]);
        server.tmux(&["copy-mode", "-t", "=tc_c:"]);
        assert_eq!(agent.answer(10, "tc_c", "echo stacked >> stacked.txt", true), (Some(Problem::PaneBusy { session: "tc_c".into(), mode: "clock-mode".into() }), true));
        thread::sleep(Duration::from_millis(300));
        assert_eq!(server.file("stacked.txt"), "", "not submitted");
        assert_eq!(server.file("clock.txt"), "");

        // 6. Refused: a session that does not exist, one that is not the canvas's. No buffer left.
        assert_eq!(agent.sent(11, "tc_gone", "x", true), Some(Problem::SessionNotFound { session: "tc_gone".into() }));
        assert_eq!(agent.sent(12, "other", "x", true), Some(Problem::SessionNotFound { session: "other".into() }));
        assert_eq!(server.tmux(&["list-buffers"]), "", "no buffer left behind");

        // 7. Expired: never delivered, even when it waited behind other sends to its session.
        assert_eq!(agent.sent(13, session(), "echo late >> late.txt", true), None, "in time");
        agent.send_limited(14, session(), "echo now >> late.txt", true, Some(0));
        for k in 0..4u64 {
            agent.send(15 + k, session(), &format!("echo w{k} >> wait.txt"), true);
        }
        agent.send_limited(19, session(), "echo never >> late.txt", true, Some(300));
        let answers = agent.answers(&[14, 15, 16, 17, 18, 19]);
        assert_eq!(answers[0], (14, Some(Problem::Expired), false));
        assert_eq!(answers[5], (19, Some(Problem::Expired), false), "it waited past its limit: {answers:?}");
        server.wait_file("wait.txt", "w0\nw1\nw2\nw3\n");
        thread::sleep(Duration::from_millis(500));
        assert_eq!(server.file("late.txt"), "late\n", "never pasted");

        // 8. Ordered per session; a session busy with its sends (250 ms before each Enter) does
        //    not delay another one (here missing: answered at once).
        for k in 0..4u64 {
            agent.send(20 + k, "tc_a", &format!("echo a{k} >> row.txt"), true);
        }
        agent.send(30, "tc_b2", "x", false);
        let answers = agent.answers(&[20, 21, 22, 23, 30]);
        let order: Vec<u64> = answers.iter().map(|(id, ..)| *id).collect();
        let pos = |id| order.iter().position(|o| *o == id).unwrap();
        assert!(pos(30) < pos(21), "the other session was not kept waiting: {order:?}");
        assert!(pos(20) < pos(21) && pos(21) < pos(22) && pos(22) < pos(23), "{order:?}");
        server.wait_file("row.txt", "a0\na1\na2\na3\n");
        assert_eq!(server.tmux(&["list-buffers"]), "");

        // 9. 300 KB in one command line, through bracketed paste: whole.
        let long = "x".repeat(300_000);
        assert_eq!(agent.sent(31, session(), &format!("X={long}; echo ${{#X}} > len.txt"), true), None);
        server.wait_file("len.txt", "300000\n");
        assert!(server.alive("tc_dead"), "still the same server");
    }
}

fn has_tmux() -> bool {
    let has = Command::new("tmux").arg("-V").output().is_ok_and(|o| o.status.success());
    if !has {
        eprintln!("tmux missing: test skipped");
    }
    has
}

const READY: &str = "Stop <turn.json";

impl Server {
    /// A bash server whose first prompt is there, with hook payloads in the home.
    fn bash(name: &str) -> Option<Self> {
        let shell = shell_path("bash").filter(|_| has_tmux())?;
        let server = Server::new(name, &shell);
        std::fs::write(server.home.join("turn.json"), r#"{"session_id":"s","background_tasks":[]}"#).unwrap();
        std::fs::write(server.home.join("ask.json"), r#"{"notification_type":"permission_prompt"}"#).unwrap();
        server.wait("first prompt", |s| s.prompts() >= 1);
        Some(server)
    }

    fn type_line(&self, session: &str, line: &str) {
        self.tmux(&["send-keys", "-t", &format!("={session}:"), "-l", line]);
        self.tmux(&["send-keys", "-t", &format!("={session}:"), "Enter"]);
    }

    fn mark(&self, session: &str) -> String {
        self.tmux(&["display-message", "-p", "-t", &format!("={session}:"), "#{@tc_agent}"])
    }

    /// A stand-in agent in `session`: runs `hook <hook>`, then writes each line it is sent to `out`.
    fn stand_in(&self, session: &str, hook: &str, out: &str) {
        self.type_line(session, &format!("sh -c '{AGENT} hook {hook} >/dev/null; echo up > {out}; cat >> {out}'"));
        self.wait(out, |s| s.file(out) == "up\n");
    }

    /// What a stand-in got: its input ends first, so that text without an Enter shows too.
    fn got(&self, session: &str, out: &str) -> String {
        for _ in 0..2 {
            self.tmux(&["send-keys", "-t", &format!("={session}:"), "C-d"]);
        }
        self.wait("the stand-in ends", |s| s.tmux(&["display-message", "-p", "-t", &format!("={session}:"), "#{pane_current_command}"]) == "bash");
        self.file(out)
    }

    /// A second pane in the window of `session`, with a shell; the first one stays active.
    fn split(&self, session: &str) {
        self.tmux(&["split-window", "-d", "-t", &format!("={session}:"), "-c", self.home.to_str().unwrap(), "-e", &format!("HOME={}", self.home.display())]);
    }

    fn select(&self, session: &str, pane: usize) {
        self.tmux(&["select-pane", "-t", &format!("={session}:.{pane}")]);
    }

    /// Runs `command` in the server right after the agent looked at the pane: after its check,
    /// before the command that acts.
    fn after_check(&self, command: &str) {
        self.tmux(&["set-hook", "-g", "after-display-message", command]);
    }

    /// Runs `command` in the server right after the next pastes, before anything else.
    fn after_paste(&self, command: &str) {
        self.tmux(&["set-hook", "-g", "after-paste-buffer", command]);
    }
}

#[test]
fn a_message_reaches_only_an_agent_that_expects_one() {
    let Some(server) = Server::bash("ready") else { return };
    let mut agent = Agent::spawn(&server.socket);
    let refused = (Some(Problem::NotReady), false);

    // Expecting a message: the text and one Enter, also when its pane is scrolled up.
    server.stand_in("tc_a", READY, "ready.txt");
    assert!(server.mark("tc_a").starts_with("ready "), "{}", server.mark("tc_a"));
    assert_eq!(agent.message(1, "tc_a", "go on"), (None, false));
    server.wait_file("ready.txt", "up\ngo on\n");
    server.tmux(&["copy-mode", "-t", "=tc_a:"]);
    assert_eq!(agent.message(2, "tc_a", "and on"), (None, false));
    server.wait_file("ready.txt", "up\ngo on\nand on\n");
    assert_eq!(server.got("tc_a", "ready.txt"), "up\ngo on\nand on\n");

    // A question, a turn going on, the old word: nothing.
    for (k, (hook, word)) in
        [("PermissionRequest <turn.json", "asking"), ("Notification <ask.json", "asking"), ("Notification </dev/null", "asking"), ("UserPromptSubmit <turn.json", "working")].into_iter().enumerate()
    {
        let out = format!("no{k}.txt");
        server.stand_in("tc_b", hook, &out);
        assert!(server.mark("tc_b").starts_with(&format!("{word} ")), "{hook}: {}", server.mark("tc_b"));
        assert_eq!(agent.message(10 + k as u64, "tc_b", "yes"), refused, "{hook}");
        assert_eq!(server.got("tc_b", &out), "up\n", "{hook}");
    }
    server.stand_in("tc_b", READY, "old.txt");
    let old = server.mark("tc_b").replace("ready", "waiting");
    server.tmux(&["set", "-p", "-t", "=tc_b:", "@tc_agent", &old]);
    assert_eq!(agent.message(20, "tc_b", "yes"), refused);
    assert_eq!(server.got("tc_b", "old.txt"), "up\n");

    // No mark: a program, then a shell.
    server.type_line("tc_c", "echo up > plain.txt; cat >> plain.txt");
    server.wait_file("plain.txt", "up\n");
    assert_eq!(agent.message(21, "tc_c", "yes"), refused);
    assert_eq!(server.got("tc_c", "plain.txt"), "up\n");
    assert_eq!(agent.message(22, "tc_c", "echo ran > ran.txt"), refused);
    assert_eq!(agent.message(23, "tc_gone", "x"), (Some(Problem::SessionNotFound { session: "tc_gone".into() }), false));

    assert_eq!(server.tmux(&["list-buffers"]), "", "no buffer left behind");
    // Other texts still go wherever they are sent.
    assert_eq!(agent.sent(24, "tc_c", "echo plain > ran.txt", true), None);
    server.wait_file("ran.txt", "plain\n");
}

#[test]
fn an_agent_that_asks_between_the_paste_and_the_enter_gets_no_enter() {
    let Some(server) = Server::bash("asks") else { return };
    let mut agent = Agent::spawn(&server.socket);
    server.stand_in("tc_a", READY, "asks.txt");
    server.after_paste(&format!("set -p -t '=tc_a:' @tc_agent '{}'", server.mark("tc_a").replace("ready", "asking")));
    assert_eq!(agent.message(1, "tc_a", "yes"), (Some(Problem::NotReady), true));
    assert!(server.mark("tc_a").starts_with("asking "));
    assert_eq!(server.got("tc_a", "asks.txt"), "up\nyes", "typed in, not submitted");
}

#[test]
fn a_shell_never_gets_the_message_of_an_agent_that_quit() {
    let Some(server) = Server::bash("quits") else { return };
    let mut agent = Agent::spawn(&server.socket);
    let refused = (Some(Problem::NotReady), false);

    // Quit, its mark left behind.
    server.stand_in("tc_a", READY, "a.txt");
    server.got("tc_a", "a.txt");
    assert!(server.mark("tc_a").starts_with("ready "), "left behind");
    assert_eq!(agent.message(1, "tc_a", "echo ran >> ran.txt"), refused);
    // Another program in front now.
    server.type_line("tc_a", "echo up > other.txt; cat >> other.txt");
    server.wait_file("other.txt", "up\n");
    assert_eq!(agent.message(2, "tc_a", "echo ran >> ran.txt"), refused);
    assert_eq!(server.got("tc_a", "other.txt"), "up\n");

    // Started from a shell inside the pane's shell, which is in the foreground again.
    server.type_line("tc_b", "bash");
    server.wait("the inner shell", |s| s.file("prompts%1.txt").lines().count() >= 2);
    server.stand_in("tc_b", READY, "b.txt");
    assert_eq!(agent.message(3, "tc_b", "hello"), (None, false));
    server.wait_file("b.txt", "up\nhello\n");
    server.got("tc_b", "b.txt");
    assert!(server.mark("tc_b").starts_with("ready "), "left behind");
    assert_eq!(agent.message(4, "tc_b", "echo ran >> ran.txt"), refused);

    // Killed between the paste and the Enter.
    server.stand_in("tc_c", READY, "c.txt");
    let pid = server.mark("tc_c").trim_start_matches("ready ").split(',').next_back().unwrap().to_string();
    let prompts = server.file("prompts%2.txt").lines().count();
    server.after_paste(&format!("run-shell 'pkill -KILL -P {pid}; kill -KILL {pid}; sleep 0.1'"));
    assert_eq!(agent.message(5, "tc_c", "echo ran >> ran.txt"), (Some(Problem::NotReady), true));
    server.wait("the shell is back", |s| s.file("prompts%2.txt").lines().count() == prompts + 1);

    // A line run by each shell shows that nothing ran before it.
    for (k, session) in ["tc_a", "tc_b"].into_iter().enumerate() {
        server.type_line(session, &format!("echo end{k} >> ran.txt"));
        server.wait(session, |s| s.file("ran.txt").contains(&format!("end{k}\n")));
    }
    assert_eq!(server.file("ran.txt"), "end0\nend1\n");
    assert_eq!(server.tmux(&["list-buffers"]), "", "no buffer left behind");
}

/// `tc_a` with two panes, a ready stand-in in each (writing to `0.txt` and `1.txt`), the first
/// one active.
fn two_ready_panes(server: &Server) {
    server.split("tc_a");
    server.wait("the second pane's prompt", |s| s.file("prompts%4.txt").lines().count() >= 1);
    for pane in [1, 0] {
        server.select("tc_a", pane);
        server.stand_in("tc_a", READY, &format!("{pane}.txt"));
    }
}

/// Ends what both stand-ins are typing: what they got.
fn both_got(server: &Server) -> [String; 2] {
    [0, 1].map(|pane| {
        server.select("tc_a", pane);
        server.got("tc_a", &format!("{pane}.txt"))
    })
}

#[test]
fn synchronized_panes_get_no_message() {
    let Some(server) = Server::bash("sync") else { return };
    let mut agent = Agent::spawn(&server.socket);
    two_ready_panes(&server);
    server.tmux(&["set", "-w", "-t", "=tc_a:", "synchronize-panes", "on"]);
    assert_eq!(agent.message(1, "tc_a", "yes"), (Some(Problem::NotReady), false));
    // Turned on between the paste and the Enter.
    server.tmux(&["set", "-w", "-t", "=tc_a:", "synchronize-panes", "off"]);
    server.after_paste("set -w -t '=tc_a:' synchronize-panes on");
    assert_eq!(agent.message(2, "tc_a", "draft"), (Some(Problem::NotReady), true));
    server.tmux(&["set", "-w", "-t", "=tc_a:", "synchronize-panes", "off"]);
    assert_eq!(both_got(&server), ["up\ndraft", "up\n"]);
}

#[test]
fn the_enter_goes_only_to_the_pane_that_got_the_paste() {
    let Some(server) = Server::bash("switch") else { return };
    let mut agent = Agent::spawn(&server.socket);
    two_ready_panes(&server);
    server.tmux(&["send-keys", "-t", "=tc_a:.1", "-l", "its own draft"]);
    server.after_paste("select-pane -t '=tc_a:.1'");
    assert_eq!(agent.message(1, "tc_a", "go on"), (Some(Problem::NotReady), true));
    assert_eq!(both_got(&server), ["up\ngo on", "up\nits own draft"], "nothing submitted");
}

/// The check found the first pane ready; the second one, ready too, with the same program, is
/// active once tmux acts.
#[test]
fn the_command_acts_only_on_the_pane_that_was_checked() {
    let Some(server) = Server::bash("pane") else { return };
    let mut agent = Agent::spawn(&server.socket);
    two_ready_panes(&server);
    server.after_check("select-pane -t '=tc_a:.1'");
    assert_eq!(agent.message(1, "tc_a", "yes"), (Some(Problem::NotReady), false));
    server.tmux(&["set-hook", "-gu", "after-display-message"]);
    assert_eq!(both_got(&server), ["up\n", "up\n"]);
    assert_eq!(server.tmux(&["list-buffers"]), "", "no buffer left behind");
}

/// The program in front is another one once tmux acts. Here the same process runs another
/// program (`exec`): its pid and the mark say nothing of it, only the name does.
#[test]
fn the_command_acts_only_on_the_program_that_was_checked() {
    let Some(server) = Server::bash("program") else { return };
    let mut agent = Agent::spawn(&server.socket);
    server.type_line("tc_a", &format!("sh -c '{AGENT} hook {READY} >/dev/null; echo up > p.txt; while [ ! -e go ]; do sleep 0.02; done; exec cat >> p.txt'"));
    server.wait_file("p.txt", "up\n");
    let pid = server.mark("tc_a").trim_start_matches("ready ").split(',').next_back().unwrap().to_string();
    let home = server.home.display();
    server.after_check(&format!("run-shell 'touch {home}/go; for i in 1 2 3 4 5 6 7 8 9; do grep -q cat /proc/{pid}/comm && break; sleep 0.1; done'"));
    assert_eq!(agent.message(1, "tc_a", "yes"), (Some(Problem::NotReady), false));
    server.tmux(&["set-hook", "-gu", "after-display-message"]);
    assert_eq!(std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim(), "cat", "the program did change");
    assert_eq!(server.got("tc_a", "p.txt"), "up\n");
}

/// Another agent of the same session, ready too, gets nothing of a message for the first one: in
/// another pane, then after a new conversation in the same process.
#[test]
fn a_message_goes_only_to_the_agent_it_is_for() {
    let Some(server) = Server::bash("which") else { return };
    let mut agent = Agent::spawn(&server.socket);
    two_ready_panes(&server);
    let first = agent.key_of("tc_a", None);
    server.select("tc_a", 1);
    let second = agent.key_of("tc_a", Some(&first));
    let refused = (Some(Problem::NotReady), false);
    assert_eq!(agent.message_to(1, "tc_a", "for the first", Some(&first), None), refused);
    assert_eq!(agent.message_to(2, "tc_a", "for the second", Some(&second), None), (None, false));
    server.wait_file("1.txt", "up\nfor the second\n");
    // A new conversation, before the paste, then between the paste and the Enter.
    let option = |id: &str| {
        let mark = server.mark("tc_a");
        format!("set -p -t '=tc_a:' @tc_agent_session '{} {id}'", mark.trim_start_matches("ready "))
    };
    let set = |line: &str| server.tmux(&["if-shell", "-F", "1", line]);
    let old = server.tmux(&["display-message", "-p", "-t", "=tc_a:", "#{@tc_agent_session}"]);
    set(&option("6e6577"));
    assert_eq!(agent.message_to(3, "tc_a", "late", Some(&second), None), refused);
    set(&format!("set -p -t '=tc_a:' @tc_agent_session '{old}'"));
    server.after_paste(&option("6e6577"));
    assert_eq!(agent.message_to(4, "tc_a", "half", Some(&second), None), (Some(Problem::NotReady), true));
    assert_eq!(both_got(&server), ["up\n", "up\nfor the second\nhalf"]);
}

/// The minor version of tmux 3, for what each one can tell.
fn tmux_minor() -> u32 {
    let out = Command::new("tmux").arg("-V").output().unwrap();
    let version = String::from_utf8_lossy(&out.stdout).trim().trim_start_matches("tmux 3.").to_string();
    version.chars().take_while(char::is_ascii_digit).collect::<String>().parse().expect("tmux 3.x")
}

/// Several lines go only where they arrive as one paste; one line goes anyway.
#[test]
fn several_lines_go_only_where_they_arrive_as_one_message() {
    let Some(server) = Server::bash("lines") else { return };
    let mut agent = Agent::spawn(&server.socket);
    let refused = |known| (Some(Problem::SeveralLines { known }), false);
    // What the pane's program asked for, and what the app's client would have been asked.
    for (k, asked) in [true, false].into_iter().enumerate() {
        let (session, out) = (["tc_a", "tc_b"][k], format!("lines{k}.txt"));
        let mode = if asked { "printf \"\\033[?2004h\"; " } else { "printf \"\\033[?2004l\"; " };
        server.type_line(session, &format!("sh -c '{mode}{AGENT} hook {READY} >/dev/null; echo up > {out}; cat >> {out}'"));
        server.wait_file(&out, "up\n");
        let id = 10 * k as u64;
        let (two, pasted) = ("one\ntwo", "\x1b[200~one\ntwo\x1b[201~\n");
        let mut want = String::from("up\n");
        match tmux_minor() {
            ..=3 => {
                assert_eq!(agent.message_to(id, session, two, None, None), refused(false), "the app does not say");
                let sent = agent.message_to(id + 1, session, two, None, Some(asked));
                assert_eq!(sent, if asked { (None, false) } else { refused(true) });
                want += if asked { pasted } else { "" };
            }
            4..=6 => assert_eq!(agent.message_to(id, session, two, None, Some(true)), refused(false)),
            _ => {
                // Whatever the app's client was asked: it always is.
                let sent = agent.message_to(id, session, two, None, Some(true));
                assert_eq!(sent, if asked { (None, false) } else { refused(true) });
                want += if asked { pasted } else { "" };
            }
        }
        // Scrolled up: copy mode hides what the program asked for. It is left first; up to 3.3, the app
        // then looks again.
        server.tmux(&["copy-mode", "-t", &format!("={session}:")]);
        let scrolled = agent.message_to(id + 3, session, two, None, Some(false));
        match tmux_minor() {
            ..=3 => {
                assert_eq!((scrolled, server.mode(session).as_str()), ((Some(Problem::ScrolledUp), false), "0"));
                assert_eq!(agent.message_to(id + 4, session, two, None, Some(asked)), if asked { (None, false) } else { refused(true) });
                want += if asked { pasted } else { "" };
            }
            4..=6 => assert_eq!((scrolled, server.mode(session).as_str()), (refused(false), "1 copy-mode"), "nothing to look at: left as it is"),
            _ => {
                assert_eq!(scrolled, if asked { (None, false) } else { refused(true) });
                want += if asked { pasted } else { "" };
            }
        }
        assert_eq!(agent.message_to(id + 2, session, "three", None, None), (None, false));
        // (Still scrolled up there, where tmux brackets no paste.)
        let bracketed = asked && !(4..=6).contains(&tmux_minor());
        want += if bracketed { "\x1b[200~three\x1b[201~\n" } else { "three\n" };
        server.wait_file(&out, &want);
        // Scrolled up right after the check: not pasted line by line.
        if asked && !(4..=6).contains(&tmux_minor()) {
            server.after_check(&format!("copy-mode -t '={session}:'"));
            assert_eq!(agent.message_to(id + 6, session, two, None, Some(true)), (Some(Problem::NotReady), false));
            server.tmux(&["set-hook", "-gu", "after-display-message"]);
            server.tmux(&["send-keys", "-t", &format!("={session}:"), "-X", "cancel"]);
            assert_eq!(server.file(&out), want);
        }
        // Another tmux screen takes the keys: said as such.
        server.tmux(&["clock-mode", "-t", &format!("={session}:")]);
        let clock = agent.message_to(id + 5, session, two, None, Some(asked));
        let busy = (Some(Problem::PaneBusy { session: session.into(), mode: "clock-mode".into() }), false);
        assert_eq!(clock, if (4..=6).contains(&tmux_minor()) { refused(false) } else { busy });
    }
    assert_eq!(server.tmux(&["list-buffers"]), "", "no buffer left behind");
}
