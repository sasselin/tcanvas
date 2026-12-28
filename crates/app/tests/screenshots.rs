//! README screenshots: the real app rendered headless with wgpu, with canned terminal output and
//! agent events injected by hand (no PTY, no tmux, no agent), so images are deterministic.
//!
//! Ignored by default (needs a GPU adapter, software ones work). Regenerate with
//! `./scripts/screenshots.sh`; images go to `docs/screenshots/` (or `TCANVAS_SCREENSHOTS_DIR`).

use std::path::PathBuf;

use egui::{Key, Modifiers, Pos2, Rect, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use protocol::{
    AgentCmd, AgentEvent, Author, ChangeKind, ChangeSet, CommitInfo, Extra, FileChange, Priority, ReviewFiles, ReviewState, ReviewSummary, SessionInfo, Task, TaskBoard, TaskList, TaskNote,
    TaskStatus, TermStatus, Worktree, WorktreeList,
};
use tcanvas::features::activity::graph::{ActivityInput, Target};
use tcanvas::features::agent_link::AgentMode;
use tcanvas::features::settings::Settings;
use tcanvas::features::terminal_card::Launcher;
use tcanvas::features::tiles::{Preset, Tiles};
use tcanvas::shell::event::Event;
use tcanvas::shell::fonts;
use tcanvas::shell::i18n::{self, Lang};
use tcanvas::shell::world::{Card, PROJECT_COLORS, Project, unix_now};
use tcanvas::{App, Config};

/// Window size (points) and scale: 2100 pixels wide images.
const SIZE: Vec2 = vec2(1400.0, 860.0);
const PIXELS_PER_POINT: f32 = 1.5;

// --- ANSI helpers ----------------------------------------------------------------------------

const RESET: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const BLUE: &str = "\x1b[1;34m";
const MAGENTA: &str = "\x1b[35m";
const CYAN: &str = "\x1b[36m";
/// Claude's orange.
const CLAUDE: &str = "\x1b[38;5;209m";
const GRAY: &str = "\x1b[38;5;245m";
const DIFF_ADD: &str = "\x1b[48;5;22m";
const DIFF_DEL: &str = "\x1b[48;5;52m";

fn prompt(dir: &str, branch: &str) -> String {
    format!("{BLUE}~/code/{dir}{RESET} {MAGENTA}{branch}{RESET} {GREEN}${RESET} ")
}

/// Visible width of a line (ANSI escapes do not count).
fn visible_len(s: &str) -> usize {
    let mut n = 0;
    let mut in_escape = false;
    for c in s.chars() {
        match (in_escape, c) {
            (false, '\x1b') => in_escape = true,
            (true, 'm') => in_escape = false,
            (true, _) => {}
            (false, _) => n += 1,
        }
    }
    n
}

/// A rounded box `width` columns wide, as Claude Code draws them.
fn boxed(width: usize, color: &str, lines: &[String]) -> Vec<String> {
    let inner = width - 4;
    let mut out = vec![format!("{color}╭{}╮{RESET}", "─".repeat(width - 2))];
    for l in lines {
        let pad = inner.saturating_sub(visible_len(l));
        out.push(format!("{color}│{RESET} {l}{} {color}│{RESET}", " ".repeat(pad)));
    }
    out.push(format!("{color}╰{}╯{RESET}", "─".repeat(width - 2)));
    out
}

fn screen(lines: Vec<String>) -> String {
    lines.join("\r\n")
}

/// A full screen program's output (Claude Code): its own input box, no terminal cursor.
fn tui(lines: Vec<String>) -> String {
    screen(lines) + "\x1b[?25l"
}

/// Claude Code's input box and the hint line under it.
fn claude_input(width: usize, hint: &str) -> Vec<String> {
    let mut v = boxed(width, GRAY, &[format!("{BOLD}>{RESET} ")]);
    v.push(format!("  {GRAY}{hint}{RESET}"));
    v
}

fn user(text: &str) -> String {
    format!("{GRAY}> {text}{RESET}")
}

fn say(text: &str) -> String {
    format!("{BOLD}●{RESET} {text}")
}

fn tool(name: &str, arg: &str, result: &str) -> Vec<String> {
    vec![format!("{GREEN}●{RESET} {BOLD}{name}{RESET}({arg})"), format!("  {GRAY}⎿  {result}{RESET}")]
}

// --- Canned terminal output ------------------------------------------------------------------

const CLAUDE_W: usize = 70;

/// Claude Code in the api project, asking before running the tests.
fn claude_api() -> String {
    claude_api_in(CLAUDE_W)
}

/// `claude_api` in a terminal `width` columns wide: Claude Code draws its boxes to the width.
fn claude_api_in(width: usize) -> String {
    let mut v = claude_api_steps().concat();
    v.extend(claude_api_question(width));
    tui(v)
}

/// Claude Code's work in the api project, one step at a time (the demo shows them one by one).
fn claude_api_steps() -> [Vec<String>; 4] {
    let write = tool("Write", "src/middleware/rate_limit.rs", "Wrote 48 lines to src/middleware/rate_limit.rs");
    let mut update = tool("Update", "src/routes/auth.rs", "Updated src/routes/auth.rs with 2 additions and 1 removal");
    update.push(format!("     {GRAY}13{RESET} {DIFF_ADD}+     let limit = RateLimit::per_minute(10);{RESET}"));
    update.push(format!("     {GRAY}16{RESET} {DIFF_DEL}-         .route(\"/login\", post(login)){RESET}"));
    update.push(format!("     {GRAY}16{RESET} {DIFF_ADD}+         .route(\"/login\", post(login).layer(limit)){RESET}"));
    update.push(String::new());
    [
        vec![user("add rate limiting to the login route"), String::new()],
        vec![say("I'll add a per-IP limiter and put it in front of /login."), String::new()].into_iter().chain(tool("Read", "src/routes/auth.rs", "Read 84 lines")).collect(),
        write,
        update,
    ]
}

/// Claude Code asking before running the tests.
fn claude_api_question(width: usize) -> Vec<String> {
    // Claude Code words its answers shorter in a narrow terminal.
    let (again, no) = if width >= 58 { ("Yes, and don't ask again for cargo test commands", "No, and tell Claude what to do differently") } else { ("Yes, don't ask again", "No, tell Claude") };
    boxed(
        width,
        CLAUDE,
        &[
            format!("{BOLD}Bash command{RESET}"),
            String::new(),
            "  cargo test -p shop-api auth".into(),
            format!("  {GRAY}Run the auth tests{RESET}"),
            String::new(),
            "Do you want to proceed?".into(),
            format!("{CLAUDE}❯ 1. Yes{RESET}"),
            format!("  2. {again}"),
            format!("  3. {no} {GRAY}(esc){RESET}"),
        ],
    )
}

/// Claude Code in the web project, at work.
fn claude_web(width: usize) -> String {
    let mut v = vec![user("show the API's rate-limit error on the login form"), String::new()];
    v.extend(tool("Read", "src/Login.tsx", "Read 112 lines"));
    v.extend(tool("Search", "pattern: \"429\", path: \"src\"", "Found 0 files"));
    v.extend(tool("Update", "src/api.ts", "Updated src/api.ts with 6 additions"));
    v.extend(tool("Update", "src/Login.tsx", "Updated src/Login.tsx with 9 additions and 2 removals"));
    v.push(String::new());
    v.push(say("The API answers 429 with a Retry-After header; the form now shows"));
    v.push("  \"Too many attempts, try again in 42 s\" and disables the button.".into());
    v.push(String::new());
    v.push(format!("{CLAUDE}✻ Checking the error banner...{RESET} {GRAY}(38s · ↓ 2.1k tokens · esc to interrupt){RESET}"));
    v.push(String::new());
    v.extend(claude_input(width, "⏵⏵ accept edits on (shift+tab to cycle)"));
    tui(v)
}

/// Claude Code in the infra project, done and waiting for the next request.
fn claude_infra(width: usize) -> String {
    let mut v = vec![user("why does the staging plan want to replace the database?"), String::new()];
    v.push(say("aws_db_instance.main is replaced because engine_version went from"));
    v.push("  15.4 to 16.1 in variables.tf: a major upgrade forces a new instance.".into());
    v.push(String::new());
    v.push("  Kept 15.x for now and pinned the minor version:".into());
    v.push(String::new());
    v.extend(tool("Update", "variables.tf", "Updated variables.tf with 1 addition and 1 removal"));
    v.push(format!("     {GRAY}12{RESET} {DIFF_DEL}-   default = \"16.1\"{RESET}"));
    v.push(format!("     {GRAY}12{RESET} {DIFF_ADD}+   default = \"15.6\"{RESET}"));
    v.push(String::new());
    v.push(say(&format!("The plan is now {GREEN}2 to change, 0 to destroy{RESET}.")));
    v.push(String::new());
    v.extend(claude_input(width, "? for shortcuts"));
    tui(v)
}

/// A second Claude Code in the api project, done reviewing an endpoint.
fn claude_review() -> String {
    let mut v = vec![user("review the orders endpoint for N+1 queries"), String::new()];
    v.push(say(&format!("Found one: {CYAN}list_orders{RESET} loads the items")));
    v.push("  of each order in its own query.".into());
    v.extend(tool("Update", "src/routes/orders.rs", "Updated with 9 additions and 4 removals"));
    v.push(String::new());
    v.push(say("Done. One query per page now; tests pass."));
    v.push(String::new());
    v.push(format!("{BOLD}>{RESET} "));
    tui(v)
}

fn shell_ls() -> String {
    let p = prompt("shop-api", "main");
    format!("{p}ls\r\n{BLUE}migrations{RESET}  {BLUE}src{RESET}  {BLUE}tests{RESET}  Cargo.lock  Cargo.toml  README.md\r\n{p}")
}

fn cargo_watch() -> String {
    let p = prompt("shop-api", "main");
    let line = |time: &str, level: &str, text: &str| format!("{DIM}14:02:{time}{RESET}  {level}  {text}\r\n");
    format!(
        "{p}cargo watch -x run\r\n{GREEN}{BOLD}    Finished{RESET} `dev` profile in 1.94s\r\n{}{}{}{}{}",
        line("11", &format!("{GREEN}INFO{RESET}"), "listening on 0.0.0.0:8080"),
        line("19", &format!("{GREEN}INFO{RESET}"), "GET /health 200 0.4ms"),
        line("23", &format!("{GREEN}INFO{RESET}"), "POST /login 200 41ms"),
        line("24", &format!("{YELLOW}WARN{RESET}"), "POST /login 429 rate limited"),
        line("31", &format!("{GREEN}INFO{RESET}"), "GET /orders?page=2 200 12ms"),
    )
}

fn docker_up() -> String {
    let p = prompt("shop-api", "main");
    format!(
        "{p}docker compose up db redis\r\n{CYAN}db-1{RESET}     | database system is ready\r\n{RED}redis-1{RESET}  | Ready to accept connections\r\n{CYAN}db-1{RESET}     | checkpoint starting: time\r\n{CYAN}db-1{RESET}     | checkpoint complete: 42 buffers\r\n"
    )
}

fn cargo_test() -> String {
    let p = prompt("shop-api", "main");
    format!(
        "{p}cargo test\r\n{GREEN}{BOLD}   Compiling{RESET} shop-api v0.4.0 (/home/me/code/shop-api)\r\n{GREEN}{BOLD}    Finished{RESET} `test` profile in 6.12s\r\n{GREEN}{BOLD}     Running{RESET} unittests src/lib.rs\r\n\r\nrunning 42 tests\r\ntest auth::tests::login_ok ... {GREEN}ok{RESET}\r\ntest auth::tests::bad_password ... {GREEN}ok{RESET}\r\ntest db::tests::migrations ... {GREEN}ok{RESET}\r\ntest routes::tests::health ... {GREEN}ok{RESET}\r\n\r\ntest result: {GREEN}ok{RESET}. 42 passed; 0 failed; finished in 0.84s\r\n\r\n{p}"
    )
}

fn git_log() -> String {
    let p = prompt("shop-api", "main");
    format!(
        "{p}git log --oneline --graph -8\r\n* {YELLOW}3f9c2a1{RESET} {CYAN}(HEAD -> main){RESET} auth: hash with argon2\r\n* {YELLOW}8b17d0e{RESET} db: index sessions by user\r\n* {YELLOW}51aa9c4{RESET} routes: health check\r\n*   {YELLOW}c02e7f8{RESET} Merge branch 'feat/tokens'\r\n|\\  \r\n| * {YELLOW}9d4e211{RESET} tokens: refresh flow\r\n| * {YELLOW}77b0c3a{RESET} tokens: signed cookies\r\n|/  \r\n* {YELLOW}e1f5b62{RESET} first API skeleton\r\n{p}"
    )
}

fn dev_server() -> String {
    let p = prompt("shop-web", "feat/login");
    format!(
        "{p}npm run dev\r\n\r\n  {GREEN}{BOLD}VITE v6.2.0{RESET}  ready in 412 ms\r\n\r\n  {GREEN}->{RESET}  Local:   {CYAN}http://localhost:5173/{RESET}\r\n  {GREEN}->{RESET}  Network: use --host to expose\r\n\r\n{DIM}10:42:07{RESET} {CYAN}[vite]{RESET} hmr update /src/Login.tsx\r\n{DIM}10:42:31{RESET} {CYAN}[vite]{RESET} hmr update /src/api.ts\r\n{DIM}10:43:02{RESET} {CYAN}[vite]{RESET} page reload src/main.tsx\r\n"
    )
}

fn failed_build() -> String {
    let p = prompt("shop-web", "feat/login");
    format!(
        "{p}npm run typecheck\r\n\r\n{CYAN}src/Login.tsx{RESET}:{YELLOW}27{RESET}:{YELLOW}9{RESET} - {RED}error{RESET} {DIM}TS2322{RESET}: Type 'string | undefined'\r\n  is not assignable to type 'string'.\r\n\r\n\x1b[7m27{RESET}   token={{session.token}}\r\n\x1b[7m  {RESET}   {RED}~~~~~{RESET}\r\n\r\nFound 1 error in src/Login.tsx{DIM}:27{RESET}\r\n\r\n{p}"
    )
}

fn terraform_plan() -> String {
    let p = prompt("infra", "main");
    format!(
        "{p}terraform plan -var-file=staging.tfvars\r\n\r\n  {YELLOW}~{RESET} aws_ecs_service.api\r\n      desired_count = 2 {YELLOW}->{RESET} 3\r\n  {YELLOW}~{RESET} aws_db_instance.main\r\n      engine_version = \"15.4\" {YELLOW}->{RESET} \"15.6\"\r\n\r\n{BOLD}Plan:{RESET} 0 to add, 2 to change, 0 to destroy.\r\n\r\n{p}"
    )
}

fn deploy_log() -> String {
    format!(
        "{BOLD}${RESET} ./deploy.sh staging\r\n{BLUE}==>{RESET} building image web:3f9c2a1\r\n{BLUE}==>{RESET} pushing to registry\r\n{BLUE}==>{RESET} rolling out 3 replicas\r\n    replica 1/3 {GREEN}ready{RESET}\r\n    replica 2/3 {GREEN}ready{RESET}\r\n    replica 3/3 {YELLOW}waiting for health check{RESET}\r\n"
    )
}

/// Claude Code in the blog, done writing a post.
fn claude_blog(width: usize) -> String {
    let mut v = vec![user("draft a post about our move to Postgres 15"), String::new()];
    v.extend(tool("Read", "content/posts/2026-10-sqlite-limits.md", "Read 64 lines"));
    v.extend(tool("Write", "content/posts/2026-11-postgres.md", "Wrote 118 lines to content/posts/2026-11-postgres.md"));
    v.push(String::new());
    v.push(say("Draft ready: \"Why we moved to Postgres\", 6 min read, with the"));
    v.push("  benchmark table from last month's post. Tagged `draft: true`.".into());
    v.push(String::new());
    v.extend(claude_input(width, "? for shortcuts"));
    tui(v)
}

fn hugo_server() -> String {
    let p = prompt("blog", "main");
    format!(
        "{p}hugo server -D\r\nStart building sites ...\r\nhugo v0.139.0+extended linux/amd64\r\n\r\n                   | EN\r\n-------------------+-----\r\n  Pages            | 48\r\n  Paginator pages  |  3\r\n  Static files     | 21\r\n\r\nBuilt in 212 ms\r\nWeb Server is available at {CYAN}http://localhost:1313/{RESET}\r\nChange detected, rebuilding site (#3).\r\n{GRAY}Source changed /posts/2026-11-postgres.md{RESET}\r\n"
    )
}

fn training_log() -> String {
    let p = prompt("churn-model", "exp/gbm");
    let mut s = format!("{p}python train.py --config configs/gbm.yaml\r\n{GRAY}loaded 1,284,330 rows, 42 features{RESET}\r\n\r\n");
    for (epoch, loss, auc) in [(1, 0.512, 0.781), (2, 0.447, 0.812), (3, 0.419, 0.829), (4, 0.405, 0.836), (5, 0.398, 0.841)] {
        s += &format!("epoch {epoch:>2}/12  loss {loss:.3}  val_auc {GREEN}{auc:.3}{RESET}\r\n");
    }
    s += &format!("epoch  6/12  {CYAN}[#############-----------]{RESET} 54%  eta 3:12\r\n");
    s
}

fn gpu_stats() -> String {
    let p = prompt("churn-model", "exp/gbm");
    format!(
        "{p}nvidia-smi --query-gpu=name,utilization.gpu,memory.used --format=csv\r\nname, utilization.gpu [%], memory.used [MiB]\r\nNVIDIA GeForce RTX 4070, {GREEN}97 %{RESET}, 9874 MiB\r\n\r\n{p}"
    )
}

// --- Scene building --------------------------------------------------------------------------

fn out_dir() -> PathBuf {
    std::env::var_os("TCANVAS_SCREENSHOTS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/screenshots"))
}

