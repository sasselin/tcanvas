//! What the activity view shows, as data: the projects' coding agents (read from the `World`, the
//! one source of their statuses), what they did (`ActivityInput`, in the order it happened) and what
//! it leaves on screen for a while (subagents, files, sparks). Pure: no egui, no clock of its own.
//!
//! A subagent stays while it runs, then fades out (`SUBAGENT_FADE`). A file an agent touches glows,
//! dims, then fades out (`FILE_LIFE`); at most `MAX_FILES` are kept, the most recently touched.

use std::collections::{BTreeMap, VecDeque};

use protocol::{TermStatus, WaitingFor};

use crate::shell::world::{Card, CardId, ProjectId, World};

/// Seconds a subagent stays once it stopped, fading out.
pub const SUBAGENT_FADE: f64 = 6.0;
/// Seconds a file stays after its last touch (it fades out over the last `FILE_FADE`).
pub const FILE_LIFE: f64 = 120.0;
pub const FILE_FADE: f64 = 20.0;
/// Seconds a touched file glows.
pub const FILE_GLOW: f64 = 4.0;
/// Files kept at most, over every agent.
pub const MAX_FILES: usize = 40;
/// Lifetimes of what moves: a spark to a file, a ring around an agent, a result going back to its
/// parent, a prompt going to its agent.
pub const SPARK_LIFE: f64 = 0.9;
pub const RING_LIFE: f64 = 1.2;
pub const RETURN_LIFE: f64 = 1.2;
pub const PROMPT_LIFE: f64 = 1.2;
/// Tool calls counted per minute over this window.
pub const MINUTE: f64 = 60.0;

/// A coding agent, told apart by its shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentKind {
    ClaudeCode,
    Codex,
    Gemini,
    /// Any other coding agent (Copilot CLI, Qwen Code...).
    Other,
}

impl AgentKind {
    pub const ALL: [AgentKind; 4] = [AgentKind::ClaudeCode, AgentKind::Codex, AgentKind::Gemini, AgentKind::Other];

    /// The coding agent a command line runs, `None` when it runs none.
    pub fn of_command(command: &str) -> Option<AgentKind> {
        if !protocol::coding_agent::is_coding_agent(command) {
            return None;
        }
        let names = command.split_whitespace().take(3).map(|arg| arg.rsplit('/').next().unwrap_or(arg)).map(|n| n.split_once('.').map_or(n, |(stem, _)| stem));
        let kind = names
            .filter_map(|n| match n {
                "claude" => Some(AgentKind::ClaudeCode),
                "codex" => Some(AgentKind::Codex),
                "gemini" => Some(AgentKind::Gemini),
                _ => None,
            })
            .next();
        Some(kind.unwrap_or(AgentKind::Other))
    }
}

/// What a tool call touched, as the agent's journal tells it (short, never a file's content).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    None,
    /// A file, relative to the session's folder.
    File(String),
    /// The first line of a command, cut.
    Command(String),
    /// A search pattern.
    Search(String),
    /// A web address's host.
    Web(String),
}

/// What the view is told, in the order it happened. The agent's activity journal fills it
/// (`AgentEvent::Activity`); statuses never come this way: they are the `World`'s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityInput {
    /// The card's pane runs this coding agent (its hooks said so): shown even when its command line
    /// does not tell.
    Agent { card: CardId, kind: AgentKind },
    /// The user submitted a prompt to the card's agent.
    Prompt { card: CardId },
    /// A tool call of the card's agent, or of one of its subagents (`subagent`: its id).
    Tool { card: CardId, subagent: Option<String>, tool: String, target: Target },
    /// The card's agent started a subagent (`kind`: its type, `Explore`, `general-purpose`...).
    SubagentStarted { card: CardId, id: String, kind: String },
    /// That subagent is over: its result goes back to its parent.
    SubagentStopped { card: CardId, id: String },
}

/// A tool call, as shown next to its agent: `Edit pdf.rs`, `Bash cargo test`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub tool: String,
    pub target: Target,
}

/// Characters of a target shown next to a node.
const TARGET_CHARS: usize = 32;

impl Action {
    /// The tool and its target in a few words (a file by its name only).
    pub fn words(&self) -> String {
        let target = match &self.target {
            Target::None => return self.tool.clone(),
            Target::File(path) => path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string(),
            Target::Command(c) | Target::Web(c) => c.clone(),
            Target::Search(s) => format!("\"{s}\""),
        };
        let target: String = target.chars().filter(|c| !c.is_control()).collect();
        let target = if target.chars().count() > TARGET_CHARS { format!("{}…", target.chars().take(TARGET_CHARS - 1).collect::<String>()) } else { target };
        format!("{} {target}", self.tool)
    }
}

/// Where an agent is, as everywhere else in the app (`Card::status`, `wait_seen`, `in_background`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    Running,
    /// Its turn is over, its background work runs.
    Background,
    /// It waits for the user: for a message, or for an answer (`question`: a permission, a choice,
    /// anything unknown).
    Waiting {
        question: bool,
    },
    /// Nothing to do, or a wait the user already looked at.
    Idle,
}

