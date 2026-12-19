//! Painting the activity view with egui's painter: the constellation (hubs, agents, subagents,
//! files, what moves between them), its legend, the column on its right and the status bar's
//! figures. Glows add light: premultiplied colors with a zero alpha, no shader of our own.
//!
//! Each agent and subagent is also a widget at its place, named for assistive tools ("Claude Code
//! agent, api, running: Edit pdf.rs"): hovered, it dims all but what it is linked to; clicked, its
//! details show in the column (only while there is room for it); double-clicked, its terminal opens.
//!
//! Every text that comes from an agent is untrusted: it goes through `graph::shown` (written out,
//! cut) before it is drawn or named. Labels next to the nodes never cover each other: the most
//! important ones are placed first, the others give way.

use egui::epaint::Mesh;
use egui::{Align2, Color32, CornerRadius, FontId, Frame, Id, Label, Margin, Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use protocol::TermStatus;

use super::graph::{self, Action, AgentKind, AgentSeen, AgentState, Graph, HubSeen, Motion, NodeKey, NodeLook, PROMPT_CHARS, Scene, SceneNode};
use super::layout::Layout;
use super::stats::{self, UsageBook};
use crate::features::settings::Settings;
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::World;

/// Width of the column on the right, and the room the graph needs beside it.
pub const COLUMN_W: f32 = 300.0;
pub const GRAPH_MIN_W: f32 = 460.0;
/// Radii of the nodes.
const HUB_R: f32 = 15.0;
const AGENT_R: f32 = 9.0;
const SUBAGENT_R: f32 = 5.5;
const FILE_R: f32 = 2.6;
/// The selection's ring around an agent, and the gap between a node and its label (out of the ring).
const SELECTED_R: f32 = AGENT_R + 7.0;
const AGENT_LABEL_GAP: f32 = SELECTED_R + 5.0;
/// What is not around the hovered node.
const DIMMED: f32 = 0.22;
/// Steps of the layout per frame while it moves, and to lay a still view out at once.
const STEPS_PER_FRAME: usize = 2;
const STILL_STEPS: usize = 400;
/// Seconds a model request's grain takes to run up its line.
const GRAIN_LIFE: f64 = 1.5;
/// Room kept on the right of the graph for the toasts while the view is open (`toast_room`).
const TOAST_W: f32 = 340.0;

/// What the view shows this frame.
pub struct Input<'a> {
    pub graph: &'a Graph,
    pub usage: &'a UsageBook,
    /// The projects shown (all, or the active ones), and their agents.
    pub hubs: &'a [HubSeen],
    pub agents: &'a [AgentSeen],
    pub now: f64,
    pub animate: bool,
    pub selected: Option<&'a NodeKey>,
    pub hovered: Option<&'a NodeKey>,
    /// Projects left out by "Only active projects".
    pub hidden: usize,
    /// "Only active projects" is on: the projects shown share the room.
    pub only_active: bool,
    /// The agent sends no activity (an older one): a note says so.
    pub no_source: bool,
}

/// What the user did, and what the view needs next.
#[derive(Default)]
pub struct Output {
    pub hovered: Option<NodeKey>,
    /// A new selection (`Some(None)`: none).
    pub select: Option<Option<NodeKey>>,
    pub events: Vec<Event>,
    /// The layout still moves (the view asks for the next frame).
    pub moving: bool,
    /// Where the toasts go while the view is open: over the bottom of the column, out of the graph.
    pub toast_room: Option<Rect>,
    /// The details show (a column): a click selects.
    pub with_column: bool,
}

/// Light added to what is under it: `color` at `k` (0 to 1).
pub fn additive(color: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let f = |v: u8| (f32::from(v) * k).round() as u8;
    Color32::from_rgba_premultiplied(f(color.r()), f(color.g()), f(color.b()), 0)
}

/// A soft disc of light: `color` at `k` in the middle, nothing at `radius`.
fn glow(p: &Painter, center: Pos2, radius: f32, color: Color32, k: f32) {
    if radius <= 0.5 || k <= 0.01 {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, additive(color, k));
    const N: u32 = 28;
    for i in 0..N {
        let a = i as f32 / N as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(a.cos(), a.sin()) * radius, Color32::TRANSPARENT);
    }
    for i in 0..N {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % N);
    }
    p.add(Shape::mesh(mesh));
}

/// The points of an agent's shape: a hexagon for Codex, a diamond for Gemini CLI, a square for the
/// others (Claude Code is a circle, drawn apart).
fn outline(kind: AgentKind, c: Pos2, r: f32) -> Vec<Pos2> {
    let ring = |n: usize, start: f32, r: f32| (0..n).map(|i| c + Vec2::angled(start + i as f32 / n as f32 * std::f32::consts::TAU) * r).collect();
    match kind {
        AgentKind::ClaudeCode => ring(32, 0.0, r),
        AgentKind::Codex => ring(6, -std::f32::consts::FRAC_PI_2, r * 1.1),
        AgentKind::Gemini => ring(4, -std::f32::consts::FRAC_PI_2, r * 1.3),
        AgentKind::Other => ring(4, std::f32::consts::FRAC_PI_4, r * 1.25),
    }
}

/// An agent's shape, filled or hollow.
pub fn agent_shape(p: &Painter, kind: AgentKind, c: Pos2, r: f32, fill: Option<Color32>, stroke: Stroke) {
    if kind == AgentKind::ClaudeCode {
        match fill {
            Some(f) => p.circle(c, r, f, stroke),
            None => p.circle_stroke(c, r, stroke),
        };
        return;
    }
    let points = outline(kind, c, r);
    match fill {
        Some(f) => p.add(Shape::convex_polygon(points, f, stroke)),
        None => p.add(Shape::closed_line(points, stroke)),
    };
}

pub fn kind_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::Gemini => "Gemini CLI",
        AgentKind::Other => t().activity_kind_other,
    }
}

fn state_word(state: AgentState) -> &'static str {
    match state {
        AgentState::Running => t().activity_state_running,
        AgentState::Background => t().status_background,
        AgentState::Waiting { question: false } => t().activity_state_waiting,
        AgentState::Waiting { question: true } => t().activity_state_asks,
        AgentState::Idle => t().activity_state_idle,
    }
}

/// `text` with its first letter capitalized (a state on its own line).
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// An action in words, with "failed" after it when it failed: never said by red alone.
fn action_words(a: &Action) -> String {
    if a.failed { format!("{} · {}", a.words(), t().activity_failed) } else { a.words() }
}

/// The words next to an agent, and their color: what it does, or what it waits for.
fn agent_label(state: AgentState, action: Option<&Action>) -> (String, Color32) {
    match state {
        AgentState::Running => action.map_or((t().activity_working.to_string(), theme::TEXT_DIM), |a| (action_words(a), if a.failed { theme::FAILED } else { theme::TEXT })),
        AgentState::Background => (t().status_background.to_string(), theme::TEXT_DIM),
        AgentState::Waiting { question: false } => (t().activity_label_waiting.to_string(), theme::WAITING),
        AgentState::Waiting { question: true } => (t().activity_label_asks.to_string(), theme::WAITING),
        AgentState::Idle => (t().activity_state_idle.to_string(), theme::TEXT_DIM),
    }
}

