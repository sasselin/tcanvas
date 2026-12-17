//! Minimal glue between slices: draw order, keyboard routing, event bus.

pub mod event;
pub mod fonts;
pub mod fuzzy;
pub mod i18n;
pub mod icons;
pub mod launch;
pub mod theme;
pub mod version;
pub mod widgets;
pub mod world;

use std::collections::VecDeque;
use std::path::PathBuf;

use egui::{Align, CentralPanel, Frame, Id, Layout, Panel, Ui};

use crate::features::agent_link::{AgentLink, AgentMode};
use crate::features::canvas::Canvas;
use crate::features::changes::Changes;
use crate::features::filters::{self, Filters};
use crate::features::jump::Jump;
use crate::features::notifications::Notifications;
use crate::features::persistence::{self, Persistence};
use crate::features::projects::Projects;
use crate::features::queue::Queue;
use crate::features::shortcuts::Shortcuts;
use crate::features::shortcuts::keymap::{Shortcut, shortcut_of};
use crate::features::spaces::{Spaces, rail};
use crate::features::tasks::Tasks;
use crate::features::terminal_card::{Launcher, TerminalCards};
use crate::features::updates::Updates;
use crate::features::wires::Wires;
use crate::features::worktrees::Worktrees;
use event::Event;
use i18n::t;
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
    canvas: Canvas,
    pub cards: TerminalCards,
    pub changes: Changes,
    pub tasks: Tasks,
    pub worktrees: Worktrees,
    projects: Projects,
    spaces: Spaces,
    wires: Wires,
    pub filters: Filters,
    jump: Jump,
    pub queue: Queue,
    shortcuts_help: Shortcuts,
    notifications: Notifications,
    agent: AgentLink,
    persistence: Persistence,
    pub updates: Updates,
    shortcuts: Vec<Shortcut>,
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
        persistence.load(&mut world);
        Self {
            world,
            canvas: Canvas::default(),
            cards: TerminalCards::new(ctx.clone(), config.launcher),
            changes: Changes::default(),
            tasks: Tasks::default(),
            worktrees: Worktrees::new(&config.config_dir),
            projects: Projects::default(),
            spaces: Spaces::default(),
            wires: Wires::default(),
            filters: Filters::default(),
            jump: Jump::default(),
            queue: Queue::default(),
            shortcuts_help: Shortcuts::default(),
            notifications: Notifications::new(ctx.clone(), config.os_toasts),
            agent: AgentLink::new(ctx.clone(), config.agent),
            updates: Updates::new(ctx.clone(), &config.config_dir, version::current(), config.update_check),
            persistence,
            shortcuts: Vec::new(),
            version: version::current(),
        }
    }

    /// Canvas area on screen (below the toolbar, right of the rail).
    pub fn viewport(&self) -> egui::Rect {
        self.canvas.viewport()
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

    /// Commands addressed to the agent while it is disabled (tests).
    pub fn agent_sent(&self) -> &[protocol::AgentCmd] {
        self.agent.sent()
    }

    pub fn agent_state(&self) -> &crate::features::agent_link::LinkState {
        self.agent.state()
    }

    fn typing_elsewhere(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused().is_some())
            // A menu is open: Escape closes it, it does not interrupt what runs in the terminal.
            || egui::Popup::is_any_open(ctx)
            || self.jump.is_open()
            || self.shortcuts_help.is_open()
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
            || self.cards.has_dialog()
            || self.projects.has_dialog()
            || self.worktrees.has_dialog()
            || self.tasks.has_dialog()
            || self.changes.has_dialog()
            || self.updates.dialog.is_some()
    }

    /// Removes global shortcuts, then gives the rest of the keyboard input to the focused terminal.
    fn route_input(&mut self, events: &mut Vec<egui::Event>, typing_elsewhere: bool) {
        events.retain(|ev| match shortcut_of(ev) {
            Some(s) => {
                self.shortcuts.push(s);
                false
            }
            None => true,
        });
        if self.world.focused.is_some() && !typing_elsewhere {
            self.cards.capture_keyboard(events);
        }
    }

    fn run_shortcuts(&mut self, ctx: &egui::Context, events: &mut Vec<Event>) {
        for s in std::mem::take(&mut self.shortcuts) {
            // The link list keeps the keyboard while it is open: it gives way.
            self.wires.close_list();
            match s {
                Shortcut::Jump => self.jump.open(),
                Shortcut::Help => self.shortcuts_help.open(),
                Shortcut::Tasks => events.push(Event::ToggleTasks),
                // Not under a window the user is in (an editor, a confirmation...): the rail would
                // change behind it, a flight would leave it open.
                Shortcut::Queue | Shortcut::QueueNext if self.dialog_open() => {}
                Shortcut::Queue => events.push(Event::ToggleQueue),
                Shortcut::QueueNext => events.extend(self.queue.next(&self.world)),
                Shortcut::NewCard => events.push(Event::NewCard { at: None, project: None, command: None, setup: None, cwd: None }),
                Shortcut::Search => {
                    events.push(Event::Unfocus);
                    ctx.memory_mut(|m| m.request_focus(Id::unique(filters::SEARCH_ID)));
                }
                Shortcut::FitAll => {
                    if let Some(r) = self.filters.fit_target(&self.world) {
                        events.push(Event::FitRect(r));
                    }
                }
                Shortcut::CloseCard => {
                    if let Some(id) = self.world.focused.clone() {
                        events.push(Event::RequestClose(id));
                    }
                }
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
        self.route_input(&mut pending, typing);
        ctx.input_mut(|i| i.events = pending);

        self.world.window_focused = ctx.input(|i| i.focused);
        let mut events = Vec::new();
        self.run_shortcuts(&ctx, &mut events);
        self.agent.poll(&mut events);
        self.cards.poll(&mut self.world, &mut events);
        self.changes.poll(&self.world, &mut events);
        self.tasks.poll(&mut self.world, &mut events);
        self.worktrees.poll(&mut self.world);
        self.notifications.poll(&ctx, &mut events);
        self.notifications.acknowledge_watched(&mut self.world);
        self.queue.poll(&mut self.world);
        self.updates.poll(&mut events);

        // The rail first: it takes the whole height, on the left of everything else.
        self.rail_ui(ui, &mut events);

        // Two fixed rows: actions, then search and filters. No centered layout or automatic
        // wrapping: the bar keeps its height no matter what.
        Panel::top("toolbar").resizable(false).show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.agent.status_ui(ui);
                    self.changes.toolbar_ui(ui, &self.world, &mut events);
                    self.tasks.toolbar_ui(ui, &self.world, &mut events);
                    if let Some(err) = &self.persistence.last_error {
                        widgets::warning(ui, t().layout_warning, theme::FAILED).on_hover_text(err);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| Filters::actions_ui(ui, &mut events));
                });
            });
            self.filters.ui(ui, &self.world, &mut events);
            ui.add_space(2.0);
        });

        // Under the toolbar, full width: only when the open group's repository has worktrees.
        self.worktrees.ui(ui, &self.world, &mut events);
        self.changes.panel_ui(ui, &self.world, &mut events);
        self.tasks.panel_ui(ui, &self.world, &mut events);

        CentralPanel::default().frame(Frame::NONE).show(ui, |ui| {
            self.world.refit_projects();
            self.canvas.background(ui, &mut self.world, &mut events);
            let vp = self.canvas.viewport();
            self.spaces.keep_open(&mut self.world, vp);
            self.projects.ui(ui, &self.world, vp, &mut events);
            self.wires.ui(ui, &self.world, vp, &mut events);
            let filters = &self.filters;
            let dimmed = |w: &World, c: &Card| filters.dims(w, c);
            let wheel_taken = self.cards.ui(ui, &mut self.world, &dimmed, &mut events);
            self.canvas.minimap(ui, &mut self.world);
            self.canvas.hand_tool(ui, &mut self.world);
            self.canvas.navigate(ui, &mut self.world, wheel_taken);
            self.canvas.animate(ui, &mut self.world, &mut events);
        });

        self.jump.ui(&ctx, &self.world, &mut events);
        self.cards.dialogs(&ctx, &self.world, &mut events);
        self.projects.dialogs(&ctx, &self.world, &mut events);
        self.wires.dialogs(&ctx, &self.world, &mut events);
        self.worktrees.dialogs(&ctx, &self.world, &mut events);
        self.tasks.dialogs(&ctx, &self.world, &mut events);
        self.changes.dialogs(&ctx, &self.world, &mut events);
        self.notifications.ui(&ctx, &self.world, self.canvas.viewport(), &mut events);
        self.updates.dialogs(&ctx);
        self.shortcuts_help.ui(&ctx);
        self.dispatch(events);

        let (persistence, world) = (&mut self.persistence, &self.world);
        self.updates.restart_when_ready(&ctx, || persistence.save_now(world));

        self.persistence.tick(&self.world);
        if self.persistence.wants_repaint() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
    }

    /// The rail, top to bottom (the order is set here, each slice draws its part).
    fn rail_ui(&mut self, ui: &mut Ui, events: &mut Vec<Event>) {
        let Self { world, spaces, projects, jump, queue, updates, shortcuts_help, version, .. } = self;
        let world: &World = world;
        let collapsed = spaces.rail.collapsed(world, ui.ctx().content_rect().width());
        let mut menu = |ui: &mut Ui, p: &Project, events: &mut Vec<Event>| projects.menu(ui, world, p, events);
        rail::panel(collapsed).show(ui, |ui| {
            if collapsed {
                updates.rail_ui(ui, true);
                let top = |ui: &mut Ui, events: &mut Vec<Event>| {
                    jump.rail_ui(ui, true);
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
            updates.rail_ui(ui, false);
            spaces.rail.list_ui(ui, world, &mut menu, events);
        });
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
            let mut out = Vec::new();
            let w = &mut self.world;
            self.cards.handle(&ev, w, &mut out);
            // Before the groups: closing the open one needs its neighbors. Before the camera: going
            // to a hidden terminal opens its space first.
            self.spaces.handle(&ev, w, &mut out);
            self.projects.handle(&ev, w, &mut out);
            self.changes.handle(&ev, w, &mut out);
            self.tasks.handle(&ev, w, &mut out);
            self.worktrees.handle(&ev, w, &mut out);
            self.wires.handle(&ev, w, &mut out);
            self.canvas.handle(&ev, w, &mut out);
            self.agent.handle(&ev, w, &mut out);
            self.notifications.handle(&ev, w, &mut out);
            self.updates.handle(&ev);
            self.shortcuts_help.handle(&ev);
            queue.extend(out);
        }
        self.world.refit_projects();
    }

    pub fn save_now(&mut self) {
        self.persistence.save_now(&self.world);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let typing = self.typing_elsewhere(ctx);
        self.route_input(&mut raw_input.events, typing);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    fn on_exit(&mut self) {
        self.save_now();
        self.cards.discard_unattached(&self.world);
    }
}
