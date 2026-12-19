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
pub mod layout;
pub mod stats;
pub mod view;

use std::time::Instant;

use egui::{Align, Align2, CornerRadius, FontId, Layout as EguiLayout, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};

use crate::features::shortcuts::keymap;
use crate::features::spaces::rail;
use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::World;
use graph::{ActivityInput, Graph, NodeKey};
use layout::Layout;
use stats::UsageBook;

/// The activity slice: what it learned, where its nodes are, what is selected.
pub struct Activity {
    graph: Graph,
    layout: Layout,
    usage: UsageBook,
    /// The agent whose details the column shows.
    selected: Option<NodeKey>,
    /// The node under the pointer at the last frame.
    hovered: Option<NodeKey>,
    /// The graph's clock: seconds since the slice was made.
    clock: Instant,
    /// What the still view was laid out for (the graph's revision, the number of nodes, the room).
    laid_out: Option<(u64, usize, Vec2)>,
}

impl Default for Activity {
    fn default() -> Self {
        Activity { graph: Graph::default(), layout: Layout::default(), usage: UsageBook::default(), selected: None, hovered: None, clock: Instant::now(), laid_out: None }
    }
}

impl Activity {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// Takes what happened in the agents' work, now.
    pub fn feed(&mut self, input: ActivityInput) {
        let now = self.now();
        self.graph.apply(input, now);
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

    fn close(&mut self, world: &mut World) {
        world.activity_open = false;
        self.hovered = None;
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::ToggleActivity if world.activity_open => {
                self.close(world);
                out.push(Event::ReturnKeyboard);
            }
            Event::ToggleActivity => {
                world.activity_open = true;
                // Nothing is typed in a terminal out of sight; it gets the keyboard back on the way out.
                out.push(Event::BorrowKeyboard);
            }
            // Going to a terminal, a project or a panel of the tiles: they come back.
            Event::GoToCard(_)
            | Event::ShowCard(_)
            | Event::FocusCard(_)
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
                self.close(world);
            }
            Event::RemoveCard(id) | Event::KillCard(id) if self.selected.as_ref().and_then(NodeKey::card) == Some(id.as_str()) => {
                self.selected = None;
            }
            _ => {}
        }
    }

    /// The rail's entry: a row above its footer, or an icon in the collapsed rail.
    pub fn rail_ui(&self, ui: &mut Ui, world: &World, collapsed: bool, events: &mut Vec<Event>) {
        let combo = keymap::activity_combo().format();
        let hint = format!("{} · {combo}\n{}", t().activity_title, t().activity_rail_hint);
        let resp = if collapsed {
            rail::button(ui, Icon::Activity, t().activity_title, false, vec2(32.0, 32.0))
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

    /// The header while the view is open: its title, and the way back to the tiles.
    pub fn header_ui(&self, ui: &mut Ui, events: &mut Vec<Event>) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.label(widgets::strong(t().activity_title, 16.0).color(theme::TEXT));
            ui.label(egui::RichText::new(t().activity_subtitle).color(theme::TEXT_DIM));
            ui.with_layout(EguiLayout::right_to_left(Align::Center), |ui| {
                let combo = keymap::activity_combo().format();
                let back = ui.add(widgets::primary(Some(Icon::Restore), t().activity_back).min_size(vec2(0.0, 30.0)));
                if widgets::named(back, t().activity_back).on_hover_text(format!("{}  ({combo})", t().activity_back)).clicked() {
                    events.push(Event::ToggleActivity);
                }
            });
        });
    }

    /// The view, in the room of the tiles. `keys_free`: no field, menu or window has the keyboard
    /// (Escape is the view's).
    pub fn ui(&mut self, ui: &mut Ui, world: &World, keys_free: bool, events: &mut Vec<Event>) {
        let now = self.now();
        self.graph.prune(now, |c| world.card(c).is_some());
        let hubs = graph::hubs_of(world);
        let agents = graph::agents_of(world, self.graph.told());
        // A selection whose agent is gone (closed, back to its shell) closes.
        if self.selected.as_ref().is_some_and(|k| !agents.iter().any(|a| Some(a.card.as_str()) == k.card())) {
            self.selected = None;
        }
        if keys_free && widgets::escape_pressed(ui) && self.selected.take().is_none() {
            events.push(Event::ToggleActivity);
        }
        let animate = world.settings.animate_activity;
        let visible = ui.ctx().input(|i| i.viewport().minimized != Some(true));
        let out = view::show(
            ui,
            world,
            view::Input { graph: &self.graph, usage: &self.usage, hubs: &hubs, agents: &agents, now, animate, selected: self.selected.as_ref(), hovered: self.hovered.as_ref() },
            &mut self.layout,
            &mut self.laid_out,
        );
        self.hovered = out.hovered;
        if let Some(k) = out.select {
            self.selected = k;
        }
        events.extend(out.events);
        if animate && visible {
            ui.ctx().request_repaint();
        }
    }

    /// The figures of the status bar, in `rect`.
    pub fn status_ui(&self, ui: &mut Ui, world: &World, rect: Rect) {
        let agents = graph::agents_of(world, self.graph.told());
        view::status_ui(ui, world, &self.graph, &self.usage, &agents, self.now(), rect);
    }
}