/// Characters of a subagent's task in its name on the graph, where labels share the middle (the
/// details' list shows what its width allows, the whole on hover).
pub const TITLE_CHARS: usize = 24;

/// A subagent's name: the task it was given when told (at most `max` characters), else its type;
/// with its rank when its agent has several of that name (`Find the PDF (2)`, `Explore 2`); `#1`
/// without either.
pub fn subagent_title(kind: &str, task: Option<&str>, ordinal: usize, max: usize) -> String {
    if let Some(task) = task {
        let task = graph::shown(task, max);
        return if ordinal == 1 { task } else { format!("{task} ({ordinal})") };
    }
    match (kind.is_empty(), ordinal) {
        (true, n) => format!("#{n}"),
        (false, 1) => kind.to_string(),
        (false, n) => format!("{kind} {n}"),
    }
}

/// A subagent's type when its task names it (shown second); `None` when the type is its name.
pub fn subagent_type<'a>(kind: &'a str, task: Option<&str>) -> Option<&'a str> {
    task.and(Some(kind)).filter(|k| !k.is_empty())
}

/// Where an agent is, in words that tell it apart: its project, or its terminal when the project
/// has several agents.
fn place_of(world: &World, card: &str, agents: &[AgentSeen]) -> String {
    let Some(c) = world.card(card) else { return String::new() };
    let project = world.project_of(c).map(|p| p.name.clone()).unwrap_or_default();
    let alone = agents.iter().filter(|a| Some(a.project.as_str()) == c.project.as_deref()).count() <= 1;
    let place = if alone { project } else { format!("{project} › {}", world.told_apart(c)) };
    graph::shown(&place, PROMPT_CHARS)
}

/// The accessibility name of an agent's node.
pub fn agent_name(world: &World, a: &AgentSeen, graph: &Graph, agents: &[AgentSeen]) -> String {
    let doing = graph.action(&a.card).filter(|_| a.state == AgentState::Running).map(action_words).or_else(|| a.prompt.as_deref().map(|p| graph::shown(p, PROMPT_CHARS))).unwrap_or_default();
    (t().activity_agent_a11y)(kind_name(a.kind), &place_of(world, &a.card, agents), state_word(a.state), &doing)
}

#[allow(clippy::too_many_arguments)]
fn subagent_name(world: &World, kind: AgentKind, card: &str, name: &str, ordinal: usize, task: Option<&str>, action: Option<&Action>, agents: &[AgentSeen]) -> String {
    let doing = action.map(action_words).unwrap_or_default();
    let title = subagent_title(name, task, ordinal, PROMPT_CHARS);
    (t().activity_subagent_a11y)(&title, subagent_type(name, task).unwrap_or_default(), kind_name(kind), &place_of(world, card, agents), &doing)
}

fn radius(key: &NodeKey) -> f32 {
    match key {
        NodeKey::Hub(_) => HUB_R,
        NodeKey::Agent(_) => AGENT_R,
        NodeKey::Subagent(..) => SUBAGENT_R,
        NodeKey::File(..) => FILE_R,
    }
}

/// The column is shown in a room this wide.
pub fn has_column(width: f32) -> bool {
    width >= COLUMN_W + GRAPH_MIN_W
}

/// The view in `ui`'s room: the graph, its legend, and the column when there is room for it.
pub fn show(ui: &mut Ui, world: &World, input: Input<'_>, layout: &mut Layout, laid_out: &mut Option<(u64, usize)>) -> Output {
    let room = ui.max_rect();
    ui.painter().rect_filled(room, CornerRadius::ZERO, theme::BG);
    let with_column = has_column(room.width());
    let column = with_column.then(|| Rect::from_min_max(pos2(room.max.x - COLUMN_W, room.min.y), room.max));
    let left = Rect::from_min_max(room.min, pos2(column.map_or(room.max.x, |c| c.min.x), room.max.y));
    let legend_h = legend_height(ui, left.width() - 32.0, !input.usage.is_empty());
    let legend = Rect::from_min_max(pos2(left.min.x + 16.0, left.max.y - 16.0 - legend_h), pos2(left.max.x - 16.0, left.max.y - 16.0));
    let area = Rect::from_min_max(left.min, pos2(left.max.x, legend.min.y - 4.0));

    let mut out = Output { with_column, toast_room: column.map(|c| Rect::from_min_max(pos2(c.max.x - TOAST_W, c.min.y), c.max)), ..Output::default() };
    // Under the nodes: a click on nothing closes the details.
    if ui.interact(area, Id::unique("activity-room"), Sense::click()).clicked() && input.selected.is_some() {
        out.select = Some(None);
    }
    let scene = input.graph.scene(input.hubs, input.agents, input.now);
    layout.center_hubs(input.only_active);
    out.moving = place(&scene, layout, laid_out, input.graph.revision, area.size(), input.animate);
    let at = |k: &NodeKey| layout.pos(k).map(|p| area.min + p);
    out.hovered = nodes_ui(ui, world, &scene, &input, &at, &mut out);
    paint(ui, &scene, &input, &at, area, out.hovered.as_ref());
    legend_ui(ui, legend, !input.usage.is_empty());
    if let Some(column) = column {
        column_ui(ui, world, &input, column, &mut out);
    }
    notes_ui(ui, world, &input, area, column.is_some(), &mut out);
    out
}

