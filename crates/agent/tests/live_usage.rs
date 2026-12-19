//! Token usage against a real throwaway tmux server, in a scratch home (`HOME` and
//! `TCANVAS_TEST_HOME`): a fake Claude Code whose hook names its transcript, and a fake Codex whose
//! `PostModelRequest` hook records its requests, are reported as `Usage`, and today's totals as
//! `UsageToday`, again after the agent restarts.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use protocol::{AgentEvent, SessionUsage, UsageSource};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");

struct Server {
    socket: String,
    home: PathBuf,
}

impl Server {
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux").arg("-f").arg("/dev/null").arg("-L").arg(&self.socket).args(args).env("HOME", &self.home).env("TCANVAS_TEST_HOME", &self.home).output().unwrap();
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
    events: Receiver<AgentEvent>,
    /// Events received while waiting for others, looked at first by the next waits.
    backlog: std::cell::RefCell<Vec<AgentEvent>>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Agent {
    fn start(server: &Server) -> Agent {
        let mut child = Command::new(AGENT)
            .env("TCANVAS_TMUX_SOCKET", &server.socket)
            .env("HOME", &server.home)
            .env("TCANVAS_TEST_HOME", &server.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = mpsc::channel();
        thread::spawn(move || {
            let _stdin = stdin;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
            }
        });
        Agent { child, events, backlog: Default::default() }
    }

    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&AgentEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(20);
        let backlog = std::mem::take(&mut *self.backlog.borrow_mut());
        let mut found = None;
        for ev in backlog {
            match found.is_none().then(|| pick(&ev)).flatten() {
                Some(v) => found = Some(v),
                None => self.backlog.borrow_mut().push(ev),
            }
        }
        if let Some(v) = found {
            return v;
        }
        let mut seen = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(ev) => match pick(&ev) {
                    Some(v) => {
                        self.backlog.borrow_mut().extend(seen);
                        return v;
                    }
                    None => seen.push(ev),
                },
                Err(_) => break,
            }
        }
        let seen: Vec<&AgentEvent> = seen.iter().filter(|e| !matches!(e, AgentEvent::Session(_))).collect();
        panic!("expected: {what}\nreceived (statuses left out): {seen:#?}");
    }

    fn usage(&self, session: &str, what: &str, pred: impl Fn(&SessionUsage) -> bool) -> SessionUsage {
        self.wait(what, |ev| match ev {
            AgentEvent::Usage(u) if u.session == session && pred(u) => Some(u.as_ref().clone()),
            _ => None,
        })
    }
}

fn has(bin: &str) -> bool {
    Command::new(bin).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn now_iso() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    // Civil date from days (UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let s = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

fn answer(id: &str, input: u64) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"model":"claude-opus-5-5","id":"{id}","usage":{{"input_tokens":{input},"output_tokens":20,"cache_read_input_tokens":300,"cache_creation_input_tokens":40}}}},"timestamp":"{}"}}"#,
        now_iso()
    )
}

fn append(path: &Path, line: &str) {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    writeln!(f, "{line}").unwrap();
}

/// A script named like the agent (so the status loop recognizes it), running its hooks with the
/// payloads given, then waiting.
fn fake_agent(home: &Path, name: &str, hooks: &[(&str, serde_json::Value)]) -> PathBuf {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut script = String::from("#!/bin/sh\n");
    for (i, (event, payload)) in hooks.iter().enumerate() {
        let file = bin.join(format!("{name}-{i}.json"));
        std::fs::write(&file, payload.to_string()).unwrap();
        script.push_str(&format!("'{AGENT}' hook {event} <'{}' >/dev/null\n", file.display()));
    }
    script.push_str("sleep 60\n");
    let path = bin.join(name);
    std::fs::write(&path, script).unwrap();
    path
}

