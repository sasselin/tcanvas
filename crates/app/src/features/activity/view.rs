//! Painting the activity view with egui's painter: the constellation (hubs, agents, subagents,
//! files, what moves between them), its legend, the column on its right and the status bar's
//! figures. Glows add light: premultiplied colors with a zero alpha, no shader of our own.
//!
//! Each agent and subagent is also a widget at its place, named for assistive tools ("Claude Code
//! agent, api, running: Edit pdf.rs"): hovered, it dims all but what it is linked to; clicked, its
//! details show in the column; double-clicked, its terminal opens.

use egui::epaint::Mesh;
use egui::{Align2, Color32, CornerRadius, FontId, Frame, Id, Label, Margin, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use protocol::TermStatus;

use super::graph::{Action, AgentKind, AgentSeen, AgentState, Graph, HubSeen, Motion, NodeKey, NodeLook, Scene, SceneNode};
use super::layout::Layout;
use super::stats::{self, UsageBook};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::World;

/// Width of the column on the right, and the room the graph needs beside it.
pub const COLUMN_W: f32 = 300.0;
const GRAPH_MIN_W: f32 = 460.0;
/// Radii of the nodes.
const HUB_R: f32 = 15.0;
const AGENT_R: f32 = 9.0;
const SUBAGENT_R: f32 = 5.5;
const FILE_R: f32 = 2.6;
/// What is not around the hovered node.
const DIMMED: f32 = 0.22;
/// Steps of the layout per frame while it moves, and to lay a still view out at once.
const STEPS_PER_FRAME: usize = 2;
const STILL_STEPS: usize = 600;
/// Seconds a model request's grain takes to run up its line.
const GRAIN_LIFE: f64 = 1.5;

/// What the view shows this frame.
pub struct Input<'a> {
    pub graph: &'a Graph,
    pub usage: &'a UsageBook,
    pub hubs: &'a [HubSeen],
    pub agents: &'a [AgentSeen],
    pub now: f64,
    pub animate: bool,
    pub selected: Option<&'a NodeKey>,
    pub hovered: Option<&'a NodeKey>,
}

/// What the user did.
#[derive(Default)]
pub struct Output {
    pub hovered: Option<NodeKey>,
    /// A new selection (`Some(None)`: none).
    pub select: Option<Option<NodeKey>>,
    pub events: Vec<Event>,
}

/// Light added to what is under it: `color` at `k` (0 to 1).
pub fn additive(color: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let f = |v: u8| (f32::from(v) * k).round() as u8;
    Color32::from_rgba_premultiplied(f(color.r()), f(color.g()), f(color.b()), 0)
}

