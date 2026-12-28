//! End to end: a project on a folder of several repositories. The real app and the real
//! `tcanvas-agent` on throwaway git repositories (git sees neither the user's nor the system's
//! configuration), a scratch `HOME`, a throwaway tmux socket.
//!
//! Checks: two repositories with the same branch and the same worktree name are never mixed up, a
//! merge and a cleanup in one leave the other byte for byte as it was; a repository that comes or goes
//! is followed or forgotten, even while it is reviewed; more of them than the agent lists; a terminal
//! really starts in the repository picked.
//!
//! On Windows, the Linux agent must be provided: `TCANVAS_E2E_AGENT=/wsl/path/tcanvas-agent`
//! (see `scripts/test-windows.sh`). Without it, the test is skipped.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use egui::Vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use tcanvas::features::agent_link::{AgentMode, LinkState};
use tcanvas::features::terminal_card::Launcher;
use tcanvas::shell::event::Event;
use tcanvas::shell::i18n::{self, Lang};
use tcanvas::shell::repo;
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

/// A name with a space and an accent, next to a plain one.
const API: &str = "api";
const WEB: &str = "caf\u{e9} web";

/// Creates the repository `$1`, one commit on `main`, and its worktree `login`, one commit ahead.
const REPO: &str = r#"git init -q -b main "$1" && cd "$1" && git config user.name T && git config user.email t@example.com && git config commit.gpgsign false
printf '.claude/\n' > .gitignore && echo one > a.txt && git add . && git commit -q -m init
git worktree add -q -b login .claude/worktrees/login && cd .claude/worktrees/login && echo login > login.txt && git add . && git commit -q -m "Log in""#;