fn harness(name: &str) -> Harness<'static, App> {
    harness_sized(name, SIZE, PIXELS_PER_POINT)
}

fn harness_sized(name: &str, size: Vec2, pixels_per_point: f32) -> Harness<'static, App> {
    i18n::set(Lang::En);
    PLACES.with(|p| p.borrow_mut().clear());
    CANNED.with(|c| c.borrow_mut().clear());
    let dir = std::env::temp_dir().join(format!("tcanvas-shot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Harness::builder().with_size(size).with_pixels_per_point(pixels_per_point).with_step_dt(1.0 / 60.0).wgpu().build_eframe(move |cc| {
        let mut app = App::new(&cc.egui_ctx, Config { launcher: Launcher::Disabled, agent: AgentMode::Disabled, config_dir: dir, os_toasts: false, update_check: false });
        // A fixed version: the images must not change on every release.
        app.version = "X.X.X";
        add_windows_symbols(&cc.egui_ctx);
        app
    })
}

/// On Windows the app falls back on Segoe UI Symbol, which has every glyph Claude Code draws
/// (`⎿`, `⏵`, ...); the Linux fallback (DejaVu) lacks some. Use the Windows font, read through
/// WSL, so the images look like the real app.
fn add_windows_symbols(ctx: &egui::Context) {
    const SEGOE_SYMBOL: &str = "/mnt/c/Windows/Fonts/seguisym.ttf";
    let bytes = std::fs::read(SEGOE_SYMBOL).unwrap_or_else(|e| panic!("{SEGOE_SYMBOL}: {e} (run the screenshots from WSL)"));
    let families = [egui::FontFamily::Monospace, egui::FontFamily::Proportional, fonts::strong()]
        .map(|family| egui::epaint::text::InsertFontFamily { family, priority: egui::epaint::text::FontPriority::Lowest });
    ctx.add_font(egui::epaint::text::FontInsert::new("segoe-ui-symbol", egui::FontData::from_owned(bytes), families.to_vec()));
}

fn steps(h: &mut Harness<'_, App>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

/// Makes these cards of the "Your turn" queue wait for that many minutes.
fn waiting_since(h: &mut Harness<'_, App>, cards: &[(&str, u64)]) {
    for (id, minutes) in cards {
        h.state_mut().queue.backdate(id, minutes * 60);
    }
    steps(h, 2);
}

/// The coding agent of a card ended its turn, started by `prompt`: the queue offers to answer it.
fn expects_message(h: &mut Harness<'_, App>, id: &str, prompt: &str) {
    let mut info = h.state().world.card(id).and_then(|c| c.info.clone()).expect("a status");
    info.message_to = Some("10 11 s".into());
    (info.status, info.waiting_for, info.last_prompt) = (TermStatus::WaitingInput, Some(protocol::WaitingFor::Message), Some(prompt.into()));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    steps(h, 2);
}

/// A group, linked to its folder, without terminals yet.
fn add_project(h: &mut Harness<'_, App>, name: &str, color: [u8; 3]) -> String {
    let id = format!("p-{name}");
    h.state_mut().world.projects.push(Project {
        id: id.clone(),
        name: name.into(),
        color,
        tiles: Default::default(),
        cwd: Some(format!("/home/me/code/{name}")),
        templates: Vec::new(),
        messages: Vec::new(),
        worktree_location: None,
        task_settings: Default::default(),
        merge_strategy: None,
        hidden_repos: Vec::new(),
        trusted_repos: Vec::new(),
        added_repos: Vec::new(),
    });
    id
}

/// One terminal of the demo: its name, group, place and size as the tiles are cut (`Tiles::from_rects`)
/// and what it shows.
struct Term<'a> {
    name: &'a str,
    project: Option<&'a str>,
    at: Pos2,
    size: Vec2,
    command: Option<&'a str>,
    status: TermStatus,
    output: Output,
}

/// What a terminal shows: fixed, or drawn to the terminal's width (in columns) as Claude Code does.
#[derive(Clone)]
enum Output {
    Text(String),
    Sized(fn(usize) -> String),
}

impl Output {
    fn at(&self, width: usize) -> String {
        match self {
            Output::Text(s) => s.clone(),
            Output::Sized(f) => f(width.min(CLAUDE_W)),
        }
    }
}

impl From<String> for Output {
    fn from(s: String) -> Self {
        Output::Text(s)
    }
}

thread_local! {
    /// Where each terminal added so far goes: (project, card, place).
    static PLACES: std::cell::RefCell<Vec<(String, String, Rect)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// What each terminal shows: written again once the tiles have their final size (`reshow`).
    static CANNED: std::cell::RefCell<Vec<(String, Output)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What `id` shows from now on (written at once, and again by `reshow`).
fn canned(h: &mut Harness<'_, App>, id: &str, output: impl Into<Output>) {
    let output = output.into();
    show(h, id, &output);
    CANNED.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(i, _)| i != id);
        c.push((id.to_string(), output));
    });
}

/// Writes `output` into a fresh terminal the size of `id`'s tile, drawn to its width.
fn show(h: &mut Harness<'_, App>, id: &str, output: &Output) {
    let app = h.state_mut();
    app.cards.show_canned(&app.world, id, output.at(CLAUDE_W).as_bytes());
    if let Output::Sized(_) = output {
        let cols = app.cards.grid_of(id).map_or(CLAUDE_W, |(cols, _)| cols as usize);
        app.cards.show_canned(&app.world, id, output.at(cols).as_bytes());
    }
}

/// Writes every terminal's output again at the size of its tile now, as a program redraws when its
/// terminal is resized: text written into a wider terminal would otherwise wrap once it shrank.
fn reshow(h: &mut Harness<'_, App>) {
    steps(h, 3);
    let all = CANNED.with(|c| c.borrow().clone());
    for (id, output) in all {
        show(h, &id, &output);
    }
    steps(h, 2);
}

fn add_card(h: &mut Harness<'_, App>, id: &str, t: Term<'_>) {
    let app = h.state_mut();
    let cwd = format!("/home/me/code/{}", t.project.map_or("ops", |p| p.trim_start_matches("p-")));
    let mut card = Card::with_id(id.into(), Some(cwd));
    card.name = Some(t.name.into());
    card.project = t.project.map(String::from);
    app.world.add_card(card);
    // The project's tiles, cut from the places of its terminals so far.
    if let Some(project) = t.project {
        let members = PLACES.with(|places| {
            let mut places = places.borrow_mut();
            places.push((project.to_string(), id.to_string(), Rect::from_min_size(t.at, t.size)));
            places.iter().filter(|(p, ..)| p == project).map(|(_, id, r)| (id.clone(), *r)).collect::<Vec<_>>()
        });
        if let Some(tiles) = app.world.tiles_mut(project) {
            *tiles = Tiles::from_rects(&members);
        }
    }
    report(h, id, t.status, t.command);
    canned(h, id, t.output);
}

/// The agent reports `id`'s status and the command running in it.
fn report(h: &mut Harness<'_, App>, id: &str, status: TermStatus, command: Option<&str>) {
    let app = h.state_mut();
    let session = app.world.card(id).expect("a card").session();
    let info = SessionInfo {
        session,
        status,
        command: command.map(String::from),
        cwd: None,
        last_exit: None,
        last_duration_secs: None,
        tail: vec![],
        agent_session_id: None,
        agent_transcript: None,
        last_prompt: None,
        agent_prompt_mark: None,
        agent_turn_mark: None,
        agent_prompt_head: None,
        agent_turn_head: None,
        waiting_for: None,
        background: false,
        message_to: None,
    };
    app.dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
}

/// Uncommitted files and recent commits of the `shop-api` project (its "Changes" panel).
fn api_changes() -> ChangeSet {
    let now = unix_now();
    let file = |path: &str, kind: ChangeKind, added, removed, age| FileChange { path: path.into(), kind, added: Some(added), removed: Some(removed), mtime: now - age, binary: false };
    let commit = |sha: &str, summary: &str, age| CommitInfo { sha: format!("{sha:0<40}"), summary: summary.into(), author: "me".into(), time: now - age };
    ChangeSet {
        key: "p-shop-api".into(),
        root: Some("/home/me/code/shop-api".into()),
        git: true,
        branch: Some("main".into()),
        detached: false,
        error: None,
        files: vec![
            file("src/middleware/rate_limit.rs", ChangeKind::Untracked, 48, 0, 20),
            file("src/routes/auth.rs", ChangeKind::Modified, 6, 2, 5),
            file("src/middleware/mod.rs", ChangeKind::Modified, 2, 0, 60),
            file("Cargo.toml", ChangeKind::Modified, 1, 0, 300),
        ],
        truncated: false,
        commits: vec![commit("3f9c2a1", "auth: hash with argon2", 3_600), commit("8b17d0e", "db: index sessions by user", 7_200), commit("51aa9c4", "routes: health check", 86_400)],
        repos: vec![],
        repos_omitted: 0,
        repos_held: vec![],
        watched: None,
        place: None,
    }
}