impl AgentState {
    /// The state of a card's agent; `None` when its terminal ended.
    pub fn of(card: &Card) -> Option<AgentState> {
        if card.in_background() {
            return Some(AgentState::Background);
        }
        let question = card.info.as_ref().is_none_or(|i| i.waiting_for != Some(WaitingFor::Message));
        match card.status() {
            Some(TermStatus::Running) => Some(AgentState::Running),
            Some(TermStatus::WaitingInput) => Some(AgentState::Waiting { question }),
            None | Some(TermStatus::Idle) => Some(AgentState::Idle),
            Some(TermStatus::Exited(_) | TermStatus::Dead) => None,
        }
    }

    pub fn running(self) -> bool {
        matches!(self, AgentState::Running | AgentState::Background)
    }

    pub fn waiting(self) -> bool {
        matches!(self, AgentState::Waiting { .. })
    }

    /// The `TermStatus` its mark is drawn with elsewhere.
    pub fn status(self) -> TermStatus {
        match self {
            AgentState::Running | AgentState::Background => TermStatus::Running,
            AgentState::Waiting { .. } => TermStatus::WaitingInput,
            AgentState::Idle => TermStatus::Idle,
        }
    }
}

/// A coding agent of a card, as the `World` shows it now.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentSeen {
    pub card: CardId,
    pub project: ProjectId,
    pub kind: AgentKind,
    pub state: AgentState,
    /// The last prompt the user submitted to it, if its hooks said.
    pub prompt: Option<String>,
}

/// A project, as a hub.
#[derive(Clone, Debug, PartialEq)]
pub struct HubSeen {
    pub project: ProjectId,
    pub name: String,
}

/// Every project, in the rail's order.
pub fn hubs_of(world: &World) -> Vec<HubSeen> {
    world.projects.iter().map(|p| HubSeen { project: p.id.clone(), name: p.name.clone() }).collect()
}

/// The cards that run a coding agent: told by their command line, or by their hooks (`told`).
pub fn agents_of(world: &World, told: &BTreeMap<CardId, AgentKind>) -> Vec<AgentSeen> {
    world
        .cards
        .iter()
        .filter_map(|c| {
            let project = c.project.clone()?;
            let by_command = c.info.as_ref().and_then(|i| i.command.as_deref()).and_then(AgentKind::of_command);
            // Told by its hooks, while a command runs in the foreground (back to the shell: gone).
            let by_hooks = told.get(&c.id).copied().filter(|_| c.info.as_ref().is_some_and(|i| i.command.is_some()));
            let kind = by_command.or(by_hooks)?;
            let state = AgentState::of(c)?;
            Some(AgentSeen { card: c.id.clone(), project, kind, state, prompt: c.info.as_ref().and_then(|i| i.last_prompt.clone()) })
        })
        .collect()
}

/// A node of the graph.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeKey {
    Hub(ProjectId),
    Agent(CardId),
    /// A subagent of the card's agent, by its id.
    Subagent(CardId, String),
    /// A file the card's agent (or one of its subagents) touched, by its path.
    File(CardId, String),
}

