//! The activity view: every coding agent of every project, live, as a constellation. It takes the
//! room of the tiles while it is open (`World::activity_open`, set only here); the terminals keep
//! running behind it, nothing is closed nor resized. It shows no terminal and types nowhere: opening
//! it borrows the keyboard from the terminal that had it, and going to a terminal from anywhere
//! closes it.
//!
//! What it draws comes from the `World` (projects, cards and their statuses, the one source of
//! "waiting for you") and from what it is told of the agents' work (`ActivityInput`, `feed`):
//! `graph` turns them into nodes and links, `layout` places them, `stats` counts, `view` paints.
//! Tokens and cost come later (`set_usage`): until then no row shows them.

pub mod graph;
pub mod intake;
pub mod layout;
pub mod stats;
pub mod view;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Align, Align2, CornerRadius, FontId, Layout as EguiLayout, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};
use protocol::{AgentCmd, AgentEvent, SessionActivity};

use crate::features::settings::Settings;
use crate::features::shortcuts::keymap;
use crate::features::spaces::rail;
use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::World;
use graph::{ActivityInput, AgentSeen, Graph, HubSeen, NodeKey};
use intake::Intake;
use layout::Layout;
use stats::UsageBook;

/// How often a still view (or one where nothing moves) is drawn again: fades, the grace of an
/// active project, the figures per minute.
const QUIET_REPAINT: Duration = Duration::from_secs(1);

/// The activity slice: what it learned, where its nodes are, what is selected.
pub struct Activity {
    graph: Graph,
    layout: Layout,
    usage: UsageBook,
    intake: Intake,
    /// The agent whose details the column shows.
    selected: Option<NodeKey>,
    /// The node under the pointer at the last frame.
    hovered: Option<NodeKey>,
    /// The graph's clock: seconds since the slice was made.
    clock: Instant,
    /// What the still view was laid out for (the graph's revision, the number of nodes).
    laid_out: Option<(u64, usize)>,
    /// Whether the agent sends the activity (`Hello::activity`); `None` before it said hello.
    source: Option<bool>,
    /// Some activity was told (by the agent, or by hand in tests and scenes).
    told: bool,
    /// The next `AgentEvent::Activity` answers a `WatchActivity { on: true }`: what it holds
    /// happened before, it builds the graph without moving.
    backfill: bool,
    /// Where the toasts go while the view is open (`None`: where they always go).
    toast_room: Option<Rect>,
}

impl Default for Activity {
    fn default() -> Self {
        Activity {
            graph: Graph::default(),
            layout: Layout::default(),
            usage: UsageBook::default(),
            intake: Intake::default(),
            selected: None,
            hovered: None,
            clock: Instant::now(),
            laid_out: None,
            source: None,
            told: false,
            backfill: false,
            toast_room: None,
        }
    }
}