/// The demo projects: several unrelated projects, each linked to its folder, most with a Claude Code
/// session next to a terminal or two. The shop's API is linked to its front end and to the infra; a
/// new project has no folder yet.
fn demo_canvas(h: &mut Harness<'_, App>) {
    demo_projects(h, true);
}

/// `demo_canvas`, with only Claude Code in the shop's API when `api_terminals` is false (the demo
/// adds the others).
fn demo_projects(h: &mut Harness<'_, App>, api_terminals: bool) {
    let api = add_project(h, "shop-api", PROJECT_COLORS[0]);
    let web = add_project(h, "shop-web", PROJECT_COLORS[1]);
    let blog = add_project(h, "blog", PROJECT_COLORS[3]);
    let ml = add_project(h, "churn-model", PROJECT_COLORS[6]);
    let infra = add_project(h, "infra", PROJECT_COLORS[2]);
    let claude = vec2(640.0, 470.0);
    let terms = [
        Term { name: "claude", project: Some(&api), at: pos2(0.0, 0.0), size: claude, command: Some("claude"), status: TermStatus::WaitingInput, output: Output::Sized(claude_api_in) },
        Term { name: "tests", project: Some(&api), at: pos2(680.0, 0.0), size: vec2(540.0, 300.0), command: None, status: TermStatus::Idle, output: cargo_test().into() },
        Term { name: "git log", project: Some(&api), at: pos2(680.0, 330.0), size: vec2(540.0, 260.0), command: None, status: TermStatus::Idle, output: git_log().into() },
        Term { name: "claude", project: Some(&web), at: pos2(1420.0, 0.0), size: claude, command: Some("claude"), status: TermStatus::Running, output: Output::Sized(claude_web) },
        Term { name: "dev server", project: Some(&web), at: pos2(2100.0, 0.0), size: vec2(520.0, 250.0), command: Some("npm run dev"), status: TermStatus::Running, output: dev_server().into() },
        Term { name: "typecheck", project: Some(&web), at: pos2(2100.0, 290.0), size: vec2(520.0, 250.0), command: None, status: TermStatus::Exited(2), output: failed_build().into() },
        Term { name: "claude", project: Some(&blog), at: pos2(0.0, 780.0), size: vec2(640.0, 330.0), command: Some("claude"), status: TermStatus::Idle, output: Output::Sized(claude_blog) },
        Term { name: "hugo", project: Some(&blog), at: pos2(680.0, 780.0), size: vec2(540.0, 330.0), command: Some("hugo server -D"), status: TermStatus::Running, output: hugo_server().into() },
        Term { name: "training", project: Some(&ml), at: pos2(1420.0, 780.0), size: vec2(600.0, 300.0), command: Some("python train.py"), status: TermStatus::Running, output: training_log().into() },
        Term { name: "gpu", project: Some(&ml), at: pos2(2060.0, 780.0), size: vec2(560.0, 200.0), command: None, status: TermStatus::Idle, output: gpu_stats().into() },
        Term { name: "claude", project: Some(&infra), at: pos2(0.0, 1360.0), size: vec2(640.0, 420.0), command: Some("claude"), status: TermStatus::Idle, output: Output::Sized(claude_infra) },
        Term { name: "plan", project: Some(&infra), at: pos2(680.0, 1360.0), size: vec2(540.0, 260.0), command: None, status: TermStatus::Idle, output: terraform_plan().into() },
        Term {
            name: "deploy",
            project: Some(&infra),
            at: pos2(680.0, 1650.0),
            size: vec2(540.0, 250.0),
            command: Some("./deploy.sh staging"),
            status: TermStatus::Running,
            output: deploy_log().into(),
        },
    ];
    for (i, t) in terms.into_iter().enumerate() {
        if !api_terminals && (i == 1 || i == 2) {
            continue;
        }
        // Ids must be unique: the Claude sessions share a name.
        add_card(h, &format!("t{i}"), t);
    }
    // A project just created: no folder, no terminal yet.
    h.state_mut().world.projects.push(Project {
        id: "p-mobile-app".into(),
        name: "mobile-app".into(),
        color: PROJECT_COLORS[4],
        tiles: Default::default(),
        cwd: None,
        templates: Vec::new(),
        messages: Vec::new(),
        worktree_location: None,
        task_settings: Default::default(),
        merge_strategy: None,
        hidden_repos: Vec::new(),
        trusted_repos: Vec::new(),
        added_repos: Vec::new(),
    });
    h.state_mut().dispatch(vec![Event::AddWire(api.clone(), web), Event::AddWire(api, infra), Event::Agent(AgentEvent::Changes(api_changes()))]);
    // What the Claude Code sessions used: their model, tokens and estimated cost.
    for (card, model, input, output, cache_read, cache_write) in [
        ("t0", "claude-opus-5-5", 18_400, 96_300, 6_240_000, 412_000),
        ("t3", "claude-sonnet-5-5", 9_100, 41_800, 2_310_000, 198_000),
        ("t6", "claude-haiku-5-5", 3_200, 12_400, 640_000, 52_000),
        ("t10", "claude-opus-5-5", 7_900, 33_100, 1_880_000, 150_000),
    ] {
        let tokens = protocol::Tokens { input, output, cache_read, cache_write };
        let usage = protocol::SessionUsage {
            session: format!("tc_{card}"),
            source: protocol::UsageSource::ClaudeCode,
            agent_session: format!("s-{card}"),
            model: Some(model.into()),
            conversation: vec![protocol::ModelTokens { model: model.into(), tokens }],
            task: None,
            task_since_ms: None,
            subagents: vec![],
            recent: vec![],
        };
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Usage(Box::new(usage)))]);
    }
    reshow(h);
}

fn save(h: &mut Harness<'_, App>, name: &str) {
    steps(h, 60);
    render(h, name);
}

/// Renders what is on screen now into `<name>.png`.
fn render(h: &mut Harness<'_, App>, name: &str) {
    let image = h.render().expect("wgpu render (is a GPU adapter available?)");
    let first = image.get_pixel(0, 0);
    assert!(image.pixels().any(|p| p != first), "{name}: uniform image");
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
    image.save(&path).unwrap();
    eprintln!("wrote {}", path.display());
}

fn ctrl_shift(h: &Harness<'_, App>, key: Key) {
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, key);
}

// --- Scenes ----------------------------------------------------------------------------------

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn project() {
    let mut h = harness("project");
    demo_canvas(&mut h);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(WorktreeList { worktrees: api_worktrees().worktrees[..1].to_vec(), ..api_worktrees() }))]);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 3);
    assert!(h.query_by_label("Linked project shop-web").is_some() && h.query_by_label("Linked project infra").is_some(), "linked groups shown as chips");
    save(&mut h, "project");
}

/// The project's Claude Code in full screen, its text at its own size (the default: "Larger text
/// in full screen" is off); the header says so and offers the way back.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn zoom() {
    let mut h = harness("zoom");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::FocusCard("t0".into()), Event::ToggleFullScreen("t0".into())]);
    reshow(&mut h);
    assert!(h.query_by_label("Back to layout from claude").is_some(), "the tile's way back");
    h.event(egui::Event::PointerGone);
    save(&mut h, "zoom");
}

/// Seven terminals in a grid of six tiles, two of them tabs of one tile.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn six() {
    let mut h = harness("six");
    demo_canvas(&mut h);
    let api = "p-shop-api";
    let more = [
        ("t20", "shell", None, TermStatus::Idle, shell_ls().into()),
        ("t21", "server", Some("cargo watch -x run"), TermStatus::Running, cargo_watch().into()),
        ("t22", "claude review", Some("claude"), TermStatus::WaitingInput, claude_review().into()),
        ("t23", "docker", Some("docker compose up db redis"), TermStatus::Running, docker_up().into()),
    ];
    for (id, name, command, status, output) in more {
        add_card(&mut h, id, Term { name, project: Some(api), at: Pos2::ZERO, size: vec2(400.0, 300.0), command, status, output });
    }
    let order = ["t0", "t1", "t21", "t22", "t23", "t2"].map(String::from);
    let tiles = h.state_mut().world.tiles_mut(api).expect("the project");
    *tiles = Tiles { root: Preset::Grid.build(&order), ..Default::default() };
    tiles.add_tab_with("t20", "t1", false);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::FocusCard("t0".into())]);
    reshow(&mut h);
    waiting_since(&mut h, &[("t0", 12), ("t22", 3)]);
    h.event(egui::Event::PointerGone);
    save(&mut h, "six");
}

/// The header's Layout menu, over the project's three terminals.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn menu() {
    let mut h = harness("menu");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.get_by_label("Layout of the terminals").click();
    steps(&mut h, 4);
    assert!(h.query_by_label("Main + stack").is_some() && h.query_by_label("Layout settings…").is_some(), "the presets and the settings");
    h.event(egui::Event::PointerGone);
    save(&mut h, "menu");
}

/// The Settings window, opened from the gear of the status bar.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn settings() {
    let mut h = harness("settings");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.get_by_label("Settings").click();
    steps(&mut h, 4);
    h.get_by_label("Layout").click();
    steps(&mut h, 4);
    assert!(h.query_by_label("Larger text in full screen").is_some(), "the layout section");
    h.event(egui::Event::PointerGone);
    save(&mut h, "settings");
}

/// The Costs section of the Settings window: the price table behind the estimates.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn settings_costs() {
    let mut h = harness("settings-costs");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.get_by_label("Settings").click();
    steps(&mut h, 4);
    h.get_by_label("Costs").click();
    steps(&mut h, 4);
    assert!(h.query_by_label("Add a model").is_some(), "the costs section");
    h.event(egui::Event::PointerGone);
    save(&mut h, "settings-costs");
}

/// The General section of the Settings window, English chosen (the system's language would make the
/// image depend on the machine). Kept current, not in the README.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn settings_general() {
    let mut h = harness("settings-general");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    // Set in the world only: the harness already shows English, so nothing needs `i18n::choose`.
    h.state_mut().world.settings.language = tcanvas::features::settings::Language::En;
    h.get_by_label("Settings").click();
    steps(&mut h, 4);
    assert!(h.query_by_label("Language of the interface").is_some(), "the general section");
    h.event(egui::Event::PointerGone);
    save(&mut h, "settings-general");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn changes() {
    let mut h = harness("changes");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.get_by_label("Changes 4").click();
    steps(&mut h, 3);
    steps(&mut h, 45);
    h.event(egui::Event::PointerGone);
    let diff = "diff --git a/src/routes/auth.rs b/src/routes/auth.rs\n--- a/src/routes/auth.rs\n+++ b/src/routes/auth.rs\n@@ -12,7 +12,9 @@ use crate::middleware::RateLimit;\n pub fn router(state: AppState) -> Router {\n+    let limit = RateLimit::per_minute(10);\n     Router::new()\n         .route(\"/health\", get(health))\n-        .route(\"/login\", post(login))\n+        .route(\"/login\", post(login).layer(limit))\n         .route(\"/logout\", post(logout))\n-        .with_state(state)\n+        .with_state(state.clone())\n+        .layer(TraceLayer::new_for_http())\n }\n";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-shop-api".into(), file: "src/routes/auth.rs".into(), text: diff.into(), truncated: false, problem: None })]);
    save(&mut h, "changes");

    // The same file, the old text next to the new one.
    for option in ["Side by side", "Wrap"] {
        h.get_by_label(option).click();
        steps(&mut h, 3);
    }
    assert!(h.query_by_label("line 12 before").is_some() && h.query_by_label("line 12 after").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "side-by-side");
    for option in ["Unified", "Wrap"] {
        h.get_by_label(option).click();
        steps(&mut h, 3);
    }

    // A commit, unfolded on its message and its files.
    h.get_by_label("Commit db: index sessions by user").click();
    steps(&mut h, 3);
    let sha = format!("{:0<40}", "8b17d0e");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-shop-api".into(), file: sha, text: INDEX_COMMIT.into(), truncated: false, problem: None })]);
    steps(&mut h, 45);
    assert!(h.query_by_label("File of the commit src/sessions/store.rs").is_some() && h.query_by_label("New file.").is_some());
    assert!(h.query_by_label("All files (2)").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "commit");
}