/// What the graph alone cannot say: an agent too old to tell, nothing active, no agent at all.
fn notes_ui(ui: &mut Ui, world: &World, input: &Input<'_>, area: Rect, column: bool, out: &mut Output) {
    let note = |ui: &mut Ui, rect: Rect, salt: &str, text: &str| {
        let mut child = ui.new_child(UiBuilder::new().id_salt(("activity-note", salt)).max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
        child.add(Label::new(RichText::new(text).size(14.0).color(theme::TEXT_DIM)).wrap());
        child
    };
    if input.no_source {
        note(ui, Rect::from_min_max(area.min + vec2(24.0, 16.0), pos2(area.max.x - 24.0, area.min.y + 80.0)), "source", t().activity_no_source);
    }
    if input.hubs.is_empty() && input.hidden > 0 {
        // Nothing active: said in the middle, with the way to see every project.
        let rect = Rect::from_center_size(area.center(), vec2((area.width() - 48.0).max(60.0), 80.0));
        let mut child = note(ui, rect, "nothing-active", t().activity_nothing_active);
        child.add_space(8.0);
        let resp = child.add(egui::Button::new(t().activity_show_all).min_size(vec2(0.0, 30.0)));
        if widgets::named(resp, t().activity_show_all).clicked() {
            out.events.push(Event::SetSettings(Settings { activity_only_active: false, ..world.settings.clone() }));
        }
    } else if !column && (world.projects.is_empty() || input.agents.is_empty()) {
        // The column says it when it shows.
        note(ui, Rect::from_min_max(pos2(area.min.x + 24.0, area.max.y - 48.0), pos2(area.max.x - 24.0, area.max.y - 8.0)), "no-agent", t().activity_no_agent);
    }
}

/// Lays the nodes out: a step or two per frame while the view moves; at once, and only when the
/// graph changed or a hub got another place, while it is still (a new room only rescales what is
/// laid out). Whether the layout still moves.
fn place(scene: &Scene, layout: &mut Layout, laid_out: &mut Option<(u64, usize)>, revision: u64, size: Vec2, animate: bool) -> bool {
    let parent = |k: &NodeKey| scene.links.iter().find(|l| &l.to == k).map(|l| l.from.clone());
    let nodes: Vec<(NodeKey, Option<NodeKey>)> = scene.nodes.iter().map(|n| (n.key.clone(), parent(&n.key))).collect();
    if layout.sync(&nodes, size) {
        *laid_out = None;
    }
    if animate {
        let mut moving = false;
        for _ in 0..STEPS_PER_FRAME {
            moving |= layout.step(&scene.links);
        }
        *laid_out = None;
        moving
    } else {
        let now = (revision, nodes.len());
        if *laid_out != Some(now) {
            layout.settle(&scene.links, STILL_STEPS);
            *laid_out = Some(now);
        }
        false
    }
}

/// The agents and subagents as widgets (hubs and files only hover): returns the node under the
/// pointer.
fn nodes_ui(ui: &mut Ui, world: &World, scene: &Scene, input: &Input<'_>, at: &dyn Fn(&NodeKey) -> Option<Pos2>, out: &mut Output) -> Option<NodeKey> {
    let mut hovered = None;
    for n in &scene.nodes {
        let Some(c) = at(&n.key) else { continue };
        let r = radius(&n.key) + if matches!(n.key, NodeKey::File(..)) { 5.0 } else { 4.0 };
        let rect = Rect::from_center_size(c, Vec2::splat(r * 2.0));
        let id = Id::unique(("activity-node", &n.key));
        let resp: Response = match &n.look {
            NodeLook::Agent { .. } => {
                let Some(a) = input.agents.iter().find(|a| NodeKey::Agent(a.card.clone()) == n.key) else { continue };
                let name = agent_name(world, a, input.graph, input.agents);
                let resp = ui.interact(rect, id, Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &name));
                resp.on_hover_text(name)
            }
            NodeLook::Subagent { kind, name, ordinal, task, action, .. } => {
                let card = n.key.card().unwrap_or_default();
                let label = subagent_name(world, *kind, card, name, *ordinal, task.as_deref(), action.as_ref(), input.agents);
                let resp = ui.interact(rect, id, Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &label));
                resp.on_hover_text(label)
            }
            NodeLook::Hub { name } => {
                let resp = ui.interact(rect, id, Sense::hover());
                let label = (t().activity_hub_a11y)(name);
                resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &label));
                resp
            }
            NodeLook::File { path } => ui.interact(rect, id, Sense::hover()).on_hover_text(graph::shown(path, graph::PATH_CHARS)),
        };
        if resp.hovered() {
            hovered = Some(n.key.clone());
        }
        let Some(card) = n.key.card().filter(|_| matches!(n.key, NodeKey::Agent(_) | NodeKey::Subagent(..))) else { continue };
        if resp.double_clicked() {
            out.events.push(Event::GoToCard(card.to_string()));
        } else if resp.clicked() && out.with_column {
            // Without the column, details would show nowhere: a click selects nothing.
            out.select = Some(Some(NodeKey::Agent(card.to_string())));
        }
    }
    hovered
}

/// Places the labels next to the nodes, the most important first: one that would cover a label
/// already placed (or a node) gives way, one that would leave the graph goes to the other side of
/// its node, or is cut.
struct Labels<'a> {
    ui: &'a Ui,
    painter: &'a Painter,
    area: Rect,
    taken: Vec<Rect>,
}

/// How a label goes: `must` labels are drawn even over others (a hub's name, the selection's).
struct LabelSpec {
    at: Pos2,
    gap: f32,
    text: String,
    font: FontId,
    color: Color32,
    alpha: f32,
    must: bool,
}

/// `s` cut at its end to `max` characters.
fn elide_end(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>()) }
}

impl Labels<'_> {
    /// The places a label may go, the best first (its side with room, the other side, then a line
    /// above or below on each side), each with its text cut to fit; none when it has no room.
    fn spots(&self, l: &LabelSpec) -> Vec<(Rect, String)> {
        let measure = |s: &str| widgets::text_width(self.ui, s, &l.font);
        let full = measure(&l.text);
        let right_room = self.area.max.x - 6.0 - (l.at.x + l.gap);
        let left_room = l.at.x - l.gap - (self.area.min.x + 6.0);
        let right_first = full <= right_room || right_room >= left_room;
        let h = l.font.size + 4.0;
        let mut out = Vec::new();
        for dy in [0.0, -h, h] {
            for right in if right_first { [true, false] } else { [false, true] } {
                let room = if right { right_room } else { left_room };
                if room < 28.0 {
                    continue;
                }
                let text = if full > room { widgets::elide_to_width(&l.text, room, elide_end, measure) } else { l.text.clone() };
                let w = measure(&text).min(room);
                let y = l.at.y + dy - h / 2.0;
                let min = if right { pos2(l.at.x + l.gap, y) } else { pos2(l.at.x - l.gap - w, y) };
                out.push((Rect::from_min_size(min, vec2(w, h)), text));
            }
        }
        out
    }

    fn place(&mut self, l: LabelSpec) {
        if l.alpha <= 0.02 {
            return;
        }
        let spots = self.spots(&l);
        let free = spots.iter().find(|(rect, _)| !self.taken.iter().any(|t| t.intersects(rect.expand(1.0)))).cloned();
        // A label that must show takes its best place, covered or not.
        let Some((rect, text)) = free.or_else(|| spots.first().filter(|_| l.must).cloned()) else { return };
        self.taken.push(rect);
        // A backing: the lines under a label never strike it through.
        self.painter.rect_filled(rect.expand2(vec2(3.0, 0.0)), CornerRadius::same(3), theme::BG.gamma_multiply(0.82 * l.alpha));
        self.painter.text(rect.left_center(), Align2::LEFT_CENTER, text, l.font, l.color.gamma_multiply(l.alpha));
    }
}

