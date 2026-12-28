//! Minimal glue between slices: draw order, keyboard routing, event bus.

pub mod event;
pub mod fonts;
pub mod fuzzy;
pub mod held_key;
pub mod i18n;
pub mod icons;
pub mod launch;
pub mod repo;
pub mod theme;
pub mod version;
pub mod widgets;
pub mod world;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use egui::{CentralPanel, Frame, Popup, Ui};

use crate::features::activity::Activity;
use crate::features::agent_link::{AgentLink, AgentMode};
use crate::features::changes::Changes;
use crate::features::drawer::status_bar::{self, Wanted, Widths};
use crate::features::drawer::{Drawer, Tab};
use crate::features::filters::Filters;
use crate::features::jump::Jump;
use crate::features::notifications::Notifications;
use crate::features::persistence::{self, Persistence};
use crate::features::projects::{Projects, header};
use crate::features::queue::Queue;
use crate::features::repo_work::{self, RepoWork};
use crate::features::settings::SettingsWindow;
use crate::features::shortcuts::Shortcuts;
use crate::features::shortcuts::keymap::{Shortcut, shortcut_of};
use crate::features::spaces::{Spaces, rail};
use crate::features::tasks::Tasks;
use crate::features::terminal_card::{Launcher, TerminalCards};
use crate::features::tiles;
use crate::features::updates::Updates;
use crate::features::usage::Usage;
use crate::features::wires::{self, Wires};
use crate::features::worktrees::Worktrees;
use crate::features::worktrees::menu::ButtonWidths;
use event::{Event, SendOutcome};
use held_key::HeldKey;
use world::{Card, Project, World};

pub struct Config {
    pub launcher: Launcher,
    pub agent: AgentMode,
    pub config_dir: PathBuf,
    pub os_toasts: bool,
    /// Look for new releases on GitHub (off in tests: no network).
    pub update_check: bool,
}

impl Config {
    pub fn production() -> Self {
        Self { launcher: Launcher::Tmux, agent: AgentMode::Spawn, config_dir: persistence::default_dir(), os_toasts: true, update_check: true }
    }
}

pub struct App {
    pub world: World,
    pub cards: TerminalCards,
    pub changes: Changes,
    pub tasks: Tasks,
    pub worktrees: Worktrees,
    projects: Projects,
    spaces: Spaces,
    wires: Wires,
    pub filters: Filters,
    drawer: Drawer,
    jump: Jump,
    pub queue: Queue,
    pub activity: Activity,
    repo_work: RepoWork,
    shortcuts_help: Shortcuts,
    settings: SettingsWindow,
    notifications: Notifications,
    agent: AgentLink,
    persistence: Persistence,
    pub updates: Updates,
    usage: Usage,
    shortcuts: Vec<Shortcut>,
    held_key: HeldKey,
    /// Escape was pressed while a tile was dragged or a new terminal waited for its place: it
    /// cancels that, and nothing else reads it (`route_input`).
    arrange_escape: bool,
    /// The window was asked to close while a text was being sent: it closes once that went through.
    closing: bool,
    /// Shown in the rail: `version::current()`, pinned by the screenshot scenes so the README
    /// images don't change on every release.
    pub version: &'static str,
}

impl App {
    pub fn new(ctx: &egui::Context, config: Config) -> Self {
        fonts::install(ctx);
        theme::install(ctx);
        // Ctrl+plus/minus must reach the terminal, not zoom the UI.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut world = World::default();
        let mut persistence = Persistence::new(&config.config_dir);
        // A language chosen in the settings, before the load says anything; the system's is already
        // shown (or the one a test set).
        if let Some(lang) = persistence.saved_language() {
            i18n::choose(Some(lang));
        }
        persistence.load(&mut world);
        Self {
            world,
            cards: TerminalCards::new(ctx.clone(), config.launcher),
            changes: Changes::default(),
            tasks: Tasks::default(),
            worktrees: Worktrees::new(&config.config_dir),
            projects: Projects::default(),
            spaces: Spaces::default(),
            wires: Wires::default(),
            filters: Filters::default(),
            drawer: Drawer::default(),
            jump: Jump::default(),
            queue: Queue::default(),
            activity: Activity::default(),
            repo_work: RepoWork::default(),
            shortcuts_help: Shortcuts::default(),
            settings: SettingsWindow::default(),
            notifications: Notifications::new(ctx.clone(), config.os_toasts),
            agent: AgentLink::new(ctx.clone(), config.agent),
            updates: Updates::new(ctx.clone(), &config.config_dir, version::current(), config.update_check),
            usage: Usage::default(),
            persistence,
            shortcuts: Vec::new(),
            held_key: HeldKey::default(),
            arrange_escape: false,
            closing: false,
            version: version::current(),
        }
    }