/// A project whose folder holds two repositories: one Claude Code on the whole folder, its subagents at
/// work in both, and the changes of both.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn repositories() {
    use protocol::{ActivityEvent, ActivityKind, ActivityTarget, SessionActivity};
    const ROOT: &str = "/home/me/code/shop";
    let mut h = harness("repositories");
    let shop = add_project(&mut h, "shop", PROJECT_COLORS[0]);
    add_project(&mut h, "blog", PROJECT_COLORS[2]);
    let output = [user("let a client be archived, in the API and in the web app"), String::new(), say("I'll split the work: one agent on the API, another on the web app."), String::new()]
        .into_iter()
        .chain(tool("Agent", "Route to archive a client", "Running in the background"))
        .chain(tool("Agent", "Archive button on the client page", "Running in the background"))
        .collect();
    add_card(
        &mut h,
        "claude",
        Term { name: "claude", project: Some(&shop), at: pos2(0.0, 0.0), size: vec2(900.0, 500.0), command: Some("claude"), status: TermStatus::Running, output: Output::Text(tui(output)) },
    );
    let session = {
        let app = h.state_mut();
        app.world.space = Some(shop.clone());
        let mut info = app.world.card("claude").unwrap().info.clone().unwrap();
        (info.background, info.cwd) = (true, Some(ROOT.into()));
        let session = info.session.clone();
        app.dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
        session
    };
    let (api, web) = (format!("{ROOT}/shop-api"), format!("{ROOT}/shop-web"));
    let folder = ChangeSet { key: shop.clone(), root: Some(ROOT.into()), git: false, branch: None, files: vec![], commits: vec![], repos: vec![api.clone(), web.clone()], ..api_changes() };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Changes(folder))]);
    steps(&mut h, 3);
    let key = |path: &str| tcanvas::shell::repo::key(&shop, path);
    let file = |path: &str, kind: ChangeKind, added, removed, age| FileChange { path: path.into(), kind, added: Some(added), removed: Some(removed), mtime: unix_now() - age, binary: false };
    let set = |path: &str, branch: &str, files| ChangeSet { key: key(path), root: Some(path.into()), branch: Some(branch.into()), files, ..api_changes() };
    let list = |path: &str, branch: &str| {
        let mut list = WorktreeList { key: key(path), repo: Some(path.into()), ..api_worktrees() };
        list.worktrees.truncate(1);
        (list.worktrees[0].path, list.worktrees[0].branch) = (path.into(), Some(branch.into()));
        Event::Agent(AgentEvent::Worktrees(list))
    };
    let api_files = vec![
        file("src/routes/clients.rs", ChangeKind::Modified, 6, 1, 12),
        file("migrations/0042_clients_archived.sql", ChangeKind::Untracked, 2, 0, 90),
        file("openapi.json", ChangeKind::Modified, 1, 0, 120),
    ];
    let web_files = vec![file("src/lib/api/clients.ts", ChangeKind::Modified, 6, 1, 20), file("src/routes/clients/[id]/+page.svelte", ChangeKind::Modified, 5, 0, 60)];
    let event = |kind, subagent: Option<&str>| ActivityEvent {
        at_ms: unix_now() * 1000,
        kind,
        agent_session: None,
        subagent: subagent.map(String::from),
        subagent_type: None,
        cwd: Some(ROOT.into()),
        tool: None,
        tool_use_id: None,
        target: None,
        failed: None,
        delegated_to: None,
    };
    let call = |subagent: Option<&str>, tool: &str, target, to: Option<&str>| ActivityEvent {
        tool: Some(tool.into()),
        target: Some(target),
        delegated_to: to.map(String::from),
        ..event(ActivityKind::Tool, subagent)
    };
    let text = |text: &str| ActivityTarget::Text { text: text.into() };
    let events = vec![
        event(ActivityKind::Prompt, None),
        event(ActivityKind::SubagentStart, Some("a")),
        call(None, "Agent", text("Route to archive a client"), Some("a")),
        event(ActivityKind::SubagentStart, Some("b")),
        call(None, "Agent", text("Archive button on the client page"), Some("b")),
        call(Some("a"), "Edit", ActivityTarget::File { path: "shop-api/src/routes/clients.rs".into() }, None),
        call(Some("a"), "Bash", ActivityTarget::Command { line: "cargo test clients".into() }, None),
        call(Some("b"), "Edit", ActivityTarget::File { path: "shop-web/src/lib/api/clients.ts".into() }, None),
    ];
    h.state_mut().dispatch(vec![
        Event::Agent(AgentEvent::Changes(set(&api, "feat/archive", api_files))),
        Event::Agent(AgentEvent::Changes(set(&web, "main", web_files))),
        list(&api, "feat/archive"),
        list(&web, "main"),
        Event::Agent(AgentEvent::Activity { sessions: vec![SessionActivity { session, events }] }),
        Event::ShowChanges,
    ]);
    steps(&mut h, 5);
    let diff = "diff --git a/src/routes/clients.rs b/src/routes/clients.rs\n--- a/src/routes/clients.rs\n+++ b/src/routes/clients.rs\n@@ -12,5 +12,10 @@ use crate::clients;\n pub fn router() -> Router<AppState> {\n     Router::new()\n-        .route(\"/clients/{id}\", get(show))\n+        .route(\"/clients/{id}\", get(show).put(update))\n+        .route(\"/clients/{id}/archive\", post(archive))\n }\n+\n+async fn archive(State(db): State<Db>, Path(id): Path<Uuid>) -> Result<Json<Client>> {\n+    Ok(Json(clients::archive(&db, id).await?))\n+}\n";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: key(&api), file: "src/routes/clients.rs".into(), text: diff.into(), truncated: false, problem: None })]);
    reshow(&mut h);
    h.event(egui::Event::PointerGone);
    save(&mut h, "repositories");

    // Adding one: the project's folder stays as it is.
    h.get_by_label("Menu of project shop").click();
    steps(&mut h, 3);
    h.get_by_label("Add a repository…").click();
    steps(&mut h, 5);
    h.event(egui::Event::Text("shop-site".into()));
    h.event(egui::Event::PointerGone);
    save(&mut h, "add-repository");
}

const INDEX_COMMIT: &str = r#"commit 8b17d0e000000000000000000000000000000000
Parents: 51aa9c4000000000000000000000000000000000
Author: me <me@example.com>
Date:   2026-01-02 03:04

    db: index sessions by user

    "Log out everywhere" read the whole table.

diff --git a/migrations/0007_sessions_user.sql b/migrations/0007_sessions_user.sql
new file mode 100644
--- /dev/null
+++ b/migrations/0007_sessions_user.sql
@@ -0,0 +1,3 @@
+-- speeds up "log out everywhere"
+CREATE INDEX sessions_user
+    ON sessions (user_id);
diff --git a/src/sessions/store.rs b/src/sessions/store.rs
--- a/src/sessions/store.rs
+++ b/src/sessions/store.rs
@@ -31,3 +31,3 @@ impl SessionStore {
     pub async fn close_all(&self, user: UserId) -> Result<u64> {
-        self.delete_where(|s| s.user == user).await
+        self.delete_by_user(user).await
     }
"#;

/// The shop API's repository: its main checkout, and the worktree where Claude Code rate-limited
/// the login route (three commits, `main` moved on by one meanwhile).
fn api_worktrees() -> WorktreeList {
    let worktree = |path: &str, main: bool, branch: &str, head: &str, ahead, behind| Worktree {
        path: path.into(),
        head: Some(format!("{head:0<40}")),
        branch: Some(branch.into()),
        detached: false,
        main,
        bare: false,
        locked: false,
        lock_reason: None,
        prunable: false,
        dirty: Some(false),
        ahead: Some(ahead),
        behind: Some(behind),
        merged: None,
        last_commit: Some(unix_now() - 600),
        branch_deletable: false,
        reflog_commits: false,
        status_mark: None,
        new_branch: false,
    };
    WorktreeList {
        key: "p-shop-api".into(),
        repo: Some("/home/me/code/shop-api".into()),
        default_branch: Some("main".into()),
        worktrees: vec![
            worktree("/home/me/code/shop-api", true, "main", "3f9c2a1", 0, 0),
            worktree("/home/me/code/shop-api/.claude/worktrees/rate-limit", false, "task/rate-limit-q7m", "c41d8e2", 3, 1),
        ],
        merged_branches: vec![],
    }
}

/// The rate limit branch against `main`, as the agent would sum it up.
fn api_review() -> ReviewSummary {
    let now = unix_now();
    let file = |path: &str, kind: ChangeKind, added, removed| FileChange { path: path.into(), kind, added: Some(added), removed: Some(removed), mtime: 0, binary: false };
    let commit = |sha: &str, summary: &str, age| CommitInfo { sha: format!("{sha:0<40}"), summary: summary.into(), author: "Claude".into(), time: now - age };
    ReviewSummary {
        worktree: "/home/me/code/shop-api/.claude/worktrees/rate-limit".into(),
        branch: Some("task/rate-limit-q7m".into()),
        head: format!("{:0<40}", "c41d8e2"),
        base: "main".into(),
        base_sha: format!("{:0<40}", "3f9c2a1"),
        merge_base: Some(format!("{:0<40}", "8b17d0e")),
        state: ReviewState::Ahead,
        ahead: 3,
        behind: 1,
        commits: vec![
            commit("c41d8e2", "test: login is limited to 10 per minute", 420),
            commit("9e07b3f", "routes: rate limit the login route", 1_500),
            commit("a2f61c9", "middleware: token bucket per client IP", 2_700),
        ],
        more_commits: 0,
        files: ReviewFiles {
            files: vec![
                file("Cargo.toml", ChangeKind::Modified, 1, 0),
                file("src/middleware/mod.rs", ChangeKind::Modified, 2, 0),
                file("src/middleware/rate_limit.rs", ChangeKind::Added, 64, 0),
                file("src/routes/auth.rs", ChangeKind::Modified, 6, 2),
                file("tests/login_limit.rs", ChangeKind::Added, 38, 0),
            ],
            more: 0,
            added: 111,
            removed: 2,
        },
        uncommitted: ReviewFiles::default(),
        base_kind: protocol::BaseKind::Branch,
        several_merge_bases: false,
        merges: vec![],
    }
}

/// The review of a task's branch: the whole branch against `main`, file by file.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn review() {
    let mut h = harness("review");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(api_worktrees()))]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    h.get_by_label("Review").click();
    steps(&mut h, 3);
    let asked = |h: &Harness<'_, App>, review: bool| {
        h.state()
            .agent_sent()
            .iter()
            .rev()
            .find_map(|c| match c {
                AgentCmd::Review { id, .. } if review => Some(*id),
                AgentCmd::ReviewDiff { id, .. } if !review => Some(*id),
                _ => None,
            })
            .expect("asked")
    };
    let id = asked(&h, true);
    let bases = vec!["main".to_string(), "task/refresh-tokens-h4c".into()];
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Review { id, key: "p-shop-api".into(), summary: Some(Box::new(api_review())), bases, problem: None })]);
    steps(&mut h, 3);
    // The commits and the files, in view at once.
    h.get_by_label("Enlarge the panel").click();
    steps(&mut h, 3);
    h.get_by_label("Modified file src/routes/auth.rs").click();
    steps(&mut h, 3);
    let id = asked(&h, false);
    let diff = "diff --git a/src/routes/auth.rs b/src/routes/auth.rs\nindex 51aa9c4..9e07b3f 100644\n--- a/src/routes/auth.rs\n+++ b/src/routes/auth.rs\n@@ -12,7 +12,9 @@ use crate::middleware::RateLimit;\n pub fn router(state: AppState) -> Router {\n+    let limit = RateLimit::per_minute(10);\n     Router::new()\n         .route(\"/health\", get(health))\n-        .route(\"/login\", post(login))\n+        .route(\"/login\", post(login).layer(limit))\n         .route(\"/logout\", post(logout))\n-        .with_state(state)\n+        .with_state(state.clone())\n+        .layer(TraceLayer::new_for_http())\n }\n";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewDiff { id, key: "p-shop-api".into(), text: diff.into(), truncated: false, problem: None })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("All commits (3)").is_some() && h.query_by_label("5 files changed").is_some(), "the branch's commits and files");
    assert!(h.query_by_label("Merge…").is_some(), "the branch can be merged from its review");
    steps(&mut h, 45);
    h.event(egui::Event::PointerGone);
    save(&mut h, "review");
}

fn task(id: &str, reference: &str, title: &str, status: TaskStatus, priority: Priority) -> Task {
    let now = unix_now();
    Task {
        id: id.into(),
        reference: reference.into(),
        title: title.into(),
        description: String::new(),
        status,
        priority,
        depends_on: vec![],
        notes: vec![],
        created: now - 86_400,
        updated: now - 3_600,
        rev: 1,
        content_rev: 1,
        removed: None,
        worktree: None,
        branch: None,
        session: None,
        extra: Extra::new(),
    }
}