fn paint(ui: &Ui, scene: &Scene, input: &Input<'_>, at: &dyn Fn(&NodeKey) -> Option<Pos2>, area: Rect, focus: Option<&NodeKey>) {
    let p = ui.painter().with_clip_rect(area);
    let near: Vec<NodeKey> = focus.map(|k| scene.neighborhood(k)).unwrap_or_default();
    let dim = |k: &NodeKey| if focus.is_none() || near.contains(k) { 1.0 } else { DIMMED };
    let t_now = input.now as f32;
    let breath = if input.animate { 0.5 + 0.5 * (t_now * 2.6).sin() } else { 1.0 };
    let selected = input.selected;
    let book = input.usage;
    let per_minute = |card: &str, subagent: Option<&str>| book.agents.get(card).map_or(0, |a| a.tokens_per_minute(input.now, subagent));
    // The thicker a line, the more tokens flow through it in the last minute.
    let thickness = |tokens: u64, base: f32| base + ((tokens as f32) / 20_000.0).sqrt().min(3.0);

    // Links first, under the nodes.
    for l in &scene.links {
        let (Some(a), Some(b)) = (at(&l.from), at(&l.to)) else { continue };
        let alpha = scene.node(&l.to).map_or(1.0, |n| n.alpha) * dim(&l.from).min(dim(&l.to));
        let (width, color) = match (&l.from, &l.to) {
            (NodeKey::Hub(_), NodeKey::Agent(card)) => (thickness(per_minute(card, None), 1.2), theme::IDLE),
            (_, NodeKey::Subagent(card, id)) => (thickness(per_minute(card, Some(id)), 1.0), theme::RUNNING),
            _ => (0.8, theme::LINE),
        };
        p.line_segment([a, b], Stroke::new(width, color.gamma_multiply(0.55 * alpha)));
    }
    // Grains of the model requests: up the line from the project to its agent, or from the agent to
    // the subagent that made it while that one is drawn.
    if input.animate {
        let drawn = |card: &str, id: &str| scene.links.iter().any(|l| matches!(&l.to, NodeKey::Subagent(c, s) if c == card && s == id));
        for l in &scene.links {
            let (card, subagent) = match (&l.from, &l.to) {
                (NodeKey::Hub(_), NodeKey::Agent(card)) => (card, None),
                (NodeKey::Agent(_), NodeKey::Subagent(card, id)) => (card, Some(id.as_str())),
                _ => continue,
            };
            let (Some(a), Some(b)) = (at(&l.from), at(&l.to)) else { continue };
            for r in book.agents.get(card).map(|u| u.requests.as_slice()).unwrap_or_default() {
                let mine = match (subagent, r.subagent.as_deref()) {
                    (None, None) => true,
                    (None, Some(id)) => !drawn(card, id),
                    (Some(id), Some(of)) => id == of,
                    (Some(_), None) => false,
                };
                let along = ((input.now - r.at) / GRAIN_LIFE) as f32;
                if mine && (0.0..1.0).contains(&along) {
                    p.circle_filled(a.lerp(b, along), 1.6 + (r.tokens as f32 / 40_000.0).sqrt().min(1.4), theme::TEXT_DIM.gamma_multiply(dim(&l.to) * (1.0 - along)));
                }
            }
        }
    }

    // Glows, then the nodes.
    for n in &scene.nodes {
        let Some(c) = at(&n.key) else { continue };
        let k = n.alpha * dim(&n.key);
        match &n.look {
            NodeLook::Agent { state, .. } if state.running() => glow(&p, c, AGENT_R * 4.0, theme::RUNNING, 0.30 * k * (0.75 + 0.25 * breath)),
            NodeLook::Agent { state: AgentState::Waiting { .. }, .. } => glow(&p, c, AGENT_R * 4.0, theme::WAITING, 0.25 * k * breath),
            NodeLook::Subagent { running: true, .. } => glow(&p, c, SUBAGENT_R * 3.5, theme::RUNNING, 0.22 * k),
            NodeLook::File { .. } if n.glow > 0.0 && input.animate => glow(&p, c, 14.0, theme::TEXT, 0.45 * n.glow * k),
            _ => {}
        }
    }
    for n in &scene.nodes {
        let Some(c) = at(&n.key) else { continue };
        node_ui(&p, n, c, n.alpha * dim(&n.key), breath, selected == Some(&n.key));
    }

    // What moves.
    if input.animate {
        for (m, along) in &scene.motions {
            match m {
                Motion::Spark { from, to, .. } | Motion::Return { from, to } | Motion::Prompt { from, to } => {
                    let (Some(a), Some(b)) = (at(from), at(to)) else { continue };
                    let color = match m {
                        Motion::Prompt { .. } => theme::TEXT,
                        Motion::Spark { failed: true, .. } => theme::FAILED,
                        _ => theme::RUNNING,
                    };
                    let k = dim(from).min(dim(to));
                    let head = a.lerp(b, *along);
                    let tail = a.lerp(b, (along - 0.18).max(0.0));
                    p.line_segment([tail, head], Stroke::new(1.5, additive(color, 0.6 * k)));
                    glow(&p, head, 8.0, color, 0.8 * k);
                    p.circle_filled(head, 1.8, theme::TEXT.gamma_multiply(k));
                }
                Motion::Ring { at: node, failed } => {
                    let Some(c) = at(node) else { continue };
                    let r = radius(node) + 4.0 + along * 18.0;
                    let color = if *failed { theme::FAILED } else { theme::RUNNING };
                    p.circle_stroke(c, r, Stroke::new(1.5, additive(color, (1.0 - along) * 0.8 * dim(node))));
                }
            }
        }
    }

    labels_ui(ui, &p, scene, input, at, area, focus, &near);
}

/// The words next to the nodes: hub names (and costs) first, then the selection and what is hovered,
/// then waits, agents, subagents, files.
#[allow(clippy::too_many_arguments)]
fn labels_ui(ui: &Ui, p: &Painter, scene: &Scene, input: &Input<'_>, at: &dyn Fn(&NodeKey) -> Option<Pos2>, area: Rect, focus: Option<&NodeKey>, near: &[NodeKey]) {
    let dim = |k: &NodeKey| if focus.is_none() || near.contains(k) { 1.0 } else { DIMMED };
    let mono = |size: f32| FontId::monospace(size);
    let mut labels = Labels { ui, painter: p, area, taken: Vec::new() };
    // The nodes themselves: no label covers a hub or an agent.
    for n in &scene.nodes {
        if let (Some(c), NodeKey::Hub(_) | NodeKey::Agent(_)) = (at(&n.key), &n.key) {
            labels.taken.push(Rect::from_center_size(c, Vec2::splat(radius(&n.key) * 2.0)));
        }
    }
    for n in &scene.nodes {
        let (Some(c), NodeLook::Hub { name }) = (at(&n.key), &n.look) else { continue };
        let k = n.alpha * dim(&n.key);
        let font = FontId::new(14.0, fonts::strong());
        let name = graph::shown(name, 40);
        let galley = p.layout_no_wrap(name, font, theme::TEXT.gamma_multiply(k));
        let top = c + vec2(0.0, HUB_R + 4.0);
        let rect = Rect::from_min_size(pos2(top.x - galley.size().x / 2.0, top.y), galley.size());
        p.rect_filled(rect.expand2(vec2(3.0, 0.0)), CornerRadius::same(3), theme::BG.gamma_multiply(0.82 * k));
        p.galley(rect.min, galley, theme::TEXT);
        labels.taken.push(rect);
        let project = match &n.key {
            NodeKey::Hub(p) => p.as_str(),
            _ => "",
        };
        let cost = (!input.usage.is_empty()).then(|| input.usage.project_today(project)).filter(|u| u.tokens() > 0).and_then(|u| u.cost);
        if let Some(cost) = cost {
            // On a backing, like the name: a line leaving the hub never strikes it through.
            let galley = p.layout_no_wrap((t().activity_hub_today)(&(t().activity_cost)(cost)), mono(12.0), theme::TEXT_DIM.gamma_multiply(k));
            let r = Rect::from_min_size(pos2(c.x - galley.size().x / 2.0, rect.max.y + 2.0), galley.size());
            p.rect_filled(r.expand2(vec2(3.0, 0.0)), CornerRadius::same(3), theme::BG.gamma_multiply(0.82 * k));
            p.galley(r.min, galley, theme::TEXT_DIM);
            labels.taken.push(r);
        }
    }
    // Then the others, by importance.
    let rank = |n: &SceneNode| -> u8 {
        if input.selected == Some(&n.key) {
            0
        } else if focus == Some(&n.key) {
            1
        } else if focus.is_some() && near.contains(&n.key) {
            2
        } else {
            match &n.look {
                NodeLook::Agent { state: AgentState::Waiting { .. }, .. } => 3,
                NodeLook::Agent { .. } => 4,
                NodeLook::Subagent { .. } => 5,
                _ => 6,
            }
        }
    };
    let mut order: Vec<&SceneNode> = scene.nodes.iter().filter(|n| !matches!(n.key, NodeKey::Hub(_))).collect();
    order.sort_by_key(|n| rank(n));
    for n in order {
        let Some(c) = at(&n.key) else { continue };
        let k = n.alpha * dim(&n.key);
        let must = rank(n) <= 1;
        let spec = match &n.look {
            NodeLook::Agent { state, action, .. } => {
                let (text, color) = agent_label(*state, action.as_ref());
                LabelSpec { at: c, gap: AGENT_LABEL_GAP, text, font: mono(12.0), color, alpha: k, must }
            }
            NodeLook::Subagent { name, ordinal, task, action, .. } => {
                let title = subagent_title(name, task.as_deref(), *ordinal, TITLE_CHARS);
                let (text, color) = match action {
                    Some(a) => (format!("{title} · {}", action_words(a)), if a.failed { theme::FAILED } else { theme::TEXT_DIM }),
                    None => (title, theme::TEXT_DIM),
                };
                LabelSpec { at: c, gap: SUBAGENT_R + 6.0, text, font: mono(11.0), color, alpha: k, must }
            }
            NodeLook::File { path } => {
                // Named while it glows, or while what it is linked to is hovered.
                let named = focus.is_some() && near.contains(&n.key);
                if n.glow <= 0.05 && !named {
                    continue;
                }
                let shown = widgets::elide_start(&graph::shown(path, graph::PATH_CHARS), 28);
                let alpha = k * if named { 1.0 } else { 0.5 + 0.5 * n.glow };
                LabelSpec { at: c, gap: FILE_R + 5.0, text: shown, font: mono(11.0), color: theme::TEXT_DIM, alpha, must }
            }
            NodeLook::Hub { .. } => continue,
        };
        labels.place(spec);
    }
}

