//! End to end: repositories added to a project ("Add a repository…") without relinking its folder. The
//! real app and the real `tcanvas-agent` on throwaway git repositories, a scratch `HOME`, a throwaway
//! tmux socket. git's only configuration makes every clone wait for the test's word.
//!
//! Checks: one created and one cloned in a folder of several, a clone that fails, one that ends after its
//! dialog was closed; one created beside a single repository and one from elsewhere, each merged and
//! cleaned up on its own; all of it kept by a restart, then one taken out, its files left alone.
//!
//! On Windows, the Linux agent must be provided: `TCANVAS_E2E_AGENT=/wsl/path/tcanvas-agent`
//! (see `scripts/test-windows.sh`). Without it, the test is skipped.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use egui::{Key, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use tcanvas::features::agent_link::AgentMode;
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

fn harness(dir: &std::path::Path, lang: Lang, width: f32) -> Harness<'static, App> {
    i18n::set(lang);
    let dir = dir.to_path_buf();
    Harness::builder()
        .with_size(Vec2::new(width, 900.0))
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

fn text(h: &mut Harness<'_, App>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    for _ in 0..3 {
        h.step();
    }
}

fn key(h: &mut Harness<'_, App>, key: Key) {
    h.key_press(key);
    for _ in 0..3 {
        h.step();
    }
}

/// Opens the dialog from the open project's menu.
fn open_dialog(h: &mut Harness<'_, App>, project: &str) {
    click(h, &(i18n::t().project_menu_a11y)(project));
    click(h, i18n::t().add_repo_menu);
    wait(h, "the dialog", 30, |h| h.query_by_label(&(i18n::t().add_repo_title)(project)).is_some());
    for _ in 0..5 {
        h.step();
    }
}

/// Creates one, by name.
fn create(h: &mut Harness<'_, App>, project: &str, name: &str) {
    open_dialog(h, project);
    text(h, name);
    click(h, i18n::t().add_repo_create);
}

/// Asks for a clone, by its address; the dialog stays open.
fn clone(h: &mut Harness<'_, App>, project: &str, url: &str) {
    open_dialog(h, project);
    click(h, i18n::t().add_repo_clone);
    text(h, url);
    key(h, Key::Enter);
}

fn link(h: &mut Harness<'_, App>, id: &str, cwd: &str) {
    h.state_mut().world.projects.push(tcanvas::shell::world::Project {
        id: id.into(),
        name: id.into(),
        color: [94, 129, 244],
        tiles: Default::default(),
        cwd: Some(cwd.into()),
        templates: Vec::new(),
        messages: Vec::new(),
        worktree_location: None,
        task_settings: Default::default(),
        merge_strategy: None,
        hidden_repos: Vec::new(),
        trusted_repos: Vec::new(),
        added_repos: Vec::new(),
    });
    h.state_mut().dispatch(vec![Event::EnterSpace(id.into())]);
}

