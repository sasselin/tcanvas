//! The dispatcher end to end: a real `tcanvas-agent serve` fed the app's projects, the real
//! `tcanvas-agent projects`, `task --project` and `task start` commands, a throwaway git
//! repository and a scratch home (`HOME` and `TCANVAS_TEST_HOME`): nothing is read from or written
//! to the real home. tmux runs on a throwaway socket only. Skipped cleanly without git (or tmux,
//! for the session test).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, ProjectEntry, StartRefusal, StartTaskOutcome};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");
const GIT_ENV: [(&str, &str); 2] = [("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")];

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tcanvas-dispatch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(std::fs::canonicalize(&dir).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn has(bin: &str) -> bool {
    Command::new(bin).arg("-V").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"]).args(args).envs(GIT_ENV).output().unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// A scratch home, a repository with one commit, and a `serve` agent on a tmux socket of its own.
struct World {
    tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
    socket: String,
}

impl World {
    fn new(name: &str) -> Option<Self> {
        if !has("git") {
            eprintln!("git missing: test skipped");
            return None;
        }
        let tmp = TempDir::new(name);
        let home = tmp.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let repo = tmp.0.join("shop");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "shop").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let socket = format!("tcanvas-dispatch-test-{name}-{}", std::process::id());
        Some(World { tmp, home, repo, socket })
    }

    fn env(&self, c: &mut Command) {
        c.env("HOME", &self.home).env("TCANVAS_TEST_HOME", &self.home).env("TCANVAS_TMUX_SOCKET", &self.socket).envs(GIT_ENV).env_remove("TMUX").env_remove("TMUX_PANE");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(AGENT);
        c.args(args).current_dir(&self.tmp.0).stdin(Stdio::null());
        self.env(&mut c);
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn serve(&self) -> Serve {
        let mut c = Command::new(AGENT);
        self.env(&mut c);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(protocol::decode(&line).expect("valid JSON line"));
            }
        });
        let mut s = Serve { child, stdin: Some(stdin), events, backlog: Vec::new() };
        s.wait("Hello with the dispatcher", |ev| matches!(ev, AgentEvent::Hello { dispatch: true, .. }));
        s
    }

    fn spool(&self) -> PathBuf {
        self.home.join(".local/share/tcanvas/requests")
    }

    fn projects(&self) -> Vec<ProjectEntry> {
        vec![
            ProjectEntry { id: "p1".into(), name: "Shop".into(), folders: vec![self.tmp.0.join("gone").display().to_string(), self.repo.display().to_string()] },
            ProjectEntry { id: "p2".into(), name: "Blog".into(), folders: vec![self.tmp.0.join("blog").display().to_string()] },
        ]
    }

    /// Sends the projects and waits until `serve` watches the spool.
    fn share(&self, serve: &mut Serve) {
        serve.send(&AgentCmd::SetProjects { projects: self.projects() });
        wait_for("serve watching the spool", || {
            let out = self.run(&["projects"]);
            out.status.success() && !text(&out.stderr).contains("not running")
        });
    }

    /// Adds a todo task to the shop through `--project`: its reference.
    fn add(&self, title: &str) -> String {
        let out = self.run(&["task", "add", title, "--project", "shop", "--status", "todo"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().trim_start_matches('#').to_string()
    }
}

struct Serve {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<AgentEvent>,
    backlog: Vec<AgentEvent>,
}

impl Serve {
    fn send(&mut self, cmd: &AgentCmd) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(protocol::encode(cmd).as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    fn wait(&mut self, what: &str, pred: impl Fn(&AgentEvent) -> bool) -> AgentEvent {
        if let Some(i) = self.backlog.iter().position(&pred) {
            return self.backlog.remove(i);
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return ev,
                Ok(ev) => self.backlog.push(ev),
                Err(_) => break,
            }
        }
        panic!("expected: {what}\nreceived: {:#?}", self.backlog);
    }

    /// The next start request: (id, project, task, requested_by).
    fn request(&mut self) -> (String, String, String, Option<String>) {
        match self.wait("a start request", |ev| matches!(ev, AgentEvent::StartTaskRequest { .. })) {
            AgentEvent::StartTaskRequest { id, project, task, requested_by } => (id, project, task, requested_by),
            _ => unreachable!(),
        }
    }

    fn no_request(&mut self) {
        let until = Instant::now() + Duration::from_millis(1500);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            let Ok(ev) = self.events.recv_timeout(left) else { break };
            assert!(!matches!(ev, AgentEvent::StartTaskRequest { .. }), "no request expected: {ev:?}");
            self.backlog.push(ev);
        }
        assert!(!self.backlog.iter().any(|ev| matches!(ev, AgentEvent::StartTaskRequest { .. })));
    }

    /// Closes its input (the app quits) and waits for it to end.
    fn stop(&mut self) {
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "serve did not stop");
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn projects_task_project_and_starts_through_the_app() {
    let Some(w) = World::new("flow") else { return };
    // Before the app ever shared its projects.
    let out = w.run(&["projects"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("the tcanvas app must be running"), "{}", text(&out.stderr));
    let out = w.run(&["task", "list", "--project", "shop"]);
    assert_eq!(out.status.code(), Some(1));

    let mut serve = w.serve();
    w.share(&mut serve);
    let file = w.home.join(".local/share/tcanvas/projects.json");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

    let out = w.run(&["projects"]);
    assert!(out.status.success());
    assert_eq!(text(&out.stdout), format!("Shop  (id p1)\n  {}/gone\n  {}\nBlog  (id p2)\n  {}/blog\n", w.tmp.0.display(), w.repo.display(), w.tmp.0.display()));
    let json: Vec<ProjectEntry> = serde_json::from_slice(&w.run(&["projects", "--json"]).stdout).unwrap();
    assert_eq!(json, w.projects());

    // Task commands on another project's list, from a folder outside it.
    let first = w.add("Fix the invoice total");
    let out = w.run(&["task", "list", "--project", &w.repo.join("README.md").display().to_string()]);
    assert!(text(&out.stdout).contains("Fix the invoice total"), "a path inside the project: {}", text(&out.stdout));
    let out = w.run(&["task", "show", &first, "--project=p1", "--json"]);
    assert!(out.status.success() && text(&out.stdout).contains("\"status\":\"todo\""), "{}", text(&out.stdout));
    let out = Command::new(AGENT).args(["task", "list", "--json"]).current_dir(&w.repo).env("HOME", &w.home).env("TCANVAS_TEST_HOME", &w.home).envs(GIT_ENV).env_remove("TMUX").output().unwrap();
    assert!(text(&out.stdout).contains("Fix the invoice total"), "the same list as in its folder");
    let out = w.run(&["task", "list", "--project", "nothing"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("Shop (id p1)") && text(&out.stderr).contains("Blog (id p2)"), "the candidates: {}", text(&out.stderr));
    let out = w.run(&["task", "list", "--project", "blog"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("None of the folders"), "{}", text(&out.stderr));

    // A start, answered by the app.
    let cli = w.command(&["task", "start", &first, "--project", "Shop", "--wait", "20"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let (id, project, task, requested_by) = serve.request();
    assert_eq!((project.as_str(), task.as_str(), requested_by), ("p1", first.as_str(), None));
    serve.send(&AgentCmd::StartTaskAnswer { id: id.clone(), outcome: StartTaskOutcome::Started { session: "tc_42".into() } });
    let out = cli.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), format!("Started #{first}: its coding agent runs in the tcanvas terminal tc_42.\n"));
    assert!(!w.spool().join(format!("{id}.answer")).exists(), "the answer is taken");

    // Refused by the app, in words, and as JSON.
    let second = w.add("Add a dark theme");
    let cli = w.command(&["task", "start", &second, "--project", "p1", "--json"]).stdout(Stdio::piped()).spawn().unwrap();
    let (id, ..) = serve.request();
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Refused { reason: StartRefusal::Disabled } });
    let out = cli.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), format!("{{\"task\":\"{second}\",\"outcome\":{{\"kind\":\"Refused\",\"reason\":\"disabled\"}}}}\n"));

    // One pending request per task: the second one is refused while the first waits.
    let cli = w.command(&["task", "start", &second, "--project", "p1"]).stdout(Stdio::piped()).spawn().unwrap();
    let (pending, ..) = serve.request();
    let out = w.run(&["task", "start", &second, "--project", "p1", "--wait", "10"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("only once"), "{}", text(&out.stdout));
    serve.send(&AgentCmd::StartTaskAnswer { id: pending, outcome: StartTaskOutcome::Started { session: "tc_43".into() } });
    assert!(cli.wait_with_output().unwrap().status.success());

    // An unknown task, asked straight through the spool (the command checks it first).
    let bad = "00000000000000ab";
    std::fs::write(w.spool().join(format!("{bad}.request")), format!(r#"{{"id":"{bad}","project":"p1","task":"zzz","at":{}}}"#, now())).unwrap();
    wait_for("the answer", || w.spool().join(format!("{bad}.answer")).exists());
    let answer: StartTaskOutcome = serde_json::from_slice(&std::fs::read(w.spool().join(format!("{bad}.answer"))).unwrap()).unwrap();
    assert_eq!(answer, StartTaskOutcome::Refused { reason: StartRefusal::UnknownTask });
    // And an unknown project.
    let bad = "00000000000000ac";
    std::fs::write(w.spool().join(format!("{bad}.request")), format!(r#"{{"id":"{bad}","project":"p9","task":"{second}","at":{}}}"#, now())).unwrap();
    wait_for("the answer", || w.spool().join(format!("{bad}.answer")).exists());
    let answer: StartTaskOutcome = serde_json::from_slice(&std::fs::read(w.spool().join(format!("{bad}.answer"))).unwrap()).unwrap();
    assert_eq!(answer, StartTaskOutcome::Refused { reason: StartRefusal::UnknownProject });
    // A file that is not a request is removed, unanswered.
    std::fs::write(w.spool().join("00000000000000ad.request"), "{not json").unwrap();
    wait_for("the junk removed", || !w.spool().join("00000000000000ad.request").exists());
    assert!(!w.spool().join("00000000000000ad.answer").exists());

    // A started task (not in review) counts as running: two so far, a third, then the limit.
    let third = w.add("Third");
    let cli = w.command(&["task", "start", &third, "--project", "p1"]).stdout(Stdio::piped()).spawn().unwrap();
    let (id, ..) = serve.request();
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: "tc_44".into() } });
    assert!(cli.wait_with_output().unwrap().status.success());
    let fourth = w.add("Fourth");
    let out = w.run(&["task", "start", &fourth, "--project", "p1", "--wait", "10"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).starts_with("Not started: Too many tasks"), "{}", text(&out.stdout));
    serve.no_request();
    // One reaches review: room for another.
    let out = w.run(&["task", "status", &first, "review", "--project", "p1"]);
    assert!(out.status.success());
    let cli = w.command(&["task", "start", &fourth, "--project", "p1"]).stdout(Stdio::piped()).spawn().unwrap();
    let (id, ..) = serve.request();
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: "tc_45".into() } });
    assert!(cli.wait_with_output().unwrap().status.success());

    // Not startable: already active, checked by the command itself.
    let out = w.run(&["task", "status", &fourth, "active", "--project", "p1"]);
    assert!(out.status.success());
    let out = w.run(&["task", "start", &fourth, "--project", "p1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("cannot start"));

    // The app gone: refused at once, nothing written.
    serve.stop();
    let fifth = w.add("Fifth");
    let out = w.run(&["task", "start", &fifth, "--project", "p1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("tcanvas is not running"), "{}", text(&out.stderr));
    let left: Vec<_> = std::fs::read_dir(w.spool()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".request")).collect();
    assert!(left.is_empty(), "{left:?}");
    // The projects still list, said to be possibly out of date.
    let out = w.run(&["projects"]);
    assert!(out.status.success() && text(&out.stderr).contains("not running"));
}

#[test]
fn six_starts_an_hour_at_most() {
    let Some(w) = World::new("hourly") else { return };
    let mut serve = w.serve();
    w.share(&mut serve);
    for i in 0..6 {
        let reference = w.add(&format!("Task {i}"));
        let cli = w.command(&["task", "start", &reference, "--project", "p1"]).stdout(Stdio::piped()).spawn().unwrap();
        let (id, ..) = serve.request();
        serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: format!("tc_{i}") } });
        assert!(cli.wait_with_output().unwrap().status.success());
        // Each reaches review at once: only the hourly limit is left.
        assert!(w.run(&["task", "status", &reference, "review", "--project", "p1"]).status.success());
    }
    let seventh = w.add("Task 6");
    let out = w.run(&["task", "start", &seventh, "--project", "p1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("Too many tasks"), "{}", text(&out.stdout));
    // The count survives a restart of the agent.
    serve.stop();
    drop(serve);
    let mut serve = w.serve();
    w.share(&mut serve);
    let out = w.run(&["task", "start", &seventh, "--project", "p1", "--wait", "10"]);
    assert!(text(&out.stdout).contains("Too many tasks"), "{}", text(&out.stdout));
    serve.no_request();
}

#[test]
fn the_dispatcher_folder_is_prepared_under_the_home_only() {
    let Some(w) = World::new("folder") else { return };
    let mut serve = w.serve();
    serve.send(&AgentCmd::EnsureDispatcherFolder { path: "~/tcanvas/dispatcher".into() });
    let ev = serve.wait("the folder", |ev| matches!(ev, AgentEvent::DispatcherFolderReady { .. }));
    assert_eq!(ev, AgentEvent::DispatcherFolderReady { path: "~/tcanvas/dispatcher".into(), ok: true });
    let folder = w.home.join("tcanvas/dispatcher");
    let skill = std::fs::read_to_string(folder.join(".claude/skills/tcanvas-dispatch/SKILL.md")).unwrap();
    assert!(skill.starts_with("---\nname: tcanvas-dispatch\n") && skill.contains(AGENT), "{skill}");
    assert!(std::fs::read_to_string(folder.join("CLAUDE.md")).unwrap().contains("tcanvas-dispatch"));
    assert!(!w.home.join(".claude").exists(), "nothing in the home's own settings");

    let outside = w.tmp.0.join("elsewhere").display().to_string();
    serve.send(&AgentCmd::EnsureDispatcherFolder { path: outside.clone() });
    let ev = serve.wait("the refusal", |ev| matches!(ev, AgentEvent::DispatcherFolderReady { .. }));
    assert_eq!(ev, AgentEvent::DispatcherFolderReady { path: outside.clone(), ok: false });
    assert!(!Path::new(&outside).exists());

    // The command line: any folder but the home.
    let cli_folder = w.tmp.0.join("mine");
    let out = w.run(&["install-dispatcher", &cli_folder.display().to_string()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(cli_folder.join(".claude/skills/tcanvas-dispatch/SKILL.md").exists() && cli_folder.join("CLAUDE.md").exists());
    let out = w.run(&["install-dispatcher", "~"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!w.home.join(".claude").exists());
}

/// `task start` run in a terminal of tcanvas's tmux (a throwaway server): the request names it.
#[test]
fn a_request_names_the_tmux_session_it_came_from() {
    if !has("tmux") {
        eprintln!("tmux missing: test skipped");
        return;
    }
    let Some(w) = World::new("tmux") else { return };
    let mut serve = w.serve();
    w.share(&mut serve);
    let reference = w.add("From a terminal");
    let out_file = w.tmp.0.join("out.txt");
    let line = format!("'{AGENT}' task start {reference} --project p1 > '{}' 2>&1", out_file.display());
    let mut tmux = Command::new("tmux");
    tmux.args(["-L", &w.socket, "-f", "/dev/null", "new-session", "-d", "-s", "tc_dispatcher", &line]).env("SHELL", "/bin/sh");
    w.env(&mut tmux);
    let started = tmux.status().unwrap();
    let cleanup = TmuxServer(w.socket.clone());
    assert!(started.success());
    let (id, _, task, requested_by) = serve.request();
    assert_eq!((task.as_str(), requested_by.as_deref()), (reference.as_str(), Some("tc_dispatcher")));
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: "tc_7".into() } });
    wait_for("the command's output", || std::fs::read_to_string(&out_file).is_ok_and(|t| t.contains("Started")));
    drop(cleanup);
}

/// Kills a throwaway tmux server, even on failure.
struct TmuxServer(String);

impl Drop for TmuxServer {
    fn drop(&mut self) {
        let _ = Command::new("tmux").args(["-L", &self.0, "kill-server"]).output();
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}
