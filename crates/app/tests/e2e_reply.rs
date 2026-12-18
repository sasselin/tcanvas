//! End to end: answering a coding agent from the "Your turn" list, through the real interface, the
//! real `tcanvas-agent` and tmux. Real PTYs (ConPTY + wsl.exe on Windows) + real tmux on a
//! throwaway socket, with a scratch `HOME`.
//!
//! The coding agent is a stand-in: a script that marks its pane through the real hook (turn over),
//! then writes down every line it is sent. Checks: the reply and its Enter arrive, once, as typed,
//! and several lines where tmux tells that they arrive as one text; a reply answered while no frame
//! was drawn is not offered again; an agent that asks by the time of the Enter gets nothing, nor does
//! another one, ready too, in front of the first one; when it quit meanwhile, its shell runs nothing.
//! In these last cases the draft is kept.
//!
//! On Windows, the Linux agent must be provided: `TCANVAS_E2E_AGENT=/wsl/path/tcanvas-agent`
//! (see `scripts/test-windows.sh`). Without it, the test is skipped.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use egui::{Key, Modifiers, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use protocol::WaitingFor;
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
    panic!("timed out: {what}\nagent: {:?}\nscreens:\n{}", app.agent_state(), screens.join("\n-----\n"));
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

/// One terminal of the app, and its tmux session seen from outside.
struct Scene {
    h: Harness<'static, App>,
    id: String,
    socket: String,
    home: String,
    agent: String,
}