fn node_ui(p: &Painter, n: &SceneNode, c: Pos2, k: f32, breath: f32, selected: bool) {
    match &n.look {
        NodeLook::Hub { .. } => {
            p.circle(c, HUB_R, theme::SURFACE_HI.gamma_multiply(k.max(0.5)), Stroke::new(1.0, theme::LINE.gamma_multiply(k)));
        }
        NodeLook::Agent { kind, state, .. } => {
            match state {
                AgentState::Running | AgentState::Background => agent_shape(p, *kind, c, AGENT_R, Some(theme::RUNNING.gamma_multiply(k)), Stroke::NONE),
                AgentState::Waiting { question } => {
                    agent_shape(p, *kind, c, AGENT_R, Some(theme::WAITING.gamma_multiply(k)), Stroke::NONE);
                    // A wait breathes.
                    p.circle_stroke(c, AGENT_R + 5.0 + 2.0 * breath, Stroke::new(1.5, theme::WAITING.gamma_multiply(k * (0.35 + 0.65 * breath))));
                    if *question {
                        icons::paint(p, Rect::from_center_size(c, Vec2::splat(AGENT_R * 1.5)), Icon::Question, theme::ON_ACCENT.gamma_multiply(k));
                    }
                }
                // Idle: hollow.
                AgentState::Idle => agent_shape(p, *kind, c, AGENT_R, Some(theme::BG.gamma_multiply(k)), Stroke::new(1.6, theme::IDLE.gamma_multiply(k))),
            }
            if selected {
                p.circle_stroke(c, SELECTED_R, Stroke::new(2.0, theme::FOCUS));
            }
        }
        NodeLook::Subagent { kind, running, .. } => {
            if *running {
                agent_shape(p, *kind, c, SUBAGENT_R, Some(theme::RUNNING.gamma_multiply(k)), Stroke::NONE);
            } else {
                agent_shape(p, *kind, c, SUBAGENT_R, Some(theme::BG.gamma_multiply(k)), Stroke::new(1.2, theme::RUNNING.gamma_multiply(k)));
            }
        }
        NodeLook::File { .. } => {
            p.circle_filled(c, FILE_R, theme::TEXT_DIM.gamma_multiply(k * (0.55 + 0.45 * n.glow)));
        }
    }
}
/// One entry of the legend: its mark, then its words.
#[derive(Clone, Copy)]
enum Mark {
    Kind(AgentKind),
    State(AgentState),
    Subagent,
    File,
    Tokens,
}

fn legend_items(tokens: bool) -> Vec<(Mark, &'static str)> {
    let mut items: Vec<(Mark, &'static str)> = AgentKind::ALL.iter().map(|k| (Mark::Kind(*k), kind_name(*k))).collect();
    items.extend([
        (Mark::State(AgentState::Running), t().activity_legend_running),
        (Mark::State(AgentState::Waiting { question: false }), t().activity_legend_waiting),
        (Mark::State(AgentState::Waiting { question: true }), t().activity_legend_asks),
        (Mark::State(AgentState::Idle), t().activity_legend_idle),
        (Mark::Subagent, t().activity_legend_subagent),
        (Mark::File, t().activity_legend_file),
    ]);
    if tokens {
        items.push((Mark::Tokens, t().activity_legend_tokens));
    }
    items
}

const LEGEND_ROW: f32 = 22.0;
const LEGEND_PAD: f32 = 10.0;
const MARK_W: f32 = 16.0;

fn item_width(ui: &Ui, text: &str) -> f32 {
    MARK_W + 6.0 + widgets::text_width(ui, text, &FontId::proportional(13.0)) + 16.0
}

fn legend_height(ui: &Ui, width: f32, tokens: bool) -> f32 {
    let mut rows = 1;
    let mut x = 0.0;
    for (_, text) in legend_items(tokens) {
        let w = item_width(ui, text);
        if x > 0.0 && x + w > width - 2.0 * LEGEND_PAD {
            rows += 1;
            x = 0.0;
        }
        x += w;
    }
    rows as f32 * LEGEND_ROW + 2.0 * (LEGEND_PAD - 4.0)
}

fn legend_ui(ui: &Ui, rect: Rect, tokens: bool) {
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(theme::RADIUS_CARD), theme::SURFACE.gamma_multiply(0.9), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
    let mut at = pos2(rect.min.x + LEGEND_PAD, rect.min.y + LEGEND_PAD - 4.0 + LEGEND_ROW / 2.0);
    for (mark, text) in legend_items(tokens) {
        let w = item_width(ui, text);
        if at.x > rect.min.x + LEGEND_PAD && at.x + w > rect.max.x - LEGEND_PAD {
            at = pos2(rect.min.x + LEGEND_PAD, at.y + LEGEND_ROW);
        }
        let c = at + vec2(MARK_W / 2.0, 0.0);
        match mark {
            Mark::Kind(k) => agent_shape(p, k, c, 5.0, Some(theme::TEXT_DIM), Stroke::NONE),
            Mark::State(AgentState::Idle) => agent_shape(p, AgentKind::ClaudeCode, c, 5.0, None, Stroke::new(1.4, theme::IDLE)),
            Mark::State(s @ AgentState::Waiting { question }) => {
                widgets::status_mark(p, c, 9.0, Some(s.status()));
                p.circle_stroke(c, 7.5, Stroke::new(1.2, theme::WAITING));
                if question {
                    icons::paint(p, Rect::from_center_size(c, Vec2::splat(8.0)), Icon::Question, theme::ON_ACCENT);
                }
            }
            Mark::State(s) => widgets::status_mark(p, c, 9.0, Some(s.status())),
            Mark::Subagent => {
                p.circle_filled(c, 3.0, theme::RUNNING);
            }
            Mark::File => {
                p.circle_filled(c, 2.4, theme::TEXT_DIM);
            }
            Mark::Tokens => {
                p.line_segment([c - vec2(7.0, 0.0), c + vec2(7.0, 0.0)], Stroke::new(3.0, theme::IDLE));
            }
        }
        p.text(at + vec2(MARK_W + 6.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(13.0), theme::TEXT_DIM);
        at.x += w;
    }
}

/// A heading of the column, in small capitals.
fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).small().color(theme::TEXT_DIM).family(fonts::strong()));
}

