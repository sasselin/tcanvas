//! End to end: the activity view fed by the real `tcanvas-agent` and tmux, the way a coding agent's
//! hooks feed it. Real PTYs (ConPTY + wsl.exe on Windows) + real tmux on a throwaway socket, with a
//! scratch `HOME`.
//!
//! The coding agent is a stand-in: a script named `claude` that runs `tcanvas-agent hook <event>`
//! with the payload files named on each line it reads, as Claude Code's hooks would. Checks:
//! - seven subagents that never announced themselves (no `SubagentStart`: started before the hooks
//!   told) show as seven nodes under their agent, from their tool calls alone;
//! - what answers the view's opening (the journal's backfill) builds the graph without moving;
//! - closing and opening the view again sends the backfill again: nothing is shown or counted twice;
//! - a failed `Bash` (a non-zero exit code) says "failed";
//! - "Only active projects" hides a project where nothing works.
//!
//! On Windows, the Linux agent must be provided: `TCANVAS_E2E_AGENT=/wsl/path/tcanvas-agent`
//! (see `scripts/test-windows.sh`). Without it, the test is skipped.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use egui::Vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use tcanvas::features::activity::graph::{self, Scene};
use tcanvas::features::agent_link::{AgentMode, LinkState};
use tcanvas::features::terminal_card::Launcher;
use tcanvas::shell::event::{Event, SendOutcome};
use tcanvas::shell::i18n::{self, Lang};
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