#[test]
fn repositories_join_a_project_and_leave_it_without_relinking_its_folder() {
    if !in_wsl("git").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("git missing: test skipped");
        return;
    }
    let Some(agent) = agent_path() else {
        eprintln!("TCANVAS_E2E_AGENT missing: test skipped");
        return;
    };
    let socket = format!("tcanvas-e2e-add-repo-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("tcanvas-e2e-add-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut cleanup = Cleanup { socket: socket.clone(), dir: dir.clone(), folders: Vec::new() };
    let home = sh("mktemp -d /tmp/tcanvas-e2e-add-repo-home-XXXXXX", &[]);
    cleanup.folders.push(home.clone());
    // A clone waits for the file `go`, or fails on `fail`.
    sh(
        r#"cd "$1" && : > .zshrc && : > .bashrc && cat > wait.sh <<EOF && chmod +x wait.sh && printf '[uploadpack]\n\tpackObjectsHook = %s/wait.sh\n' "$1" > gitconfig
#!/bin/sh
: > '$1/started'
while [ ! -e '$1/go' ]; do [ -e '$1/fail' ] && exit 1; [ -d '$1' ] || exit 1; sleep 0.05; done
exec "\$@"
EOF"#,
        &[&home],
    );
    // SAFETY: only test in this binary, set before any other app thread exists.
    unsafe {
        std::env::set_var("TCANVAS_TMUX_SOCKET", &socket);
        std::env::set_var("TCANVAS_AGENT", &agent);
        std::env::set_var("TCANVAS_TEST_HOME", &home);
        std::env::set_var("GIT_CONFIG_GLOBAL", format!("{home}/gitconfig"));
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        let wslenv = std::env::var("WSLENV").unwrap_or_default();
        std::env::set_var("WSLENV", format!("GIT_CONFIG_GLOBAL/u:GIT_CONFIG_NOSYSTEM/u{}", if wslenv.is_empty() { String::new() } else { format!(":{wslenv}") }));
    }
    let root = sh("mktemp -d /tmp/tcanvas-e2e-add-repo-XXXXXX", &[]);
    cleanup.folders.push(root.clone());
    let at = |path: &str| format!("{root}/{path}");
    let exists = |path: &str| sh(r#"[ -e "$1" ] && echo yes || echo no"#, &[&at(path)]) == "yes";
    let signal = |name: &str| sh(r#"cd "$1" && rm -f go fail started && : > "$2""#, &[&home, name]);
    sh(r#"mkdir "$1/shop" "$1/other""#, &[&root]);
    for name in ["shop/api", "source", "solo", "other/site"] {
        sh(REPO, &[&at(name)]);
    }

    // 1. A folder of several, in the narrowest window.
    let mut h = harness(&dir, Lang::En, 640.0);
    h.step();
    link(&mut h, "shop", &at("shop"));
    let k = |project: &str, path: &str| repo::key(project, &at(path));
    let trees = |h: &Harness<'_, App>, key: &str| h.state().worktrees.list(key).map(|l| l.worktrees.len());
    wait(&mut h, "its repository", 60, |h| trees(h, &k("shop", "shop/api")) == Some(2));
    create(&mut h, "shop", "caf\u{e9} site");
    wait(&mut h, "the one created", 60, |h| h.state().world.repos("shop") == [k("shop", "shop/api"), k("shop", "shop/caf\u{e9} site")]);
    assert_eq!(sh(r#"cat "$1/.git/HEAD""#, &[&at("shop/caf\u{e9} site")]), "ref: refs/heads/main");
    assert!(h.query_by_label("Add a repository to shop").is_none(), "closed");

    // A clone that cannot be: said there, nothing left behind.
    clone(&mut h, "shop", &format!("file://{}", at("missing")));
    wait(&mut h, "why it failed", 30, |h| h.query_by_label_contains("git refused").is_some());
    assert!(!exists("shop/missing"));
    key(&mut h, Key::Escape);
    // The dialog closed while it runs: it goes on, and a toast says how it ended.
    let started = |home: &str| sh(r#"[ -e "$1/started" ] && echo yes || echo no"#, &[home]) == "yes";
    for (outcome, joins) in [("fail", false), ("go", true)] {
        signal("wait");
        clone(&mut h, "shop", &format!("file://{}", at("source")));
        wait(&mut h, "the clone runs", 30, |_| started(&home));
        assert!(h.query_by_label(i18n::t().add_repo_working).is_some());
        key(&mut h, Key::Escape);
        assert!(h.query_by_label("Add a repository to shop").is_none(), "closed");
        signal(outcome);
        let said = if joins { "source added" } else { "source not added" };
        wait(&mut h, said, 60, |h| h.query_all_by_label_contains(said).next().is_some());
        assert_eq!(exists("shop/source"), joins, "a clone that fails leaves nothing");
    }
    wait(&mut h, "the clone, followed", 60, |h| h.state().world.repos("shop").contains(&k("shop", "shop/source")));
    assert_eq!(sh(r#"cat "$1/a.txt""#, &[&at("shop/source")]), "one");
    assert!(h.state().world.projects[0].added_repos.is_empty(), "found in its folder");
    h.state_mut().save_now();
    drop(h);

    // 2. A project on a single repository, its worktree shown: one from elsewhere joins it.
    let mut h = harness(&dir, Lang::Fr, 1400.0);
    h.step();
    link(&mut h, "solo", &at("solo"));
    wait(&mut h, "its worktrees", 60, |h| trees(h, "solo") == Some(2));
    h.state_mut().dispatch(vec![Event::ViewWorktree("solo".into(), Some(at("solo/.claude/worktrees/login")))]);
    wait(&mut h, "its worktree shown", 30, |h| h.state().world.viewed_worktrees.contains_key("solo"));
    open_dialog(&mut h, "solo");
    click(&mut h, "Déjà ici…");
    for folder in ["other", "site"] {
        click(&mut h, &format!("Ouvrir le dossier {folder}"));
    }
    wait(&mut h, "its folder", 30, |h| h.query_by_label(i18n::t().git_repo).is_some());
    click(&mut h, "Ajouter ce dépôt");
    let (own, site) = (k("solo", "solo"), k("solo", "other/site"));
    wait(&mut h, "both", 60, |h| trees(h, &own) == Some(2) && trees(h, &site) == Some(2));
    assert_eq!(h.state().world.repos("solo"), [site.clone(), own.clone()]);
    // A new one goes beside it, never inside.
    create(&mut h, "solo", "blog");
    let blog = k("solo", "blog");
    wait(&mut h, "the one beside", 60, |h| h.state().world.repos("solo").contains(&blog) && trees(h, &blog).is_some());
    assert!(exists("blog/.git") && !exists("solo/blog"));
    assert_eq!(h.state().world.project("solo").unwrap().cwd.as_deref(), Some(at("solo").as_str()));

    // 3. The same branch and worktree name in both: each merged and cleaned up on its own.
    for (repo, path, other) in [(&site, "other/site", "solo"), (&own, "solo", "other/site")] {
        let before = state(&at(other));
        h.state_mut().dispatch(vec![Event::ReviewWorktree { project: repo.clone(), path: at(path) + "/.claude/worktrees/login" }]);
        click(&mut h, "Fusionner…");
        wait(&mut h, "the confirmation", 10, |h| h.state().changes.has_dialog());
        click(&mut h, "Fusionner");
        let follow_up = (i18n::t().merge_remove_with_branch)("login");
        wait(&mut h, "merged", 60, |h| h.query_by_label(&follow_up).is_some());
        assert_eq!(sh(r#"cat "$1/login.txt""#, &[&at(path)]), "login");
        wait(&mut h, "merged, says the list", 60, |h| h.state().worktrees.list(repo).is_some_and(|l| l.worktrees.iter().any(|w| w.merged == Some(true) && w.branch_deletable)));
        click(&mut h, &follow_up);
        click(&mut h, "Supprimer");
        wait(&mut h, "one worktree left there", 60, |h| trees(h, repo) == Some(1));
        assert_eq!(sh(r#"git -C "$1" branch --list login"#, &[&at(path)]), "");
        assert_eq!(state(&at(other)), before, "the other one is left alone");
    }

    // 4. Kept by a restart; one taken out from the menu, its files as they were.
    h.state_mut().save_now();
    drop(h);
    let mut h = harness(&dir, Lang::Fr, 640.0);
    h.state_mut().dispatch(vec![Event::EnterSpace("solo".into())]);
    wait(&mut h, "all three again", 60, |h| h.state().world.repos("solo") == [blog.clone(), site.clone(), own.clone()] && trees(h, &site).is_some());
    let before = state(&at("other/site"));
    h.state_mut().dispatch(vec![Event::PickRepo(site.clone())]);
    click(&mut h, "Menu du projet solo");
    click(&mut h, "Dépôts");
    // Its button and the other one's have the same words: the first is by name.
    wait(&mut h, "its entry", 30, |h| h.query_all_by_label("Retirer du projet").count() == 2);
    h.query_all_by_label("Retirer du projet").nth(1).unwrap().click();
    wait(&mut h, "it left", 30, |h| h.state().world.repos("solo") == [blog.clone(), own.clone()]);
    assert_eq!(h.state().world.active_repo("solo"), None, "no longer picked");
    h.state_mut().dispatch(vec![Event::RemoveRepo { project: "solo".into(), path: at("blog") }]);
    wait(&mut h, "a single repository again", 30, |h| h.state().world.repos("solo").is_empty() && trees(h, "solo") == Some(1) && trees(h, &own).is_none());
    assert_eq!(state(&at("other/site")), before);
    assert!(exists("blog/.git"));
    drop(h);
    drop(cleanup);
}