fn column_ui(ui: &mut Ui, world: &World, input: &Input<'_>, rect: Rect, out: &mut Output) {
    ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::SURFACE);
    ui.painter().line_segment([rect.left_top(), rect.left_bottom()], Stroke::new(1.0, theme::LINE));
    let mut ui = ui.new_child(UiBuilder::new().id_salt("activity-column").max_rect(rect.shrink2(vec2(16.0, 14.0))).layout(egui::Layout::top_down(egui::Align::Min)));
    ui.set_clip_rect(rect);
    let ui = &mut ui;
    ui.spacing_mut().item_spacing.y = 6.0;
    egui::ScrollArea::vertical().id_salt("activity-column-scroll").auto_shrink([false, false]).show(ui, |ui| {
        if let Some(today) = stats::today(input.agents, input.usage, input.now) {
            today_ui(ui, &today, &input.usage.per_minute_line(input.now, LINE_BINS));
            ui.add_space(6.0);
            ui.separator();
        }
        let selected = input.selected.and_then(|k| k.card()).and_then(|card| input.agents.iter().find(|a| a.card == card));
        match selected {
            Some(a) => selected_ui(ui, world, a, input, out),
            None => by_project_ui(ui, input),
        }
    });
}

fn today_ui(ui: &mut Ui, today: &stats::Today, line: &[u64]) {
    egui::Sides::new().show(
        ui,
        |ui| heading(ui, t().activity_today),
        |ui| {
            ui.label(RichText::new(t().activity_estimate).small().color(theme::TEXT_DIM)).on_hover_text(t().activity_estimate_hint);
        },
    );
    let tokens = (t().activity_tokens)(&(t().activity_compact)(today.usage.tokens()));
    ui.horizontal(|ui| {
        if let Some(cost) = today.usage.cost {
            ui.label(widgets::strong((t().activity_cost)(cost), 26.0).color(theme::TEXT));
        }
        ui.label(RichText::new(tokens).color(theme::TEXT_DIM));
    });
    // The last minute: tokens per slice of it, then the pace.
    Frame::new().fill(theme::BG).corner_radius(theme::RADIUS).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LINE_H), Sense::hover());
        per_minute_line(ui.painter(), rect, line);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, t().activity_line_a11y));
        egui::Sides::new().show(
            ui,
            |ui| ui.label(RichText::new((t().activity_tokens_rate)(&(t().activity_compact)(today.tokens_per_minute))).small().color(theme::TEXT)),
            |ui| {
                if let Some(rate) = stats::cost_per_hour(today) {
                    ui.label(RichText::new((t().activity_cost_rate)(&(t().activity_cost)(rate))).small().color(theme::TEXT));
                }
            },
        );
    });
    ui.horizontal_wrapped(|ui| {
        for (kind, u) in &today.by_kind {
            let value = u.cost.map_or_else(|| (t().activity_compact)(u.tokens()), |c| (t().activity_cost)(c));
            let (mark, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            agent_shape(ui.painter(), *kind, mark.center(), 4.0, Some(theme::TEXT_DIM), Stroke::NONE);
            ui.label(RichText::new(format!("{} {value}", kind_name(*kind))).small().color(theme::TEXT_DIM));
            ui.add_space(6.0);
        }
    });
}

/// Slices of the last minute in the column's line.
const LINE_BINS: usize = 30;
/// Height of that line.
const LINE_H: f32 = 44.0;

/// Tokens per slice of the last minute, oldest on the left, as a line over a faint area. Neutral: a
/// pace is no status.
fn per_minute_line(p: &Painter, rect: Rect, line: &[u64]) {
    let top = line.iter().copied().max().unwrap_or(0);
    if line.len() < 2 {
        return;
    }
    let step = rect.width() / (line.len() - 1) as f32;
    let points: Vec<Pos2> = line
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let k = if top == 0 { 0.0 } else { (*n as f64 / top as f64) as f32 };
            pos2(rect.left() + step * i as f32, rect.bottom() - 1.0 - k * (rect.height() - 2.0))
        })
        .collect();
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let fill = egui::epaint::Mesh {
            indices: vec![0, 1, 2, 1, 3, 2],
            vertices: [a, b, pos2(a.x, rect.bottom()), pos2(b.x, rect.bottom())]
                .into_iter()
                .map(|pos| egui::epaint::Vertex { pos, uv: egui::epaint::WHITE_UV, color: theme::IDLE.gamma_multiply(0.18) })
                .collect(),
            ..Default::default()
        };
        p.add(fill);
    }
    p.add(egui::Shape::line(points, Stroke::new(1.5, theme::IDLE)));
}

fn by_project_ui(ui: &mut Ui, input: &Input<'_>) {
    let rows = stats::by_project(input.hubs, input.agents, |c| input.graph.tool_calls_per_minute_of(c, input.now), input.usage);
    egui::Sides::new().show(
        ui,
        |ui| heading(ui, t().activity_by_project),
        |ui| {
            if input.hidden > 0 {
                ui.label(RichText::new((t().activity_hidden)(input.hidden)).small().color(theme::TEXT_DIM));
            }
        },
    );
    let top = rows.iter().map(|r| r.usage.map_or(r.tool_calls_per_minute as f64, |u| u.tokens() as f64)).fold(0.0, f64::max);
    for r in &rows {
        ui.horizontal(|ui| {
            ui.label(widgets::strong(graph::shown(&r.name, 40), 13.0).color(theme::TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(u) = r.usage {
                    if let Some(cost) = u.cost {
                        ui.label(RichText::new((t().activity_cost)(cost)).small().color(theme::TEXT));
                    }
                    ui.label(RichText::new((t().activity_tokens)(&(t().activity_compact)(u.tokens()))).small().color(theme::TEXT_DIM));
                }
            });
        });
        let mut words = (t().activity_project_agents)(r.running, r.waiting);
        if r.tool_calls_per_minute > 0 {
            words = format!("{words} · {}", (t().activity_calls_rate)(r.tool_calls_per_minute));
        }
        ui.label(RichText::new(words).small().color(theme::TEXT_DIM));
        let value = r.usage.map_or(r.tool_calls_per_minute as f64, |u| u.tokens() as f64);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
        ui.painter().rect_filled(bar, CornerRadius::same(1), theme::LINE);
        if top > 0.0 {
            let filled = Rect::from_min_size(bar.min, vec2(bar.width() * (value / top) as f32, bar.height()));
            ui.painter().rect_filled(filled, CornerRadius::same(1), theme::IDLE);
        }
        ui.add_space(4.0);
    }
    ui.add_space(6.0);
    // Nothing active: the graph says so, with its button.
    if !(input.hubs.is_empty() && input.hidden > 0) {
        let hint = if input.agents.is_empty() { t().activity_no_agent } else { t().activity_pick_agent };
        ui.add(Label::new(RichText::new(hint).small().color(theme::TEXT_DIM)).wrap());
    }
}