/// The shop API's task list: something to review, one in progress, a few to do (one waiting for
/// another), ideas in the inbox, and what is already done.
fn api_tasks() -> TaskList {
    let note = |text: &str, author| TaskNote::new(text, unix_now() - 1_800, author);
    let mut limit = task("rl", "q7m", "Rate limit the login route", TaskStatus::Review, Priority::High);
    limit.notes = vec![note("10 per minute per IP, 429 with Retry-After", Author::Agent), note("check the proxy forwards the client IP", Author::User)];
    let mut refresh = task("rt", "h4c", "Refresh tokens", TaskStatus::Active, Priority::Medium);
    refresh.notes = vec![note("rotation on every use", Author::User)];
    let mut revoke = task("rv", "w2x", "Revoke sessions on password change", TaskStatus::Todo, Priority::None);
    revoke.depends_on = vec!["rt".into()];
    let mut pagination = task("pg", "f8n", "Cursor pagination for /orders", TaskStatus::Todo, Priority::None);
    pagination.depends_on = vec!["ix".into()];
    let tasks = vec![
        limit,
        refresh,
        task("pdf", "k3f", "Invoice PDF with taxes", TaskStatus::Todo, Priority::Urgent),
        revoke,
        pagination,
        task("oa", "m9p", "OpenAPI docs for the auth routes", TaskStatus::Inbox, Priority::Low),
        task("hc", "t6b", "Health check reports the database", TaskStatus::Inbox, Priority::None),
        task("ix", "c3d", "Index sessions by user", TaskStatus::Done, Priority::None),
        task("ar", "e5g", "Hash passwords with argon2", TaskStatus::Done, Priority::None),
    ];
    TaskList { tasks, ..TaskList::empty("/home/me/code/shop-api") }
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn tasks() {
    let mut h = harness("tasks");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    let board = TaskBoard { key: "p-shop-api".into(), list: Some(api_tasks()), read_only: false, problem: None, found: vec![] };
    let hello = AgentEvent::Hello {
        version: "X.X.X".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    };
    h.state_mut().dispatch(vec![Event::Agent(hello), Event::Agent(AgentEvent::Tasks(Box::new(board)))]);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    steps(&mut h, 45);
    assert!(h.query_by_label("waits for #h4c").is_some() && h.query_by_label("ready").is_some(), "blocked and ready marks shown");
    h.event(egui::Event::PointerGone);
    save(&mut h, "tasks");
}

/// "Your turn", at the top of the rail: the API's Claude Code asks a question, the rate limit waits for a review, the
/// type check and the deploy failed unseen, and two tasks are ready to start.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn queue() {
    let mut h = harness("queue");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    let board = TaskBoard { key: "p-shop-api".into(), list: Some(api_tasks()), read_only: false, problem: None, found: vec![] };
    let hello = AgentEvent::Hello {
        version: "X.X.X".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    };
    h.state_mut().dispatch(vec![Event::Agent(hello), Event::Agent(AgentEvent::Tasks(Box::new(board)))]);
    // Alerts raised while the user was away (a status seen first raises none).
    for id in ["t5", "t12"] {
        h.state_mut().world.card_mut(id).expect("demo card").attention = true;
    }
    h.state_mut().world.card_mut("t12").and_then(|c| c.info.as_mut()).expect("demo card").status = TermStatus::Exited(1);
    steps(&mut h, 3);
    assert!(h.query_by_label("4").is_some(), "the question, the review, two alerts");
    waiting_since(&mut h, &[("t0", 12), ("t5", 34), ("t12", 5)]);
    h.get_by_label("2 tasks ready to start").click();
    steps(&mut h, 3);
    h.event(egui::Event::PointerGone);
    save(&mut h, "queue");
}

/// Answering the blog's Claude Code from its row, its terminal in view.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn reply() {
    let mut h = harness("reply");
    demo_canvas(&mut h);
    let hello = AgentEvent::Hello {
        version: "X.X.X".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    };
    h.state_mut().dispatch(vec![Event::Agent(hello)]);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    expects_message(&mut h, "t6", "draft a post about our move to Postgres 15");
    waiting_since(&mut h, &[("t0", 12), ("t6", 3)]);
    h.get_by_label("Reply to claude, blog").click();
    steps(&mut h, 45);
    h.event(egui::Event::Text("Good. Shorten the intro,".into()));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.event(egui::Event::Text("then add a screenshot".into()));
    steps(&mut h, 3);
    h.event(egui::Event::PointerGone);
    save(&mut h, "reply");
}

/// Starting a task: the API's Claude Code card works on the rate limit (its header names the
/// task, its row offers `Go to`), and the invoice task is about to start in its own worktree.
#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn task_start() {
    let mut h = harness("task-start");
    demo_canvas(&mut h);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude Code".into(), command: "claude {task}".into(), task: true }];
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    let mut tasks = api_tasks();
    let rate_limit = &mut tasks.tasks[0];
    rate_limit.status = TaskStatus::Active;
    rate_limit.session = Some("tc_t0".into());
    rate_limit.branch = Some("task/rate-limit-the-login-route-q7m".into());
    rate_limit.worktree = Some("/home/me/code/shop-api/.claude/worktrees/task-rate-limit-the-login-route-q7m".into());
    let board = TaskBoard { key: "p-shop-api".into(), list: Some(tasks), read_only: false, problem: None, found: vec![] };
    let hello = AgentEvent::Hello {
        version: "X.X.X".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: Some(protocol::TaskHooks::Installed),
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    };
    let main = protocol::Worktree {
        path: "/home/me/code/shop-api".into(),
        head: Some("a".repeat(40)),
        branch: Some("main".into()),
        detached: false,
        main: true,
        bare: false,
        locked: false,
        lock_reason: None,
        prunable: false,
        dirty: Some(false),
        ahead: Some(0),
        behind: Some(0),
        merged: None,
        last_commit: Some(unix_now() - 3_600),
        branch_deletable: false,
        reflog_commits: false,
        new_branch: false,
        status_mark: None,
    };
    // The rate limit's card works in the task's own worktree, on the task's branch.
    let task_worktree = "/home/me/code/shop-api/.claude/worktrees/task-rate-limit-the-login-route-q7m";
    h.state_mut().world.card_mut("t0").expect("demo card").cwd = Some(task_worktree.into());
    let task = protocol::Worktree {
        path: task_worktree.into(),
        head: Some("c".repeat(40)),
        branch: Some("task/rate-limit-the-login-route-q7m".into()),
        main: false,
        dirty: Some(true),
        ahead: Some(2),
        last_commit: Some(unix_now() - 300),
        ..main.clone()
    };
    let list = protocol::WorktreeList {
        key: "p-shop-api".into(),
        repo: Some("/home/me/code/shop-api".into()),
        default_branch: Some("origin/main".into()),
        worktrees: vec![main, task],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(hello), Event::Agent(AgentEvent::Worktrees(list)), Event::Agent(AgentEvent::Tasks(Box::new(board)))]);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 45);
    assert!(h.query_by_label("Task #q7m: Rate limit the login route").is_some() && h.query_by_label("Go to").is_some(), "the task's card and its row");
    let y = h.get_by_label("Invoice PDF with taxes").rect().center().y;
    h.get_all_by_label("Start").find(|n| (n.rect().center().y - y).abs() < 12.0).expect("the invoice's Start").click();
    steps(&mut h, 3);
    let Some(protocol::AgentCmd::PlanWorktree { id, folder, location, .. }) = h.state().agent_sent().iter().rev().find(|c| matches!(c, protocol::AgentCmd::PlanWorktree { .. })).cloned() else {
        panic!("the start asks the agent")
    };
    let plan = protocol::WorktreePlan {
        id,
        key: "p-shop-api".into(),
        branches: vec![protocol::LocalBranch { name: "main".into(), checked_out: Some("/home/me/code/shop-api".into()) }],
        current_branch: Some("main".into()),
        default_branch: Some("origin/main".into()),
        path: Some(format!("/home/me/code/shop-api/.claude/worktrees/{folder}")),
        folder,
        location,
        problem: None,
        free_folder: None,
        exclude: None,
        recipe: None,
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreePlan(Box::new(plan)))]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Start task #k3f").is_some() && h.query_by_label("New worktree on the new branch task/invoice-pdf-with-taxes-k3f, from origin/main").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "task-start");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn jump() {
    let mut h = harness("jump");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    assert!(h.state().jump_open());
    h.event(egui::Event::Text("cla".into()));
    save(&mut h, "jump");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn shortcuts() {
    let mut h = harness("shortcuts");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    ctrl_shift(&h, Key::K);
    steps(&mut h, 3);
    assert!(h.state().shortcuts_open());
    h.event(egui::Event::PointerGone);
    save(&mut h, "shortcuts");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn update() {
    use tcanvas::features::updates::release::{self, Asset, Release};
    let mut h = harness("update");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.state_mut().version = "1.4.2";
    h.state_mut().updates.pin_running_version("1.4.2");
    let make = |version: &str, notes: &str| {
        let files = [release::asset_name(cfg!(windows), version), release::SUMS.to_string()];
        Release {
            version: version.into(),
            notes: notes.into(),
            page: release::release_page(version),
            assets: files.into_iter().map(|name| Asset { url: format!("https://example.com/{name}"), name }).collect(),
        }
    };
    h.state().updates.offer(vec![
        make("1.5.0", "### Added\n\n- Update button in the rail, with the release notes before updating\n- Search inside a terminal's scrollback\n\n### Fixed\n\n- Tiles keep their sizes when the window is restored"),
        make("1.4.3", "### Fixed\n\n- Paste with right-click keeps line breaks in bracketed paste mode"),
    ]);
    steps(&mut h, 3);
    h.get_by_label("Update to v1.5.0").click();
    steps(&mut h, 3);
    h.event(egui::Event::PointerGone);
    save(&mut h, "update");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn folder() {
    let mut h = harness("folder");
    demo_canvas(&mut h);
    ctrl_shift(&h, Key::Num6);
    steps(&mut h, 45);
    h.get_by_label("Folder of project mobile-app").click();
    steps(&mut h, 2);
    // The agent's answer: the WSL folders, git repositories marked.
    let answer = |h: &mut Harness<'_, App>, shown: &str, parent: &str, git: bool, dirs: &[(&str, bool)]| {
        let Some(protocol::AgentCmd::ListDir { path }) = h.state().agent_sent().last().cloned() else { panic!("the picker asks the agent for a folder") };
        let listing = protocol::DirListing {
            request: path,
            path: Some(shown.into()),
            parent: Some(parent.into()),
            git,
            worktree: false,
            held: false,
            dirs: dirs.iter().map(|(n, g)| protocol::DirEntry { name: (*n).into(), git: *g, worktree: false }).collect(),
            error: None,
        };
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::DirListing(listing))]);
        steps(h, 2);
    };
    let repos = [("blog", true), ("churn-model", true), ("infra", true), ("mobile-app", true), ("notes", false), ("shop-api", true), ("shop-web", true)];
    answer(&mut h, "/home/me/code", "/home/me", false, &repos);
    // Into the repository, ready to link.
    h.get_by_label(&(i18n::t().open_folder_a11y)("mobile-app")).click();
    steps(&mut h, 2);
    answer(&mut h, "/home/me/code/mobile-app", "/home/me/code", true, &[("android", false), ("assets", false), ("ios", false), ("src", false)]);
    assert!(h.query_by_label("Link this folder").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "folder");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn worktrees() {
    let mut h = harness("worktrees");
    worktrees_canvas(&mut h, false);
    // The badge elides a long branch in the middle.
    branch_menu(&mut h);
    assert!(h.query_by_label("Worktrees").is_some() && h.query_by_label("Branch: feat/rate-li…-and-signup · rate-limit").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "worktrees");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn new_worktree() {
    let mut h = harness("new-worktree");
    worktrees_canvas(&mut h, false);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude".into(), task: false }];
    branch_menu(&mut h);
    h.get_by_label("New worktree…").click();
    steps(&mut h, 3);
    assert!(h.state().worktrees.create_open());
    // Typed into the dialog, then the agent's answer for that folder: free, not ignored by git.
    let inputs = h.get_all_by_role(egui::accesskit::Role::TextInput).collect::<Vec<_>>();
    inputs[inputs.len() - 2].focus();
    inputs[inputs.len() - 2].type_text("feat/invoices-pdf");
    steps(&mut h, 3);
    // The dialog asks once the typing pauses.
    std::thread::sleep(tcanvas::features::worktrees::create::PLAN_DEBOUNCE + std::time::Duration::from_millis(50));
    steps(&mut h, 3);
    let Some(protocol::AgentCmd::PlanWorktree { id, folder, location, .. }) = h.state().agent_sent().iter().rev().find(|c| matches!(c, protocol::AgentCmd::PlanWorktree { .. })).cloned() else {
        panic!("the dialog asks the agent")
    };
    assert_eq!(folder, "feat-invoices-pdf");
    let branch = |name: &str, at: Option<&str>| protocol::LocalBranch { name: name.into(), checked_out: at.map(String::from) };
    let plan = protocol::WorktreePlan {
        id,
        key: "p-shop-api".into(),
        branches: vec![
            branch("auth/argon2", Some("/home/me/code/shop-api-argon2")),
            branch("feat/rate-limit-login-and-signup", Some("/home/me/code/shop-api/.claude/worktrees/rate-limit")),
            branch("fix/session-expiry", None),
            branch("main", Some("/home/me/code/shop-api")),
        ],
        current_branch: Some("main".into()),
        default_branch: Some("origin/main".into()),
        path: Some(format!("/home/me/code/shop-api/.claude/worktrees/{folder}")),
        folder,
        location,
        problem: None,
        free_folder: None,
        exclude: Some("/.claude/worktrees/".into()),
        recipe: None,
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreePlan(Box::new(plan)))]);
    steps(&mut h, 3);
    assert!(h.query_by_label("New worktree in shop-api").is_some() && h.query_by_label("/home/me/code/shop-api/.claude/worktrees/feat-invoices-pdf").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "new-worktree");
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn cleanup() {
    let mut h = harness("cleanup");
    worktrees_canvas(&mut h, true);
    branch_menu(&mut h);
    h.get_by_label("Clean up worktrees (5)…").click();
    steps(&mut h, 3);
    // The agent's answer to the size request sent when the window opened.
    let sizes = [("/home/me/code/shop-api-argon2", 412), ("/home/me/code/shop-api-csv-export", 1_310)]
        .map(|(path, mb)| protocol::WorktreeSize { path: path.into(), bytes: Some(mb * 1024 * 1024), ignored: Some(protocol::Ignored { shown: vec![".env".into(), "target/".into()], total: 2 }) })
        .to_vec();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeSizes { key: "p-shop-api".into(), sizes })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("1.7 GB to reclaim").is_some());
    h.event(egui::Event::PointerGone);
    save(&mut h, "cleanup");
}