/// Unix time now, in milliseconds.
fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Activity {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// Takes what happened in the agents' work, now.
    pub fn feed(&mut self, input: ActivityInput) {
        let now = self.now();
        self.graph.apply(input, now);
        self.told = true;
    }

    /// Takes the token counts of every agent (`stats::UsageBook`).
    pub fn set_usage(&mut self, usage: UsageBook) {
        self.usage = usage;
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The agent whose details are shown.
    pub fn selected(&self) -> Option<&NodeKey> {
        self.selected.as_ref()
    }

    /// Where the toasts go while the view is open: over the bottom of its column, out of the graph.
    pub fn toast_room(&self, world: &World) -> Option<Rect> {
        self.toast_room.filter(|_| world.activity_open)
    }

    /// The figures of the agents' work can be counted: the agent sends them, or some were told.
    fn has_source(&self) -> bool {
        self.told || self.source == Some(true)
    }

    /// What the agent sent of the sessions' work, mapped to their cards (the view's clock): what
    /// answers the view's opening only builds the graph, what comes next moves.
    fn take(&mut self, world: &World, sessions: &[SessionActivity]) {
        let (now, now_ms) = (self.now(), unix_ms());
        let backfill = std::mem::take(&mut self.backfill);
        for s in sessions {
            // Only tcanvas's own terminals.
            let Some(card) = world.card_by_session(&s.session) else { continue };
            let card = card.id.clone();
            let taken = self.intake.take(&card, &s.session, &s.events, now_ms);
            if !taken.is_empty() && !self.graph.told().contains_key(&card) {
                // Its hooks speak: a coding agent, even when its command line does not tell which.
                self.graph.apply(ActivityInput::Agent { card: card.clone(), kind: graph::AgentKind::Other }, now);
            }
            for (input, at_ms) in taken {
                // Live, its time is now (the clocks of WSL and Windows may differ).
                let at = if backfill { now - now_ms.saturating_sub(at_ms) as f64 / 1000.0 } else { now };
                self.graph.record(input, at, !backfill);
            }
        }
        self.told = true;
    }

    /// Asks the agent for the activity (again: it sends the last events of each journal first).
    fn watch(&mut self, out: &mut Vec<Event>) {
        if self.source == Some(true) {
            out.push(Event::ToAgent(AgentCmd::WatchActivity { on: true }));
            self.backfill = true;
        }
    }

    fn close(&mut self, world: &mut World, out: &mut Vec<Event>) {
        world.activity_open = false;
        self.hovered = None;
        self.toast_room = None;
        if self.source == Some(true) {
            out.push(Event::ToAgent(AgentCmd::WatchActivity { on: false }));
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::ToggleActivity if world.activity_open => {
                self.close(world, out);
                out.push(Event::ReturnKeyboard);
            }
            Event::ToggleActivity => {
                world.activity_open = true;
                // Nothing is typed in a terminal out of sight; it gets the keyboard back on the way out.
                out.push(Event::BorrowKeyboard);
                self.watch(out);
            }
            Event::Agent(AgentEvent::Hello { activity, .. }) => {
                self.source = Some(*activity);
                // A new agent (a restart): it is asked again while the view is open.
                if world.activity_open {
                    self.watch(out);
                }
            }
            Event::Agent(AgentEvent::Activity { sessions }) if world.activity_open => self.take(world, sessions),
            // Going to a terminal: it takes the keyboard.
            Event::GoToCard(_) | Event::FocusCard(_) if world.activity_open => self.close(world, out),
            // Going to a project or a panel of the tiles, or a terminal made by hand: they come back,
            // and so does the keyboard. Terminals that open by themselves (a worktree's, a task's) do
            // not close the view.
            Event::ShowCard(_)
            | Event::EnterSpace(_)
            | Event::NewCard { cwd: None, .. }
            | Event::NewCardAt(_)
            | Event::SplitCard { .. }
            | Event::NewProject
            | Event::ToggleTasks
            | Event::ToggleChanges
            | Event::ShowChanges
            | Event::ShowTask { .. }
            | Event::ToggleFullScreen(_)
                if world.activity_open =>
            {
                self.close(world, out);
                out.push(Event::ReturnKeyboard);
            }
            Event::RemoveCard(id) | Event::KillCard(id) if self.selected.as_ref().and_then(NodeKey::card) == Some(id.as_str()) => {
                self.selected = None;
            }
            _ => {}
        }
    }

    /// The projects and agents shown at `now` (all, or the active ones), and how many projects are
    /// left out.
    fn shown(&self, world: &World, now: f64) -> (Vec<HubSeen>, Vec<AgentSeen>, usize) {
        let hubs = graph::hubs_of(world);
        let agents = graph::agents_of(world, self.graph.told());
        if !world.settings.activity_only_active {
            return (hubs, agents, 0);
        }
        let active = stats::active_projects(&agents, |c| self.graph.last_seen(c), now);
        let total = hubs.len();
        let hubs: Vec<HubSeen> = hubs.into_iter().filter(|h| active.contains(&h.project)).collect();
        let agents = agents.into_iter().filter(|a| active.contains(&a.project)).collect();
        let hidden = total - hubs.len();
        (hubs, agents, hidden)
    }

    /// The rail's entry: a row above its footer, or an icon in the collapsed rail.
    pub fn rail_ui(&self, ui: &mut Ui, world: &World, collapsed: bool, events: &mut Vec<Event>) {
        let combo = keymap::activity_combo().format();
        let hint = format!("{} · {combo}\n{}", t().activity_title, t().activity_rail_hint);
        let resp = if collapsed {
            let resp = rail::button(ui, Icon::Activity, t().activity_title, false, vec2(32.0, 32.0));
            if world.activity_open {
                // Open: outlined in the accent, and said so.
                ui.painter().rect_stroke(resp.rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
                resp.widget_info(|| {
                    let mut info = egui::WidgetInfo::labeled(egui::Role::Button, true, t().activity_title);
                    info.selected = Some(true);
                    info
                });
            }
            resp
        } else {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
            let p = ui.painter();
            let fill = if world.activity_open || resp.hovered() { theme::SURFACE_HI } else { theme::SURFACE };
            let stroke = if resp.has_focus() { theme::FOCUS } else { theme::LINE };
            p.rect(rect, CornerRadius::same(theme::RADIUS), fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
            let at = rect.left_center() + vec2(11.0, 0.0);
            let color = if world.activity_open { theme::FOCUS } else { theme::TEXT_DIM };
            icons::paint(p, Rect::from_center_size(at + vec2(rail::ICON / 2.0, 0.0), Vec2::splat(rail::ICON)), Icon::Activity, color);
            p.text(at + vec2(rail::ICON + 9.0, 0.0), Align2::LEFT_CENTER, t().activity_title, FontId::proportional(14.0), theme::TEXT);
            p.text(rect.right_center() - vec2(11.0, 0.0), Align2::RIGHT_CENTER, combo.replace('+', " "), FontId::proportional(12.0), theme::TEXT_DIM);
            widgets::named(resp, t().activity_title)
        };
        if resp.on_hover_text(hint).clicked() {
            events.push(Event::ToggleActivity);
        }
    }

    /// The header while the view is open: its title, "Only active projects", and the way back to
    /// the tiles.
    pub fn header_ui(&self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            // Painted: the rail's entry is the one named "Activity".
            let title = ui.painter().layout_no_wrap(t().activity_title.to_string(), FontId::new(16.0, crate::shell::fonts::strong()), theme::TEXT);
            let (rect, _) = ui.allocate_exact_size(title.size(), Sense::hover());
            ui.painter().galley(rect.min, title, theme::TEXT);
            ui.label(egui::RichText::new(t().activity_subtitle).color(theme::TEXT_DIM));
            ui.with_layout(EguiLayout::right_to_left(Align::Center), |ui| {
                let combo = keymap::activity_combo().format();
                let back = ui.add(widgets::primary(Some(Icon::Restore), t().activity_back).min_size(vec2(0.0, 30.0)));
                if widgets::named(back, t().activity_back).on_hover_text(format!("{}  ({combo})", t().activity_back)).clicked() {
                    events.push(Event::ToggleActivity);
                }
                let mut only = world.settings.activity_only_active;
                if ui.checkbox(&mut only, t().activity_only_active).on_hover_text(t().activity_only_active_hint).changed() {
                    events.push(Event::SetSettings(Settings { activity_only_active: only, ..world.settings }));
                }
            });
        });
    }

    /// The view, in the room of the tiles. `keys_free`: no field, menu or window has the keyboard
    /// (Escape is the view's).
    pub fn ui(&mut self, ui: &mut Ui, world: &World, keys_free: bool, events: &mut Vec<Event>) {
        let now = self.now();
        self.graph.prune(now, |c| world.card(c).is_some());
        self.intake.forget(|s| world.card_by_session(s).is_some());
        self.layout.forget_hubs(|p| world.project(p).is_some());
        let (hubs, agents, hidden) = self.shown(world, now);
        // A selection whose agent is gone (closed, back to its shell, hidden) closes.
        if self.selected.as_ref().is_some_and(|k| !agents.iter().any(|a| Some(a.card.as_str()) == k.card())) {
            self.selected = None;
        }
        if keys_free && widgets::escape_pressed(ui) && self.selected.take().is_none() {
            events.push(Event::ToggleActivity);
        }
        let animate = world.settings.animate_activity;
        let visible = ui.ctx().input(|i| i.viewport().minimized != Some(true));
        let input = view::Input {
            graph: &self.graph,
            usage: &self.usage,
            hubs: &hubs,
            agents: &agents,
            now,
            animate,
            selected: self.selected.as_ref(),
            hovered: self.hovered.as_ref(),
            hidden,
            no_source: self.source == Some(false) && !self.told,
        };
        let out = view::show(ui, world, input, &mut self.layout, &mut self.laid_out);
        self.hovered = out.hovered;
        self.toast_room = out.toast_room;
        if let Some(k) = out.select {
            self.selected = k;
        }
        if !out.with_column {
            // Its details would show nowhere.
            self.selected = None;
        }
        events.extend(out.events);
        // Frames only while something moves: an agent's glow breathes while it works or waits.
        let lively = out.moving || self.graph.moving(now) || agents.iter().any(|a| a.state.running() || a.state.waiting());
        if animate && visible && lively {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(QUIET_REPAINT);
        }
    }

    /// The figures of the status bar, in `rect`.
    pub fn status_ui(&self, ui: &mut Ui, world: &World, rect: Rect) {
        let now = self.now();
        let (_, agents, hidden) = self.shown(world, now);
        view::status_ui(ui, world, &self.graph, &self.usage, &agents, now, rect, self.has_source(), hidden);
    }
}