#[test]
fn coding_agents_tokens_are_reported_per_session_and_for_the_day() {
    if !has("tmux") || !has("bash") {
        eprintln!("tmux or bash missing: test skipped");
        return;
    }
    let home = std::env::temp_dir().join(format!("tcanvas-usage-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // The name contains "tcanvas": the hooks only act inside a tcanvas server.
    let server = Server { socket: format!("tcanvas-usage-{}", std::process::id()), home: home.clone() };
    for session in ["tc_claude", "tc_codex"] {
        server.tmux(&["new-session", "-d", "-s", session, "-x", "100", "-y", "20", "-c", home.to_str().unwrap(), "bash --norc --noprofile -i"]);
    }
    thread::sleep(Duration::from_millis(300));

    let transcript = home.join("projects").join("c-live.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    append(&transcript, &answer("m1", 5));
    let claude = fake_agent(&home, "claude", &[("UserPromptSubmit", serde_json::json!({"session_id": "c-live", "transcript_path": transcript, "prompt": "go"}))]);
    let token_usage = serde_json::json!({"input_tokens": 1000, "cached_input_tokens": 800, "output_tokens": 50});
    let codex = fake_agent(
        &home,
        "codex",
        &[
            ("UserPromptSubmit", serde_json::json!({"session_id": "x-live", "prompt": "fix it"})),
            ("PostModelRequest", serde_json::json!({"session_id": "x-live", "model": "gpt-5-codex", "cwd": home, "status": "completed", "token_usage": token_usage})),
        ],
    );

    let agent = Agent::start(&server);
    agent.wait("Hello with usage", |ev| matches!(ev, AgentEvent::Hello { usage: true, .. }).then_some(()));
    server.type_line("tc_claude", &format!("sh {}", claude.display()));
    server.type_line("tc_codex", &format!("sh {}", codex.display()));

    let u = agent.usage("tc_claude", "the transcript's first answer", |u| !u.conversation.is_empty());
    assert_eq!((u.source, u.agent_session.as_str(), u.model.as_deref()), (UsageSource::ClaudeCode, "c-live", Some("claude-opus-5-5")));
    assert_eq!(protocol::usage::sum_tokens(&u.conversation).input, 5);

    // A new answer: only it is read, and sent as recent.
    append(&transcript, &answer("m2", 7));
    let u = agent.usage("tc_claude", "the second answer", |u| protocol::usage::sum_tokens(&u.conversation).input == 12);
    assert!(u.recent.iter().any(|r| r.tokens.input == 7), "{:?}", u.recent);
    assert!(u.task.is_some(), "the prompt's time is known");

    let u = agent.usage("tc_codex", "the Codex request", |u| !u.conversation.is_empty());
    assert_eq!((u.source, u.model.as_deref()), (UsageSource::Codex, Some("gpt-5-codex")));
    assert_eq!(protocol::usage::sum_tokens(&u.conversation), protocol::Tokens { input: 200, output: 50, cache_read: 800, cache_write: 0 });
    let codex_file = home.join(".local/state/tcanvas/usage/codex");
    assert!(std::fs::read_dir(&codex_file).unwrap().count() == 1, "one file for the pane");
    drop(agent);

    // The agent restarts with both terminals closed: today's totals are read again.
    for session in ["tc_claude", "tc_codex"] {
        server.tmux(&["kill-session", "-t", session]);
    }
    server.tmux(&["new-session", "-d", "-s", "tc_keep", "bash --norc --noprofile -i"]);
    let agent = Agent::start(&server);
    let day = agent.wait("today's totals after a restart", |ev| match ev {
        AgentEvent::UsageToday { sessions, .. } if sessions.len() == 2 => Some(sessions.clone()),
        _ => None,
    });
    let claude_day = day.iter().find(|d| d.session == "tc_claude").expect("the closed Claude terminal");
    assert_eq!(protocol::usage::sum_tokens(&claude_day.tokens).input, 12);
    let codex_day = day.iter().find(|d| d.session == "tc_codex").expect("the closed Codex terminal");
    assert_eq!(protocol::usage::sum_tokens(&codex_day.tokens).cache_read, 800);
}