/// The `shop-api` group open with its worktrees. `cleanup`: the argon2 terminal moved back to
/// the main checkout, another merged worktree, a missing one and merged branches, so there is
/// something to clean up.
fn worktrees_canvas(h: &mut Harness<'_, App>, cleanup: bool) {
    demo_canvas(h);
    // Claude works in a worktree nested in the repository, the tests run in another one.
    let root = "/home/me/code/shop-api";
    let rate_limit = format!("{root}/.claude/worktrees/rate-limit");
    let argon2 = "/home/me/code/shop-api-argon2";
    h.state_mut().world.card_mut("t0").unwrap().cwd = Some(rate_limit.clone());
    h.state_mut().world.card_mut("t1").unwrap().cwd = Some(if cleanup { root.into() } else { argon2.into() });
    let now = unix_now();
    let worktree = |path: &str, main: bool, branch: &str, age: u64| protocol::Worktree {
        path: path.into(),
        head: Some("3f9c2a1".repeat(6)[..40].into()),
        branch: Some(branch.into()),
        detached: false,
        main,
        bare: false,
        locked: false,
        lock_reason: None,
        prunable: false,
        dirty: Some(false),
        ahead: Some(0),
        behind: Some(0),
        merged: None,
        last_commit: Some(now - age),
        branch_deletable: true,
        reflog_commits: false,
        new_branch: false,
        status_mark: None,
    };
    let mut list = protocol::WorktreeList {
        key: "p-shop-api".into(),
        repo: Some(root.into()),
        default_branch: Some("origin/main".into()),
        worktrees: vec![
            protocol::Worktree { dirty: Some(true), ..worktree(root, true, "main", 3_600) },
            protocol::Worktree { dirty: Some(true), ahead: Some(3), behind: Some(1), merged: Some(false), ..worktree(&rate_limit, false, "feat/rate-limit-login-and-signup", 300) },
            protocol::Worktree { ahead: Some(0), behind: Some(4), merged: Some(true), ..worktree(argon2, false, "auth/argon2", 86_400) },
        ],
        merged_branches: vec![],
    };
    if cleanup {
        list.worktrees.push(protocol::Worktree { ahead: Some(0), behind: Some(9), merged: Some(true), ..worktree("/home/me/code/shop-api-csv-export", false, "feat/csv-export", 5 * 86_400) });
        list.worktrees.push(protocol::Worktree {
            prunable: true,
            dirty: None,
            ahead: Some(0),
            behind: Some(15),
            merged: Some(true),
            ..worktree("/home/me/code/shop-api-spike", false, "spike/grpc", 20 * 86_400)
        });
        list.merged_branches = ["chore/bump-axum", "fix/readme-typo"].map(|name| protocol::MergedBranch { name: name.into(), last_commit: Some(now - 9 * 86_400) }).to_vec();
    }
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    ctrl_shift(h, Key::Num1);
    steps(h, 45);
}

/// The README's animated demo: frames rendered here, assembled into `demo.gif` by
/// `./scripts/screenshots.sh` (ffmpeg). Smaller than the stills: the GIF must stay light.
const DEMO_SIZE: Vec2 = vec2(1280.0, 760.0);
const DEMO_PIXELS_PER_POINT: f32 = 1.0;
/// One frame kept every `DEMO_STEPS_PER_FRAME` app steps (60 per second): 12 frames per second.
const DEMO_STEPS_PER_FRAME: usize = 5;

/// Where the demo frames go (the script reads them from there).
fn demo_frames_dir() -> PathBuf {
    std::env::var_os("TCANVAS_DEMO_FRAMES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/demo-frames"))
}

/// A file of the demo's changes: path, kind, lines added and removed, age in seconds.
type DemoFile = (&'static str, ChangeKind, u32, u32, u64);

/// Records the app's frames while it runs, and plays the agent's part for the diffs.
struct Recorder {
    dir: PathBuf,
    frame: usize,
    /// Agent commands already answered.
    answered: usize,
    /// The uncommitted files of `shop-api`. Sent again with fresh dates between frames: the panel
    /// reads the wall clock, and rendering takes far longer than the time the demo shows.
    files: Vec<DemoFile>,
}

impl Recorder {
    fn new() -> Self {
        let dir = demo_frames_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir, frame: 0, answered: 0, files: vec![] }
    }

    /// The agent reports the uncommitted files of `shop-api`.
    fn set_files(&mut self, h: &mut Harness<'_, App>, files: &[DemoFile]) {
        self.files = files.to_vec();
        self.send_files(h);
    }

    fn send_files(&self, h: &mut Harness<'_, App>) {
        let now = unix_now();
        let files = self.files.iter().map(|(path, kind, added, removed, age)| FileChange {
            path: (*path).into(),
            kind: kind.clone(),
            added: Some(*added),
            removed: Some(*removed),
            mtime: now - age,
            binary: false,
        });
        let set = ChangeSet { files: files.collect(), ..api_changes() };
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Changes(set))]);
    }

    /// Answers the diffs the panel asked for since last time.
    fn answer_diffs(&mut self, h: &mut Harness<'_, App>) {
        let asked: Vec<_> = h.state().agent_sent()[self.answered..].to_vec();
        self.answered += asked.len();
        for cmd in asked {
            if let protocol::AgentCmd::Diff { key, file } = cmd {
                let text = format!("diff --git a/{file} b/{file}\n{}", demo_diff(&file));
                h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key, file, text, truncated: false, problem: None })]);
            }
        }
    }

    /// Runs the app for `secs` (app time) and keeps 12 frames per second.
    fn play(&mut self, h: &mut Harness<'_, App>, secs: f32) {
        for i in 0..(secs * 60.0).round() as usize {
            // Right after a frame, so the panel has settled before the next one.
            if i % DEMO_STEPS_PER_FRAME == 1 {
                self.send_files(h);
            }
            self.answer_diffs(h);
            h.step();
            if i % DEMO_STEPS_PER_FRAME == 0 {
                let image = h.render().expect("wgpu render (is a GPU adapter available?)");
                image.save(self.dir.join(format!("{:04}.png", self.frame))).unwrap();
                self.frame += 1;
            }
        }
    }
}

/// Shows `lines` in the api project's Claude Code card, with that status (`None`: the whole of
/// `claude_api`, its question drawn to the terminal's width).
fn api_claude(h: &mut Harness<'_, App>, lines: Option<Vec<String>>, status: TermStatus) {
    canned(h, "t0", lines.map_or(Output::Sized(claude_api_in), |l| Output::Text(tui(l))));
    let app = h.state_mut();
    let session = app.world.card("t0").unwrap().session();
    let tail = vec!["Do you want to proceed?".into()];
    let info = SessionInfo {
        session,
        status,
        command: Some("claude".into()),
        cwd: None,
        last_exit: None,
        last_duration_secs: None,
        tail,
        agent_session_id: None,
        agent_transcript: None,
        last_prompt: None,
        agent_prompt_mark: None,
        agent_turn_mark: None,
        agent_prompt_head: None,
        agent_turn_head: None,
        waiting_for: None,
        background: false,
        message_to: None,
    };
    app.dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
}

fn demo_diff(file: &str) -> &'static str {
    match file {
        "src/middleware/rate_limit.rs" => RATE_LIMIT_DIFF,
        "src/routes/auth.rs" => AUTH_DIFF,
        _ => "@@ -14,6 +14,7 @@ edition = \"2024\"\n [dependencies]\n axum = \"0.8\"\n+dashmap = \"6\"\n serde = { version = \"1\", features = [\"derive\"] }\n",
    }
}

const RATE_LIMIT_DIFF: &str = "new file mode 100644\n@@ -0,0 +1,48 @@\n+//! Per-IP rate limiting for sensitive routes.\n+\n+use std::net::IpAddr;\n+use std::time::{Duration, Instant};\n+\n+use dashmap::DashMap;\n+\n+pub struct RateLimit {\n+    per: Duration,\n+    max: u32,\n+    hits: DashMap<IpAddr, (Instant, u32)>,\n+}\n+\n+impl RateLimit {\n+    pub fn per_minute(max: u32) -> Self {\n+        Self { per: Duration::from_secs(60), max, hits: DashMap::new() }\n+    }\n+\n+    /// `Err(retry_after)` once `ip` went over the limit.\n+    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {\n";

const AUTH_DIFF: &str = "@@ -12,7 +12,8 @@ use crate::middleware::RateLimit;\n pub fn router(state: AppState) -> Router {\n+    let limit = RateLimit::per_minute(10);\n     Router::new()\n         .route(\"/health\", get(health))\n-        .route(\"/login\", post(login))\n+        .route(\"/login\", post(login).layer(limit))\n         .route(\"/logout\", post(logout))\n         .with_state(state)\n }\n";

/// The terminal the last `Ctrl+Shift+N` made, named `name`, showing `output`.
fn new_terminal(h: &mut Harness<'_, App>, rec: &mut Recorder, name: &str, output: String) -> String {
    let before: Vec<String> = h.state().world.cards.iter().map(|c| c.id.clone()).collect();
    ctrl_shift(h, Key::N);
    h.step();
    let id = h.state().world.cards.iter().map(|c| c.id.clone()).find(|id| !before.contains(id)).expect("a new terminal");
    h.state_mut().world.card_mut(&id).expect("just made").name = Some(name.into());
    report(h, &id, TermStatus::Idle, None);
    canned(h, &id, output);
    // The terminals redraw at their new sizes.
    reshow(h);
    rec.play(h, 0.1);
    id
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn demo() {
    let mut h = harness_sized("demo", DEMO_SIZE, DEMO_PIXELS_PER_POINT);
    demo_projects(&mut h, false);
    let [ask, read, write, update] = claude_api_steps();
    let mut lines = [ask, read].concat();
    api_claude(&mut h, Some(lines.clone()), TermStatus::Running);
    let mut rec = Recorder::new();
    let cargo = || -> DemoFile { ("Cargo.toml", ChangeKind::Modified, 1, 0, 300) };
    rec.set_files(&mut h, &[cargo()]);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    reshow(&mut h);

    // Claude Code alone in the project, at work.
    rec.play(&mut h, 1.2);
    lines.extend(write);
    api_claude(&mut h, Some(lines.clone()), TermStatus::Running);
    rec.set_files(&mut h, &[("src/middleware/rate_limit.rs", ChangeKind::Untracked, 48, 0, 0), cargo()]);
    rec.play(&mut h, 0.8);

    // A new terminal splits it along its longer side; the next one splits the new one.
    let p = prompt("shop-api", "main");
    let tests = new_terminal(&mut h, &mut rec, "tests", format!("{p}cargo test"));
    rec.play(&mut h, 0.6);
    canned(&mut h, &tests, cargo_test());
    rec.play(&mut h, 0.8);
    new_terminal(&mut h, &mut rec, "git log", git_log());
    rec.play(&mut h, 0.8);
    lines.extend(update);
    api_claude(&mut h, Some(lines.clone()), TermStatus::Running);
    rec.set_files(&mut h, &[("src/routes/auth.rs", ChangeKind::Modified, 2, 1, 0), ("src/middleware/rate_limit.rs", ChangeKind::Untracked, 48, 0, 3), cargo()]);
    rec.play(&mut h, 0.8);

    // Claude asks before running the tests: its tile turns amber.
    api_claude(&mut h, None, TermStatus::WaitingInput);
    rec.play(&mut h, 1.2);

    // Full screen (Ctrl+Shift+Z), the text size unchanged (the default), then back to the tiles as they were.
    h.state_mut().dispatch(vec![Event::FocusCard("t0".into())]);
    ctrl_shift(&h, Key::Z);
    h.step();
    reshow(&mut h);
    rec.play(&mut h, 2.0);
    ctrl_shift(&h, Key::Z);
    h.step();
    reshow(&mut h);
    rec.play(&mut h, 1.5);
    eprintln!("wrote {} frames to {}", rec.frame, rec.dir.display());
}

/// The coding agent of `id` runs with `status`, its last prompt `prompt`.
fn agent_prompt(h: &mut Harness<'_, App>, id: &str, status: TermStatus, prompt: &str) {
    let mut info = h.state().world.card(id).and_then(|c| c.info.clone()).expect("a status");
    (info.status, info.last_prompt) = (status, Some(prompt.into()));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
}

/// A tool call of `card`'s agent (or of its subagent `sub`) on a file, a command or a search.
fn call(card: &str, sub: Option<&str>, tool: &str, target: Target) -> ActivityInput {
    ActivityInput::Tool { card: card.into(), subagent: sub.map(String::from), subagent_kind: None, tool: tool.into(), target, failed: false, delegated: None }
}

fn file(path: &str) -> Target {
    Target::File(path.into())
}

/// Unix time now, in milliseconds.
fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// Tokens of one model, mostly read from the cache as a coding agent's are.
fn spent(model: &str, k: u64) -> Vec<protocol::ModelTokens> {
    let tokens = protocol::Tokens { input: 8 * k, output: 36 * k, cache_read: 2_240 * k, cache_write: 144 * k };
    vec![protocol::ModelTokens { model: model.into(), tokens }]
}

/// A subagent of the activity scene and its task's tokens.
fn subagent(id: &str, kind: &str, k: u64) -> protocol::SubagentUsage {
    protocol::SubagentUsage {
        id: id.into(),
        agent_type: Some(kind.into()),
        model: Some("claude-sonnet-5-5".into()),
        total: spent("claude-sonnet-5-5", k),
        task: spent("claude-sonnet-5-5", k),
        last_at_ms: unix_ms(),
    }
}

/// What the agent counts of a Claude Code card of the activity scene: its task (subagents
/// included) and its subagents.
fn activity_session(card: &str) -> protocol::SessionUsage {
    let (model, task, subagents) = match card {
        "t0" => ("claude-opus-5-5", 1_800, vec![]),
        "t3" => ("claude-sonnet-5-5", 2_400, vec![subagent("w1", "Explore", 520), subagent("w2", "Explore", 380), subagent("w3", "Plan", 260)]),
        "t10" => ("claude-opus-5-5", 1_100, vec![subagent("i1", "general-purpose", 310)]),
        _ => ("claude-haiku-5-5", 400, vec![]),
    };
    let mut all = spent(model, task);
    for s in &subagents {
        all.extend(s.task.iter().cloned());
    }
    protocol::SessionUsage {
        session: format!("tc_{card}"),
        source: protocol::UsageSource::ClaudeCode,
        agent_session: format!("s-{card}"),
        model: Some(model.into()),
        conversation: all.clone(),
        task: Some(all),
        task_since_ms: Some(unix_ms() - 600_000),
        subagents,
        recent: vec![],
    }
}

/// The token counts of the activity scene: each Claude Code card's, and the day's, closed terminals
/// included (a Codex session of the shop's API that ended this morning).
fn activity_usage(h: &mut Harness<'_, App>) {
    let mut events: Vec<Event> = ["t0", "t3", "t6", "t10"].iter().map(|c| Event::Agent(AgentEvent::Usage(Box::new(activity_session(c))))).collect();
    let day = |session: &str, source, cwd: Option<&str>, tokens| protocol::DayUsage { session: session.into(), source, cwd: cwd.map(String::from), tokens };
    let claude = protocol::UsageSource::ClaudeCode;
    let sessions = vec![
        day("tc_t0", claude, None, spent("claude-opus-5-5", 9_800)),
        day("tc_t3", claude, None, spent("claude-sonnet-5-5", 8_360)),
        day("tc_t6", claude, None, spent("claude-haiku-5-5", 1_900)),
        day("tc_t10", claude, None, [spent("claude-opus-5-5", 3_400), spent("claude-sonnet-5-5", 310)].concat()),
        day("", protocol::UsageSource::Codex, Some("/home/me/shop-api"), spent("gpt-5-codex", 2_600)),
    ];
    let midnight = unix_ms() - 10 * 3_600_000;
    events.push(Event::Agent(AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: midnight, sessions }));
    h.state_mut().dispatch(events);
}

