//! The dispatcher's edge cases, against a real `tcanvas-agent serve` and the real command line: two
//! projects with the same name, a path inside a worktree that lives outside the repository, a
//! task's title with quotes, newlines and `$(...)`, a request that is a link, and the dispatcher's
//! folder when the person already wrote its `CLAUDE.md` or edited its skill. Throwaway git
//! repositories and a scratch home (`HOME` and `TCANVAS_TEST_HOME`): nothing is read from or
//! written to the real home. Skipped cleanly without git.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, ProjectEntry, StartTaskOutcome};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");
const GIT_ENV: [(&str, &str); 2] = [("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")];

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tcanvas-dispatch-edges-{name}-{}", std::process::id()));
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

fn has_git() -> bool {
    Command::new("git").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"]).args(args).envs(GIT_ENV).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn repo(at: &Path) {
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q", "-b", "main"]);
    std::fs::write(at.join("README.md"), "x").unwrap();
    git(at, &["add", "README.md"]);
    git(at, &["commit", "-q", "-m", "init"]);
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

struct World {
    tmp: TempDir,
    home: PathBuf,
}

impl World {
    fn new(name: &str) -> Option<Self> {
        if !has_git() {
            eprintln!("git missing: test skipped");
            return None;
        }
        let tmp = TempDir::new(name);
        let home = tmp.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        Some(World { tmp, home })
    }

    fn env(&self, c: &mut Command) {
        // No tmux: a throwaway socket name all the same, never the user's.
        c.env("HOME", &self.home)
            .env("TCANVAS_TEST_HOME", &self.home)
            .env("TCANVAS_TMUX_SOCKET", format!("tcanvas-dispatch-edges-{}", std::process::id()))
            .envs(GIT_ENV)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
    }

    fn command(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(AGENT);
        c.args(args).current_dir(cwd).stdin(Stdio::null());
        self.env(&mut c);
        c
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        self.command(cwd, args).output().unwrap()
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
        let mut s = Serve { child, stdin: Some(stdin), events };
        s.wait("Hello with the dispatcher", |ev| matches!(ev, AgentEvent::Hello { dispatch: true, .. }));
        s
    }

    fn share(&self, serve: &mut Serve, projects: Vec<ProjectEntry>) {
        serve.send(&AgentCmd::SetProjects { projects });
        wait_for("serve watching the spool", || {
            let out = self.run(&self.tmp.0, &["projects"]);
            out.status.success() && !text(&out.stderr).contains("not running")
        });
    }

    fn spool(&self) -> PathBuf {
        self.home.join(".local/share/tcanvas/requests")
    }
}

struct Serve {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<AgentEvent>,
}

impl Serve {
    fn send(&mut self, cmd: &AgentCmd) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(protocol::encode(cmd).as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    fn wait(&mut self, what: &str, pred: impl Fn(&AgentEvent) -> bool) -> AgentEvent {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return ev,
                Ok(ev) => seen.push(ev),
                Err(_) => break,
            }
        }
        panic!("expected: {what}\nreceived: {seen:#?}");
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

fn entry(id: &str, name: &str, folders: &[&Path]) -> ProjectEntry {
    ProjectEntry { id: id.into(), name: name.into(), folders: folders.iter().map(|f| f.display().to_string()).collect() }
}

#[test]
fn two_projects_with_one_name_are_told_apart_by_their_ids() {
    let Some(w) = World::new("same-name") else { return };
    let (a, b) = (w.tmp.0.join("a"), w.tmp.0.join("b"));
    repo(&a);
    repo(&b);
    let mut serve = w.serve();
    w.share(&mut serve, vec![entry("p1", "Shop", &[&a]), entry("p2", "shop", &[&b]), entry("p3", "Shop admin", &[&a])]);
    let out = w.run(&w.tmp.0, &["task", "add", "--project", "SHOP", "Where"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let err = text(&out.stderr);
    assert!(err.contains("names several projects") && err.contains("Shop (id p1)") && err.contains("shop (id p2)") && !err.contains("p3"), "{err}");
    let out = w.run(&w.tmp.0, &["task", "add", "--project", "p2", "--status", "todo", "In b"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let reference = text(&out.stdout).trim().trim_start_matches('#').to_string();
    // The list of b, not a's.
    assert!(text(&w.run(&b, &["task", "list"]).stdout).contains("In b"));
    assert!(!text(&w.run(&a, &["task", "list"]).stdout).contains("In b"));
    // A start names the project by its id.
    let cli = w.command(&w.tmp.0, &["task", "start", &reference, "--project", "p2"]).stdout(Stdio::piped()).spawn().unwrap();
    let ev = serve.wait("a start request", |ev| matches!(ev, AgentEvent::StartTaskRequest { .. }));
    let AgentEvent::StartTaskRequest { id, project, task, .. } = ev else { unreachable!() };
    assert_eq!((project.as_str(), task.as_str()), ("p2", reference.as_str()));
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: "tc_1".into() } });
    assert!(cli.wait_with_output().unwrap().status.success());
    // "Shop admin" by its full name, any case, though "shop" is the start of it.
    let out = w.run(&w.tmp.0, &["task", "list", "--project", "shop ADMIN"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
}

#[test]
fn a_worktree_outside_the_repository_names_its_project() {
    let Some(w) = World::new("worktree") else { return };
    let shop = w.tmp.0.join("shop");
    repo(&shop);
    let wt = w.tmp.0.join("elsewhere/shop-fix");
    git(&shop, &["worktree", "add", "-q", "-b", "fix", &wt.display().to_string()]);
    std::fs::create_dir_all(wt.join("src/deep")).unwrap();
    let mut serve = w.serve();
    // As the app sends it: the main checkout, then the worktree.
    w.share(&mut serve, vec![entry("p1", "Shop", &[&shop, &wt]), entry("p2", "Other", &[&w.tmp.0.join("other")])]);
    let deep = wt.join("src/deep").display().to_string();
    let out = w.run(&w.tmp.0, &["task", "add", "--project", &deep, "--status", "todo", "From the worktree"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let reference = text(&out.stdout).trim().trim_start_matches('#').to_string();
    // One list for the repository: seen from the main checkout.
    assert!(text(&w.run(&shop, &["task", "list"]).stdout).contains("From the worktree"));
    // Relative to the current folder, and as the current folder (no --project).
    let out = w.run(&wt.join("src"), &["task", "list", "--project", "./deep"]);
    assert!(text(&out.stdout).contains("From the worktree"), "{}", text(&out.stderr));
    let cli = w.command(&wt.join("src/deep"), &["task", "start", &reference]).stdout(Stdio::piped()).spawn().unwrap();
    let ev = serve.wait("a start request", |ev| matches!(ev, AgentEvent::StartTaskRequest { .. }));
    let AgentEvent::StartTaskRequest { id, project, .. } = ev else { unreachable!() };
    assert_eq!(project, "p1");
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: "tc_2".into() } });
    let out = cli.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    // Through a link to the worktree: the same project.
    let link = w.tmp.0.join("link-to-fix");
    std::os::unix::fs::symlink(&wt, &link).unwrap();
    let out = w.run(&w.tmp.0, &["task", "list", "--project", &link.display().to_string()]);
    assert!(text(&out.stdout).contains("From the worktree"), "{}", text(&out.stderr));
}

#[test]
fn a_hostile_title_reaches_the_app_as_a_reference_only() {
    let Some(w) = World::new("title") else { return };
    let shop = w.tmp.0.join("shop");
    repo(&shop);
    let mut serve = w.serve();
    w.share(&mut serve, vec![entry("p1", "Shop", &[&shop])]);
    // A title on two lines is refused, said plainly.
    let out = w.run(&w.tmp.0, &["task", "add", "--project", "Shop", "--status", "todo", "--", "Two\nlines"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("one line"), "{}", text(&out.stderr));
    let title = "Fix \"it\" 'now' $(touch pwned) `touch pwned2`; rm -rf ~ {task}";
    let out = w.run(&w.tmp.0, &["task", "add", "--project", "Shop", "--status", "todo", "--description", "line one\n$(touch pwned3)\nline three", "--", title]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let reference = text(&out.stdout).trim().trim_start_matches('#').to_string();
    assert!(!reference.is_empty() && reference.chars().all(|c| c.is_ascii_alphanumeric()), "{reference:?}");
    let shown: serde_json::Value = serde_json::from_slice(&w.run(&w.tmp.0, &["task", "show", &reference, "--project", "p1", "--json"]).stdout).unwrap();
    assert_eq!(shown["title"].as_str(), Some(title), "stored as written: {shown}");
    let cli = w.command(&w.tmp.0, &["task", "start", &format!("#{reference}"), "--project", "Shop"]).stdout(Stdio::piped()).spawn().unwrap();
    let ev = serve.wait("a start request", |ev| matches!(ev, AgentEvent::StartTaskRequest { .. }));
    let AgentEvent::StartTaskRequest { id, task, .. } = ev else { unreachable!() };
    assert_eq!(task, reference, "the reference, nothing of the title");
    serve.send(&AgentCmd::StartTaskAnswer { id, outcome: StartTaskOutcome::Started { session: "tc_3".into() } });
    assert!(cli.wait_with_output().unwrap().status.success());
    let pwned: Vec<_> = [&w.tmp.0, &w.home, &shop].iter().flat_map(|d| std::fs::read_dir(d).unwrap().flatten()).filter(|e| e.file_name().to_string_lossy().starts_with("pwned")).collect();
    assert!(pwned.is_empty(), "{pwned:?}");
}

#[test]
fn a_request_that_is_a_link_is_never_read_nor_its_target_touched() {
    let Some(w) = World::new("link") else { return };
    let shop = w.tmp.0.join("shop");
    repo(&shop);
    let mut serve = w.serve();
    w.share(&mut serve, vec![entry("p1", "Shop", &[&shop])]);
    let target = w.tmp.0.join("secret.json");
    let body = r#"{"id":"00000000000000aa","project":"p1","task":"abc","at":0}"#;
    std::fs::write(&target, body).unwrap();
    let link = w.spool().join("00000000000000aa.request");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    wait_for("the link removed", || std::fs::symlink_metadata(&link).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), body, "the target is left alone");
    assert!(!w.spool().join("00000000000000aa.answer").exists(), "not answered");
    drop(serve);
}

#[test]
fn the_dispatcher_folder_keeps_what_the_person_wrote() {
    let Some(w) = World::new("kept") else { return };
    let folder = w.home.join("tcanvas-dispatcher");
    std::fs::create_dir_all(&folder).unwrap();
    let mine = "# My dispatcher\nAlways answer in French.\n";
    std::fs::write(folder.join("CLAUDE.md"), mine).unwrap();
    let mut serve = w.serve();
    for _ in 0..2 {
        serve.send(&AgentCmd::EnsureDispatcherFolder { path: "~/tcanvas-dispatcher".into() });
        let ev = serve.wait("the folder", |ev| matches!(ev, AgentEvent::DispatcherFolderReady { .. }));
        assert_eq!(ev, AgentEvent::DispatcherFolderReady { path: "~/tcanvas-dispatcher".into(), ok: true });
        assert_eq!(std::fs::read_to_string(folder.join("CLAUDE.md")).unwrap(), mine, "the person's CLAUDE.md is kept");
    }
    let skill = folder.join(".claude/skills/tcanvas-dispatch/SKILL.md");
    assert!(std::fs::read_to_string(&skill).unwrap().contains("name: tcanvas-dispatch"));
    // The terminal's own install (`install-dispatcher .`) keeps it too.
    let out = w.run(&folder, &["install-dispatcher", "."]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(std::fs::read_to_string(folder.join("CLAUDE.md")).unwrap(), mine);
    // A CLAUDE.md that is a link is never written through.
    let other = w.home.join("other-dispatcher");
    std::fs::create_dir_all(&other).unwrap();
    let outside = w.tmp.0.join("outside.md");
    std::fs::write(&outside, "outside").unwrap();
    std::os::unix::fs::symlink(&outside, other.join("CLAUDE.md")).unwrap();
    let _ = w.run(&other, &["install-dispatcher", "."]);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside", "nothing written through the link");
    assert!(!w.home.join(".claude").exists(), "nothing in the home's own settings");
}