/// Runs a script on the Linux side; what it printed.
fn sh(script: &str, args: &[&str]) -> String {
    let out = in_wsl("sh").args(["-c", script, "sh"]).args(args).output().unwrap();
    assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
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

fn harness(dir: &Path) -> Harness<'static, App> {
    i18n::set(Lang::En);
    let dir = dir.to_path_buf();
    Harness::builder()
        .with_size(Vec2::new(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .allow_missing_glyphs()
        .build_eframe(move |cc| App::new(&cc.egui_ctx, Config { launcher: Launcher::Tmux, agent: AgentMode::Spawn, config_dir: dir, os_toasts: false, update_check: false }))
}

/// Runs the app in real time until `cond` holds.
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
    let names: Vec<String> = h.query_all_by(|n| n.label().is_some_and(|l| l.contains("agent") || l.starts_with("Project "))).map(|n| n.accesskit_node().label().unwrap_or_default()).collect();
    panic!("timed out: {what}\nagent: {:?}\nnodes: {names:#?}\nscreens:\n{}", app.agent_state(), screens.join("\n-----\n"));
}

/// Runs the app in real time for a while.
fn run_for(h: &mut Harness<'_, App>, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Kills the throwaway tmux server, removes its socket, the config dir and the scratch home, even
/// when the test fails.
struct Cleanup {
    socket: String,
    dir: PathBuf,
    home: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = in_wsl("tmux").args(["-L", &self.socket, "kill-server"]).output();
        let rm = r#"rm -f "${TMUX_TMPDIR:-/tmp}/tmux-$(id -u)/$1"; rm -rf "$2""#;
        let _ = in_wsl("sh").args(["-c", rm, "sh", &self.socket, &self.home]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The nodes whose accessibility name starts with `prefix`.
fn names(h: &Harness<'_, App>, prefix: &str) -> Vec<String> {
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with(prefix))).map(|n| n.accesskit_node().label().unwrap_or_default()).collect()
}

/// Every motion the graph holds, whenever it was born: at a time far before any of them, each one
/// is just starting (`along` 0) and shows, as long as both its ends do.
fn every_motion(h: &Harness<'_, App>) -> Scene {
    let app = h.state();
    let hubs = graph::hubs_of(&app.world);
    let agents = graph::agents_of(&app.world, app.activity.graph().told());
    app.activity.graph().scene(&hubs, &agents, -1.0e9)
}

/// A Claude Code `PostToolUse` payload: a `Read` of `path`, by the subagent `agent_id` when given.
fn read_payload(agent_id: Option<&str>, path: &str, n: usize) -> String {
    let mut v = serde_json::json!({
        "session_id": "4f1c-e2e",
        "transcript_path": "/home/me/.claude/projects/x/4f1c.jsonl",
        "cwd": "/home/me/api",
        "permission_mode": "default",
        "hook_event_name": "PostToolUse",
        "tool_name": "Read",
        "tool_input": {"file_path": format!("/home/me/api/{path}")},
        "tool_response": {"type": "text", "file": {"filePath": format!("/home/me/api/{path}"), "content": "fn main() {}"}},
        "tool_use_id": format!("toolu_{n:04}"),
    });
    if let Some(id) = agent_id {
        v["agent_id"] = serde_json::json!(id);
        v["agent_type"] = serde_json::json!("general-purpose");
    }
    v.to_string()
}

/// A Claude Code `PostToolUse` payload of a `Bash` call that exited with `code`.
fn bash_payload(agent_id: Option<&str>, command: &str, code: i64, n: usize) -> String {
    let mut v = serde_json::json!({
        "session_id": "4f1c-e2e",
        "cwd": "/home/me/api",
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command, "description": "Run it"},
        "tool_response": {"stdout": "", "stderr": "error: could not compile", "interrupted": false, "isImage": false, "exit_code": code},
        "tool_use_id": format!("toolu_{n:04}"),
    });
    if let Some(id) = agent_id {
        v["agent_id"] = serde_json::json!(id);
        v["agent_type"] = serde_json::json!("general-purpose");
    }
    v.to_string()
}

struct Scenes {
    h: Harness<'static, App>,
    socket: String,
    home: String,
    /// The stand-in's terminal.
    id: String,
    /// Payload files written so far.
    payloads: usize,
}

impl Scenes {
    fn target(&self) -> String {
        format!("=tc_{}:", self.id)
    }

    /// A line typed in the terminal by the app.
    fn run(&mut self, line: &str) {
        let id = self.id.clone();
        self.h.state_mut().dispatch(vec![Event::SendText { card: id.clone(), text: line.into(), enter: true, only_if_ready: false, agent: None }]);
        wait(&mut self.h, "the line is typed", 15, |h| h.state().cards.last_outcome(&id) == Some(&SendOutcome::Sent));
    }

    /// Lines typed in the pane from outside (to the stand-in), without the app.
    fn type_in(&self, line: &str) {
        let out = in_wsl("tmux").args(["-L", &self.socket, "send-keys", "-t", &self.target(), "-l", line]).output().unwrap();
        assert!(out.status.success());
        let out = in_wsl("tmux").args(["-L", &self.socket, "send-keys", "-t", &self.target(), "Enter"]).output().unwrap();
        assert!(out.status.success());
    }

    /// The stand-in runs the hook `event` with each payload, in order, then says how many it ran.
    fn hooks(&mut self, event: &str, payloads: &[String]) {
        let mut names = Vec::new();
        for p in payloads {
            self.payloads += 1;
            let name = format!("p{}.json", self.payloads);
            sh(r#"printf '%s' "$2" > "$1""#, &[&format!("{}/{name}", self.home), p]);
            names.push(format!("{}/{name}", self.home));
        }
        let done = format!("done{}", self.payloads);
        let path = format!("{}/{done}", self.home);
        self.type_in(&format!("{event} {path} {}", names.join(" ")));
        let start = Instant::now();
        while !in_wsl("test").args(["-e", &path]).status().is_ok_and(|s| s.success()) {
            assert!(start.elapsed() < Duration::from_secs(20), "the stand-in ran its hooks ({done})");
            self.h.step();
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn toggle_view(&mut self) {
        self.h.state_mut().dispatch(vec![Event::ToggleActivity]);
        self.h.step();
    }
}

#[test]
fn the_activity_view_shows_what_the_hooks_of_a_real_pane_tell() {
    if !in_wsl("tmux").arg("-V").output().is_ok_and(|o| o.status.success()) {
        eprintln!("tmux missing: test skipped");
        return;
    }
    let Some(agent) = agent_path() else {
        eprintln!("TCANVAS_E2E_AGENT missing: test skipped");
        return;
    };
    let socket = format!("tcanvas-e2e-activity-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("tcanvas-e2e-activity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = sh("mktemp -d /tmp/tcanvas-e2e-activity-XXXXXX", &[]);
    let _cleanup = Cleanup { socket: socket.clone(), dir: dir.clone(), home: home.clone() };
    // A plain prompt, and the stand-in: each line it reads is `<event> <done file> <payload>...`.
    let rc = r#"cd "$1" && printf '%s\n' "PS1='\$ '" 'IGNOREEOF=9' > .bashrc && echo '. ~/.bashrc' > .bash_profile && printf '%s\n' "PS1='%% '" 'setopt ignore_eof' > .zshrc
mkdir -p bin && cat > bin/claude <<'EOF'
#!/bin/sh
while read -r event done rest; do
  for f in $rest; do "$TC_AGENT" hook "$event" < "$f" > /dev/null; done
  : > "$done"
done
EOF
chmod +x bin/claude"#;
    sh(rc, &[&home]);
    // SAFETY: only test in this binary, set before any other app thread exists.
    unsafe {
        std::env::set_var("TCANVAS_TMUX_SOCKET", &socket);
        std::env::set_var("TCANVAS_TEST_HOME", &home);
        std::env::set_var("TCANVAS_AGENT", &agent);
        if !cfg!(windows)
            && let Some(bash) = ["/usr/bin/bash", "/bin/bash"].into_iter().find(|p| Path::new(p).exists())
        {
            std::env::set_var("SHELL", bash);
        }
    }

    let mut h = harness(&dir);
    h.step();
    for (id, name) in [("api", "api"), ("quiet", "quiet")] {
        h.state_mut().world.projects.push(tcanvas::shell::world::Project {
            id: id.into(),
            name: name.into(),
            color: [94, 129, 244],
            tiles: Default::default(),
            cwd: Some(home.clone()),
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
            hidden_repos: Vec::new(),
            trusted_repos: Vec::new(),
            added_repos: Vec::new(),
        });
    }
    wait(&mut h, "agent connected", 30, |h| matches!(h.state().agent_state(), LinkState::Connected { .. }));
    // A terminal in the quiet project, at its prompt; then the stand-in's terminal in "api".
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("quiet".into()), command: None, setup: None, cwd: None }]);
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("api".into()), command: None, setup: None, cwd: None }]);
    let id = h.state().world.cards.iter().find(|c| c.project.as_deref() == Some("api")).unwrap().id.clone();
    wait(&mut h, "its shell", 30, |h| h.state().cards.screen_text(&id).is_some_and(|s| !s.trim().is_empty()) && h.state().world.card(&id).is_some_and(|c| c.info.is_some()));
    let mut s = Scenes { h, socket, home: home.clone(), id: id.clone(), payloads: 0 };
    s.run(&format!("TC_AGENT='{agent}' \"$HOME/bin/claude\""));
    // The stand-in in front, named claude: a Claude Code agent.
    wait(&mut s.h, "the stand-in runs", 20, |h| h.state().world.card(&id).and_then(|c| c.info.as_ref()).and_then(|i| i.command.as_deref()).is_some_and(|c| c.contains("claude")));

    // 1. Before the view opens: a prompt, a call of the agent, then seven subagents that never said
    //    they started, a call each.
    s.hooks("UserPromptSubmit", &[serde_json::json!({"session_id": "4f1c-e2e", "cwd": "/home/me/api", "hook_event_name": "UserPromptSubmit", "prompt": "Review the PDF code"}).to_string()]);
    s.hooks("PostToolUse", &[read_payload(None, "src/lib.rs", 0)]);
    let seven: Vec<String> = (0..7).map(|n| read_payload(Some(&format!("a{n}e2e{n}f00d")), &format!("src/m{n}.rs"), n + 1)).collect();
    s.hooks("PostToolUse", &seven);
    // Old enough that a spark from it would be over, were it shown as live.
    run_for(&mut s.h, 1500);

    // 2. The view opens: the backfill builds the seven subagents under the agent, without moving.
    s.toggle_view();
    wait(&mut s.h, "seven subagents from the backfill", 20, |h| names(h, "general-purpose").len() == 7);
    run_for(&mut s.h, 1500);
    let subs = names(&s.h, "general-purpose");
    assert_eq!(subs.len(), 7, "{subs:#?}");
    assert!(subs.iter().all(|n| n.contains("subagent of Claude Code, api")), "under their agent: {subs:#?}");
    assert_eq!(subs.iter().collect::<std::collections::BTreeSet<_>>().len(), 7, "each its own name: {subs:#?}");
    assert_eq!(s.h.state().activity.graph().running_subagents(), 7);
    assert_eq!(s.h.state().activity.graph().tool_calls(&id), 8);
    assert!(every_motion(&s.h).motions.is_empty(), "the backfill moves nothing: {:?}", every_motion(&s.h).motions);
    let agent_names = names(&s.h, "Claude Code agent");
    assert_eq!(agent_names.len(), 1, "{agent_names:#?}");

    // 3. Closed and opened again: the backfill comes again, nothing twice.
    s.toggle_view();
    run_for(&mut s.h, 500);
    assert!(!s.h.state().world.activity_open);
    s.toggle_view();
    // Two ticks of the agent at least: the backfill came.
    run_for(&mut s.h, 2500);
    let subs = names(&s.h, "general-purpose");
    assert_eq!(subs.len(), 7, "no node twice: {subs:#?}");
    assert_eq!(s.h.state().activity.graph().tool_calls(&id), 8, "no call counted twice");
    assert_eq!(names(&s.h, "Claude Code agent").len(), 1);
    assert!(every_motion(&s.h).motions.is_empty(), "the second backfill moves nothing either");

    // 4. Live, with the view open: a failed Bash of one of the subagents says so, and moves.
    s.hooks("PostToolUse", &[bash_payload(Some("a3e2e3f00d"), "cargo build --release", 101, 50)]);
    wait(&mut s.h, "the failed call shows", 20, |h| names(h, "general-purpose").iter().any(|n| n.contains("Bash cargo build --release · failed")));
    assert!(!every_motion(&s.h).motions.is_empty(), "a live call moves (a ring around its subagent)");
    // The agent's own failed call: on the agent while it works, and in the status bar's last event.
    s.hooks("PostToolUse", &[bash_payload(None, "make test", 2, 51)]);
    wait(&mut s.h, "the agent's failed call shows", 20, |h| h.state().activity.graph().last_event().is_some_and(|l| l.action.failed && l.action.words() == "Bash make test"));
    assert!(s.h.query_by_label_contains("Bash make test · failed").is_some(), "said in words, never by red alone");
    // A successful one is not failed.
    s.hooks("PostToolUse", &[bash_payload(None, "make check", 0, 52)]);
    wait(&mut s.h, "the next call", 20, |h| h.state().activity.graph().last_event().is_some_and(|l| l.action.words() == "Bash make check"));
    assert!(!s.h.state().activity.graph().last_event().unwrap().action.failed);

    // 5. Only active projects: the quiet project, a shell at its prompt, goes; "api" stays.
    assert!(s.h.query_by_label("Project quiet").is_some(), "all shown by default");
    s.h.get_by_label("Only active projects").click();
    run_for(&mut s.h, 500);
    assert!(s.h.state().world.settings.activity_only_active);
    assert!(s.h.query_by_label("Project api").is_some());
    assert!(s.h.query_by_label("Project quiet").is_none(), "hidden");
    assert_eq!(names(&s.h, "general-purpose").len(), 7, "the active project keeps its subagents");
    s.h.get_by_label("Only active projects").click();
    run_for(&mut s.h, 300);
    assert!(s.h.query_by_label("Project quiet").is_some());

    // 6. Two subagents stop: they fade out and go; the others stay.
    let stop =
        |id: &str| serde_json::json!({"session_id": "4f1c-e2e", "hook_event_name": "SubagentStop", "agent_id": id, "agent_type": "general-purpose", "last_assistant_message": "done"}).to_string();
    s.hooks("SubagentStop", &[stop("a0e2e0f00d"), stop("a1e2e1f00d")]);
    wait(&mut s.h, "two subagents stopped", 20, |h| h.state().activity.graph().running_subagents() == 5);
    wait(&mut s.h, "they faded out", 20, |h| names(h, "general-purpose").len() == 5);
}