/// Model requests of `card`'s agent (or of its subagents), `age_ms` ago, of `k` thousand tokens.
fn requests(h: &mut Harness<'_, App>, card: &str, list: &[(Option<&str>, u64, u64)]) {
    let now = unix_ms();
    let recent = list
        .iter()
        .map(|(sub, k, age_ms)| protocol::ModelRequest {
            at_ms: now - age_ms,
            model: "claude-sonnet-5-5".into(),
            subagent: sub.map(String::from),
            tokens: protocol::Tokens { input: 0, output: k * 1000 / 20, cache_read: k * 1000 * 19 / 20, cache_write: 0 },
        })
        .collect();
    let usage = protocol::SessionUsage { recent, ..activity_session(card) };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Usage(Box::new(usage)))]);
}

/// The last minute of requests, so that the column's line has a shape.
fn activity_minute(h: &mut Harness<'_, App>) {
    for (card, sub, phase) in [("t3", None, 0u64), ("t3", Some("w1"), 1), ("t3", Some("w2"), 2), ("t10", None, 3), ("t10", Some("i1"), 4), ("t0", None, 5)] {
        let list: Vec<(Option<&str>, u64, u64)> = (0..24u64).map(|i| (sub, 15 + (i * 37 + phase * 11) % 35, 1_000 + i * 2_400 + phase * 400 + (i * i * 97) % 900)).collect();
        requests(h, card, &list);
    }
}

/// The activity scene: four projects at work, their agents, subagents and files, and what they used.
fn activity_scene(h: &mut Harness<'_, App>) {
    demo_canvas(h);
    // The shop's API waits for an answer (amber), its front end and the infra are at work, the blog is quiet.
    expects_message(h, "t0", "Add rate limiting to the login route");
    agent_prompt(h, "t3", TermStatus::Running, "Show the taxes in the cart total");
    report(h, "t10", TermStatus::Running, Some("claude"));
    agent_prompt(h, "t10", TermStatus::Running, "Move the database to a private subnet");
    steps(h, 2);
    let started = |card: &str, id: &str, kind: &str| ActivityInput::SubagentStarted { card: card.into(), id: id.into(), kind: kind.into() };
    let task = |card: &str, id: &str, text: &str| ActivityInput::Tool {
        card: card.into(),
        subagent: None,
        subagent_kind: None,
        tool: "Agent".into(),
        target: Target::Text(text.into()),
        failed: false,
        delegated: Some(id.into()),
    };
    feed(
        h,
        vec![
            call("t0", None, "Read", file("src/routes/auth.rs")),
            call("t0", None, "Write", file("src/middleware/rate_limit.rs")),
            call("t0", None, "Edit", file("src/routes/auth.rs")),
            call("t0", None, "Edit", file("Cargo.toml")),
            ActivityInput::Prompt { card: "t3".into() },
            started("t3", "w1", "Explore"),
            task("t3", "w1", "Find where the cart total is computed"),
            started("t3", "w2", "Explore"),
            task("t3", "w2", "List the tax rules per region"),
            started("t3", "w3", "Plan"),
            task("t3", "w3", "Plan the tax line in the cart"),
            call("t3", Some("w1"), "Read", file("src/hooks/useCart.ts")),
            call("t3", Some("w1"), "Grep", Target::Search("cartTotal".into())),
            call("t3", Some("w2"), "Read", file("src/lib/tax/rates.ts")),
            call("t3", Some("w2"), "Read", file("src/lib/tax/regions.ts")),
            call("t3", Some("w3"), "Read", file("src/components/CartSummary.tsx")),
            ActivityInput::Prompt { card: "t10".into() },
            started("t10", "i1", "general-purpose"),
            task("t10", "i1", "Check which services reach the database"),
            call("t10", Some("i1"), "Read", file("modules/rds/main.tf")),
            call("t10", None, "Edit", file("modules/vpc/subnets.tf")),
            call("t10", None, "Bash", Target::Command("terraform validate".into())),
            call("t6", None, "Edit", file("content/posts/rust-errors.md")),
        ],
    );
    activity_usage(h);
    activity_minute(h);
    // Only the active projects: the two where no agent works are left out (the status bar says so).
    let settings = h.state().world.settings.clone();
    h.state_mut().dispatch(vec![Event::SetSettings(Settings { activity_only_active: true, ..settings })]);
    ctrl_shift(h, Key::A);
    // The graph settles.
    steps(h, 90);
}

fn feed(h: &mut Harness<'_, App>, inputs: Vec<ActivityInput>) {
    for input in inputs {
        h.state_mut().activity.feed(input);
    }
}

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn activity() {
    let mut h = harness("activity");
    activity_scene(&mut h);
    // One agent is selected: its details show on the right.
    h.get_by_label_contains("Claude Code agent, shop-web").click();
    steps(&mut h, 2);
    h.event(egui::Event::PointerGone);
    steps(&mut h, 30);
    // What happens as the picture is taken: files touched, a command that fails, model requests.
    feed(
        &mut h,
        vec![
            call("t3", None, "Edit", file("src/components/CartSummary.tsx")),
            call("t3", Some("w1"), "Read", file("src/pages/checkout.tsx")),
            call("t3", Some("w2"), "WebFetch", Target::Web("developer.mozilla.org".into())),
            call("t10", Some("i1"), "Read", file("modules/ecs/service.tf")),
            ActivityInput::Tool { card: "t3".into(), subagent: None, subagent_kind: None, tool: "Bash".into(), target: Target::Command("npm run typecheck".into()), failed: true, delegated: None },
        ],
    );
    requests(&mut h, "t3", &[(None, 60, 0), (Some("w2"), 40, 0)]);
    requests(&mut h, "t10", &[(Some("i1"), 50, 0)]);
    steps(&mut h, 8);
    assert!(h.state().world.activity_open);
    assert!(h.state().activity.selected().is_some(), "an agent selected: its column shows");
    assert_eq!(h.state().activity.graph().running_subagents(), 4);
    assert!(!h.state().activity.usage().is_empty(), "tokens and cost shown");
    render(&mut h, "activity");
}

/// Frames of the animated activity view, assembled into `activity.webp` by `./scripts/screenshots.sh`.
fn activity_frames_dir() -> PathBuf {
    std::env::var_os("TCANVAS_ACTIVITY_FRAMES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/activity-frames"))
}

/// Frames per second of `activity.webp`.
const ACTIVITY_FPS: usize = 12;
/// Its length, in seconds.
const ACTIVITY_SECS: usize = 5;
/// Its scale: the demo's room, drawn smaller.
const ACTIVITY_PIXELS_PER_POINT: f32 = 0.75;

#[test]
#[ignore = "renders README screenshots; run ./scripts/screenshots.sh"]
fn activity_live() {
    // Smaller than the stills: the image must stay light.
    let mut h = harness_sized("activity_live", DEMO_SIZE, ACTIVITY_PIXELS_PER_POINT);
    activity_scene(&mut h);
    h.event(egui::Event::PointerGone);
    // Settled for good.
    steps(&mut h, 240);
    let dir = activity_frames_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The view's clock moves a twelfth of a second per frame, however long a frame takes to render:
    // the image moves as the view does.
    let start = h.state().activity.now();
    // What the agents do, frame by frame: tool calls (sparks to files, rings) and model requests
    // (grains up the lines). The same few seconds, to loop.
    // Files already in the graph: the layout stays still, only what travels moves (and the image
    // stays light).
    let files = [
        ("t3", Some("w1"), "Read", "src/hooks/useCart.ts"),
        ("t10", None, "Edit", "modules/vpc/subnets.tf"),
        ("t3", Some("w2"), "Read", "src/lib/tax/regions.ts"),
        ("t3", None, "Read", "src/components/CartSummary.tsx"),
        ("t10", Some("i1"), "Read", "modules/rds/main.tf"),
        ("t3", Some("w2"), "Read", "src/lib/tax/rates.ts"),
    ];
    let asks = [("t3", None), ("t10", Some("i1")), ("t3", Some("w1")), ("t10", None), ("t3", Some("w2")), ("t3", Some("w3"))];
    for frame in 0..ACTIVITY_FPS * ACTIVITY_SECS {
        h.state_mut().activity.set_clock(Some(start + frame as f64 / ACTIVITY_FPS as f64));
        if frame % 7 == 2 {
            let (card, sub, tool, path) = files[(frame / 7) % files.len()];
            feed(&mut h, vec![call(card, sub, tool, file(path))]);
        }
        if frame % 5 == 0 {
            let (card, sub) = asks[(frame / 5) % asks.len()];
            requests(&mut h, card, &[(sub, 20 + (frame as u64 * 13) % 30, 0)]);
        }
        if frame == ACTIVITY_FPS * 3 {
            feed(&mut h, vec![call("t10", None, "Bash", Target::Command("terraform plan".into()))]);
        }
        h.step();
        let image = h.render().expect("wgpu render (is a GPU adapter available?)");
        image.save(dir.join(format!("{frame:04}.png"))).unwrap();
    }
    eprintln!("wrote {} frames to {}", ACTIVITY_FPS * ACTIVITY_SECS, dir.display());
}

/// Keeps the fixtures honest in the normal test run, without rendering.
#[test]
fn claude_boxes_are_aligned() {
    for (text, width) in [(claude_api(), CLAUDE_W), (claude_web(CLAUDE_W), CLAUDE_W), (claude_infra(CLAUDE_W), CLAUDE_W), (claude_api_in(40), 40)] {
        for line in text.split("\r\n").filter(|l| l.contains('│')) {
            assert_eq!(visible_len(line), width, "{line:?}");
        }
    }
}

// --- The target of the new interface ---------------------------------------------------------

/// The window of the mockups the interface is built after (issue #79), one pixel per point.
const MOCKUP_SIZE: Vec2 = vec2(1440.0, 900.0);

/// The projects of the mockups, in their order, with the index of their color.
const MOCKUP_PROJECTS: [(&str, usize); 18] = [
    ("api", 0),
    ("web", 1),
    ("blog", 3),
    ("infra", 2),
    ("mobile-app", 4),
    ("churn-model", 6),
    ("docs", 7),
    ("payments", 5),
    ("search", 1),
    ("mailer", 3),
    ("design-system", 6),
    ("data-pipeline", 4),
    ("admin", 7),
    ("status-page", 2),
    ("cli", 0),
    ("load-tests", 5),
    ("landing-page", 1),
    ("old-site", 3),
];