/// A soft disc of light: `color` at `k` in the middle, nothing at `radius`.
fn glow(p: &egui::Painter, center: Pos2, radius: f32, color: Color32, k: f32) {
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
pub fn agent_shape(p: &egui::Painter, kind: AgentKind, c: Pos2, r: f32, fill: Option<Color32>, stroke: Stroke) {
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

/// The words next to an agent, and their color: what it does, or what it waits for.
fn agent_label(state: AgentState, action: Option<&Action>) -> (String, Color32) {
    match state {
        AgentState::Running => action.map_or((t().activity_working.to_string(), theme::TEXT_DIM), |a| (a.words(), theme::TEXT)),
        AgentState::Background => (t().status_background.to_string(), theme::TEXT_DIM),
        AgentState::Waiting { question: false } => (t().activity_label_waiting.to_string(), theme::WAITING),
        AgentState::Waiting { question: true } => (t().activity_label_asks.to_string(), theme::WAITING),
        AgentState::Idle => (t().activity_state_idle.to_string(), theme::TEXT_DIM),
    }
}

/// Where an agent is, in words that tell it apart: its project, or its terminal when the project
/// has several agents.
fn place_of(world: &World, card: &str, agents: &[AgentSeen]) -> String {
    let Some(c) = world.card(card) else { return String::new() };
    let project = world.project_of(c).map(|p| p.name.clone()).unwrap_or_default();
    let alone = agents.iter().filter(|a| Some(a.project.as_str()) == c.project.as_deref()).count() <= 1;
    if alone { project } else { format!("{project} › {}", world.told_apart(c)) }
}

/// The accessibility name of an agent's node.
pub fn agent_name(world: &World, a: &AgentSeen, graph: &Graph, agents: &[AgentSeen]) -> String {
    let doing = graph.action(&a.card).filter(|_| a.state == AgentState::Running).map(Action::words).or_else(|| a.prompt.clone()).unwrap_or_default();
    (t().activity_agent_a11y)(kind_name(a.kind), &place_of(world, &a.card, agents), state_word(a.state), &doing)
}

fn subagent_name(world: &World, kind: AgentKind, card: &str, name: &str, action: Option<&Action>, agents: &[AgentSeen]) -> String {
    (t().activity_subagent_a11y)(name, kind_name(kind), &place_of(world, card, agents), &action.map(Action::words).unwrap_or_default())
}

fn radius(key: &NodeKey) -> f32 {
    match key {
        NodeKey::Hub(_) => HUB_R,
        NodeKey::Agent(_) => AGENT_R,
        NodeKey::Subagent(..) => SUBAGENT_R,
        NodeKey::File(..) => FILE_R,
    }
}

/// The view in `ui`'s room: the graph, its legend, and the column when there is room for it.
pub fn show(ui: &mut Ui, world: &World, input: Input<'_>, layout: &mut Layout, laid_out: &mut Option<(u64, usize, Vec2)>) -> Output {
    let room = ui.max_rect();
    ui.painter().rect_filled(room, CornerRadius::ZERO, theme::BG);
    let with_column = room.width() >= COLUMN_W + GRAPH_MIN_W;
    let column = with_column.then(|| Rect::from_min_max(pos2(room.max.x - COLUMN_W, room.min.y), room.max));
    let left = Rect::from_min_max(room.min, pos2(column.map_or(room.max.x, |c| c.min.x), room.max.y));
    let legend_h = legend_height(ui, left.width() - 32.0, !input.usage.is_empty());
    let legend = Rect::from_min_max(pos2(left.min.x + 16.0, left.max.y - 16.0 - legend_h), pos2(left.max.x - 16.0, left.max.y - 16.0));
    let area = Rect::from_min_max(left.min, pos2(left.max.x, legend.min.y - 4.0));

    let mut out = Output::default();
    // Under the nodes: a click on nothing closes the details.
    if ui.interact(area, Id::unique("activity-room"), Sense::click()).clicked() && input.selected.is_some() {
        out.select = Some(None);
    }
    let scene = input.graph.scene(input.hubs, input.agents, input.now);
    place(&scene, layout, laid_out, input.graph.revision, area.size(), input.animate);
    let at = |k: &NodeKey| layout.pos(k).map(|p| area.min + p);
    out.hovered = nodes_ui(ui, world, &scene, &input, &at, &mut out);
    paint(ui, world, &scene, &input, &at, area, out.hovered.as_ref());
    legend_ui(ui, legend, !input.usage.is_empty());
    if let Some(column) = column {
        column_ui(ui, world, &input, column, &mut out);
    }
    if world.projects.is_empty() || input.agents.is_empty() {
        let center = area.center();
        ui.painter().text(pos2(center.x, area.max.y - 24.0), Align2::CENTER_BOTTOM, t().activity_no_agent, FontId::proportional(14.0), theme::TEXT_DIM);
    }
    out
}

/// Lays the nodes out: a step or two per frame while the view moves; at once, and only when the
/// graph changed, while it is still.
fn place(scene: &Scene, layout: &mut Layout, laid_out: &mut Option<(u64, usize, Vec2)>, revision: u64, size: Vec2, animate: bool) {
    let parent = |k: &NodeKey| scene.links.iter().find(|l| &l.to == k).map(|l| l.from.clone());
    let nodes: Vec<(NodeKey, Option<NodeKey>)> = scene.nodes.iter().map(|n| (n.key.clone(), parent(&n.key))).collect();
    layout.sync(&nodes, size);
    if animate {
        for _ in 0..STEPS_PER_FRAME {
            layout.step(&scene.links);
        }
        *laid_out = None;
    } else {
        let now = (revision, nodes.len(), size);
        if *laid_out != Some(now) {
            layout.settle(&scene.links, STILL_STEPS);
            *laid_out = Some(now);
        }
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
            NodeLook::Subagent { kind, name, action, .. } => {
                let card = n.key.card().unwrap_or_default();
                let label = subagent_name(world, *kind, card, name, action.as_ref(), input.agents);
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
            NodeLook::File { path } => ui.interact(rect, id, Sense::hover()).on_hover_text(path),
        };
        if resp.hovered() {
            hovered = Some(n.key.clone());
        }
        let Some(card) = n.key.card().filter(|_| matches!(n.key, NodeKey::Agent(_) | NodeKey::Subagent(..))) else { continue };
        if resp.double_clicked() {
            out.events.push(Event::GoToCard(card.to_string()));
        } else if resp.clicked() {
            out.select = Some(Some(NodeKey::Agent(card.to_string())));
        }
    }
    hovered
}

fn paint(ui: &Ui, world: &World, scene: &Scene, input: &Input<'_>, at: &dyn Fn(&NodeKey) -> Option<Pos2>, area: Rect, focus: Option<&NodeKey>) {
    let p = ui.painter().with_clip_rect(area);
    let near: Vec<NodeKey> = focus.map(|k| scene.neighborhood(k)).unwrap_or_default();
    let dim = |k: &NodeKey| if focus.is_none() || near.contains(k) { 1.0 } else { DIMMED };
    let t_now = input.now as f32;
    let breath = if input.animate { 0.5 + 0.5 * (t_now * 2.6).sin() } else { 1.0 };
    let selected = input.selected;
    let book = input.usage;
    let per_minute = |card: &str| book.agents.get(card).map_or(0, |a| a.requests.iter().filter(|(t, _)| input.now - t < super::graph::MINUTE).map(|(_, n)| *n).sum::<u64>());

    // Links first, under the nodes.
    for l in &scene.links {
        let (Some(a), Some(b)) = (at(&l.from), at(&l.to)) else { continue };
        let alpha = scene.node(&l.to).map_or(1.0, |n| n.alpha) * dim(&l.from).min(dim(&l.to));
        let (width, color) = match (&l.from, &l.to) {
            (NodeKey::Hub(_), NodeKey::Agent(card)) => {
                let tokens = per_minute(card);
                (1.2 + ((tokens as f32) / 20_000.0).sqrt().min(3.0), theme::IDLE)
            }
            (_, NodeKey::Subagent(..)) => (1.0, theme::RUNNING),
            _ => (0.8, theme::LINE),
        };
        p.line_segment([a, b], Stroke::new(width, color.gamma_multiply(0.55 * alpha)));
    }
    // Grains of the model requests, up the line from the project to its agent.
    if input.animate {
        for l in &scene.links {
            let (NodeKey::Hub(_), NodeKey::Agent(card)) = (&l.from, &l.to) else { continue };
            let (Some(a), Some(b)) = (at(&l.from), at(&l.to)) else { continue };
            for (time, _) in book.agents.get(card).map(|u| u.requests.as_slice()).unwrap_or_default() {
                let along = ((input.now - time) / GRAIN_LIFE) as f32;
                if (0.0..1.0).contains(&along) {
                    p.circle_filled(a.lerp(b, along), 1.6, theme::TEXT_DIM.gamma_multiply(dim(&l.to) * (1.0 - along)));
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
        let named = focus.is_some() && near.contains(&n.key);
        node_ui(&p, world, n, c, n.alpha * dim(&n.key), breath, selected == Some(&n.key), named, input);
    }

    // What moves.
    if input.animate {
        for (m, along) in &scene.motions {
            match m {
                Motion::Spark { from, to } | Motion::Return { from, to } | Motion::Prompt { from, to } => {
                    let (Some(a), Some(b)) = (at(from), at(to)) else { continue };
                    let color = if matches!(m, Motion::Prompt { .. }) { theme::TEXT } else { theme::RUNNING };
                    let k = dim(from).min(dim(to));
                    let head = a.lerp(b, *along);
                    let tail = a.lerp(b, (along - 0.18).max(0.0));
                    p.line_segment([tail, head], Stroke::new(1.5, additive(color, 0.6 * k)));
                    glow(&p, head, 8.0, color, 0.8 * k);
                    p.circle_filled(head, 1.8, theme::TEXT.gamma_multiply(k));
                }
                Motion::Ring { at: node } => {
                    let Some(c) = at(node) else { continue };
                    let r = radius(node) + 4.0 + along * 18.0;
                    p.circle_stroke(c, r, Stroke::new(1.5, additive(theme::RUNNING, (1.0 - along) * 0.8 * dim(node))));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn node_ui(p: &egui::Painter, world: &World, n: &SceneNode, c: Pos2, k: f32, breath: f32, selected: bool, named: bool, input: &Input<'_>) {
    let mono = |size: f32| FontId::monospace(size);
    match &n.look {
        NodeLook::Hub { name } => {
            p.circle(c, HUB_R, theme::SURFACE_HI.gamma_multiply(k.max(0.5)), Stroke::new(1.0, theme::LINE.gamma_multiply(k)));
            p.text(c + vec2(0.0, HUB_R + 4.0), Align2::CENTER_TOP, name, FontId::new(14.0, fonts::strong()), theme::TEXT.gamma_multiply(k));
            let project = match &n.key {
                NodeKey::Hub(p) => p.as_str(),
                _ => "",
            };
            let cost = (!input.usage.is_empty())
                .then(|| input.usage.agents.iter().filter(|(card, _)| world.card(card).and_then(|c| c.project.as_deref()) == Some(project)).fold(stats::Usage::default(), |s, (_, u)| s.plus(u.today)))
                .and_then(|u| u.cost);
            if let Some(cost) = cost {
                p.text(c + vec2(0.0, HUB_R + 22.0), Align2::CENTER_TOP, (t().activity_cost)(cost), mono(12.0), theme::TEXT_DIM.gamma_multiply(k));
            }
        }
        NodeLook::Agent { kind, state, action, .. } => {
            let stroke_w = 1.6;
            match state {
                AgentState::Running | AgentState::Background => agent_shape(p, *kind, c, AGENT_R, Some(theme::RUNNING.gamma_multiply(k)), Stroke::NONE),
                AgentState::Waiting { question } => {
                    agent_shape(p, *kind, c, AGENT_R, Some(theme::WAITING.gamma_multiply(k)), Stroke::NONE);
                    // A wait breathes.
                    p.circle_stroke(c, AGENT_R + 5.0 + 2.0 * breath, Stroke::new(1.5, theme::WAITING.gamma_multiply(k * (0.35 + 0.65 * breath))));
                    if *question {
                        p.text(c, Align2::CENTER_CENTER, "?", FontId::new(13.0, fonts::strong()), theme::ON_ACCENT.gamma_multiply(k));
                    }
                }
                // Idle: hollow.
                AgentState::Idle => agent_shape(p, *kind, c, AGENT_R, Some(theme::BG.gamma_multiply(k)), Stroke::new(stroke_w, theme::IDLE.gamma_multiply(k))),
            }
            if selected {
                p.circle_stroke(c, AGENT_R + 10.0, Stroke::new(2.0, theme::FOCUS));
            }
            let (text, color) = agent_label(*state, action.as_ref());
            p.text(c + vec2(AGENT_R + 9.0, 0.0), Align2::LEFT_CENTER, text, mono(12.0), color.gamma_multiply(k));
        }
        NodeLook::Subagent { kind, name, running, action } => {
            if *running {
                agent_shape(p, *kind, c, SUBAGENT_R, Some(theme::RUNNING.gamma_multiply(k)), Stroke::NONE);
            } else {
                agent_shape(p, *kind, c, SUBAGENT_R, Some(theme::BG.gamma_multiply(k)), Stroke::new(1.2, theme::RUNNING.gamma_multiply(k)));
            }
            let text = match action {
                Some(a) => format!("{name} · {}", a.words()),
                None => name.clone(),
            };
            p.text(c + vec2(SUBAGENT_R + 6.0, 0.0), Align2::LEFT_CENTER, text, mono(11.0), theme::TEXT_DIM.gamma_multiply(k));
        }
        NodeLook::File { path } => {
            p.circle_filled(c, FILE_R, theme::TEXT_DIM.gamma_multiply(k * (0.55 + 0.45 * n.glow)));
            // Named while it glows, or while what it is linked to is hovered.
            if n.glow > 0.05 || named {
                let shown = widgets::elide_start(path, 28);
                p.text(c + vec2(FILE_R + 5.0, 0.0), Align2::LEFT_CENTER, shown, mono(11.0), theme::TEXT_DIM.gamma_multiply(k * if named { 1.0 } else { 0.5 + 0.5 * n.glow }));
            }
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
                    p.text(c, Align2::CENTER_CENTER, "?", FontId::new(9.0, fonts::strong()), theme::ON_ACCENT);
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
            today_ui(ui, &today);
            ui.add_space(6.0);
            ui.separator();
        }
        let selected = input.selected.and_then(|k| k.card()).and_then(|card| input.agents.iter().find(|a| a.card == card));
        match selected {
            Some(a) => selected_ui(ui, world, a, input, out),
            None => by_project_ui(ui, world, input),
        }
    });
}

fn today_ui(ui: &mut Ui, today: &stats::Today) {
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
    egui::Sides::new().show(
        ui,
        |ui| ui.label(RichText::new((t().activity_tokens_rate)(&(t().activity_compact)(today.tokens_per_minute))).small().color(theme::TEXT)),
        |ui| {
            if let Some(rate) = stats::cost_per_hour(today) {
                ui.label(RichText::new((t().activity_cost_rate)(&(t().activity_cost)(rate))).small().color(theme::TEXT));
            }
        },
    );
    ui.horizontal_wrapped(|ui| {
        for (kind, u) in &today.by_kind {
            let value = u.cost.map_or_else(|| (t().activity_compact)(u.tokens()), |c| (t().activity_cost)(c));
            ui.label(RichText::new(format!("{} {value}", kind_name(*kind))).small().color(theme::TEXT_DIM));
        }
    });
}

fn by_project_ui(ui: &mut Ui, world: &World, input: &Input<'_>) {
    let rows = stats::by_project(input.hubs, input.agents, |c| input.graph.tool_calls_per_minute_of(c, input.now), input.usage, |c| world.card(c).and_then(|c| c.project.clone()));
    heading(ui, t().activity_by_project);
    let top = rows.iter().map(|r| r.usage.map_or(r.tool_calls_per_minute as f64, |u| u.tokens() as f64)).fold(0.0, f64::max);
    for r in &rows {
        ui.horizontal(|ui| {
            ui.label(widgets::strong(&r.name, 13.0).color(theme::TEXT));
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
    let hint = if input.agents.is_empty() { t().activity_no_agent } else { t().activity_pick_agent };
    ui.add(Label::new(RichText::new(hint).small().color(theme::TEXT_DIM)).wrap());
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
    let title = a.prompt.clone().or_else(|| card.map(|c| c.title())).unwrap_or_default();
    ui.add(Label::new(widgets::strong(title, 16.0).color(theme::TEXT)).wrap());
    let project = world.project(&a.project).map(|p| p.name.clone()).unwrap_or_default();
    ui.label(RichText::new(project).small().color(theme::TEXT_DIM));
    egui::Sides::new().show(
        ui,
        |ui| widgets::atom_label(ui, widgets::status_atom(Some(a.state.status())), RichText::new(state_word(a.state)).color(theme::TEXT)),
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
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, theme::RUNNING);
                ui.label(widgets::strong(&s.kind, 12.0).color(theme::TEXT));
                if let Some(action) = &s.action {
                    ui.label(RichText::new(action.words()).monospace().small().color(theme::TEXT_DIM));
                }
                let cost = usage.and_then(|u| u.subagents.get(&s.id)).and_then(|u| u.cost);
                if let Some(cost) = cost {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new((t().activity_cost)(cost)).small().color(theme::TEXT)));
                }
            });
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

/// The status bar's figures while the view is open: agents at work, subagents, waits, tool calls
/// and tokens per minute; the last event on the right.
pub fn status_ui(ui: &mut Ui, world: &World, graph: &Graph, usage: &UsageBook, agents: &[AgentSeen], now: f64, rect: Rect) {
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
    part(None, (t().activity_subagents_count)(f.subagents), theme::TEXT, &mut x);
    part(Some(TermStatus::WaitingInput), (t().activity_waiting_count)(f.waiting), theme::TEXT, &mut x);
    part(None, (t().activity_calls_rate)(f.tool_calls_per_minute), theme::TEXT, &mut x);
    if let Some(tokens) = f.tokens_per_minute {
        part(None, (t().activity_tokens_rate)(&(t().activity_compact)(tokens)), theme::TEXT, &mut x);
    }
    if let Some(last) = graph.last_event() {
        let project = world.card(&last.card).and_then(|c| world.project_of(c)).map(|p| p.name.clone()).unwrap_or_default();
        let text = format!("{project} › {}", last.action.words());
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
        let edit = Action { tool: "Edit".into(), target: super::super::graph::Target::File("src/pdf.rs".into()) };
        assert_eq!(agent_label(AgentState::Running, Some(&edit)), ("Edit pdf.rs".into(), theme::TEXT));
        assert_eq!(agent_label(AgentState::Waiting { question: true }, Some(&edit)).1, theme::WAITING, "amber: waiting, and nothing else");
        assert_eq!(agent_label(AgentState::Idle, None).1, theme::TEXT_DIM);
        assert_eq!(agent_label(AgentState::Background, None).0, "in background");
        i18n::set(Lang::Fr);
        assert_eq!(agent_label(AgentState::Waiting { question: false }, None).0, "Tour fini, à vous");
        assert_eq!(state_word(AgentState::Running), "au travail");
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