impl Scene {
    fn tmux(&self, args: &[&str]) -> String {
        let out = in_wsl("tmux").args(["-L", &self.socket]).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn target(&self) -> String {
        format!("=tc_{}:", self.id)
    }

    /// The program in front, as tmux names it.
    fn front(&self) -> String {
        self.tmux(&["display-message", "-p", "-t", &self.target(), "#{pane_current_command}"])
    }

    fn file(&self, name: &str) -> String {
        in_wsl("cat").arg(format!("{}/{name}", self.home)).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    }

    fn wait_file(&mut self, name: &str, want: &str) {
        let (path, what) = (format!("{}/{name}", self.home), format!("{name} holds {want:?}"));
        wait(&mut self.h, &what, 20, |_| in_wsl("cat").arg(&path).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout) == want));
    }

    /// Waits without running the app: it knows nothing of what changed.
    fn behind_its_back(&self, what: &str, cond: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !cond(self) {
            assert!(Instant::now() < deadline, "timed out: {what} (in front: {})", self.front());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A line typed in the shell by the app (not a reply).
    fn run(&mut self, line: &str) {
        let id = self.id.clone();
        self.h.state_mut().dispatch(vec![Event::SendText { card: id.clone(), text: line.into(), enter: true, only_if_ready: false, agent: None }]);
        wait(&mut self.h, "the line is typed", 15, |h| h.state().cards.last_outcome(&id) == Some(&SendOutcome::Sent));
    }

    /// The command of a stand-in, which asks for bracketed paste as real agents do.
    fn agent_line(&self, out: &str) -> String {
        format!("sh -c 'printf \"\\033[?2004h\"; \"{}\" hook Stop <turn.json >/dev/null; echo up >{out}; cat >>{out}'", self.agent)
    }

    /// The agent that expects a message, as the app knows it.
    fn expecting(&self) -> Option<String> {
        self.h.state().world.card(&self.id)?.info.as_ref()?.message_to.clone()
    }

    /// What a stand-in wrote, without the marks around each paste.
    fn got(&self, name: &str) -> String {
        self.file(name).replace("\x1b[200~", "").replace("\x1b[201~", "")
    }

    /// A stand-in agent whose turn is over, writing what it gets to `out`: opens the reply.
    fn ready_agent(&mut self, out: &str) {
        // The app may still know the one before: not that one.
        let before = self.expecting();
        // The user is not in that terminal: a turn that ends under their eyes is seen at once, and
        // leaves no row to answer from.
        self.h.state_mut().world.focused = None;
        let line = self.agent_line(out);
        self.run(&line);
        self.wait_file(out, "up\n");
        let id = self.id.clone();
        wait(&mut self.h, "a message is expected", 20, |h| {
            h.state().world.card(&id).and_then(|c| c.info.as_ref()).is_some_and(|i| i.waiting_for == Some(WaitingFor::Message) && i.message_to != before)
        });
        wait(&mut self.h, "the row offers a reply", 5, |h| h.query_by_label("Reply to writer, blog").is_some());
        self.h.get_by_label("Reply to writer, blog").click();
        wait(&mut self.h, "the field", 5, |h| h.query_by_label("Your reply to writer, blog").is_some());
        assert_eq!(self.h.state().world.focused, None);
    }

    fn type_text(&mut self, text: &str) {
        self.h.event(egui::Event::Text(text.into()));
        self.h.step();
    }

    /// What is typed next replaces the draft.
    fn select_draft(&mut self) {
        self.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        self.h.step();
    }

    fn draft(&self) -> Option<String> {
        self.h.state().queue.replies.draft(&self.id).map(String::from)
    }

    /// Runs the app until the reply is settled, then a moment more.
    fn settled(&mut self) {
        wait(&mut self.h, "the reply is settled", 15, |h| !h.state().cards.sending());
        let until = Instant::now() + Duration::from_millis(700);
        while Instant::now() < until {
            self.h.step();
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Ends the stand-in's input: with text left without its Enter, twice.
    fn end_agent(&self, shell: &str) {
        for _ in 0..2 {
            self.tmux(&["send-keys", "-t", &self.target(), "C-d"]);
        }
        self.behind_its_back("the stand-in ends", |s| s.front() == shell);
    }
}

#[test]
fn a_reply_reaches_only_an_agent_that_expects_it() {
    if !in_wsl("tmux").arg("-V").output().is_ok_and(|o| o.status.success()) {
        eprintln!("tmux missing: test skipped");
        return;
    }
    let Some(agent) = agent_path() else {
        eprintln!("TCANVAS_E2E_AGENT missing: test skipped");
        return;
    };
    let socket = format!("tcanvas-e2e-reply-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("tcanvas-e2e-reply-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = sh("mktemp -d /tmp/tcanvas-e2e-reply-XXXXXX", &[]);
    let _cleanup = Cleanup { socket: socket.clone(), dir: dir.clone(), home: home.clone() };
    // A stray end of input never closes the shell.
    let rc = r#"cd "$1" && printf '%s\n' "PS1='\$ '" 'IGNOREEOF=9' > .bashrc && echo '. ~/.bashrc' > .bash_profile && printf '%s\n' "PS1='%% '" 'setopt ignore_eof' > .zshrc && printf '%s' '{"session_id":"s","background_tasks":[]}' > turn.json"#;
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
    h.state_mut().world.projects.push(tcanvas::shell::world::Project {
        id: "blog".into(),
        name: "blog".into(),
        color: [94, 129, 244],
        tiles: Default::default(),
        cwd: Some(home.clone()),
        templates: Vec::new(),
        messages: Vec::new(),
        worktree_location: None,
        task_settings: Default::default(),
        merge_strategy: None,
    });
    wait(&mut h, "agent connected", 30, |h| matches!(h.state().agent_state(), LinkState::Connected { .. }));
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("blog".into()), command: None, setup: None, cwd: None }]);
    let id = h.state().world.cards[0].id.clone();
    h.state_mut().dispatch(vec![Event::RenameCard(id.clone(), Some("writer".into()))]);
    wait(&mut h, "its shell", 30, |h| h.state().cards.screen_text(&id).is_some_and(|s| !s.trim().is_empty()) && h.state().world.card(&id).is_some_and(|c| c.info.is_some()));
    let mut s = Scene { h, id, socket, home, agent };
    s.run("echo shell > shell.txt");
    s.wait_file("shell.txt", "shell\n");
    let shell = s.front();

    // 1. It expects a message: one line and one Enter, once, although no frame is drawn until long
    //    after the app's time limit.
    s.ready_agent("ready.txt");
    s.type_text("go on");
    assert_eq!(s.file("ready.txt"), "up\n", "nothing before Enter");
    s.h.key_press(Key::Enter);
    s.h.step();
    s.h.step();
    s.behind_its_back("the reply arrives", |s| s.got("ready.txt") == "up\ngo on\n");
    std::thread::sleep(Duration::from_secs(11));
    let toasts = s.h.state().pending_toasts();
    s.h.step();
    assert_eq!(s.h.state().pending_toasts(), toasts, "no notice of a text given up");
    assert_eq!(s.h.state().cards.last_outcome(&s.id), Some(&SendOutcome::Sent), "not given up");
    assert_eq!((s.draft(), s.h.state().queue.replies.open_card()), (None, None));
    s.settled();
    assert_eq!(s.got("ready.txt"), "up\ngo on\n", "once");
    s.end_agent(&shell);

    // Two lines: one message, where this tmux tells that they arrive as one, scrolled up or not.
    let version = String::from_utf8_lossy(&in_wsl("tmux").arg("-V").output().unwrap().stdout).trim().to_string();
    let untold = ["tmux 3.4", "tmux 3.5", "tmux 3.6"].iter().any(|v| version.starts_with(v));
    for (scrolled, out) in [(false, "lines.txt"), (true, "scrolled.txt")] {
        s.ready_agent(out);
        let id = s.id.clone();
        wait(&mut s.h, "bracketed paste is on", 10, |h| h.state().cards.bracketed_paste(&id));
        s.select_draft();
        s.type_text("go on");
        s.h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        s.type_text("and test");
        if scrolled {
            s.tmux(&["copy-mode", "-t", &s.target()]);
            if !untold {
                // Up to 3.3, copy mode shows as a program that takes no bracketed paste.
                s.settled();
            }
        }
        s.h.key_press(Key::Enter);
        s.settled();
        if untold {
            assert_eq!((s.got(out).as_str(), s.draft().as_deref()), ("up\n", Some("go on\nand test")), "{version} cannot tell");
            s.tmux(&["send-keys", "-t", &s.target(), "-X", "cancel"]);
        } else {
            assert_eq!((s.got(out).as_str(), s.draft()), ("up\ngo on\nand test\n", None), "{version}, scrolled up: {scrolled}");
        }
        s.end_agent(&shell);
    }

    // 2. It asks for a permission by the time of the Enter.
    s.ready_agent("asks.txt");
    s.select_draft();
    s.type_text("yes");
    let mark = s.tmux(&["display-message", "-p", "-t", &s.target(), "#{@tc_agent}"]);
    assert!(mark.starts_with("ready "), "{mark}");
    s.tmux(&["set", "-p", "-t", &s.target(), "@tc_agent", &mark.replace("ready", "asking")]);
    s.h.key_press(Key::Enter);
    s.settled();
    assert_eq!(s.draft().as_deref(), Some("yes"), "kept");
    s.end_agent(&shell);
    assert_eq!(s.file("asks.txt"), "up\n", "neither the text nor the Enter");

    // 3. It quit between the opening and the Enter: its shell is in front, the mark still there.
    s.ready_agent("quit.txt");
    s.select_draft();
    s.type_text("echo ran >> ran.txt");
    s.end_agent(&shell);
    assert!(s.tmux(&["display-message", "-p", "-t", &s.target(), "#{@tc_agent}"]).starts_with("ready "), "left behind");
    s.h.key_press(Key::Enter);
    s.settled();
    assert_eq!(s.draft().as_deref(), Some("echo ran >> ran.txt"), "kept");
    // A line run by the shell shows that nothing ran, nor was typed, before it.
    s.run("echo end >> ran.txt");
    s.wait_file("ran.txt", "end\n");
    assert_eq!(s.file("quit.txt"), "up\n");

    // 4. Another agent, ready too, is in front of the one the reply was opened for.
    s.ready_agent("first.txt");
    s.select_draft();
    s.type_text("for the first");
    let target = s.target();
    s.tmux(&["split-window", "-t", &target, "-c", &s.home]);
    s.behind_its_back("the second shell", |s| s.front() == shell);
    let line = format!("cd '{}'; {}", s.home, s.agent_line("second.txt"));
    s.tmux(&["send-keys", "-t", &target, "-l", &line]);
    s.tmux(&["send-keys", "-t", &target, "Enter"]);
    s.behind_its_back("the second agent", |s| s.file("second.txt") == "up\n");
    s.h.key_press(Key::Enter);
    s.settled();
    assert_eq!((s.got("first.txt").as_str(), s.got("second.txt").as_str(), s.draft().as_deref()), ("up\n", "up\n", Some("for the first")));
    wait(&mut s.h, "the field closes: another agent is there", 10, |h| h.state().queue.replies.open_card().is_none());
}
