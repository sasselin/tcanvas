//! End to end: a task started from the command line, the way the dispatcher does it. Real PTYs
//! (ConPTY + wsl.exe on Windows), real tmux on a throwaway socket, the real `tcanvas-agent serve`
//! spawned by the app, throwaway git repositories (git sees neither the user's nor the system's
//! configuration) and a scratch `HOME` for everything: the projects file, the spool of requests,
//! the task lists and what the cards run.
//!
//! The person works in a third project (`notes`), typing in its terminal. The dispatcher's project
//! (`disp`, as "New dispatcher" leaves it: remembered in the settings, starts by agents on) has a
//! terminal; the command line runs as if in that terminal's pane (`TMUX` and `TMUX_PANE` name it)
//! from the dispatcher's own folder, in no other project: `tcanvas-agent task add --project shop`
//! files tasks and `tcanvas-agent task start <ref> --project shop` asks the app to start them.
//! Checks:
//! - the CLI prints "Started" with the session, the task's card exists in `shop` in a new worktree,
//!   with the fake coding agent on it; the open project and the keyboard did not move; a toast says
//!   it; the task's notes say it; a hostile title ran nothing;
//! - the same command outside the dispatcher's terminal: refused (not the dispatcher);
//! - the same task again: refused; a project without a task command: refused (by the app), saying
//!   what the person must set up;
//!   "Let agents start tasks" off: refused as turned off; a task waiting for an unfinished one:
//!   refused by the command itself, at once;
//! - a 4th start while 3 started tasks still run: refused (too many);
//! - `--project` with a path inside a task's worktree, and no `--project` from inside it;
//! - a name that is the start of two projects' names: ambiguous for a read; the exact name wins;
//!   a start of a name never names a project for a write;
//! - the app gone: refused at once ("not running"), nothing queued.
//!
//! On Windows, the Linux agent must be provided: `TCANVAS_E2E_AGENT=/wsl/path/tcanvas-agent`
//! (see `scripts/test-windows.sh`). Without it, the test is skipped.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use egui::Vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use tcanvas::features::agent_link::{AgentMode, LinkState};
use tcanvas::features::terminal_card::Launcher;
use tcanvas::shell::event::Event;
use tcanvas::shell::i18n::{self, Lang};
use tcanvas::shell::world::{CommandTemplate, Project};
use tcanvas::{App, Config};

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Command run in WSL (directly on Linux).
fn in_wsl(program: &str) -> Command {
    if cfg!(windows) {
        let mut cmd = Command::new("wsl.exe");
        cmd.args(["-e", program]);
        cmd
    } else {
        Command::new(program)
    }
}