impl NodeKey {
    /// The card whose agent it is about (`None` for a hub).
    pub fn card(&self) -> Option<&str> {
        match self {
            NodeKey::Hub(_) => None,
            NodeKey::Agent(c) | NodeKey::Subagent(c, _) | NodeKey::File(c, _) => Some(c),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct AgentTrack {
    action: Option<Action>,
    tool_calls: u32,
}

#[derive(Clone, Debug)]
pub struct Subagent {
    pub card: CardId,
    pub id: String,
    pub kind: String,
    pub started: f64,
    pub stopped: Option<f64>,
    pub action: Option<Action>,
    pub tool_calls: u32,
}

#[derive(Clone, Debug)]
struct FileStar {
    card: CardId,
    path: String,
    /// Who touched it last: the agent, or one of its subagents.
    by: Option<String>,
    touched: f64,
}

/// Something that moves for a moment.
#[derive(Clone, Debug, PartialEq)]
pub enum Motion {
    /// A tool call, from its agent to the file it touched.
    Spark { from: NodeKey, to: NodeKey },
    /// A tool call without a file (a command, a search, a web fetch): around its agent.
    Ring { at: NodeKey },
    /// A finished subagent's result, back to its parent.
    Return { from: NodeKey, to: NodeKey },
    /// A prompt, from the project to its agent.
    Prompt { from: NodeKey, to: NodeKey },
}

impl Motion {
    fn life(&self) -> f64 {
        match self {
            Motion::Spark { .. } => SPARK_LIFE,
            Motion::Ring { .. } => RING_LIFE,
            Motion::Return { .. } => RETURN_LIFE,
            Motion::Prompt { .. } => PROMPT_LIFE,
        }
    }
}

/// The last thing that happened, for the status bar.
#[derive(Clone, Debug, PartialEq)]
pub struct LastEvent {
    pub card: CardId,
    pub action: Action,
}

/// What the view learned of the agents' activity.
#[derive(Clone, Debug, Default)]
pub struct Graph {
    told: BTreeMap<CardId, AgentKind>,
    agents: BTreeMap<CardId, AgentTrack>,
    subagents: Vec<Subagent>,
    files: Vec<FileStar>,
    motions: Vec<(Motion, f64)>,
    tool_times: VecDeque<(f64, CardId)>,
    last: Option<LastEvent>,
    /// Goes up whenever what the graph holds changes (a node comes or goes): a still view lays the
    /// graph out again then.
    pub revision: u64,
}

/// What kind of node it is, and how it looks.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeLook {
    Hub { name: String },
    Agent { kind: AgentKind, state: AgentState, action: Option<Action>, prompt: Option<String> },
    Subagent { kind: AgentKind, name: String, running: bool, action: Option<Action> },
    File { path: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneNode {
    pub key: NodeKey,
    pub look: NodeLook,
    /// 0 gone, 1 fully there (a stopped subagent and an old file fade out).
    pub alpha: f32,
    /// 0 to 1: just touched (a file), at work (an agent).
    pub glow: f32,
}

/// A line between two nodes; `rest` is the length it pulls them to.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLink {
    pub from: NodeKey,
    pub to: NodeKey,
    pub rest: f32,
}

/// What to draw now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub nodes: Vec<SceneNode>,
    pub links: Vec<SceneLink>,
    /// Each with how far along it is (0 to 1).
    pub motions: Vec<(Motion, f32)>,
}

impl Scene {
    pub fn node(&self, key: &NodeKey) -> Option<&SceneNode> {
        self.nodes.iter().find(|n| &n.key == key)
    }

    /// The node and the nodes it is linked to.
    pub fn neighborhood(&self, key: &NodeKey) -> Vec<NodeKey> {
        let mut out = vec![key.clone()];
        for l in &self.links {
            if &l.from == key {
                out.push(l.to.clone());
            } else if &l.to == key {
                out.push(l.from.clone());
            }
        }
        out
    }
}

/// Rest lengths of the links.
pub const HUB_TO_AGENT: f32 = 110.0;
pub const AGENT_TO_SUBAGENT: f32 = 70.0;
pub const TO_FILE: f32 = 64.0;

impl Graph {
    /// The kinds the hooks told, by card.
    pub fn told(&self) -> &BTreeMap<CardId, AgentKind> {
        &self.told
    }

    /// Takes what happened, at `now` (seconds, any monotonic clock).
    pub fn apply(&mut self, input: ActivityInput, now: f64) {
        match input {
            ActivityInput::Agent { card, kind } => {
                if self.told.insert(card, kind) != Some(kind) {
                    self.revision += 1;
                }
            }
            ActivityInput::Prompt { card } => {
                // A new task: what the agent did before is over.
                self.agents.entry(card.clone()).or_default().action = None;
                self.motions.push((Motion::Prompt { from: NodeKey::Hub(String::new()), to: NodeKey::Agent(card) }, now));
            }
            ActivityInput::Tool { card, subagent, tool, target } => {
                let action = Action { tool, target: target.clone() };
                let track = self.agents.entry(card.clone()).or_default();
                track.tool_calls += 1;
                let from = match subagent.as_deref().and_then(|id| self.subagents.iter_mut().find(|s| s.card == card && s.id == id && s.stopped.is_none())) {
                    Some(s) => {
                        s.action = Some(action.clone());
                        s.tool_calls += 1;
                        NodeKey::Subagent(card.clone(), s.id.clone())
                    }
                    // Without its subagent (unknown, or over): on its parent.
                    None => {
                        track.action = Some(action.clone());
                        NodeKey::Agent(card.clone())
                    }
                };
                let by = match &from {
                    NodeKey::Subagent(_, id) => Some(id.clone()),
                    _ => None,
                };
                match target {
                    Target::File(path) if !path.is_empty() => {
                        let to = NodeKey::File(card.clone(), path.clone());
                        match self.files.iter_mut().find(|f| f.card == card && f.path == path) {
                            Some(f) => {
                                f.touched = now;
                                if f.by != by {
                                    f.by = by;
                                    self.revision += 1;
                                }
                            }
                            None => {
                                self.files.push(FileStar { card: card.clone(), path, by, touched: now });
                                self.revision += 1;
                            }
                        }
                        self.motions.push((Motion::Spark { from, to }, now));
                    }
                    _ => self.motions.push((Motion::Ring { at: from }, now)),
                }
                self.tool_times.push_back((now, card.clone()));
                self.last = Some(LastEvent { card, action });
                self.cap_files();
            }
            ActivityInput::SubagentStarted { card, id, kind } => {
                // The same id again: started anew.
                self.subagents.retain(|s| !(s.card == card && s.id == id));
                self.subagents.push(Subagent { card, id, kind, started: now, stopped: None, action: None, tool_calls: 0 });
                self.revision += 1;
            }
            ActivityInput::SubagentStopped { card, id } => {
                if let Some(s) = self.subagents.iter_mut().find(|s| s.card == card && s.id == id && s.stopped.is_none()) {
                    s.stopped = Some(now);
                    self.motions.push((Motion::Return { from: NodeKey::Subagent(card.clone(), id), to: NodeKey::Agent(card) }, now));
                }
            }
        }
    }

    /// Keeps the `MAX_FILES` most recently touched files.
    fn cap_files(&mut self) {
        if self.files.len() > MAX_FILES {
            self.files.sort_by(|a, b| b.touched.total_cmp(&a.touched));
            self.files.truncate(MAX_FILES);
            self.revision += 1;
        }
    }

    /// Forgets what is over at `now`, and the cards that are gone (`alive`).
    pub fn prune(&mut self, now: f64, alive: impl Fn(&str) -> bool) {
        let before = (self.subagents.len(), self.files.len(), self.told.len());
        self.subagents.retain(|s| alive(&s.card) && s.stopped.is_none_or(|at| now - at < SUBAGENT_FADE));
        self.files.retain(|f| alive(&f.card) && now - f.touched < FILE_LIFE);
        self.agents.retain(|c, _| alive(c));
        self.told.retain(|c, _| alive(c));
        self.motions.retain(|(m, born)| now - born < m.life());
        self.tool_times.retain(|(_, c)| alive(c));
        while self.tool_times.front().is_some_and(|(t, _)| now - t >= MINUTE) {
            self.tool_times.pop_front();
        }
        if self.last.as_ref().is_some_and(|l| !alive(&l.card)) {
            self.last = None;
        }
        if before != (self.subagents.len(), self.files.len(), self.told.len()) {
            self.revision += 1;
        }
    }

    /// Tool calls over the last minute.
    pub fn tool_calls_per_minute(&self, now: f64) -> usize {
        self.tool_times.iter().filter(|(t, _)| now - t < MINUTE).count()
    }

    /// Tool calls of a card's agent over the last minute.
    pub fn tool_calls_per_minute_of(&self, card: &str, now: f64) -> usize {
        self.tool_times.iter().filter(|(t, c)| c == card && now - t < MINUTE).count()
    }

    pub fn last_event(&self) -> Option<&LastEvent> {
        self.last.as_ref()
    }

    /// The tool calls seen of a card's agent (its subagents' included).
    pub fn tool_calls(&self, card: &str) -> u32 {
        self.agents.get(card).map_or(0, |a| a.tool_calls)
    }

    /// What a card's agent does now (its last tool call since its prompt).
    pub fn action(&self, card: &str) -> Option<&Action> {
        self.agents.get(card).and_then(|a| a.action.as_ref())
    }

    /// The subagents of a card's agent that run, in the order they started.
    pub fn live_subagents<'a>(&'a self, card: &'a str) -> impl Iterator<Item = &'a Subagent> + 'a {
        self.subagents.iter().filter(move |s| s.card == card && s.stopped.is_none())
    }

    /// Every subagent that runs.
    pub fn running_subagents(&self) -> usize {
        self.subagents.iter().filter(|s| s.stopped.is_none()).count()
    }

    pub fn files(&self) -> usize {
        self.files.len()
    }

    /// What to draw at `now`, for these hubs and agents: a hub per project, its agents on it, their
    /// subagents and files on them. What belongs to no agent shown is left out.
    pub fn scene(&self, hubs: &[HubSeen], agents: &[AgentSeen], now: f64) -> Scene {
        let mut scene = Scene::default();
        for h in hubs {
            scene.nodes.push(SceneNode { key: NodeKey::Hub(h.project.clone()), look: NodeLook::Hub { name: h.name.clone() }, alpha: 1.0, glow: 0.0 });
        }
        for a in agents.iter().filter(|a| hubs.iter().any(|h| h.project == a.project)) {
            let key = NodeKey::Agent(a.card.clone());
            let action = self.action(&a.card).cloned().filter(|_| a.state == AgentState::Running);
            let glow = if a.state.running() { 1.0 } else { 0.0 };
            scene.nodes.push(SceneNode { key: key.clone(), look: NodeLook::Agent { kind: a.kind, state: a.state, action, prompt: a.prompt.clone() }, alpha: 1.0, glow });
            scene.links.push(SceneLink { from: NodeKey::Hub(a.project.clone()), to: key, rest: HUB_TO_AGENT });
        }
        let shown = |card: &str| agents.iter().find(|a| a.card == card && hubs.iter().any(|h| h.project == a.project));
        for s in &self.subagents {
            let Some(parent) = shown(&s.card) else { continue };
            let alpha = s.stopped.map_or(1.0, |at| (1.0 - (now - at) / SUBAGENT_FADE).clamp(0.0, 1.0)) as f32;
            if alpha <= 0.0 {
                continue;
            }
            let key = NodeKey::Subagent(s.card.clone(), s.id.clone());
            let running = s.stopped.is_none();
            let look = NodeLook::Subagent { kind: parent.kind, name: s.kind.clone(), running, action: s.action.clone().filter(|_| running) };
            scene.nodes.push(SceneNode { key: key.clone(), look, alpha, glow: if running { 0.6 } else { 0.0 } });
            scene.links.push(SceneLink { from: NodeKey::Agent(s.card.clone()), to: key, rest: AGENT_TO_SUBAGENT });
        }
        for f in &self.files {
            if shown(&f.card).is_none() {
                continue;
            }
            let age = now - f.touched;
            let alpha = file_alpha(age);
            if alpha <= 0.0 {
                continue;
            }
            let key = NodeKey::File(f.card.clone(), f.path.clone());
            // On whoever touched it last, while that one is on screen.
            let by = f.by.as_ref().map(|id| NodeKey::Subagent(f.card.clone(), id.clone())).filter(|k| scene.node(k).is_some()).unwrap_or(NodeKey::Agent(f.card.clone()));
            scene.nodes.push(SceneNode { key: key.clone(), look: NodeLook::File { path: f.path.clone() }, alpha, glow: file_glow(age) });
            scene.links.push(SceneLink { from: by, to: key, rest: TO_FILE });
        }
        for (m, born) in &self.motions {
            let m = match m {
                // The prompt comes from its agent's project.
                Motion::Prompt { to, .. } => match to.card().and_then(shown) {
                    Some(a) => Motion::Prompt { from: NodeKey::Hub(a.project.clone()), to: to.clone() },
                    None => continue,
                },
                m => m.clone(),
            };
            let ends_shown = match &m {
                Motion::Spark { from, to } | Motion::Return { from, to } | Motion::Prompt { from, to } => scene.node(from).is_some() && scene.node(to).is_some(),
                Motion::Ring { at } => scene.node(at).is_some(),
            };
            let along = ((now - born) / m.life()).clamp(0.0, 1.0) as f32;
            if ends_shown && along < 1.0 {
                scene.motions.push((m, along));
            }
        }
        scene
    }
}

/// How bright a file is, `age` seconds after its last touch: there, then fading out at the end of
/// its life.
pub fn file_alpha(age: f64) -> f32 {
    let left = FILE_LIFE - age.max(0.0);
    (left / FILE_FADE).clamp(0.0, 1.0) as f32
}

/// How much a file glows, `age` seconds after its last touch.
pub fn file_glow(age: f64) -> f32 {
    (1.0 - age.max(0.0) / FILE_GLOW).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(card: &str, project: &str) -> AgentSeen {
        AgentSeen { card: card.into(), project: project.into(), kind: AgentKind::ClaudeCode, state: AgentState::Running, prompt: None }
    }

    fn hub(project: &str) -> HubSeen {
        HubSeen { project: project.into(), name: project.into() }
    }

    fn tool(card: &str, subagent: Option<&str>, path: &str) -> ActivityInput {
        ActivityInput::Tool { card: card.into(), subagent: subagent.map(String::from), tool: "Edit".into(), target: Target::File(path.into()) }
    }

    fn started(card: &str, id: &str) -> ActivityInput {
        ActivityInput::SubagentStarted { card: card.into(), id: id.into(), kind: "Explore".into() }
    }

    fn linked(scene: &Scene, from: &NodeKey, to: &NodeKey) -> bool {
        scene.links.iter().any(|l| &l.from == from && &l.to == to)
    }

    #[test]
    fn agent_kinds_come_from_the_command_line() {
        assert_eq!(AgentKind::of_command("claude --resume"), Some(AgentKind::ClaudeCode));
        assert_eq!(AgentKind::of_command("node /usr/lib/node_modules/@openai/codex/bin/codex.js"), Some(AgentKind::Codex));
        assert_eq!(AgentKind::of_command("/home/me/.local/bin/gemini"), Some(AgentKind::Gemini));
        assert_eq!(AgentKind::of_command("qwen"), Some(AgentKind::Other));
        assert_eq!(AgentKind::of_command("vim notes.md"), None);
    }

    #[test]
    fn actions_read_in_a_few_words() {
        let a = |tool: &str, target| Action { tool: tool.into(), target };
        assert_eq!(a("Edit", Target::File("src/invoice/pdf.rs".into())).words(), "Edit pdf.rs");
        assert_eq!(a("Bash", Target::Command("cargo test".into())).words(), "Bash cargo test");
        assert_eq!(a("Grep", Target::Search("checkout".into())).words(), "Grep \"checkout\"");
        assert_eq!(a("TodoWrite", Target::None).words(), "TodoWrite");
        let long = a("Bash", Target::Command("x".repeat(80))).words();
        assert_eq!(long.chars().count(), "Bash ".len() + TARGET_CHARS, "cut: {long}");
        assert_eq!(a("Bash", Target::Command("a\u{1b}[2Jb".into())).words(), "Bash a[2Jb", "no control character");
    }

    #[test]
    fn hubs_hold_their_agents() {
        let g = Graph::default();
        let s = g.scene(&[hub("api"), hub("web")], &[agent("c1", "api"), agent("c2", "web"), agent("c3", "gone")], 0.0);
        assert!(linked(&s, &NodeKey::Hub("api".into()), &NodeKey::Agent("c1".into())));
        assert!(linked(&s, &NodeKey::Hub("web".into()), &NodeKey::Agent("c2".into())));
        assert!(s.node(&NodeKey::Agent("c3".into())).is_none(), "no hub: not shown");
        assert_eq!(s.nodes.len(), 4);
    }

    #[test]
    fn a_subagent_hangs_on_its_parent_and_fades_after_it_stops() {
        let mut g = Graph::default();
        let (hubs, agents) = ([hub("api")], [agent("c1", "api")]);
        g.apply(started("c1", "a7"), 0.0);
        g.apply(tool("c1", Some("a7"), "src/money.rs"), 1.0);
        let key = NodeKey::Subagent("c1".into(), "a7".into());
        let s = g.scene(&hubs, &agents, 1.0);
        assert!(linked(&s, &NodeKey::Agent("c1".into()), &key), "on its parent");
        assert!(linked(&s, &key, &NodeKey::File("c1".into(), "src/money.rs".into())), "its file on it");
        assert_eq!(g.running_subagents(), 1);
        assert_eq!(g.tool_calls("c1"), 1, "counted for its agent");
        assert_eq!(g.action("c1"), None, "the parent does not do what its subagent does");

        g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: "a7".into() }, 2.0);
        assert_eq!(g.running_subagents(), 0);
        let s = g.scene(&hubs, &agents, 2.0 + SUBAGENT_FADE / 2.0);
        let node = s.node(&key).expect("still there, fading");
        assert!(node.alpha > 0.0 && node.alpha < 1.0, "{}", node.alpha);
        assert!(s.motions.is_empty(), "its result arrived long ago");
        let s = g.scene(&hubs, &agents, 2.1);
        assert!(s.motions.iter().any(|(m, _)| matches!(m, Motion::Return { from, .. } if *from == key)), "its result goes back");
        g.prune(2.0 + SUBAGENT_FADE, |_| true);
        let s = g.scene(&hubs, &agents, 2.0 + SUBAGENT_FADE);
        assert!(s.node(&key).is_none(), "faded out");
        assert!(s.node(&NodeKey::File("c1".into(), "src/money.rs".into())).is_some(), "its file stays, on the parent now");
        assert!(linked(&s, &NodeKey::Agent("c1".into()), &NodeKey::File("c1".into(), "src/money.rs".into())));
    }

    #[test]
    fn a_tool_call_of_an_unknown_subagent_is_drawn_on_its_parent() {
        let mut g = Graph::default();
        g.apply(tool("c1", Some("unknown"), "a.rs"), 0.0);
        assert_eq!(g.action("c1").map(Action::words).as_deref(), Some("Edit a.rs"));
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 0.1);
        assert!(s.motions.iter().any(|(m, _)| matches!(m, Motion::Spark { from: NodeKey::Agent(_), .. })));
    }

    #[test]
    fn files_glow_then_fade_and_at_most_forty_are_kept() {
        let mut g = Graph::default();
        let (hubs, agents) = ([hub("api")], [agent("c1", "api")]);
        g.apply(tool("c1", None, "old.rs"), 0.0);
        for n in 0..MAX_FILES + 9 {
            g.apply(tool("c1", None, &format!("f{n}.rs")), 1.0 + n as f64);
        }
        assert_eq!(g.files(), MAX_FILES);
        let now = 1.0 + (MAX_FILES + 9) as f64;
        let s = g.scene(&hubs, &agents, now);
        assert!(s.node(&NodeKey::File("c1".into(), "old.rs".into())).is_none(), "the oldest went first");
        let newest = s.node(&NodeKey::File("c1".into(), format!("f{}.rs", MAX_FILES + 8))).expect("the newest is kept");
        assert!(newest.glow > 0.5, "just touched: {}", newest.glow);
        let older = s.node(&NodeKey::File("c1".into(), format!("f{}.rs", MAX_FILES))).expect("kept");
        assert_eq!(older.glow, 0.0, "glowed, then dimmed");
        assert_eq!(older.alpha, 1.0);
        assert!(file_alpha(FILE_LIFE - FILE_FADE / 2.0) > 0.0 && file_alpha(FILE_LIFE - FILE_FADE / 2.0) < 1.0, "fading out");
        g.prune(now + FILE_LIFE, |_| true);
        assert_eq!(g.files(), 0, "all faded out");
        // Touched again: it glows again.
        g.apply(tool("c1", None, "a.rs"), 0.0);
        g.apply(tool("c1", None, "a.rs"), 10.0);
        assert_eq!(g.scene(&hubs, &agents, 10.0).node(&NodeKey::File("c1".into(), "a.rs".into())).map(|n| n.glow), Some(1.0));
    }

    #[test]
    fn tool_calls_without_a_file_ring_around_their_agent_and_count_per_minute() {
        let mut g = Graph::default();
        let bash = |t: f64, g: &mut Graph| g.apply(ActivityInput::Tool { card: "c1".into(), subagent: None, tool: "Bash".into(), target: Target::Command("cargo test".into()) }, t);
        bash(0.0, &mut g);
        bash(30.0, &mut g);
        bash(61.0, &mut g);
        assert_eq!(g.tool_calls_per_minute(61.0), 2);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 61.2);
        assert!(s.motions.iter().any(|(m, along)| *m == Motion::Ring { at: NodeKey::Agent("c1".into()) } && *along > 0.0));
        assert_eq!(g.last_event().map(|l| l.action.words()).as_deref(), Some("Bash cargo test"));
        g.prune(200.0, |_| true);
        assert_eq!(g.tool_calls_per_minute(200.0), 0);
    }

    #[test]
    fn a_prompt_travels_from_the_project_to_its_agent_and_starts_a_new_task() {
        let mut g = Graph::default();
        g.apply(tool("c1", None, "a.rs"), 0.0);
        g.apply(ActivityInput::Prompt { card: "c1".into() }, 1.0);
        assert_eq!(g.action("c1"), None);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 1.5);
        assert!(s.motions.iter().any(|(m, _)| *m == Motion::Prompt { from: NodeKey::Hub("api".into()), to: NodeKey::Agent("c1".into()) }));
    }

    #[test]
    fn an_agent_shows_its_action_only_while_it_runs() {
        let mut g = Graph::default();
        g.apply(tool("c1", None, "a.rs"), 0.0);
        let waiting = AgentSeen { state: AgentState::Waiting { question: true }, ..agent("c1", "api") };
        let s = g.scene(&[hub("api")], &[waiting], 0.0);
        assert!(matches!(&s.node(&NodeKey::Agent("c1".into())).unwrap().look, NodeLook::Agent { action: None, .. }));
    }

    #[test]
    fn what_belongs_to_a_closed_terminal_is_forgotten() {
        let mut g = Graph::default();
        g.apply(ActivityInput::Agent { card: "c1".into(), kind: AgentKind::Codex }, 0.0);
        g.apply(started("c1", "a1"), 0.0);
        g.apply(tool("c1", None, "a.rs"), 0.0);
        let rev = g.revision;
        g.prune(1.0, |c| c != "c1");
        assert!(g.revision > rev);
        assert_eq!((g.files(), g.running_subagents(), g.told().len(), g.last_event()), (0, 0, 0, None));
    }

    #[test]
    fn an_unknown_tool_with_an_empty_target_draws_and_counts_like_any_other() {
        let mut g = Graph::default();
        let (hubs, agents) = ([hub("api")], [agent("c1", "api")]);
        // An empty path is no file: a ring around the agent, no file node.
        g.apply(ActivityInput::Tool { card: "c1".into(), subagent: None, tool: String::new(), target: Target::File(String::new()) }, 0.0);
        g.apply(ActivityInput::Tool { card: "c1".into(), subagent: None, tool: "Edit".into(), target: Target::File("dir/".into()) }, 0.1);
        assert_eq!(g.tool_calls("c1"), 2);
        let s = g.scene(&hubs, &agents, 0.2);
        assert_eq!(s.nodes.iter().filter(|n| matches!(n.key, NodeKey::File(..))).count(), 1, "only the non-empty path");
        assert!(s.motions.iter().any(|(m, _)| matches!(m, Motion::Ring { .. })));
        assert_eq!(g.action("c1").map(Action::words).as_deref(), Some("Edit dir"), "a folder by its name");
        // A stop for a subagent never started, then a start again of the same id: one node.
        g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: "x".into() }, 0.3);
        g.apply(started("c1", "a"), 0.3);
        g.apply(started("c1", "a"), 0.4);
        assert_eq!(g.running_subagents(), 1);
        assert_eq!(g.scene(&hubs, &agents, 0.5).nodes.iter().filter(|n| matches!(n.key, NodeKey::Subagent(..))).count(), 1);
    }

    #[test]
    fn the_files_of_every_agent_share_the_forty_kept() {
        let mut g = Graph::default();
        let hubs: Vec<HubSeen> = (0..6).map(|p| hub(&format!("p{p}"))).collect();
        let agents: Vec<AgentSeen> = (0..30).map(|c| agent(&format!("c{c}"), &format!("p{}", c % 6))).collect();
        for n in 0..300 {
            g.apply(tool(&format!("c{}", n % 30), None, &format!("f{n}.rs")), n as f64 * 0.01);
        }
        assert_eq!(g.files(), MAX_FILES);
        let s = g.scene(&hubs, &agents, 3.0);
        assert_eq!(s.nodes.len(), 6 + 30 + MAX_FILES);
        assert!(s.nodes.iter().all(|n| n.alpha.is_finite() && n.glow.is_finite()));
    }

    /// Text from the agents' journal is untrusted: every word of it drawn next to a node, in the
    /// status bar and in accessibility names goes through `Action::words`.
    #[test]
    #[ignore = "bug: the tool's name is neither cut nor cleaned, and bidi controls (not `is_control`) pass"]
    fn untrusted_tool_names_and_targets_are_cut_and_shown_safely() {
        let a = Action { tool: "T".repeat(10_000), target: Target::Command("rm \u{202E}fdp.exe".into()) };
        let words = a.words();
        assert!(words.chars().count() <= 2 * TARGET_CHARS, "cut: {} chars", words.chars().count());
        assert!(!words.contains('\u{202E}'), "an override would flip what is drawn after it: {words:?}");
        let a = Action { tool: "Ed\u{1b}[2Jit\u{200B}".into(), target: Target::None };
        assert!(!a.words().chars().any(|c| c.is_control() || c == '\u{200B}'), "{:?}", a.words());
    }

    #[test]
    #[ignore = "bug: subagents that never stop are kept (and drawn) without limit while their card lives"]
    fn subagents_that_never_stop_are_kept_within_bounds() {
        let mut g = Graph::default();
        for n in 0..5_000 {
            g.apply(started("c1", &format!("s{n}")), 0.0);
        }
        g.prune(10_000.0, |_| true);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 10_000.0);
        assert!(s.nodes.len() < 200, "{} nodes", s.nodes.len());
    }

    #[test]
    #[ignore = "bug: motions and tool times are only forgotten by `prune`, run by the open view: closed, they grow"]
    fn what_moves_is_forgotten_even_while_the_view_is_closed() {
        let mut g = Graph::default();
        // An hour of a busy agent, the view closed (nothing calls `prune`).
        for n in 0..36_000 {
            g.apply(ActivityInput::Tool { card: "c1".into(), subagent: None, tool: "Bash".into(), target: Target::Command("ls".into()) }, n as f64 * 0.1);
        }
        assert!(g.motions.len() < 1_000 && g.tool_times.len() < 1_000, "{} motions, {} times", g.motions.len(), g.tool_times.len());
    }

    #[test]
    fn states_come_from_the_card_as_everywhere_else() {
        use crate::shell::world::SeenWait;
        use protocol::SessionInfo;
        let info = |status, waiting_for, background| SessionInfo {
            session: "tc_x".into(),
            status,
            waiting_for,
            message_to: None,
            background,
            command: Some("claude".into()),
            cwd: None,
            last_exit: None,
            last_duration_secs: None,
            tail: vec![],
            agent_session_id: None,
            agent_transcript: None,
            last_prompt: Some("Add the taxes".into()),
            agent_prompt_mark: None,
            agent_turn_mark: Some("t1".into()),
            agent_prompt_head: None,
            agent_turn_head: None,
        };
        let mut c = Card::with_id("x".into(), None);
        c.project = Some("api".into());
        c.set_info(info(TermStatus::Running, None, false));
        assert_eq!(AgentState::of(&c), Some(AgentState::Running));
        c.set_info(info(TermStatus::Running, None, true));
        assert_eq!(AgentState::of(&c), Some(AgentState::Background));
        c.set_info(info(TermStatus::WaitingInput, Some(WaitingFor::Choice), false));
        assert_eq!(AgentState::of(&c), Some(AgentState::Waiting { question: true }));
        c.set_info(info(TermStatus::WaitingInput, None, false));
        assert_eq!(AgentState::of(&c), Some(AgentState::Waiting { question: true }), "unknown: asks");
        c.set_info(info(TermStatus::WaitingInput, Some(WaitingFor::Message), false));
        assert_eq!(AgentState::of(&c), Some(AgentState::Waiting { question: false }));
        c.seen = Some(SeenWait::Turn("t1".into()));
        assert_eq!(AgentState::of(&c), Some(AgentState::Idle), "a wait already looked at");
        c.pty_dead = true;
        assert_eq!(AgentState::of(&c), None);

        let mut w = World::default();
        w.cards.push(Card { pty_dead: false, seen: None, ..c });
        let mut shell = Card::with_id("sh".into(), None);
        shell.project = Some("api".into());
        w.cards.push(shell);
        let agents = agents_of(&w, &BTreeMap::new());
        assert_eq!(agents.len(), 1, "the shell is no agent");
        assert_eq!((agents[0].kind, agents[0].prompt.as_deref()), (AgentKind::ClaudeCode, Some("Add the taxes")));
        let told = BTreeMap::from([("sh".to_string(), AgentKind::Codex)]);
        assert_eq!(agents_of(&w, &told).len(), 1, "told by hooks, but back to its shell");
    }
}