/// All that git and the folders say of a repository: its branches, worktrees, status and files.
fn state(repo: &str) -> String {
    sh(r#"cd "$1" && git for-each-ref && git worktree list && git status --porcelain --branch && find . -path ./.git -prune -o -type f -print | sort"#, &[repo])
}

fn click(h: &mut Harness<'_, App>, label: &str) {
    wait(h, label, 30, |h| h.query_by_label(label).is_some());
    // Two quick clicks are a double click.
    for _ in 0..30 {
        h.step();
    }
    h.get_by_label(label).click();
    for _ in 0..3 {
        h.step();
    }
}

#[test]
fn repositories_of_one_folder_are_merged_cleaned_up_and_forgotten_on_their_own() {
    if !in_wsl("git").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("git missing: test skipped");
        return;
    }
    let Some(agent) = agent_path() else {
        eprintln!("TCANVAS_E2E_AGENT missing: test skipped");
        return;
    };
    let socket = format!("tcanvas-e2e-repos-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("tcanvas-e2e-repos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut cleanup = Cleanup { socket: socket.clone(), dir: dir.clone(), folders: Vec::new() };
    let home = sh("mktemp -d /tmp/tcanvas-e2e-repos-home-XXXXXX", &[]);
    cleanup.folders.push(home.clone());
    // No first-run questions from the shells, nor the user's own startup files.
    sh(r#"cd "$1" && : > .zshrc && : > .bashrc"#, &[&home]);
    // SAFETY: only test in this binary, set before any other app thread exists.
    unsafe {
        std::env::set_var("TCANVAS_TMUX_SOCKET", &socket);
        std::env::set_var("TCANVAS_AGENT", &agent);
        std::env::set_var("TCANVAS_TEST_HOME", &home);
        // Git, here and in the agent, never sees the user's configuration (Windows passes these
        // to WSL through `WSLENV`).
        std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        let wslenv = std::env::var("WSLENV").unwrap_or_default();
        std::env::set_var("WSLENV", format!("GIT_CONFIG_GLOBAL/u:GIT_CONFIG_NOSYSTEM/u{}", if wslenv.is_empty() { String::new() } else { format!(":{wslenv}") }));
    }
    let shop = sh("mktemp -d /tmp/tcanvas-e2e-repos-shop-XXXXXX", &[]);
    cleanup.folders.push(shop.clone());
    let folder = |name: &str| format!("{shop}/{name}");
    let key = |name: &str| repo::key("shop", &folder(name));
    let login = |name: &str| format!("{}/.claude/worktrees/login", folder(name));
    for name in [API, WEB] {
        sh(REPO, &[&folder(name)]);
    }

    let mut h = harness(&dir);
    h.step();
    h.state_mut().world.projects.push(tcanvas::shell::world::Project {
        id: "shop".into(),
        name: "shop".into(),
        color: [94, 129, 244],
        tiles: Default::default(),
        cwd: Some(shop.clone()),
        templates: Vec::new(),
        messages: Vec::new(),
        worktree_location: None,
        task_settings: Default::default(),
        merge_strategy: None,
        hidden_repos: Vec::new(),
        trusted_repos: Vec::new(),
        added_repos: Vec::new(),
    });
    h.state_mut().dispatch(vec![Event::EnterSpace("shop".into())]);
    let trees = |h: &Harness<'_, App>, name: &str| h.state().worktrees.list(&key(name)).map(|l| l.worktrees.len());
    wait(&mut h, "the worktrees of both", 60, |h| trees(h, API) == Some(2) && trees(h, WEB) == Some(2));
    assert!(matches!(h.state().agent_state(), LinkState::Connected { .. }));
    assert_eq!(h.state().world.repos("shop"), [key(API), key(WEB)]);
    let before = state(&folder(API));

    // 0. The shell of a new terminal starts in the repository picked, then in the whole folder again.
    for (picked, at) in [(key(WEB), folder(WEB)), ("shop".to_string(), shop.clone())] {
        h.state_mut().dispatch(vec![Event::PickRepo(picked)]);
        h.step();
        h.state_mut().dispatch(vec![Event::NewCard { project: None, command: None, setup: None, cwd: None }]);
        let card = h.state().world.cards.last().expect("a new terminal").id.clone();
        wait(&mut h, &format!("a shell in {at}"), 60, |h| h.state().world.card(&card).and_then(|c| c.info.as_ref()).and_then(|i| i.cwd.as_deref()) == Some(at.as_str()));
    }

    // 1. The branch "login" of one is merged: the other one's stays as it is.
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: key(WEB), path: login(WEB) }]);
    click(&mut h, "Merge…");
    wait(&mut h, "the confirmation", 10, |h| h.state().changes.has_dialog());
    click(&mut h, "Merge");
    wait(&mut h, "merged", 60, |h| h.query_by_label("Remove the worktree and the branch login…").is_some());
    assert_eq!(sh(r#"cat "$1/login.txt""#, &[&folder(WEB)]), "login");
    assert_eq!(state(&folder(API)), before, "the merge left it alone");

    // 2. Its worktree and its branch are cleaned up, not those of the same name next to it.
    wait(&mut h, "merged, says the list", 60, |h| {
        h.state().worktrees.list(&key(WEB)).is_some_and(|l| l.worktrees.iter().any(|w| w.path == login(WEB) && w.merged == Some(true) && w.branch_deletable))
    });
    click(&mut h, "Remove the worktree and the branch login…");
    assert!(h.query_by_label(&format!("Clean up worktrees - {WEB}")).is_some());
    click(&mut h, "Delete");
    wait(&mut h, "one worktree left there", 60, |h| trees(h, WEB) == Some(1));
    assert_eq!(sh(r#"git -C "$1" branch --list login"#, &[&folder(WEB)]), "");
    assert_eq!(state(&folder(API)), before, "the cleanup left it alone");
    h.state_mut().dispatch(vec![Event::ShowChanges]);

    // 3. A repository that goes while it is reviewed is forgotten; a new one is followed.
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: key(API), path: login(API) }]);
    wait(&mut h, "its review", 30, |h| h.state().changes.review(&key(API)).is_some_and(|r| r.summary.is_some()));
    sh(r#"rm -rf "$1""#, &[&folder(API)]);
    wait(&mut h, "it is gone", 60, |h| h.state().world.repos("shop") == [key(WEB)] && trees(h, API).is_none());
    assert!(!h.state().changes.reviewing(&key(API)));
    sh(REPO, &[&folder("docs")]);
    wait(&mut h, "the new one", 60, |h| trees(h, "docs") == Some(2));
    assert_eq!(h.state().world.repos("shop"), [key(WEB), key("docs")]);

    // 4. Twenty-five of them: the first twenty by name, each with its branch, and the rest said.
    sh(r#"cd "$1" && for i in $(seq -w 1 23); do git init -q -b main "service-$i" || exit 1; done"#, &[&shop]);
    wait(&mut h, "the first twenty", 90, |h| h.state().world.repos("shop").len() == 20 && h.state().world.repos("shop").iter().all(|k| h.state().worktrees.list(k).is_some()));
    assert_eq!(h.state().changes.set("shop").map(|s| s.repos_omitted), Some(5));
    drop(h);
    drop(cleanup);
}