/// Path (on the WSL side) of the agent binary.
fn agent_path() -> Option<String> {
    if cfg!(windows) {
        return std::env::var("TCANVAS_E2E_AGENT").ok();
    }
    let ok = Command::new(env!("CARGO")).args(["build", "-q", "-p", "tcanvas-agent"]).current_dir(workspace()).status().unwrap().success();
    assert!(ok, "building the agent");
    let target = std::env::var("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|_| workspace().join("target"));
    Some(target.join("debug/tcanvas-agent").display().to_string())
}

fn sh(script: &str, args: &[&str]) -> String {
    let out = in_wsl("sh").args(["-c", script, "sh"]).args(args).output().unwrap();
    assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn exists_wsl(path: &str) -> bool {
    in_wsl("test").args(["-e", path]).status().is_ok_and(|s| s.success())
}

fn harness(dir: &std::path::Path) -> Harness<'static, App> {
    i18n::set(Lang::En);
    let dir = dir.to_path_buf();
    Harness::builder()
        .with_size(Vec2::new(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .allow_missing_glyphs()
        .build_eframe(move |cc| App::new(&cc.egui_ctx, Config { launcher: Launcher::Tmux, agent: AgentMode::Spawn, config_dir: dir, os_toasts: false, update_check: false }))
}

/// Runs the app in real time until `cond` is true.
fn wait(h: &mut Harness<'_, App>, what: &str, secs: u64, cond: impl Fn(&Harness<'_, App>) -> bool) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        h.step();
        if cond(h) {
            eprintln!("✓ {what} in {} ms", start.elapsed().as_millis());
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let app = h.state();
    let screens: Vec<String> = app.world.cards.iter().map(|c| app.cards.screen_text(&c.id).unwrap_or_default()).collect();
    panic!("timed out: {what}\nagent: {:?}\nscreens:\n{}", app.agent_state(), screens.join("\n-----\n"));
}

/// Kills the throwaway tmux server, removes its socket, the config dir and the WSL folders, even
/// when the test fails.
struct Cleanup {
    socket: String,
    dir: PathBuf,
    folders: Vec<String>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = in_wsl("tmux").args(["-L", &self.socket, "kill-server"]).output();
        let rm = format!("rm -f \"${{TMUX_TMPDIR:-/tmp}}/tmux-$(id -u)/{}\"", self.socket);
        let _ = in_wsl("sh").args(["-c", &rm]).output();
        for path in self.folders.iter().filter(|p| !p.is_empty()) {
            let _ = in_wsl("rm").args(["-rf", path]).output();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The fake coding agent: records that it ran for `$1` (the task's reference), then waits as an
/// agent waiting for the user would. It never reports a turn: its task stays "running".
const FAKE_AGENT: &str = r#"#!/bin/bash
touch "$HOME/ran-$1"
i=0; while [ ! -e "$HOME/release" ] && [ $i -lt 1800 ]; do i=$((i+1)); sleep 0.1; done
"#;

/// The command line, as a coding agent in WSL runs it: in `cwd`, with the scratch home, outside
/// any tmux.
struct Cli {
    agent: String,
    home: String,
    /// `TMUX` and `TMUX_PANE` of the dispatcher's terminal: the commands run as if in its pane.
    pane: Option<(String, String)>,
}

struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    took: Duration,
}

impl Cli {
    fn command(&self, cwd: &str, args: &[&str]) -> Command {
        let script = r#"cd "$1" && a="$3" && export HOME="$2" TCANVAS_TEST_HOME="$2" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 && unset TMUX TMUX_PANE && if [ -n "$4" ]; then export TMUX="$4" TMUX_PANE="$5"; fi && shift 5 && exec "$a" "$@""#;
        let (tmux, pane) = self.pane.clone().unwrap_or_default();
        let mut c = in_wsl("sh");
        c.args(["-c", script, "sh", cwd, &self.home, &self.agent, &tmux, &pane]).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// Runs a command that needs no answer from the app.
    fn run(&self, cwd: &str, args: &[&str]) -> Ran {
        let start = Instant::now();
        let out = self.command(cwd, args).output().unwrap();
        Ran { code: out.status.code(), stdout: String::from_utf8_lossy(&out.stdout).into_owned(), stderr: String::from_utf8_lossy(&out.stderr).into_owned(), took: start.elapsed() }
    }

    /// Runs a command while the app keeps running (it answers the starts).
    fn run_with(&self, h: &mut Harness<'_, App>, cwd: &str, args: &[&str]) -> Ran {
        let start = Instant::now();
        let mut child = self.command(cwd, args).spawn().unwrap();
        while child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(150), "the command did not end: {args:?}");
            h.step();
            std::thread::sleep(Duration::from_millis(30));
        }
        let out = child.wait_with_output().unwrap();
        Ran { code: out.status.code(), stdout: String::from_utf8_lossy(&out.stdout).into_owned(), stderr: String::from_utf8_lossy(&out.stderr).into_owned(), took: start.elapsed() }
    }

    /// Files a todo task: its reference.
    fn add(&self, cwd: &str, project: &str, title: &str, extra: &[&str]) -> String {
        let mut args = vec!["task", "add", "--project", project, "--status", "todo"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["--", title]);
        let out = self.run(cwd, &args);
        assert_eq!(out.code, Some(0), "task add: {}", out.stderr);
        out.stdout.trim().trim_start_matches('#').to_string()
    }
}

fn project(id: &str, name: &str, cwd: &str, templates: Vec<CommandTemplate>) -> Project {
    Project {
        id: id.into(),
        name: name.into(),
        color: [94, 129, 244],
        tiles: Default::default(),
        cwd: Some(cwd.into()),
        templates,
        messages: Vec::new(),
        worktree_location: None,
        task_settings: Default::default(),
        merge_strategy: None,
    }
}

#[test]
fn a_task_started_from_the_command_line() {
    if !in_wsl("tmux").arg("-V").output().is_ok_and(|o| o.status.success()) || !in_wsl("git").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("tmux or git missing: test skipped");
        return;
    }
    if !in_wsl("bash").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("bash missing (the fake agent and the card's shell): test skipped");
        return;
    }
    let Some(agent) = agent_path() else {
        eprintln!("TCANVAS_E2E_AGENT missing: test skipped");
        return;
    };
    let socket = format!("tcanvas-e2e-dispatch-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("tcanvas-e2e-dispatch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: only test in this binary, set before any other app thread exists.
    unsafe {
        std::env::set_var("TCANVAS_TMUX_SOCKET", &socket);
        std::env::set_var("TCANVAS_AGENT", &agent);
        std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        let wslenv = std::env::var("WSLENV").unwrap_or_default();
        let forwarded = "GIT_CONFIG_GLOBAL/u:GIT_CONFIG_NOSYSTEM/u";
        std::env::set_var("WSLENV", format!("{forwarded}{}", if wslenv.is_empty() { String::new() } else { format!(":{wslenv}") }));
        if !cfg!(windows)
            && let Some(bash) = ["/usr/bin/bash", "/bin/bash"].into_iter().find(|p| std::path::Path::new(p).exists())
        {
            std::env::set_var("SHELL", bash);
        }
    }
    let mut cleanup = Cleanup { socket, dir: dir.clone(), folders: Vec::new() };
    let home = sh("mktemp -d /tmp/tcanvas-e2e-dispatch-home-XXXXXX", &[]);
    cleanup.folders.push(home.clone());
    sh(r#"cd "$1" && : > .zshrc && : > .bashrc && echo '. ~/.bashrc' > .bash_profile && mkdir dispatcher"#, &[&home]);
    // SAFETY: as above.
    unsafe { std::env::set_var("TCANVAS_TEST_HOME", &home) };
    let init = r#"cd "$1" && git init -q -b main && printf '.claude/\n' > .gitignore && git add . && git -c user.name=T -c user.email=t@example.com -c commit.gpgsign=false commit -q -m init"#;
    let shop = sh("mktemp -d /tmp/tcanvas-e2e-dispatch-shop-XXXXXX", &[]);
    cleanup.folders.push(shop.clone());
    sh(init, &[&shop]);
    let blog = sh("mktemp -d /tmp/tcanvas-e2e-dispatch-blog-XXXXXX", &[]);
    cleanup.folders.push(blog.clone());
    sh(init, &[&blog]);
    let notes = sh("mktemp -d /tmp/tcanvas-e2e-dispatch-notes-XXXXXX", &[]);
    cleanup.folders.push(notes.clone());
    let script = format!("{home}/fake-agent.sh");
    sh(r#"printf '%s' "$2" > "$1""#, &[&script, FAKE_AGENT]);
    let mut cli = Cli { agent: agent.clone(), home: home.clone(), pane: None };
    // The dispatcher's own folder: in no project.
    let outside = format!("{home}/dispatcher");

    let mut h = harness(&dir);
    h.step();
    let fake = CommandTemplate { name: "Fake agent".into(), command: format!("bash '{script}' {{task_ref}}"), task: true };
    {
        let world = &mut h.state_mut().world;
        world.projects.push(project("notes", "notes", &notes, Vec::new()));
        world.projects.push(project("shop", "shop", &shop, vec![fake]));
        // No task command: an agent cannot start its tasks.
        world.projects.push(project("blog", "blog", &blog, Vec::new()));
        // Its name starts as the shop's does.
        world.projects.push(project("shopadmin", "shop admin", &notes, Vec::new()));
        // The dispatcher's project, as "New dispatcher" leaves it.
        world.projects.push(project("disp", "Dispatcher", &format!("{home}/dispatcher"), Vec::new()));
        world.settings.dispatcher = Some("disp".into());
        world.settings.agents_start_tasks = true;
    }
    // The dispatcher's terminal, then the person works in `notes`, in its terminal.
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("disp".into()), command: None, setup: None, cwd: None }]);
    h.state_mut().dispatch(vec![Event::EnterSpace("notes".into()), Event::NewCard { project: Some("notes".into()), command: None, setup: None, cwd: None }]);
    wait(&mut h, "the agent, the terminals and the shop's task list", 90, |h| {
        let app = h.state();
        matches!(app.agent_state(), LinkState::Connected { .. })
            && app.world.cards.iter().any(|c| c.project.as_deref() == Some("notes") && app.cards.is_running(&c.id))
            && app.world.cards.iter().any(|c| c.project.as_deref() == Some("disp") && app.cards.is_running(&c.id))
            && app.tasks.board("shop").is_some_and(|b| b.list.is_some())
            && app.worktrees.list("shop").is_some()
    });
    // The commands run as if in the dispatcher's pane.
    let disp = h.state().world.cards.iter().find(|c| c.project.as_deref() == Some("disp")).unwrap().session();
    let socket_path = sh(r#"echo "${TMUX_TMPDIR:-/tmp}/tmux-$(id -u)/$1""#, &[&cleanup.socket]);
    let mut pane_id = String::new();
    let start = Instant::now();
    while !pane_id.starts_with('%') {
        assert!(start.elapsed() < Duration::from_secs(30), "no pane for {disp}: {pane_id:?}");
        h.step();
        let out = in_wsl("tmux").args(["-L", &cleanup.socket, "list-panes", "-t", &format!("={disp}"), "-F", "#{pane_id}"]).output().unwrap();
        pane_id = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or_default().trim().to_string();
        std::thread::sleep(Duration::from_millis(100));
    }
    cli.pane = Some((format!("{socket_path},0,0"), pane_id));
    let typing = h.state().world.cards.iter().find(|c| c.project.as_deref() == Some("notes")).unwrap().id.clone();
    h.state_mut().dispatch(vec![Event::GoToCard(typing.clone())]);
    h.step();
    let before = (h.state().world.space.clone(), h.state().world.focused.clone());
    assert_eq!(before, (Some("notes".to_string()), Some(typing.clone())));

    // The projects reach WSL.
    let mut listed = String::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) && !listed.contains("blog") {
        h.step();
        listed = cli.run(&outside, &["projects"]).stdout;
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(listed.contains(&format!("shop  (id shop)\n  {shop}\n")) && listed.contains("blog  (id blog)"), "{listed}");

    // Which project: the exact name wins over a longer one, a start of two names is ambiguous.
    let ambiguous = cli.run(&outside, &["task", "list", "--project", "sho"]);
    assert_eq!(ambiguous.code, Some(1));
    assert!(ambiguous.stderr.contains("ambiguous") && ambiguous.stderr.contains("shop admin (id shopadmin)"), "{}", ambiguous.stderr);
    let unique = cli.run(&outside, &["task", "add", "--project", "shop a", "--", "Nope"]);
    assert_eq!(unique.code, Some(1), "a start of a name never names a project to write to: {}", unique.stdout);
    assert!(unique.stderr.contains("No project named exactly"), "{}", unique.stderr);

    // 1. A start, from outside every project, with a title written to hurt.
    let title = "Fix \"quotes\" 'single' $(touch pwned-title) `touch pwned-tick`; {task}";
    let first = cli.add(&outside, "shop", title, &[]);
    wait(&mut h, "the task in the app's list", 30, |h| h.state().tasks.board("shop").and_then(|b| b.list.as_ref()).is_some_and(|l| l.tasks.iter().any(|t| t.reference == first)));
    let out = cli.run_with(&mut h, &outside, &["task", "start", &first, "--project", "shop", "--wait", "120"]);
    assert_eq!(out.code, Some(0), "stdout: {}\nstderr: {}", out.stdout, out.stderr);
    let session = out
        .stdout
        .trim()
        .strip_prefix(&format!("Started #{first}: its coding agent runs in the tcanvas terminal "))
        .and_then(|s| s.strip_suffix('.'))
        .unwrap_or_else(|| panic!("{}", out.stdout))
        .to_string();
    let card = h.state().world.cards.iter().find(|c| c.session() == session).unwrap_or_else(|| panic!("no card for {session}")).clone();
    assert_eq!(card.project.as_deref(), Some("shop"), "the task's card is in its project");
    let worktree = card.cwd.clone().expect("its folder");
    assert!(worktree.starts_with(&format!("{shop}/.claude/worktrees/")), "in a new worktree: {worktree}");
    wait(&mut h, "the fake agent ran for the task", 60, |_| exists_wsl(&format!("{home}/ran-{first}")));
    assert_eq!((h.state().world.space.clone(), h.state().world.focused.clone()), before, "the person stays where they were, with the keyboard");
    assert!(!h.state().world.activity_open);
    wait(&mut h, "a toast says it", 10, |h| h.query_by_label_contains("Dispatcher started").is_some());
    let toast = format!("Dispatcher started \u{201c}{title}\u{201d} in shop");
    assert!(h.query_by_label(&toast).is_some(), "the toast names the task as written: {toast}");
    let shown = cli.run(&outside, &["task", "show", &first, "--project", "shop"]);
    assert!(shown.stdout.contains("Started by an agent"), "the task's notes say it: {}", shown.stdout);
    let pwned = sh(r#"find "$1" "$2" "$3" -maxdepth 1 -name 'pwned*'"#, &[&home, &worktree, &outside]);
    assert!(pwned.is_empty(), "the task's text ran: {pwned}");

    // 1b. Outside the dispatcher's terminal: refused, nothing opens.
    let elsewhere_ref = cli.add(&outside, "shop", "Not from the dispatcher", &[]);
    wait(&mut h, "that task in the app's list", 30, |h| h.state().tasks.board("shop").and_then(|b| b.list.as_ref()).is_some_and(|l| l.tasks.iter().any(|t| t.reference == elsewhere_ref)));
    let pane = cli.pane.take();
    let elsewhere = cli.run_with(&mut h, &outside, &["task", "start", &elsewhere_ref, "--project", "shop", "--wait", "60", "--json"]);
    cli.pane = pane;
    assert_eq!(elsewhere.code, Some(1), "{}{}", elsewhere.stdout, elsewhere.stderr);
    assert!(elsewhere.stdout.contains("\"not_dispatcher\"") && elsewhere.stdout.contains("dispatcher's terminals"), "{}", elsewhere.stdout);
    assert_eq!(h.state().world.cards.iter().filter(|c| c.project.as_deref() == Some("shop")).count(), 1, "nothing opened");

    // 2. The same task again: refused (its card runs).
    let again = cli.run_with(&mut h, &outside, &["task", "start", &first, "--project", "shop", "--wait", "60"]);
    assert_eq!(again.code, Some(1), "{}{}", again.stdout, again.stderr);
    assert!(again.stdout.starts_with("Not started:"), "{}", again.stdout);
    assert_eq!(h.state().world.cards.iter().filter(|c| c.project.as_deref() == Some("shop")).count(), 1, "no second card");

    // 3. A project without a task command: refused by the app, nothing opens.
    let post = cli.add(&outside, "blog", "Write a post", &[]);
    wait(&mut h, "the blog's task in the app's list", 30, |h| h.state().tasks.board("blog").and_then(|b| b.list.as_ref()).is_some_and(|l| l.tasks.iter().any(|t| t.reference == post)));
    let refused = cli.run_with(&mut h, &outside, &["task", "start", &post, "--project", "blog", "--wait", "60"]);
    assert_eq!(refused.code, Some(1), "{}{}", refused.stdout, refused.stderr);
    assert!(refused.stdout.contains("The project blog has no task command: the person sets one in its Tasks tab"), "{}", refused.stdout);
    assert!(!h.state().world.cards.iter().any(|c| c.project.as_deref() == Some("blog")), "nothing opened");

    // 4. "Let agents start tasks" off: refused, said so.
    let second = cli.add(&outside, "shop", "Second", &[]);
    wait(&mut h, "the second task in the app's list", 30, |h| h.state().tasks.board("shop").and_then(|b| b.list.as_ref()).is_some_and(|l| l.tasks.iter().any(|t| t.reference == second)));
    h.state_mut().world.settings.agents_start_tasks = false;
    let off = cli.run_with(&mut h, &outside, &["task", "start", &second, "--project", "shop", "--wait", "60"]);
    assert_eq!(off.code, Some(1));
    assert!(off.stdout.contains("turned off"), "{}", off.stdout);
    h.state_mut().world.settings.agents_start_tasks = true;

    // 5. A task waiting for an unfinished one: refused by the command, without asking the app.
    let later = cli.add(&outside, "shop", "Later", &["--depends-on", &second]);
    let waits = cli.run(&outside, &["task", "start", &later, "--project", "shop", "--wait", "60"]);
    assert_eq!(waits.code, Some(1));
    assert!(waits.stdout.contains("cannot start"), "{}", waits.stdout);
    assert!(waits.took < Duration::from_secs(20), "at once: {:?}", waits.took);

    // 6. Two more starts (three running), then a fourth: too many.
    let third = cli.add(&outside, "shop", "Third", &[]);
    wait(&mut h, "the third task in the app's list", 30, |h| h.state().tasks.board("shop").and_then(|b| b.list.as_ref()).is_some_and(|l| l.tasks.iter().any(|t| t.reference == third)));
    for reference in [&second, &third] {
        let out = cli.run_with(&mut h, &outside, &["task", "start", reference, "--project", "shop", "--wait", "120"]);
        assert_eq!(out.code, Some(0), "#{reference}: {}{}", out.stdout, out.stderr);
    }
    assert_eq!(h.state().world.cards.iter().filter(|c| c.project.as_deref() == Some("shop")).count(), 3);
    assert_eq!((h.state().world.space.clone(), h.state().world.focused.clone()), before, "still where they were");
    let fourth = cli.add(&outside, "shop", "Fourth", &[]);
    let limited = cli.run_with(&mut h, &outside, &["task", "start", &fourth, "--project", "shop", "--wait", "60"]);
    assert_eq!(limited.code, Some(1));
    assert!(limited.stdout.starts_with("Not started: Too many tasks"), "{}", limited.stdout);

    // 7. A path inside a task's worktree names the shop; so does the worktree as current folder.
    let inside = cli.run(&outside, &["task", "list", "--project", &format!("{worktree}/.git"), "--json"]);
    assert!(inside.code == Some(0) && inside.stdout.contains("\"Fourth\""), "{}{}", inside.stdout, inside.stderr);
    let here = cli.run_with(&mut h, &worktree, &["task", "start", &fourth, "--wait", "60"]);
    assert!(here.stdout.contains("Too many tasks"), "the shop, from its worktree: {}{}", here.stdout, here.stderr);

    // 8. The app gone: refused at once, nothing queued.
    drop(h);
    let start = Instant::now();
    while !cli.run(&outside, &["projects"]).stderr.contains("not running") {
        assert!(start.elapsed() < Duration::from_secs(30), "the agent outlived the app");
        std::thread::sleep(Duration::from_millis(100));
    }
    let gone = cli.run(&outside, &["task", "start", &fourth, "--project", "shop", "--wait", "60"]);
    assert_eq!(gone.code, Some(1));
    assert!(gone.stderr.contains("tcanvas is not running"), "{}", gone.stderr);
    assert!(gone.took < Duration::from_secs(10), "at once: {:?}", gone.took);
    let queued = sh(r#"ls "$1/.local/share/tcanvas/requests" | grep -c '\.request$' || true"#, &[&home]);
    assert_eq!(queued, "0", "nothing queued");
    sh(r#"touch "$1/release""#, &[&home]);
    drop(cleanup);
}
