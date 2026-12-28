//! End-to-end change tracking: real `tcanvas-agent` binary, real temporary git repository.
//! Skipped cleanly if git is not installed.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentCmd, AgentEvent, ChangeKind, ChangeSet, Problem};

const AGENT: &str = env!("CARGO_BIN_EXE_tcanvas-agent");

struct Agent {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<AgentEvent>,
    /// Events received while waiting for another one: kept for later waits.
    backlog: RefCell<Vec<AgentEvent>>,
}

impl Agent {
    fn spawn() -> Self {
        // Nonexistent tmux socket: no sessions, nothing gets touched.
        let mut child = Command::new(AGENT)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // A scratch home: the agent's usage thread reads and writes under it.
            .env("TCANVAS_TEST_HOME", std::env::temp_dir().join(format!("tcanvas-test-home-{}", std::process::id())))
            .env("TCANVAS_TMUX_SOCKET", format!("tcanvas-changes-test-{}", std::process::id()))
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
        Agent { child, stdin, events, backlog: RefCell::new(Vec::new()) }
    }

    fn send(&mut self, cmd: &AgentCmd) {
        self.stdin.write_all(protocol::encode(cmd).as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn wait_for(&self, what: &str, pred: impl Fn(&AgentEvent) -> bool) -> AgentEvent {
        let mut backlog = self.backlog.borrow_mut();
        if let Some(i) = backlog.iter().position(&pred) {
            return backlog.remove(i);
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return ev,
                Ok(ev) => backlog.push(ev),
                Err(_) => break,
            }
        }
        panic!("expected: {what}\nreceived: {backlog:#?}");
    }

    fn wait_changes(&self, key: &str, what: &str, pred: impl Fn(&ChangeSet) -> bool) -> ChangeSet {
        match self.wait_for(what, |ev| matches!(ev, AgentEvent::Changes(s) if s.key == key && pred(s))) {
            AgentEvent::Changes(s) => s,
            _ => unreachable!(),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn has_git() -> bool {
    Command::new("git").arg("--version").stdout(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcanvas-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn lists_git_changes_and_serves_diffs() {
    if !has_git() {
        eprintln!("git missing: test skipped");
        return;
    }
    let repo = temp_dir("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(repo.join("gone.txt"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let mut agent = Agent::spawn();
    agent.wait_for("Hello", |ev| matches!(ev, AgentEvent::Hello { .. }));
    agent.send(&AgentCmd::Watch { key: "p".into(), path: repo.display().to_string() });
    let clean = agent.wait_changes("p", "clean repo", |_| true);
    assert!(clean.git && clean.files.is_empty() && clean.error.is_none(), "{clean:?}");
    assert_eq!(clean.branch.as_deref(), Some("main"));
    // Clean repo: already committed work stays visible, with its contents.
    assert_eq!(clean.commits.iter().map(|c| (c.summary.as_str(), c.author.as_str())).collect::<Vec<_>>(), vec![("init", "t")]);
    let sha = clean.commits[0].sha.clone();
    agent.send(&AgentCmd::ShowCommit { key: "p".into(), sha: sha.clone() });
    let AgentEvent::Diff { text, .. } = agent.wait_for("commit contents", |ev| matches!(ev, AgentEvent::Diff { file, .. } if *file == sha)) else { unreachable!() };
    assert!(text.contains("init") && text.contains("Author: ") && text.contains("+two") && text.contains("gone.txt"), "{text}");
    agent.send(&AgentCmd::ShowCommit { key: "p".into(), sha: "--output=/tmp/x".into() });
    let AgentEvent::Diff { text, problem, .. } = agent.wait_for("sha refused", |ev| matches!(ev, AgentEvent::Diff { file, .. } if file.starts_with("--"))) else { unreachable!() };
    assert_eq!((text.as_str(), problem), ("", Some(Problem::CommitRefused)));

    // What Claude would do: modify, create, delete.
    std::fs::write(repo.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/new.rs"), "fn main() {}\n// end\n").unwrap();
    std::fs::remove_file(repo.join("gone.txt")).unwrap();

    let set = agent.wait_changes("p", "three changes", |s| s.files.len() == 3);
    let get = |p: &str| set.files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("{p} missing: {set:?}"));
    let a = get("a.txt");
    assert_eq!((&a.kind, a.added, a.removed), (&ChangeKind::Modified, Some(2), Some(1)));
    let new = get("src/new.rs");
    assert_eq!((&new.kind, new.added, new.removed), (&ChangeKind::Untracked, Some(2), Some(0)));
    assert_eq!(get("gone.txt").kind, ChangeKind::Deleted);

    agent.send(&AgentCmd::Diff { key: "p".into(), file: "a.txt".into() });
    let AgentEvent::Diff { text, truncated, .. } = agent.wait_for("diff of a.txt", |ev| matches!(ev, AgentEvent::Diff { file, .. } if file == "a.txt")) else { unreachable!() };
    assert!(text.contains("-two") && text.contains("+TWO") && text.contains("+four") && !truncated, "{text}");

    agent.send(&AgentCmd::Diff { key: "p".into(), file: "src/new.rs".into() });
    let AgentEvent::Diff { text, .. } = agent.wait_for("diff of the untracked file", |ev| matches!(ev, AgentEvent::Diff { file, .. } if file == "src/new.rs")) else { unreachable!() };
    assert!(text.contains("+fn main() {}"), "{text}");

    // Unwatch: no more events for this key.
    agent.send(&AgentCmd::Unwatch { key: "p".into() });
    thread::sleep(Duration::from_millis(200));
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    thread::sleep(Duration::from_millis(2500));
    assert!(agent.events.try_iter().all(|ev| !matches!(ev, AgentEvent::Changes(s) if s.files.len() == 4)));
    let _ = std::fs::remove_dir_all(&repo);
}

/// The user's settings never change how a diff is written: paths always have `a/` and `b/` and are
/// never escaped, the first commit shows its files, the text is UTF-8.
#[test]
fn unusual_git_settings_do_not_change_the_paths() {
    if !has_git() {
        eprintln!("git missing: test skipped");
        return;
    }
    let repo = temp_dir("settings");
    git(&repo, &["init", "-q", "-b", "main"]);
    for (name, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.srcPrefix", "old/"),
        ("diff.dstPrefix", "new/"),
        ("diff.submodule", "log"),
        ("log.showSignature", "true"),
        ("log.showRoot", "false"),
        ("diff.relative", "true"),
        ("i18n.logOutputEncoding", "ISO-8859-1"),
        ("diff.shout.textconv", "tr a-z A-Z <"),
        ("core.quotepath", "on"),
    ] {
        git(&repo, &["config", name, value]);
    }
    let (old, new) = ("\u{e9}t\u{e9} 1.txt", "caf\u{e9}.txt");
    std::fs::write(repo.join(old), "one\n").unwrap();
    std::fs::write(repo.join(".git/info/attributes"), "*.txt diff=shout\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "d\u{e9}but\n\nLe pourquoi."]);
    std::fs::write(repo.join(old), "two\n").unwrap();
    std::fs::write(repo.join(new), "espresso\n").unwrap();

    let mut agent = Agent::spawn();
    agent.send(&AgentCmd::Watch { key: "s".into(), path: repo.display().to_string() });
    let set = agent.wait_changes("s", "two changes", |s| s.files.len() == 2);
    let sha = set.commits[0].sha.clone();
    agent.send(&AgentCmd::ShowCommit { key: "s".into(), sha: sha.clone() });
    for file in [old, new] {
        agent.send(&AgentCmd::Diff { key: "s".into(), file: file.into() });
    }
    // The commit, the modified file, the untracked one.
    for (asked, name) in [(sha.as_str(), old), (old, old), (new, new)] {
        let AgentEvent::Diff { text, .. } = agent.wait_for(asked, |ev| matches!(ev, AgentEvent::Diff { file, .. } if file == asked)) else { unreachable!() };
        assert!(text.contains(&format!("diff --git a/{name} b/{name}\n")) && text.contains(&format!("\n+++ b/{name}")), "{text}");
        assert!(!text.contains("ONE") && !text.contains("TWO") && !text.contains("ESPRESSO"), "the file itself, not a conversion: {text}");
        if asked == sha {
            assert!(text.starts_with(&format!("commit {sha}\nParents: \nAuthor: t <t@t>\nDate: ")), "{text}");
            assert!(text.contains("\n\n    d\u{e9}but\n") && text.contains("\n    Le pourquoi.\n") && text.contains("\n+one\n"), "{text}");
        }
    }
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn plain_folder_lists_recent_files_and_missing_folder_errors() {
    let dir = temp_dir("plain");
    std::fs::write(dir.join("old.txt"), "old").unwrap();
    // mtime has one-second resolution: wait for the next second before watching.
    thread::sleep(Duration::from_millis(1100));

    let mut agent = Agent::spawn();
    agent.send(&AgentCmd::Watch { key: "plain".into(), path: dir.display().to_string() });
    agent.send(&AgentCmd::Watch { key: "absent".into(), path: "/does/not/exist".into() });
    let err = agent.wait_changes("absent", "error", |s| s.error.is_some());
    assert!(matches!(err.error, Some(Problem::DirNotFound { .. })), "{err:?}");

    let empty = agent.wait_changes("plain", "nothing new", |_| true);
    assert!(!empty.git && empty.files.is_empty(), "{empty:?}");
    std::fs::create_dir_all(dir.join("node_modules")).unwrap();
    std::fs::write(dir.join("node_modules/ignored.js"), "x").unwrap();
    std::fs::write(dir.join("fresh.txt"), "new").unwrap();
    let set = agent.wait_changes("plain", "fresh.txt", |s| !s.files.is_empty());
    assert_eq!(set.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["fresh.txt"]);

    agent.send(&AgentCmd::Diff { key: "plain".into(), file: "fresh.txt".into() });
    let AgentEvent::Diff { problem, .. } = agent.wait_for("non-git message", |ev| matches!(ev, AgentEvent::Diff { .. })) else { unreachable!() };
    assert_eq!(problem, Some(Problem::NotAGitRepo));

    // Folder picker: the agent lists the subfolders.
    std::fs::create_dir_all(dir.join("subfolder")).unwrap();
    agent.send(&AgentCmd::ListDir { path: dir.display().to_string() });
    let AgentEvent::DirListing(l) = agent.wait_for("folder listing", |ev| matches!(ev, AgentEvent::DirListing(_))) else { unreachable!() };
    let names: Vec<&str> = l.dirs.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"subfolder") && !l.git, "{l:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A commit of two files from a subfolder, a merge without conflicts and one with: what the app reads.
#[test]
fn a_commit_shows_all_its_files_and_a_merge_its_parents() {
    if !has_git() {
        eprintln!("git missing: test skipped");
        return;
    }
    let repo = temp_dir("commits");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "diff.relative", "true"]);
    let write = |name: &str, text: &str| std::fs::write(repo.join(name), text).unwrap();
    let commit = |message: &str| {
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", message]);
    };
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    write("a.txt", "one\n");
    write("sub/b.txt", "one\n");
    commit("init");
    write("a.txt", "two\n");
    write("sub/b.txt", "two\n");
    commit("both");
    git(&repo, &["checkout", "-q", "-b", "side", "HEAD~1"]);
    write("side.txt", "side\n");
    commit("side");
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["merge", "-q", "--no-ff", "-m", "clean merge", "side"]);

    let mut agent = Agent::spawn();
    agent.send(&AgentCmd::Watch { key: "c".into(), path: repo.join("sub").display().to_string() });
    let set = agent.wait_changes("c", "the commits", |s| s.commits.len() == 4);
    let mut show = |summary: &str| {
        let sha = set.commits.iter().find(|c| c.summary == summary).unwrap().sha.clone();
        agent.send(&AgentCmd::ShowCommit { key: "c".into(), sha: sha.clone() });
        let AgentEvent::Diff { text, .. } = agent.wait_for(summary, |ev| matches!(ev, AgentEvent::Diff { file, .. } if *file == sha)) else { unreachable!() };
        text
    };
    let parents = |text: &str| text.lines().find_map(|l| l.strip_prefix("Parents:")).map(|p| p.split_whitespace().count());
    let both = show("both");
    assert!(both.contains("diff --git a/a.txt b/a.txt\n") && both.contains("diff --git a/sub/b.txt b/sub/b.txt\n"), "{both}");
    assert_eq!(parents(&both), Some(1));
    let merge = show("clean merge");
    assert!(parents(&merge) == Some(2) && !merge.contains("diff --"), "{merge}");
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn a_folder_of_repositories_tells_them_and_each_is_watched_on_its_own() {
    if !has_git() {
        eprintln!("git missing: test skipped");
        return;
    }
    let folder = std::fs::canonicalize(temp_dir("several")).unwrap();
    let commit = |name: &str| {
        let repo = folder.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), format!("{name}\n")).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        repo.display().to_string()
    };
    let (api, web) = (commit("api"), commit("web"));
    // A worktree beside its repository is not one more.
    git(Path::new(&web), &["worktree", "add", "-q", "-b", "login", "../web-login"]);

    let mut agent = Agent::spawn();
    agent.wait_for("Hello", |ev| matches!(ev, AgentEvent::Hello { .. }));
    agent.send(&AgentCmd::Watch { key: "p".into(), path: folder.display().to_string() });
    let set = agent.wait_changes("p", "the folder", |_| true);
    assert!(!set.git && set.files.is_empty() && set.error.is_none(), "{set:?}");
    assert_eq!(set.repos, [api.clone(), web.clone()]);

    for (key, path) in [("api", &api), ("web", &web)] {
        agent.send(&AgentCmd::Watch { key: key.into(), path: path.clone() });
        assert!(agent.wait_changes(key, "a clean repository", |s| s.git).files.is_empty());
    }
    std::fs::write(folder.join("api/a.txt"), "changed\n").unwrap();
    std::fs::write(folder.join("plan.md"), "x\n").unwrap();
    let changed = agent.wait_changes("api", "its change", |s| !s.files.is_empty());
    assert_eq!(changed.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
    let own = agent.wait_changes("p", "the file outside the repositories", |s| !s.files.is_empty());
    assert_eq!(own.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["plan.md"], "never those of the repositories");
    // Another one comes: told by itself.
    let docs = commit("docs");
    assert_eq!(agent.wait_changes("p", "the new repository", |s| s.repos.len() == 3).repos, [api, docs, web]);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_repository_is_created_or_cloned_and_nothing_is_written_over() {
    use protocol::add_repo::NewRepo;
    if !has_git() {
        eprintln!("git missing: test skipped");
        return;
    }
    let root = std::fs::canonicalize(temp_dir("add-repo")).unwrap();
    let (folder, source) = (root.join("shop"), root.join("source"));
    for dir in [&folder, &source] {
        std::fs::create_dir_all(dir).unwrap();
    }
    git(&source, &["init", "-q", "-b", "main"]);
    std::fs::write(source.join("a.txt"), "x\n").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-q", "-m", "init"]);

    let mut agent = Agent::spawn();
    agent.wait_for("Hello", |ev| matches!(ev, AgentEvent::Hello { .. }));
    let mut next = 0;
    let mut add = |folder: &Path, repo: NewRepo| {
        next += 1;
        let asked = next;
        agent.send(&AgentCmd::AddRepo { id: asked, folder: folder.display().to_string(), repo });
        match agent.wait_for("the answer", |ev| matches!(ev, AgentEvent::RepoAdded { id, .. } if *id == asked)) {
            AgentEvent::RepoAdded { path, problem, .. } => problem.map_or_else(|| Ok(path.unwrap()), Err),
            _ => unreachable!(),
        }
    };
    let create = |name: &str| NewRepo::Create { name: name.into() };
    let clone = |url: String, name: &str| NewRepo::Clone { url, name: name.into() };
    let branch = |dir: &str| std::fs::read_to_string(Path::new(dir).join(".git/HEAD")).unwrap();

    // A new one; one in a folder that is there, empty or with files, which stay.
    let site = add(&folder, create("shop site")).unwrap();
    assert_eq!((site.as_str(), branch(&site).trim()), (folder.join("shop site").to_str().unwrap(), "ref: refs/heads/main"));
    std::fs::create_dir(folder.join("notes")).unwrap();
    std::fs::write(folder.join("notes/todo.md"), "keep").unwrap();
    let notes = add(&folder, create("notes")).unwrap();
    assert_eq!(std::fs::read_to_string(Path::new(&notes).join("todo.md")).unwrap(), "keep");
    assert_eq!(add(&folder, create("notes")), Err(Problem::RepositoryExists { path: notes.clone() }));

    // A clone, into a new folder only.
    let url = format!("file://{}", source.display());
    let cloned = add(&folder, clone(url.clone(), "cloned")).unwrap();
    assert!(Path::new(&cloned).join("a.txt").exists());
    std::fs::create_dir(folder.join("full")).unwrap();
    std::fs::write(folder.join("full/mine"), "keep").unwrap();
    assert_eq!(add(&folder, clone(url.clone(), "full")), Err(Problem::DestinationExists { path: folder.join("full").display().to_string() }));
    // A link, wherever it goes; a clone that fails leaves nothing.
    std::os::unix::fs::symlink(&root, folder.join("link")).unwrap();
    assert!(matches!(add(&folder, create("link")), Err(Problem::DestinationExists { .. })));
    assert!(matches!(add(&folder, clone(format!("file://{}/missing", root.display()), "gone")), Err(Problem::GitFailed { .. })));
    assert!(!folder.join("gone").exists());

    // Refused before anything runs: a path elsewhere, a transport that runs a command, inside a repository.
    let marker = root.join("ran");
    for bad in [create("../out"), create(".."), create("-x"), clone(format!("ext::touch {}", marker.display()), "x"), clone("--upload-pack=x".into(), "x")] {
        assert_eq!(add(&folder, bad), Err(Problem::NewRepoRefused));
    }
    assert!(!marker.exists() && !root.join("out").exists());
    assert_eq!(add(&source, create("inner")), Err(Problem::InsideRepository { path: source.display().to_string() }));
    assert!(!source.join("inner").exists());
    // Even when git cannot read the outer one.
    let broken = root.join("broken");
    std::fs::create_dir_all(broken.join("sub")).unwrap();
    std::fs::write(broken.join(".git"), "gitdir: /nowhere\n").unwrap();
    assert_eq!(add(&broken.join("sub"), create("inner")), Err(Problem::InsideRepository { path: broken.display().to_string() }));
    // Where one can go for a project on a repository: above it, out of any other.
    let tree = source.join("nested/tree");
    git(&source, &["worktree", "add", "-q", tree.to_str().unwrap(), "-b", "tree"]);
    agent.send(&AgentCmd::Watch { key: "tree".into(), path: tree.display().to_string() });
    assert_eq!(agent.wait_changes("tree", "the worktree", |s| s.git).place.as_deref(), root.to_str());
    let _ = std::fs::remove_dir_all(&root);
}