const MOCKUP_DIFF: &str = r#"diff --git a/src/routes/auth.rs b/src/routes/auth.rs
index 5b1f0c2..9ae3d47 100644
--- a/src/routes/auth.rs
+++ b/src/routes/auth.rs
@@ -12,7 +12,9 @@ use crate::middleware::RateLimit;
 pub fn router(state: AppState) -> Router {
+    let limit = RateLimit::per_minute(10);
     Router::new()
         .route("/health", get(health))
-        .route("/login", post(login))
+        .route("/login", post(login).layer(limit))
         .route("/logout", post(logout))
-        .with_state(state)
+        .with_state(state.clone())
+        .layer(TraceLayer::new_for_http())
 }
@@ -41,6 +45,8 @@ async fn login(State(state): State<AppState>, Json(form): Json<LoginForm>)
     let user = state.users.by_email(&form.email).await?;
     if !verify(&form.password, &user.hash) {
+        state.attempts.record_failure(&form.email).await;
+        tracing::warn!(email = %form.email, "failed login");
         return Err(AuthError::BadCredentials);
     }
     let session = state.sessions.create(user.id).await?;
     Ok(Json(session))
"#;

const MOCKUP_COMMIT: &str = r#"commit 3f9c2a1000000000000000000000000000000000
Parents: 8b17d0e000000000000000000000000000000000
Author: Robin Lee <robin@example.com>
Date:   2026-01-02 03:04

    Expire sessions in batches

---
 Cargo.toml            |  1 +
 src/sessions/store.rs | 12 +++++++-----
 2 files changed, 8 insertions(+), 4 deletions(-)

diff --git a/src/sessions/store.rs b/src/sessions/store.rs
index 5b1f0c2..9ae3d47 100644
--- a/src/sessions/store.rs
+++ b/src/sessions/store.rs
@@ -58,8 +58,11 @@ impl SessionStore {
     pub async fn expire(&self) -> Result<u64> {
         let now = OffsetDateTime::now_utc();
-        let rows = sqlx::query!("DELETE FROM sessions WHERE expires_at < $1", now)
-            .execute(&self.pool)
-            .await?;
-        Ok(rows.rows_affected())
+        // In batches: a single delete held the table for seconds.
+        let mut total = 0;
+        loop {
+            let done = self.expire_batch(now, 1_000).await?;
+            total += done;
+            if done < 1_000 { break Ok(total); }
+        }
     }
 }
diff --git a/Cargo.toml b/Cargo.toml
index 1c0d2e4..7a3b9f1 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -14,2 +14,3 @@ [dependencies]
 axum = "0.8"
+dashmap = "6"
 serde = { version = "1", features = ["derive"] }
"#;

fn mockup_claude() -> String {
    let mut v = vec![user("add rate limiting to the login route"), String::new()];
    v.extend([say("I'll add a per-IP limiter and put it in front of /login."), String::new()]);
    v.extend(tool("Read", "src/routes/auth.rs", "Read 84 lines"));
    v.extend(tool("Write", "src/middleware/rate_limit.rs", "Wrote 48 lines"));
    v.extend(tool("Update", "src/routes/auth.rs", "Updated with 2 additions and 1 removal"));
    v.extend(["", "The limiter allows 10 requests a minute per address.", "Should failed logins count double?", "", "❯ "].map(String::from));
    screen(v)
}

/// Opens the open project's branch menu.
fn branch_menu(h: &mut Harness<'_, App>) {
    h.get_by_label_contains("Branch main").click();
    steps(h, 4);
}

/// What the mockups show: 18 projects, the open one with three terminals (Claude Code waits in the
/// first, focused), two linked projects and two other worktrees; terminals waiting, at work or
/// failed in five other projects; a task to review and two ready ones.
fn mockup_canvas(name: &str) -> Harness<'static, App> {
    let mut h = harness_sized(name, MOCKUP_SIZE, 1.0);
    h.state_mut().version = "0.1.10";
    for (name, color) in MOCKUP_PROJECTS {
        add_project(&mut h, name, PROJECT_COLORS[color]);
    }
    let prompt = format!("{BLUE}~/api{RESET} {MAGENTA}main{RESET} {GREEN}${RESET} ");
    let tests = format!(
        "{prompt}cargo test\r\n{GREEN}   Compiling api v0.4.0{RESET}\r\n{GREEN}    Finished `test` profile in 6.12s{RESET}\r\n\r\nrunning 42 tests\r\ntest auth::login_ok ... ok\r\ntest auth::bad_password ... ok\r\ntest result: ok. 42 passed; 0 failed\r\n\r\n{prompt}"
    );
    let server = format!("{prompt}cargo run\r\nlistening on 0.0.0.0:8080\r\n{GREEN}200 GET /health 1ms{RESET}\r\n{GREEN}200 POST /login 12ms{RESET}\r\n");
    let elsewhere = |name, project, status| Term { name, project: Some(project), at: Pos2::ZERO, size: vec2(600.0, 400.0), command: Some("claude"), status, output: String::new().into() };
    let terms = [
        Term { name: "claude", project: Some("p-api"), at: pos2(0.0, 0.0), size: vec2(612.0, 582.0), command: Some("claude"), status: TermStatus::WaitingInput, output: mockup_claude().into() },
        Term { name: "tests", project: Some("p-api"), at: pos2(636.0, 0.0), size: vec2(460.0, 285.0), command: None, status: TermStatus::Idle, output: tests.into() },
        Term { name: "server", project: Some("p-api"), at: pos2(636.0, 297.0), size: vec2(460.0, 285.0), command: None, status: TermStatus::Idle, output: server.into() },
        elsewhere("claude", "p-infra", TermStatus::WaitingInput),
        elsewhere("claude", "p-mobile-app", TermStatus::WaitingInput),
        elsewhere("claude", "p-web", TermStatus::Running),
        Term { command: None, ..elsewhere("build", "p-churn-model", TermStatus::Exited(1)) },
    ];
    for (i, t) in terms.into_iter().enumerate() {
        add_card(&mut h, &format!("m{i}"), t);
    }
    h.state_mut().world.card_mut("m6").expect("the failed build").attention = true;

    let board = |project: &str, tasks| {
        let list = TaskList { tasks, ..TaskList::empty(&format!("/home/me/code/{project}")) };
        Event::Agent(AgentEvent::Tasks(Box::new(TaskBoard { key: format!("p-{project}"), list: Some(list), read_only: false, problem: None, found: vec![] })))
    };
    let hello = AgentEvent::Hello {
        version: "0.1.10".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    };
    let inbox = |n: &str, title: &str| task(n, n, title, TaskStatus::Inbox, Priority::None);
    let todo = |n: &str, title: &str| task(n, n, title, TaskStatus::Todo, Priority::None);
    let root = "/home/me/code/api";
    let main = api_worktrees().worktrees[0].clone();
    let worktree = |name: &str, branch: &str, ahead| Worktree { path: format!("{root}/.claude/worktrees/{name}"), branch: Some(branch.into()), main: false, ahead: Some(ahead), ..main.clone() };
    let worktrees = WorktreeList {
        key: "p-api".into(),
        repo: Some(root.into()),
        default_branch: Some("main".into()),
        worktrees: vec![Worktree { path: root.into(), dirty: Some(true), ..main.clone() }, worktree("rate-limit", "rate-limit", 2), worktree("session-expiry", "fix/session-expiry", 1)],
        merged_branches: vec![],
    };
    let now = unix_now();
    let file = |path: &str, kind: ChangeKind, added, removed, age| FileChange { path: path.into(), kind, added: Some(added), removed: Some(removed), mtime: now - age, binary: false };
    let commit = |sha: &str, summary: &str, age| CommitInfo { sha: format!("{sha:0<40}"), summary: summary.into(), author: "Robin Lee".into(), time: now - age };
    let changes = ChangeSet {
        key: "p-api".into(),
        root: Some(root.into()),
        files: vec![
            file("src/routes/auth.rs", ChangeKind::Modified, 6, 2, 60),
            file("src/middleware/rate_limit.rs", ChangeKind::Untracked, 14, 0, 120),
            file("src/middleware/mod.rs", ChangeKind::Modified, 2, 0, 180),
            file("Cargo.toml", ChangeKind::Modified, 1, 0, 240),
        ],
        commits: vec![
            commit("3f9c2a1", "Expire sessions in batches", 3_600),
            commit("8b17d0e", "Index sessions by user", 7_200),
            commit("51aa9c4", "Add a health check route", 86_400),
            commit("c02e7f8", "Merge branch 'feat/tokens'", 2 * 86_400),
            commit("9d4e211", "Refresh tokens before they expire", 2 * 86_400),
        ],
        ..api_changes()
    };
    h.state_mut().dispatch(vec![
        Event::Agent(hello),
        Event::AddWire("p-api".into(), "p-web".into()),
        Event::AddWire("p-api".into(), "p-infra".into()),
        board("api", vec![inbox("1", "Count failed logins double"), inbox("2", "Document the rate limit"), inbox("3", "Rotate the session key")]),
        board("payments", vec![task("se", "q7m", "Session expiry", TaskStatus::Review, Priority::None), todo("r4t", "Retry failed webhooks"), todo("c8n", "Export invoices as CSV")]),
        Event::Agent(AgentEvent::Worktrees(worktrees)),
        Event::Agent(AgentEvent::Changes(changes)),
        Event::EnterSpace("p-api".into()),
        Event::FocusCard("m0".into()),
    ]);
    // The commands of the open project.
    h.state_mut().world.projects[0].templates =
        ["Test", "Trap", "Long", "Error"].map(|name| tcanvas::shell::world::CommandTemplate { name: name.into(), command: format!("make {}", name.to_lowercase()), task: false }).to_vec();
    // Two other projects with changes: only the open one's are shown.
    h.state_mut().world.change_counts.extend([("p-web".to_string(), 2), ("p-infra".to_string(), 1)]);
    steps(&mut h, 45);
    waiting_since(&mut h, &[("m0", 125), ("m3", 61), ("m4", 8), ("m6", 3)]);
    assert!(h.query_by_label("5").is_some(), "three terminals waiting, a review, a failed build");
    h
}

/// The mockups' content in the app as it is now, to compare with them (not in the README, nor in
/// git): the workspace, the same with the rail collapsed, the header's menus, then its changes (a
/// file, a commit, both sides of a file) and its tasks.
#[test]
#[ignore = "renders the app next to its mockups; run ./scripts/screenshots.sh mockup"]
fn mockup() {
    let mut h = mockup_canvas("mockup");
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-workspace");

    h.get_by_label("Collapse the rail").click();
    steps(&mut h, 4);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-rail-collapsed");
    h.get_by_label("Expand the rail").click();
    steps(&mut h, 4);

    branch_menu(&mut h);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-branch-menu");
    h.key_press(Key::Escape);
    steps(&mut h, 4);
    h.get_by_label("Commands of project api").click();
    steps(&mut h, 4);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-terminal-menu");
    h.key_press(Key::Escape);
    steps(&mut h, 4);

    // As high as in the mockups.
    h.state_mut().world.drawer_height = Some(390.0);
    h.get_by_label("Changes 4").click();
    steps(&mut h, 4);
    let asked = h.state().agent_sent().iter().rev().find_map(|c| match c {
        AgentCmd::Diff { key, file } => Some((key.clone(), file.clone())),
        _ => None,
    });
    let (key, file) = asked.expect("the panel asks for the diff of the last touched file");
    assert_eq!(file, "src/routes/auth.rs");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key, file, text: MOCKUP_DIFF.into(), truncated: false, problem: None })]);
    steps(&mut h, 45);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-changes");

    h.get_by_label("Commit Expire sessions in batches").click();
    steps(&mut h, 3);
    let sha = format!("{:0<40}", "3f9c2a1");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-api".into(), file: sha, text: MOCKUP_COMMIT.into(), truncated: false, problem: None })]);
    steps(&mut h, 45);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-commit");

    for option in ["File of the commit src/sessions/store.rs", "Side by side", "Wrap"] {
        h.get_by_label(option).click();
        steps(&mut h, 3);
    }
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-side-by-side");

    h.get_by_label("Tasks 3").click();
    steps(&mut h, 3);
    // The quick add got the keyboard: back to the terminal, as in the mockup.
    h.key_press(Key::Escape);
    steps(&mut h, 45);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-tasks");

    // A reply, in another project.
    h.state_mut().world.drawer_height = None;
    h.get_by_label("Tasks 3").click();
    steps(&mut h, 3);
    let canned = h.state_mut();
    canned.cards.show_canned(&canned.world, "m4", b"Which icon set?");
    h.state_mut().world.projects.iter_mut().find(|p| p.id == "p-mobile-app").expect("the project").cwd = Some("/home/me/mobile-app".into());
    let main = api_worktrees().worktrees[0].clone();
    let worktrees = WorktreeList {
        key: "p-mobile-app".into(),
        repo: Some("/home/me/mobile-app".into()),
        default_branch: Some("main".into()),
        worktrees: vec![Worktree { path: "/home/me/mobile-app".into(), branch: Some("feat/onboarding".into()), ..main }],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(worktrees))]);
    h.state_mut().world.card_mut("m4").expect("the mobile app's agent").cwd = Some("/home/me/mobile-app".into());
    expects_message(&mut h, "m4", "which icon set should the tab bar use?");
    h.get_by_label("Reply to claude, mobile-app").click();
    steps(&mut h, 45);
    h.event(egui::Event::PointerGone);
    save(&mut h, "mockup-reply");
}