fn selected_ui(ui: &mut Ui, world: &World, a: &AgentSeen, input: &Input<'_>, out: &mut Output) {
    let usage = input.usage.agents.get(&a.card);
    let card = world.card(&a.card);
    egui::Sides::new().show(
        ui,
        |ui| {
            let kind = match usage.and_then(|u| u.model.as_deref()) {
                Some(model) => format!("{} · {model}", kind_name(a.kind)),
                None => kind_name(a.kind).to_string(),
            };
            ui.label(RichText::new(kind).small().color(theme::TEXT_DIM));
        },
        |ui| {
            if widgets::icon_button(ui, Icon::Close, t().activity_close_selection, false).on_hover_text(t().activity_close_selection).clicked() {
                out.select = Some(None);
            }
        },
    );
    let title = graph::shown(&a.prompt.clone().or_else(|| card.map(|c| c.title())).unwrap_or_default(), PROMPT_CHARS);
    ui.add(Label::new(widgets::strong(title, 16.0).color(theme::TEXT)).wrap());
    let project = world.project(&a.project).map(|p| p.name.clone()).unwrap_or_default();
    ui.label(RichText::new(project).small().color(theme::TEXT_DIM));
    egui::Sides::new().show(
        ui,
        |ui| widgets::atom_label(ui, widgets::status_atom(Some(a.state.status())), RichText::new(capitalized(state_word(a.state))).color(theme::TEXT)),
        |ui| ui.label(RichText::new((t().activity_tool_calls)(input.graph.tool_calls(&a.card))).small().color(theme::TEXT_DIM)),
    );
    let (doing, color) = agent_label(a.state, input.graph.action(&a.card));
    Frame::new().fill(theme::BG).corner_radius(theme::RADIUS).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(doing).monospace().color(color));
    });
    if let Some(task) = stats::task(input.usage, &a.card) {
        Frame::new().fill(theme::BG).corner_radius(theme::RADIUS).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Sides::new().show(
                ui,
                |ui| ui.label(RichText::new(t().activity_this_task).small().color(theme::TEXT_DIM)),
                |ui| {
                    if let Some(cost) = task.total.cost {
                        ui.label(widgets::strong((t().activity_cost)(cost), 18.0).color(theme::TEXT));
                    }
                },
            );
            egui::Sides::new().show(
                ui,
                |ui| ui.label(RichText::new((t().activity_tokens)(&(t().activity_compact)(task.total.tokens()))).small().color(theme::TEXT_DIM)),
                |ui| {
                    if let Some(cost) = task.subagents.cost.filter(|_| task.subagents.tokens() > 0) {
                        ui.label(RichText::new((t().activity_incl_subagents)(&(t().activity_cost)(cost))).small().color(theme::TEXT_DIM));
                    }
                },
            );
            let u = task.total;
            let part = |name: &str, n: u64| format!("{name} {}", (t().activity_compact)(n));
            ui.label(
                RichText::new(format!("{}   {}   {}", part(t().activity_tokens_in, u.input), part(t().activity_tokens_out, u.output), part(t().activity_tokens_cache, u.cache_read + u.cache_write)))
                    .small()
                    .color(theme::TEXT_DIM),
            );
        });
    }
    let subagents: Vec<_> = input.graph.live_subagents(&a.card).collect();
    if !subagents.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new(t().activity_subagents).small().color(theme::TEXT_DIM));
        for s in subagents {
            let ordinal = input.graph.ordinal(s);
            let kind = subagent_type(&s.kind, s.task.as_deref());
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, theme::RUNNING);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cost = usage.and_then(|u| u.subagents.get(&s.id)).and_then(|u| u.cost);
                    if let Some(cost) = cost {
                        ui.label(RichText::new((t().activity_cost)(cost)).small().color(theme::TEXT));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = subagent_title(&s.kind, s.task.as_deref(), ordinal, PROMPT_CHARS);
                        let name = ui.add(egui::Label::new(widgets::strong(title.clone(), 12.0).color(theme::TEXT)).truncate());
                        if s.task.is_some() {
                            // The whole task, and its type.
                            name.on_hover_text(kind.map_or(title.clone(), |k| format!("{title}\n{k}")));
                        }
                    });
                });
            });
            // Under its name: its type when its task names it, and what it does.
            if kind.is_some() || s.action.is_some() {
                ui.horizontal(|ui| {
                    ui.add_space(8.0 + ui.spacing().item_spacing.x);
                    if let Some(kind) = kind {
                        ui.add(egui::Label::new(RichText::new(kind).monospace().small().color(theme::TEXT_DIM)).truncate());
                    }
                    if let Some(action) = &s.action {
                        let color = if action.failed { theme::FAILED } else { theme::TEXT_DIM };
                        ui.add(egui::Label::new(RichText::new(action_words(action)).monospace().small().color(color)).truncate());
                    }
                });
            }
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let go = ui.add(widgets::primary(None, t().activity_go_to_terminal).min_size(vec2(0.0, 30.0)));
        if widgets::named(go, t().activity_go_to_terminal).clicked() {
            out.events.push(Event::GoToCard(a.card.clone()));
        }
        let open = ui.add(egui::Button::new(t().activity_open_project).min_size(vec2(0.0, 30.0)));
        if widgets::named(open, t().activity_open_project).clicked() {
            out.events.push(Event::EnterSpace(a.project.clone()));
        }
    });
}

/// The status bar's last event: the newest of an agent shown, recent enough to be news
/// (`stats::ACTIVE_GRACE`).
pub fn last_shown<'a>(graph: &'a Graph, agents: &[AgentSeen], now: f64) -> Option<&'a graph::LastEvent> {
    graph.last_event_where(|l| now - l.at < stats::ACTIVE_GRACE && agents.iter().any(|a| a.card == l.card))
}