    /// The room the tiles share on screen (between the header and the drawer or the status bar,
    /// right of the rail).
    pub fn room(&self) -> egui::Rect {
        self.world.tiles_room()
    }

    pub fn pending_toasts(&self) -> usize {
        self.notifications.pending()
    }

    pub fn projects_editing(&self) -> bool {
        self.projects.has_dialog()
    }

    pub fn jump_open(&self) -> bool {
        self.jump.is_open()
    }

    pub fn shortcuts_open(&self) -> bool {
        self.shortcuts_help.is_open()
    }

    pub fn settings_open(&self) -> bool {
        self.settings.is_open()
    }

    /// Commands addressed to the agent while it is disabled (tests).
    pub fn agent_sent(&self) -> &[protocol::AgentCmd] {
        self.agent.sent()
    }

    /// Puts the app in the state of an agent that could not start (tests).
    pub fn agent_failed(&mut self, why: &str) {
        self.agent.failed(why);
    }

    pub fn agent_state(&self) -> &crate::features::agent_link::LinkState {
        self.agent.state()
    }

    fn typing_elsewhere(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused().is_some())
            // A menu is open: Escape closes it, it does not interrupt what runs in the terminal.
            || Popup::is_any_open(ctx)
            || self.jump.is_open()
            || self.shortcuts_help.is_open()
            || self.settings.is_open()
            || self.cards.has_dialog()
            || self.projects.has_dialog()
            || self.wires.has_dialog()
            || self.worktrees.has_dialog()
            || self.tasks.has_dialog()
            || self.changes.has_dialog()
    }

    /// A window the user is in is open.
    fn dialog_open(&self) -> bool {
        self.jump.is_open()
            || self.shortcuts_help.is_open()
            || self.settings.is_open()
            || self.cards.has_dialog()
            || self.projects.has_dialog()
            || self.worktrees.has_dialog()
            || self.tasks.has_dialog()
            || self.changes.has_dialog()
            || self.updates.dialog.is_some()
    }

    /// Removes global shortcuts, then gives the rest of the keyboard input to the focused terminal.
    /// Before that, what a terminal would get of a key held down since before it had the keyboard is
    /// dropped (`HeldKey`), and nothing else.
    /// `text_field`: a field has the keyboard: what it does with Ctrl+Shift+Z (redo) and
    /// Ctrl+Shift+arrows (select words) stays with it.
    fn route_input(&mut self, events: &mut Vec<egui::Event>, typing_elsewhere: bool, text_field: bool) {
        // A drag or the zones of a new terminal take Escape for themselves: taken out here, before
        // egui or any field sees it (an open reply would close too).
        if self.cards.arranging() {
            let before = events.len();
            events.retain(|ev| !matches!(ev, egui::Event::Key { key: egui::Key::Escape, pressed: true, .. }));
            self.arrange_escape |= events.len() != before;
        }
        let to = self.world.focused.as_ref().filter(|_| !typing_elsewhere);
        self.held_key.drop_repeats(events, to, Instant::now());
        events.retain(|ev| match shortcut_of(ev) {
            Some(Shortcut::FullScreen | Shortcut::Neighbor(_) | Shortcut::Swap(_)) if text_field => true,
            // A key held down: the shortcut again only when it moves on (never to the terminal).
            Some(s) => {
                let repeat = matches!(ev, egui::Event::Key { repeat: true, .. });
                if !repeat || s.repeats() {
                    self.shortcuts.push(s);
                }
                false
            }
            None => true,
        });
        if self.world.focused.is_some() && !typing_elsewhere {
            self.cards.capture_keyboard(events);
        }
    }

    /// Escape, when neither a terminal nor anything else has the keyboard (after a click in the
    /// drawer, say): it goes back to the open reply, else to the terminal it was borrowed from, if
    /// that one is on screen. Not the Escape that closes a reply (the view is on another terminal by
    /// then, and the user may type on), nor its repeats while it is held down.
    fn gives_keyboard_back(&self, pending: &[egui::Event], typing_elsewhere: bool) -> bool {
        let escape = pending.iter().any(|ev| matches!(ev, egui::Event::Key { key: egui::Key::Escape, pressed: true, repeat: false, .. }));
        let in_view = |id: &String| self.world.card(id).is_some_and(|c| self.world.shows_card(c) && c.screen.is_some());
        let back = self.world.replying_to.is_some() || self.world.keyboard_owner.as_ref().is_some_and(in_view);
        // The activity view takes Escape for itself (its selection, then the view).
        escape && !typing_elsewhere && !self.world.reply_typing && self.world.focused.is_none() && back && !self.world.activity_open
    }

    fn run_shortcuts(&mut self, ctx: &egui::Context, events: &mut Vec<Event>) {
        for s in std::mem::take(&mut self.shortcuts) {
            // The link list and the menus keep the keyboard while they are open: they give way.
            self.wires.close_list();
            Popup::close_all(ctx);
            match s {
                Shortcut::Jump => self.jump.open(),
                Shortcut::Help => self.shortcuts_help.open(),
                Shortcut::Tasks => events.push(Event::ToggleTasks),
                // Not under a window the user is in (an editor, a confirmation...): the rail would
                // change behind it, going to a terminal would leave it open.
                Shortcut::Queue | Shortcut::QueueNext | Shortcut::Activity if self.dialog_open() => {}
                Shortcut::Activity => events.push(Event::ToggleActivity),
                Shortcut::Queue => events.push(Event::ToggleQueue),
                Shortcut::QueueNext => events.extend(self.queue.next(&self.world)),
                Shortcut::NewCard => events.push(Event::NewCard { project: None, command: None, setup: None, cwd: None }),
                // The activity view shows no status bar's field nor tiles: what is about them waits.
                Shortcut::Search | Shortcut::FullScreen | Shortcut::Neighbor(_) | Shortcut::Swap(_) if self.world.activity_open => {}
                Shortcut::Search => self.filters.open_search(ctx, events),
                Shortcut::CloseCard => {
                    if let Some(id) = self.world.focused.clone() {
                        events.push(Event::RequestClose(id));
                    }
                }
                // The tiles: not under a window the user is in either.
                Shortcut::FullScreen | Shortcut::Neighbor(_) | Shortcut::Swap(_) if self.dialog_open() => {}
                Shortcut::FullScreen => events.extend(tiles::full_screen_target(&self.world).map(Event::ToggleFullScreen)),
                Shortcut::Neighbor(side) => events.push(Event::FocusNeighbor(side)),
                Shortcut::Swap(side) => events.push(Event::SwapNeighbor(side)),
                Shortcut::Project(n) => {
                    if let Some(p) = self.world.projects.get(n - 1) {
                        events.push(Event::EnterSpace(p.id.clone()));
                    }
                }
            }
        }
    }

    /// One full frame. `eframe::App::ui` and the tests go through here.
    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        // In the app, `raw_input_hook` has already done this; this call covers
        // environments that don't call it (tests) and finds nothing otherwise.
        let typing = self.typing_elsewhere(&ctx);
        let mut pending = ctx.input_mut(|i| std::mem::take(&mut i.events));
        self.route_input(&mut pending, typing, ctx.text_edit_focused());
        let give_back = self.gives_keyboard_back(&pending, typing);
        ctx.input_mut(|i| i.events = pending);

        self.world.window_focused = ctx.input(|i| i.focused);
        let mut events = Vec::new();
        if std::mem::take(&mut self.arrange_escape) {
            self.cards.cancel_arrange();
        }
        self.run_shortcuts(&ctx, &mut events);
        if give_back {
            events.push(Event::ReturnKeyboard);
        }
        self.settle();
        self.cards.poll(&mut self.world, &mut events);
        self.changes.poll(&mut self.world, &mut events);
        self.tasks.poll(&mut self.world, &mut events);
        self.worktrees.poll(&mut self.world);
        self.repo_work.poll(&mut self.world);
        self.activity.poll(&self.world, &mut events);
        self.notifications.poll(&ctx, &mut events);
        self.notifications.acknowledge_watched(&mut self.world);
        self.queue.poll(&mut self.world);
        self.usage.poll(&mut self.world);
        self.updates.poll(&mut events);

        // The rail first: it takes the whole height, on the left of everything else.
        self.rail_ui(ui, &mut events);
        self.world.replying_to = self.queue.replies.open_card().map(String::from);
        self.world.reply_typing = self.queue.replies.typing(&ctx);

        self.header_ui(ui, &mut events);
        // From the bottom up: the status bar, then the drawer.
        self.status_ui(ui, &mut events);
        // The activity view takes the room of the tiles and of the drawer: the terminals stay as they
        // are behind it (none drawn, none resized), and new ones still start.
        if self.world.activity_open {
            let keys_free = !typing && !self.dialog_open();
            CentralPanel::default().frame(Frame::NONE.fill(theme::BG)).show(ui, |ui| {
                self.spaces.keep_open(&mut self.world);
                self.cards.hidden(ui, &mut self.world);
                self.activity.ui(ui, &self.world, keys_free, &mut events);
            });
        } else {
            self.tiles_ui(ui, &mut events);
        }

        self.jump.ui(&ctx, &self.world, &mut events);
        self.cards.dialogs(&ctx, &self.world, &mut events);
        self.projects.dialogs(&ctx, &self.world, &mut events);
        self.wires.dialogs(&ctx, &self.world, &mut events);
        self.worktrees.dialogs(&ctx, &self.world, &mut events);
        self.tasks.dialogs(&ctx, &self.world, &mut events);
        self.changes.dialogs(&ctx, &self.world, &mut events);
        let toasts = self.activity.toast_room(&self.world).unwrap_or(self.world.tiles_room());
        self.notifications.ui(&ctx, &self.world, toasts, &mut events);
        self.updates.dialogs(&ctx);
        self.shortcuts_help.ui(&ctx);
        self.settings.ui(&ctx, &self.world, &mut events);
        // A terminal asked for by hand gets the keyboard, even from a reply (its draft is kept), once
        // it is created (one waiting for its place leaves the reply open); those that open by
        // themselves (a worktree or a task ready) come from `dispatch`, or as tasks.
        if events.iter().any(|ev| self.cards.creates_by_hand(&self.world, ev)) {
            self.queue.replies.close();
            (self.world.replying_to, self.world.reply_typing) = (None, false);
        }
        self.dispatch(events);
        self.queue.replies.take_keyboard(&ctx);

        let (persistence, world) = (&mut self.persistence, &self.world);
        if !self.cards.sending() {
            self.updates.restart_when_ready(&ctx, || persistence.save_now(world));
        }
        self.hold_close(&ctx);

        self.persistence.tick(&self.world);
        if self.persistence.wants_repaint() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
    }

    /// The drawer, the line that says who works in which repository, then the open project's tiles in
    /// the room left.
    fn tiles_ui(&mut self, ui: &mut Ui, events: &mut Vec<Event>) {
        let (changes, tasks, world) = (&mut self.changes, &mut self.tasks, &self.world);
        let focus_quick_add = tasks.take_focus_request();
        self.drawer.ui(ui, world, events, |ui, tab, events| match tab {
            Tab::Changes => changes.body_ui(ui, world, events),
            Tab::Tasks => tasks.body_ui(ui, world, focus_quick_add, events),
        });

        repo_work::strip_ui(ui, world, events);

        // The room left: the open project's tiles fill it.
        CentralPanel::default().frame(Frame::NONE.fill(theme::BG)).show(ui, |ui| {
            let room = ui.max_rect();
            // A bar or a panel took or left room, or the window was resized: the tiles follow.
            self.world.room = Some(room);
            // A click between the tiles (or on an empty room) takes the keyboard from the terminals.
            if ui.interact(room, egui::Id::unique("tiles-room"), egui::Sense::click()).clicked() {
                events.push(Event::Unfocus);
            }
            self.spaces.keep_open(&mut self.world);
            self.projects.ui(ui, &self.world, room, events);
            let filters = &self.filters;
            let dimmed = |w: &World, c: &Card| filters.dims(w, c);
            // Laid out once for the frame: the terminals and the lines between them.
            let frame = self.world.open_group().map(|p| tiles::frame(&p.tiles, self.world.tiles_room())).unwrap_or_default();
            self.cards.ui(ui, &mut self.world, &frame.screens, &dimmed, events);
            tiles::view::splitters_ui(ui, &mut self.world, &frame.splitters);
        });
    }

    /// What the agent said, then the texts it did not answer for in time: in that order, however long
    /// the app was not drawn.
    fn settle(&mut self) {
        let mut events = Vec::new();
        self.agent.poll(&mut events);
        self.dispatch(std::mem::take(&mut events));
        self.cards.expire_sends(&mut events);
        self.dispatch(events);
    }

    /// A text on its way when the window closes: the agent stops with the app, maybe between the
    /// paste and its Enter. The window waits for the answer (`SEND_ANSWER_TIMEOUT` at most), then
    /// closes, or stays to say that the text did not go through: closing it again closes it.
    fn hold_close(&mut self, ctx: &egui::Context) {
        if !self.cards.sending() {
            if std::mem::take(&mut self.closing) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if ctx.input(|i| i.viewport().close_requested()) {
            self.closing = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if ctx.input(|i| i.viewport().minimized) == Some(true) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
        }
    }

    /// The rail, top to bottom (the order is set here, each slice draws its part).
    fn rail_ui(&mut self, ui: &mut Ui, events: &mut Vec<Event>) {
        let Self { world, spaces, projects, jump, queue, updates, shortcuts_help, version, activity, .. } = self;
        let world: &World = world;
        let collapsed = spaces.rail.collapsed(world, ui.ctx().content_rect().width());
        let mut menu = |ui: &mut Ui, p: &Project, events: &mut Vec<Event>| projects.menu(ui, world, p, events);
        rail::panel(collapsed).show(ui, |ui| {
            if collapsed {
                updates.rail_ui(ui, true);
                let top = |ui: &mut Ui, events: &mut Vec<Event>| {
                    jump.rail_ui(ui, true);
                    activity.rail_ui(ui, world, true, events);
                    queue.square_ui(ui, world, events);
                };
                spaces.rail.collapsed_ui(ui, world, top, &mut menu, events);
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            let height = ui.available_height();
            rail::head(ui, |ui| jump.rail_ui(ui, false), events);
            queue.rail_ui(ui, world, height, events);
            rail::footer(
                ui,
                |ui| {
                    shortcuts_help.rail_ui(ui);
                    updates.version_ui(ui, version);
                },
                events,
            );
            rail::above_footer(ui, "rail-activity", |ui| activity.rail_ui(ui, world, false, events));
            updates.rail_ui(ui, false);
            spaces.rail.list_ui(ui, world, &mut menu, events);
        });
    }

    /// The header, all about the open project, left to right (the order is set here, each slice draws
    /// its part in the room `header::fit` gives it).
    fn header_ui(&mut self, ui: &mut Ui, events: &mut Vec<Event>) {
        let Self { world, projects, worktrees, wires, activity, .. } = self;
        let world: &World = world;
        projects.keep_typed_name(world, events);
        if world.activity_open {
            header::panel().show(ui, |ui| activity.header_ui(ui, world, events));
            return;
        }
        header::panel().show(ui, |ui| {
            let Some(p) = world.open_group() else {
                projects.terminal_button(ui, world, true, events);
                return;
            };
            let branch = worktrees.button_widths(ui, world);
            let links = Wires::chip_widths(ui, world);
            let full_screen = tiles::header::wanted(ui, world);
            let usage = Usage::header_wanted(ui, world, &p.id);
            let repos = worktrees.repo_widths(ui, world);
            let wanted = header::Wanted { branch: branch.map(|b| [b.branch, b.others, b.fixed]), full_screen, usage, repos, ..projects.header_wanted(ui, p) };
            let fit = header::fit(ui.available_width(), &wanted, |room| wires::split_links(&links, room), |chips| wires::row_width(&links, chips));
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = header::GAP;
                ui.scope(|ui| projects.name_ui(ui, world, p, fit.name, fit.alone, events));
                if fit.alone {
                    return;
                }
                if let Some(b) = branch {
                    let widths = ButtonWidths { branch: fit.branch, others: if fit.others { b.others } else { 0.0 }, ..b };
                    worktrees.menu_ui(ui, world, widths, events);
                }
                if let Some(repos) = fit.repos {
                    ui.scope(|ui| worktrees.repos_ui(ui, world, repos, events));
                }
                if let Some(width) = fit.folder {
                    projects.folder_ui(ui, world, p, width, events);
                }
                if let Some(full) = fit.usage {
                    Usage::header_ui(ui, world, &p.id, full);
                }
                ui.scope(|ui| wires.header_ui(ui, world, fit.chips, events));
            });
            // From the right end: the new terminal button, the Layout button, then what says a
            // terminal is full screen.
            let terminal = projects.terminal_button(ui, world, fit.terminal_text, events);
            let mut right = terminal.min.x - header::GAP;
            if fit.layout {
                right = tiles::menu::layout_button(ui, p, right, fit.layout_text, events).min.x - header::GAP;
            }
            if let (Some(w), Some(f)) = (full_screen, fit.full_screen) {
                tiles::header::header_ui(ui, world, w, f, right, events);
            }
        });
    }

    /// The status bar (the order is set here, each slice draws its part in the room
    /// `status_bar::fit` gives it): the drawer's tabs and the search on the left; the filter's clear
    /// button, the status chips and what is wrong on the right; the settings' gear at the right
    /// end, outside that room: never out of reach.
    fn status_ui(&mut self, ui: &mut Ui, events: &mut Vec<Event>) {
        let Self { world, filters, drawer, agent, changes, tasks, persistence, settings, activity, .. } = self;
        let world: &World = world;
        let mut problems = agent.notices();
        problems.extend(persistence.notice());
        // The activity view's figures in place of the drawer's tabs, the search and the chips; what is
        // wrong and the gear stay.
        if world.activity_open {
            let clicked = status_bar::panel().show(ui, |ui| {
                let bar = ui.max_rect().shrink2(egui::vec2(status_bar::SIDE, 0.0));
                let (area, gear) = status_bar::take_right(bar, SettingsWindow::button_width(ui));
                settings.button_ui(ui, gear, events);
                let widths = status_bar::problems_widths(ui, &problems);
                let full = area.width() - widths.full >= 480.0;
                let x = area.max.x - widths.get(full);
                let clicked = status_bar::problems_ui(ui, area, x, &problems, full);
                activity.status_ui(ui, world, egui::Rect::from_min_max(area.min, egui::pos2(x - status_bar::GAP, area.max.y)));
                clicked
            });
            if let Some(kind) = clicked.inner {
                agent.act(kind);
            }
            return;
        }
        let tabs = [changes.tab_label(world), tasks.tab_label(world)];
        let widths = |(full, short): (f32, f32)| Widths { full, short };
        let clicked = status_bar::panel().show(ui, |ui| {
            let bar = ui.max_rect().shrink2(egui::vec2(status_bar::SIDE, 0.0));
            let (area, gear) = status_bar::take_right(bar, SettingsWindow::button_width(ui));
            settings.button_ui(ui, gear, events);
            let hold = filters.chips_aimed_at(ui.ctx());
            let chips = filters.chips_width(ui, world, hold);
            let parts = Wanted {
                tabs: drawer.tabs_widths(ui, world, &tabs),
                controls: drawer.controls_widths(ui, world),
                filter: widths(filters.search_widths()),
                clear: widths(filters.clear_widths(ui, world)),
                chips,
                problems: Widths::default(),
            };
            let now = drawer.settle(area.width(), hold, problems, |problems| Wanted { problems: status_bar::problems_widths(ui, problems), ..parts });
            let wanted = Wanted { problems: status_bar::problems_widths(ui, &now.problems), ..parts };
            status_bar::scrolling(ui, area, now.fit.needed(&wanted), |ui, area| {
                let mut x = area.min.x;
                drawer.bar_ui(ui, world, area, &mut x, &tabs, &now.fit, events);
                let rect = status_bar::place(area, &mut x, wanted.filter.get(now.fit.filter));
                filters.search_ui(ui, world, rect, events);

                let spots = status_bar::right_spots(area, &wanted, &now.fit);
                filters.clear_ui(ui, world, spots.clear, now.fit.clear);
                filters.chips_ui(ui, world, spots.chips, events);
                status_bar::problems_ui(ui, area, spots.problems, &now.problems, now.fit.problems)
            })
        });
        if let Some(kind) = clicked.inner {
            agent.act(kind);
        }
        self.world.filter_typing = self.filters.typing();
    }

    /// Dispatches events to all slices, including the ones they emit in return.
    pub fn dispatch(&mut self, events: Vec<Event>) {
        let mut queue: VecDeque<Event> = events.into();
        let mut budget = 10_000;
        while let Some(ev) = queue.pop_front() {
            budget -= 1;
            if budget == 0 {
                eprintln!("event loop cut short at {ev:?}");
                break;
            }
            // Not sent after all: the window stays, to say so.
            self.closing &= !matches!(&ev, Event::TextSendOutcome { outcome, .. } if *outcome != SendOutcome::Sent);
            let mut out = Vec::new();
            let w = &mut self.world;
            self.cards.handle(&ev, w, &mut out);
            // Before the groups: closing the open one needs its neighbors. After the cards: going to a
            // hidden terminal opens its space before it gets the keyboard (`FocusCard` comes next).
            self.spaces.handle(&ev, w, &mut out);
            self.projects.handle(&ev, w, &mut out);
            // Before what its tabs show: they follow whether they are open.
            self.drawer.handle(&ev, w, &mut out);
            self.changes.handle(&ev, w, &mut out);
            self.tasks.handle(&ev, w, &mut out);
            self.worktrees.handle(&ev, w, &mut out);
            self.wires.handle(&ev, w, &mut out);
            self.agent.handle(&ev, w, &mut out);
            self.notifications.handle(&ev, w, &mut out);
            self.queue.handle(&ev, w);
            self.activity.handle(&ev, w, &mut out);
            self.repo_work.handle(&ev, w);
            self.updates.handle(&ev);
            self.usage.handle(&ev);
            self.shortcuts_help.handle(&ev);
            self.settings.handle(&ev, w);
            tiles::handle(&ev, w, &mut out);
            queue.extend(out);
        }
        // Whatever happened, each project's tiles hold exactly its terminals.
        self.world.recover_cards();
    }

    pub fn save_now(&mut self) {
        self.persistence.save_now(&self.world);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let typing = self.typing_elsewhere(ctx);
        self.route_input(&mut raw_input.events, typing, ctx.text_edit_focused());
    }

    /// Before each frame, and without one while the window is minimized or covered.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // An alert says whether the user is there. Without a frame, only `raw` is up to date.
        self.world.window_focused = ctx.input(|i| i.raw.focused);
        self.settle();
        self.hold_close(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    fn on_exit(&mut self) {
        self.save_now();
        self.cards.discard_unattached(&self.world);
    }
}