/// The status bar's figures while the view is open: agents at work, subagents, waits, tool calls
/// and tokens per minute; the last event on the right.
/// `source`: the agents' activity is told (else no subagent nor tool call can be counted: they do
/// not show); `hidden`: projects left out by "Only active projects".
#[allow(clippy::too_many_arguments)]
pub fn status_ui(ui: &mut Ui, world: &World, graph: &Graph, usage: &UsageBook, agents: &[AgentSeen], now: f64, rect: Rect, source: bool, hidden: usize) {
    let f = stats::figures(agents, graph, usage, now);
    let p = ui.painter().with_clip_rect(rect);
    let font = FontId::proportional(13.0);
    let y = rect.center().y;
    let mut x = rect.min.x + 4.0;
    let part = |mark: Option<TermStatus>, text: String, color: Color32, x: &mut f32| {
        if let Some(status) = mark {
            widgets::status_mark(&p, pos2(*x + 4.0, y), 8.0, Some(status));
            *x += 14.0;
        }
        let r = p.text(pos2(*x, y), Align2::LEFT_CENTER, text, font.clone(), color);
        *x = r.max.x + 18.0;
    };
    part(Some(TermStatus::Running), (t().activity_agents_running)(f.running), theme::TEXT, &mut x);
    if source {
        part(None, (t().activity_subagents_count)(f.subagents), theme::TEXT, &mut x);
    }
    part(Some(TermStatus::WaitingInput), (t().activity_waiting_count)(f.waiting), theme::TEXT, &mut x);
    if source {
        part(None, (t().activity_calls_rate)(f.tool_calls_per_minute), theme::TEXT, &mut x);
    }
    if let Some(tokens) = f.tokens_per_minute {
        part(None, (t().activity_tokens_rate)(&(t().activity_compact)(tokens)), theme::TEXT, &mut x);
    }
    if hidden > 0 {
        part(None, (t().activity_hidden)(hidden), theme::TEXT_DIM, &mut x);
    }
    if let Some(last) = last_shown(graph, agents, now) {
        let project = world.card(&last.card).and_then(|c| world.project_of(c)).map(|p| p.name.clone()).unwrap_or_default();
        let text = format!("{} › {}", super::graph::shown(&project, 40), action_words(&last.action));
        let room = rect.max.x - x;
        if room > 80.0 {
            let shown = widgets::elide_to_width(&text, room, widgets::elide_middle, |s| widgets::text_width(ui, s, &FontId::monospace(12.0)));
            let r = p.text(pos2(rect.max.x - 4.0, y), Align2::RIGHT_CENTER, shown, FontId::monospace(12.0), theme::TEXT_DIM);
            ui.interact(r, Id::unique("activity-last-event"), Sense::hover()).on_hover_text(format!("{}: {text}", t().activity_last_event));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n::{self, Lang};

    #[test]
    fn the_last_event_is_one_of_an_agent_shown_and_recent() {
        use super::super::graph::{ActivityInput, Target};
        let seen = |card: &str| AgentSeen { card: card.into(), project: "api".into(), kind: AgentKind::ClaudeCode, state: AgentState::Idle, prompt: None };
        let call =
            |card: &str| ActivityInput::Tool { card: card.into(), subagent: None, subagent_kind: None, tool: "Bash".into(), target: Target::Command("make".into()), failed: false, delegated: None };
        let mut g = Graph::default();
        g.apply(call("shown"), 10.0);
        g.apply(call("hidden"), 20.0);
        assert_eq!(last_shown(&g, &[seen("shown")], 30.0).map(|l| l.card.as_str()), Some("shown"), "the newest one's project is hidden");
        assert_eq!(last_shown(&g, &[seen("shown"), seen("hidden")], 30.0).map(|l| l.card.as_str()), Some("hidden"));
        assert!(last_shown(&g, &[seen("shown")], 10.0 + stats::ACTIVE_GRACE).is_none(), "too old to be news");
    }

    #[test]
    fn glows_add_light_and_never_cover() {
        let c = additive(theme::RUNNING, 0.5);
        assert_eq!(c.a(), 0, "premultiplied with no alpha: added to what is under it");
        assert!(c.r() <= theme::RUNNING.r() / 2 + 1 && c.g() > 0);
        assert_eq!(additive(theme::RUNNING, 2.0), additive(theme::RUNNING, 1.0));
        assert_eq!(additive(theme::RUNNING, -1.0), Color32::from_rgba_premultiplied(0, 0, 0, 0));
    }

    #[test]
    fn labels_say_what_an_agent_does_or_waits_for() {
        i18n::set(Lang::En);
        let edit = Action::new("Edit", super::super::graph::Target::File("src/pdf.rs".into()));
        assert_eq!(agent_label(AgentState::Running, Some(&edit)), ("Edit pdf.rs".into(), theme::TEXT));
        assert_eq!(agent_label(AgentState::Waiting { question: true }, Some(&edit)).1, theme::WAITING, "amber: waiting, and nothing else");
        assert_eq!(agent_label(AgentState::Idle, None).1, theme::TEXT_DIM);
        assert_eq!(agent_label(AgentState::Background, None).0, "in background");
        i18n::set(Lang::Fr);
        assert_eq!(agent_label(AgentState::Waiting { question: false }, None).0, "Tour fini, à vous");
        assert_eq!(state_word(AgentState::Running), "au travail");
    }

    #[test]
    fn names_tell_subagents_apart_and_failures_are_said_in_words() {
        i18n::set(Lang::En);
        assert_eq!((subagent_title("Explore", None, 1, 40), subagent_title("Explore", None, 2, 40), subagent_title("", None, 3, 40)), ("Explore".into(), "Explore 2".into(), "#3".into()));
        // Its task names it, cut, and safe to draw; the type comes second.
        let task = Some("Resolve PR 111 merge conflicts");
        assert_eq!(subagent_title("general-purpose", task, 1, 40), "Resolve PR 111 merge conflicts");
        assert_eq!(subagent_title("general-purpose", task, 2, 40), "Resolve PR 111 merge conflicts (2)");
        assert_eq!(subagent_title("general-purpose", task, 1, 10), "Resolve P…");
        assert_eq!(subagent_title("", Some("Find \u{202E}it"), 1, 40), "Find <U+202E>it");
        assert_eq!((subagent_type("general-purpose", task), subagent_type("general-purpose", None), subagent_type("", task)), (Some("general-purpose"), None, None));
        assert_eq!(capitalized("waiting for you"), "Waiting for you");
        assert_eq!(capitalized("à vous"), "À vous");
        let failed = Action { failed: true, ..Action::new("Bash", super::super::graph::Target::Command("make".into())) };
        assert_eq!(agent_label(AgentState::Running, Some(&failed)), ("Bash make · failed".into(), theme::FAILED), "red, and said");
        i18n::set(Lang::Fr);
        assert_eq!(action_words(&failed), "Bash make · échec");
    }

    #[test]
    fn the_column_needs_its_room_beside_the_graph() {
        assert!(has_column(COLUMN_W + GRAPH_MIN_W));
        assert!(!has_column(COLUMN_W + GRAPH_MIN_W - 1.0));
    }

    #[test]
    fn every_kind_has_its_shape() {
        let c = pos2(50.0, 50.0);
        assert_eq!(outline(AgentKind::Codex, c, 10.0).len(), 6, "hexagon");
        assert_eq!(outline(AgentKind::Gemini, c, 10.0).len(), 4, "diamond");
        let diamond = outline(AgentKind::Gemini, c, 10.0);
        assert!((diamond[0].x - c.x).abs() < 0.01, "a corner on top");
        let square = outline(AgentKind::Other, c, 10.0);
        assert!((square[0].x - square[1].x).abs() < 0.01 || (square[0].y - square[1].y).abs() < 0.01, "sides straight");
    }

    #[test]
    fn numbers_read_short_in_each_language() {
        i18n::set(Lang::En);
        assert_eq!(
            ((t().activity_compact)(950), (t().activity_compact)(106_400), (t().activity_compact)(2_500_000), (t().activity_compact)(149_000_000)),
            ("950".into(), "106k".into(), "2.5M".into(), "149M".into())
        );
        assert_eq!((t().activity_cost)(97.214), "$97.21");
        i18n::set(Lang::Fr);
        assert_eq!((t().activity_compact)(2_500_000), "2,5M");
        assert_eq!((t().activity_cost)(97.214), "97,21 $");
    }
}
