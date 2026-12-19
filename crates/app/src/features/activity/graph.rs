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

    /// The coding agent a command line runs, `None` when it runs none. A program, or a script or
    /// package a runtime runs, named `claude…`, `codex…` or `gemini…` (`npx @google/gemini-cli`,
    /// `node …/claude-code/cli.js`) tells its kind; another coding agent is `Other`.
    pub fn of_command(command: &str) -> Option<AgentKind> {
        let kind = command
            .split_whitespace()
            .take(3)
            .flat_map(|arg| arg.split('/'))
            .map(|n| n.split_once('.').map_or(n, |(stem, _)| stem))
            .filter_map(|n| {
                if n.starts_with("claude") {
                    Some(AgentKind::ClaudeCode)
                } else if n.starts_with("codex") {
                    Some(AgentKind::Codex)
                } else if n.starts_with("gemini") {
                    Some(AgentKind::Gemini)
                } else {
                    None
                }
            })
            .next();
        kind.or_else(|| protocol::coding_agent::is_coding_agent(command).then_some(AgentKind::Other))
    }
}

/// Longest tool name shown, in characters.
pub const TOOL_CHARS: usize = 32;
/// Longest subagent type shown, in characters.
pub const KIND_CHARS: usize = 40;
/// Longest path shown (a file's tooltip), in characters.
pub const PATH_CHARS: usize = 200;
/// Longest prompt or task shown (an accessibility name, a tooltip, the details' title), in characters.
pub const PROMPT_CHARS: usize = 200;
/// Characters of a target shown next to a node.
pub const TARGET_CHARS: usize = 32;

/// Untrusted text (from the agents' journals, a prompt) as it may be drawn: on one line, every
/// invisible or reordering character written out (`<U+202E>`, as in a diff), at most `max`
/// characters (cut with `…`).
pub fn shown(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '\n' | '\r' | '\t') {
            out.push(' ');
        } else if crate::shell::widgets::is_hidden(c) {
            out.push_str(&format!("<U+{:04X}>", c as u32));
        } else {
            out.push(c);
        }
        if out.len() > max * 12 {
            // Far past the cut already: the rest is never shown.
            break;
        }
    }
    let out = out.trim();
    if out.chars().count() > max { format!("{}…", out.chars().take(max.saturating_sub(1)).collect::<String>()) } else { out.to_string() }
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
    /// What a delegated task is about (a subagent's description).
    Text(String),
}

/// What the view is told, in the order it happened. The agent's activity journal fills it
/// (`AgentEvent::Activity`, read by `intake`); statuses never come this way: they are the `World`'s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityInput {
    /// The card's pane runs this coding agent (its hooks said so) as `command` (its foreground
    /// command then): shown even when its command line does not tell, while that command runs.
    Agent { card: CardId, kind: AgentKind, command: Option<String> },
    /// The user submitted a prompt to the card's agent.
    Prompt { card: CardId },
    /// A tool call of the card's agent, or of one of its subagents (`subagent`: its id, and its type
    /// when told: a subagent never seen starts with it). `failed`: the call failed. `delegated`: for a
    /// delegated task, the subagent it went to, when the agent says.
    Tool { card: CardId, subagent: Option<String>, subagent_kind: Option<String>, tool: String, target: Target, failed: bool, delegated: Option<String> },
    /// The card's agent started a subagent (`kind`: its type, `Explore`, `general-purpose`...).
    SubagentStarted { card: CardId, id: String, kind: String },
    /// That subagent is over: its result goes back to its parent.
    SubagentStopped { card: CardId, id: String },
}

impl ActivityInput {
    /// The card it is about.
    pub fn card(&self) -> &str {
        match self {
            ActivityInput::Agent { card, .. }
            | ActivityInput::Prompt { card }
            | ActivityInput::Tool { card, .. }
            | ActivityInput::SubagentStarted { card, .. }
            | ActivityInput::SubagentStopped { card, .. } => card,
        }
    }
}

/// A tool call, as shown next to its agent: `Edit pdf.rs`, `Bash cargo test`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub tool: String,
    pub target: Target,
    /// The call failed (said in words next to it, and in red).
    pub failed: bool,
}

impl Action {
    pub fn new(tool: &str, target: Target) -> Self {
        Action { tool: tool.into(), target, failed: false }
    }

    /// The tool and its target in a few words (a file by its name only), safe to draw.
    pub fn words(&self) -> String {
        let tool = shown(&self.tool, TOOL_CHARS);
        let target = match &self.target {
            Target::None => return tool,
            Target::File(path) => path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string(),
            Target::Command(c) | Target::Web(c) => c.clone(),
            Target::Search(s) | Target::Text(s) => format!("\"{s}\""),
        };
        let target = shown(&target, TARGET_CHARS);
        if target.is_empty() { tool } else { format!("{tool} {target}") }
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

/// What the hooks told of a card: its coding agent, and the foreground command it ran as.
pub type Told = BTreeMap<CardId, (AgentKind, Option<String>)>;

/// The cards that run a coding agent: told by their command line, or by their hooks (`told`).
pub fn agents_of(world: &World, told: &Told) -> Vec<AgentSeen> {
    world
        .cards
        .iter()
        .filter_map(|c| {
            let project = c.project.clone()?;
            let by_command = c.info.as_ref().and_then(|i| i.command.as_deref()).and_then(AgentKind::of_command);
            // Told by its hooks, while the command they were told under still runs in the foreground
            // (back to the shell, or another program: gone).
            let command = c.info.as_ref().and_then(|i| i.command.as_ref());
            let by_hooks = told.get(&c.id).filter(|(_, told)| command.is_some() && told.as_ref() == command).map(|(kind, _)| *kind);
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

#[derive(Clone, Debug)]
struct AgentTrack {
    action: Option<Action>,
    /// When its action was done, on the graph's clock (negative: before the view's clock started;
    /// `-inf`: never).
    action_at: f64,
    tool_calls: u32,
    /// Its last prompt, tool call or subagent, on the graph's clock (`-inf`: never).
    last: f64,
}

impl Default for AgentTrack {
    fn default() -> Self {
        AgentTrack { action: None, action_at: f64::NEG_INFINITY, tool_calls: 0, last: f64::NEG_INFINITY }
    }
}

#[derive(Clone, Debug)]
pub struct Subagent {
    pub card: CardId,
    pub id: String,
    /// Its type (`Explore`), cut and safe to draw; empty when never told.
    pub kind: String,
    /// What it was asked, when its parent's `Task` call said so (cut and safe to draw).
    pub task: Option<String>,
    pub started: f64,
    pub stopped: Option<f64>,
    /// Its last event: one that runs and is silent for `SUBAGENT_SILENT` is forgotten.
    pub seen: f64,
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
    /// A tool call, from its agent to the file it touched (`failed`: red).
    Spark { from: NodeKey, to: NodeKey, failed: bool },
    /// A tool call without a file (a command, a search, a web fetch): around its agent.
    Ring { at: NodeKey, failed: bool },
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
    /// When, on the graph's clock.
    pub at: f64,
}

/// Seconds a subagent that runs may stay silent (no tool call) before it is forgotten: its stop
/// may never come (a subagent started before the hooks told stops, an agent killed).
pub const SUBAGENT_SILENT: f64 = 15.0 * 60.0;
/// Subagents kept per agent, and over every agent (the most recently seen).
pub const MAX_SUBAGENTS_PER_AGENT: usize = 20;
pub const MAX_SUBAGENTS: usize = 120;
/// Motions and tool call times kept at most (whatever reads them, or not).
const MAX_MOTIONS: usize = 400;
const MAX_TOOL_TIMES: usize = 4_000;
/// Last events kept: the status bar falls back on an older one when the newest one's card is gone
/// or not shown.
const LAST_EVENTS: usize = 16;
/// Tasks kept for subagents not seen yet (a task's answer may come before its subagent's start).
const PENDING_TASKS: usize = 64;

/// What the view learned of the agents' activity.
#[derive(Clone, Debug, Default)]
pub struct Graph {
    told: Told,
    /// Tasks whose subagent (card, id) was not seen yet.
    pending_tasks: VecDeque<(CardId, String, String)>,
    agents: BTreeMap<CardId, AgentTrack>,
    subagents: Vec<Subagent>,
    files: Vec<FileStar>,
    motions: Vec<(Motion, f64)>,
    tool_times: VecDeque<(f64, CardId)>,
    last: VecDeque<LastEvent>,
    /// The latest time told: what moves is forgotten relative to it, even without `prune`.
    latest: f64,
    /// Goes up whenever what the graph holds changes (a node comes or goes): a still view lays the
    /// graph out again then.
    pub revision: u64,
}

/// What kind of node it is, and how it looks.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeLook {
    Hub {
        name: String,
    },
    Agent {
        kind: AgentKind,
        state: AgentState,
        action: Option<Action>,
        prompt: Option<String>,
    },
    /// `name`: its type (empty: never told); `task`: what it was asked, its title when told;
    /// `ordinal`: its rank among its agent's subagents of that title (1 for the first), which tells
    /// them apart.
    Subagent {
        kind: AgentKind,
        name: String,
        ordinal: usize,
        task: Option<String>,
        running: bool,
        action: Option<Action>,
    },
    File {
        path: String,
    },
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
    /// The kinds the hooks told, by card, with the command they were told under.
    pub fn told(&self) -> &Told {
        &self.told
    }

    /// Takes what happened at `now` (seconds, any monotonic clock), as it happens: it moves.
    pub fn apply(&mut self, input: ActivityInput, now: f64) {
        self.record(input, now, true);
    }

    /// Takes what happened at `at`; `live`: it happens now and moves (a spark, a ring...), else it
    /// only builds what the graph holds (what happened before the view opened).
    pub fn record(&mut self, input: ActivityInput, at: f64, live: bool) {
        let at = if at.is_finite() { at } else { self.latest };
        self.latest = self.latest.max(at);
        match input {
            ActivityInput::Agent { card, kind, command } => {
                let told = (kind, command);
                if self.told.get(&card) != Some(&told) {
                    self.told.insert(card, told);
                    self.revision += 1;
                }
            }
            ActivityInput::Prompt { card } => {
                // A new task: what the agent did before is over.
                let track = self.agents.entry(card.clone()).or_default();
                if track.action_at <= at {
                    track.action = None;
                }
                track.last = track.last.max(at);
                if live {
                    self.motions.push((Motion::Prompt { from: NodeKey::Hub(String::new()), to: NodeKey::Agent(card) }, at));
                }
            }
            ActivityInput::Tool { card, subagent, subagent_kind, tool, target, failed, delegated } => {
                let action = Action { tool, target: target.clone(), failed };
                let from = match subagent {
                    Some(id) => {
                        // A subagent never seen (started before the hooks told, or before the view
                        // opened): it starts here, under its agent.
                        let i = match self.subagents.iter().position(|s| s.card == card && s.id == id) {
                            Some(i) => i,
                            None => {
                                self.start_subagent(&card, &id, subagent_kind.as_deref().unwrap_or_default(), at);
                                self.subagents.len() - 1
                            }
                        };
                        let s = &mut self.subagents[i];
                        s.seen = s.seen.max(at);
                        s.tool_calls = s.tool_calls.saturating_add(1);
                        if s.stopped.is_none() {
                            s.action = Some(action.clone());
                        }
                        NodeKey::Subagent(card.clone(), s.id.clone())
                    }
                    None => {
                        let track = self.agents.entry(card.clone()).or_default();
                        if track.action_at <= at {
                            (track.action, track.action_at) = (Some(action.clone()), at);
                        }
                        NodeKey::Agent(card.clone())
                    }
                };
                let track = self.agents.entry(card.clone()).or_default();
                track.tool_calls = track.tool_calls.saturating_add(1);
                track.last = track.last.max(at);
                // A delegated task's description names the subagent it went to.
                if let (Target::Text(text), NodeKey::Agent(_)) = (&target, &from) {
                    self.name_subagent(&card, delegated.as_deref(), text);
                }
                let by = match &from {
                    NodeKey::Subagent(_, id) => Some(id.clone()),
                    _ => None,
                };
                match target {
                    Target::File(path) if !path.is_empty() => {
                        let to = NodeKey::File(card.clone(), path.clone());
                        match self.files.iter_mut().find(|f| f.card == card && f.path == path) {
                            Some(f) => {
                                f.touched = f.touched.max(at);
                                if f.by != by {
                                    f.by = by;
                                    self.revision += 1;
                                }
                            }
                            None => {
                                self.files.push(FileStar { card: card.clone(), path, by, touched: at });
                                self.revision += 1;
                            }
                        }
                        if live {
                            self.motions.push((Motion::Spark { from, to, failed }, at));
                        }
                    }
                    _ if live => self.motions.push((Motion::Ring { at: from, failed }, at)),
                    _ => {}
                }
                self.tool_times.push_back((at, card.clone()));
                if self.last.back().is_none_or(|l| l.at <= at) {
                    self.last.push_back(LastEvent { card, action, at });
                    if self.last.len() > LAST_EVENTS {
                        self.last.pop_front();
                    }
                }
                self.cap_files();
            }
            ActivityInput::SubagentStarted { card, id, kind } => {
                // The same id again: started anew, keeping the task that named it (its start may be
                // told after its first tool call, or after the task that went to it).
                let named = self.subagents.iter().find(|s| s.card == card && s.id == id).and_then(|s| s.task.clone());
                self.subagents.retain(|s| !(s.card == card && s.id == id));
                self.start_subagent(&card, &id, &kind, at);
                if let (Some(task), Some(s)) = (named, self.subagents.last_mut().filter(|s| s.card == card && s.id == id)) {
                    s.task.get_or_insert(task);
                }
                let track = self.agents.entry(card).or_default();
                track.last = track.last.max(at);
            }
            ActivityInput::SubagentStopped { card, id } => {
                if let Some(s) = self.subagents.iter_mut().find(|s| s.card == card && s.id == id && s.stopped.is_none()) {
                    s.stopped = Some(at);
                    s.seen = s.seen.max(at);
                    if live {
                        self.motions.push((Motion::Return { from: NodeKey::Subagent(card.clone(), id), to: NodeKey::Agent(card.clone()) }, at));
                    }
                }
                let track = self.agents.entry(card).or_default();
                track.last = track.last.max(at);
            }
        }
        self.forget_moves();
    }

    /// Names a subagent after the task it was given. By its id when the agent says which one it
    /// went to (one not seen yet takes it when it shows up); without it, the answer of a task comes
    /// once its subagent stopped: the one stopped and unnamed, when only one is. A subagent that
    /// runs is never named by a guess.
    fn name_subagent(&mut self, card: &str, id: Option<&str>, text: &str) {
        let task = shown(text, PROMPT_CHARS);
        if task.is_empty() {
            // A task without words names nothing: its type stays the name.
            return;
        }
        match id {
            Some(id) => match self.subagents.iter_mut().find(|s| s.card == card && s.id == id) {
                Some(s) => s.task = Some(task),
                None => {
                    self.pending_tasks.retain(|(c, i, _)| !(c == card && i == id));
                    self.pending_tasks.push_back((card.into(), id.into(), task));
                    if self.pending_tasks.len() > PENDING_TASKS {
                        self.pending_tasks.pop_front();
                    }
                }
            },
            None => {
                let mut unnamed = self.subagents.iter_mut().filter(|s| s.card == card && s.task.is_none() && s.stopped.is_some());
                if let (Some(s), None) = (unnamed.next(), unnamed.next()) {
                    s.task = Some(task);
                }
            }
        }
    }

    /// A new subagent at the end of the list, within the caps.
    fn start_subagent(&mut self, card: &str, id: &str, kind: &str, at: f64) {
        let task = self.pending_tasks.iter().position(|(c, i, _)| c == card && i == id).and_then(|n| self.pending_tasks.remove(n)).map(|(_, _, t)| t);
        self.subagents.push(Subagent { card: card.into(), id: id.into(), kind: shown(kind, KIND_CHARS), task, started: at, stopped: None, seen: at, action: None, tool_calls: 0 });
        self.revision += 1;
        // Over a cap: the one seen longest ago goes, a stopped one first (never the new one).
        loop {
            let mine = self.subagents.iter().filter(|s| s.card == card).count();
            if mine <= MAX_SUBAGENTS_PER_AGENT && self.subagents.len() <= MAX_SUBAGENTS {
                break;
            }
            let last = self.subagents.len() - 1;
            let victim = self
                .subagents
                .iter()
                .enumerate()
                .filter(|(i, s)| *i != last && (mine <= MAX_SUBAGENTS_PER_AGENT || s.card == card))
                .min_by(|(_, a), (_, b)| a.stopped.is_none().cmp(&b.stopped.is_none()).then(a.seen.total_cmp(&b.seen)))
                .map(|(i, _)| i);
            match victim {
                Some(i) => {
                    self.subagents.remove(i);
                }
                None => break,
            }
        }
    }

    /// What moves is over, relative to the latest time told; at most so many kept.
    fn forget_moves(&mut self) {
        let latest = self.latest;
        if self.motions.len() > MAX_MOTIONS / 2 {
            self.motions.retain(|(m, born)| latest - born < m.life());
        }
        if self.motions.len() > MAX_MOTIONS {
            let extra = self.motions.len() - MAX_MOTIONS;
            self.motions.drain(..extra);
        }
        while self.tool_times.front().is_some_and(|(t, _)| latest - t >= MINUTE) || self.tool_times.len() > MAX_TOOL_TIMES {
            self.tool_times.pop_front();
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
        self.subagents.retain(|s| alive(&s.card) && s.stopped.map_or(now - s.seen < SUBAGENT_SILENT, |at| now - at < SUBAGENT_FADE));
        self.files.retain(|f| alive(&f.card) && now - f.touched < FILE_LIFE);
        self.agents.retain(|c, _| alive(c));
        self.told.retain(|c, _| alive(c));
        self.pending_tasks.retain(|(c, _, _)| alive(c));
        self.motions.retain(|(m, born)| now - born < m.life());
        self.tool_times.retain(|(_, c)| alive(c));
        while self.tool_times.front().is_some_and(|(t, _)| now - t >= MINUTE) {
            self.tool_times.pop_front();
        }
        self.last.retain(|l| alive(&l.card));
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
        self.last.back()
    }

    /// The newest last event that `keep` keeps.
    pub fn last_event_where(&self, keep: impl Fn(&LastEvent) -> bool) -> Option<&LastEvent> {
        self.last.iter().rev().find(|l| keep(l))
    }

    /// When the card's agent last did something (a prompt, a tool call, a subagent), on the graph's
    /// clock.
    pub fn last_seen(&self, card: &str) -> Option<f64> {
        self.agents.get(card).map(|a| a.last).filter(|t| t.is_finite())
    }

    /// Something travels now (a spark, a ring, a result, a prompt): drawn at full rate.
    pub fn in_motion(&self, now: f64) -> bool {
        self.motions.iter().any(|(m, born)| now - born < m.life())
    }

    /// Something moves now, or will (a spark, a ring, a file that glows, a subagent that fades).
    pub fn moving(&self, now: f64) -> bool {
        self.in_motion(now)
            || self.files.iter().any(|f| now - f.touched < FILE_GLOW || (FILE_LIFE - FILE_FADE..FILE_LIFE).contains(&(now - f.touched)))
            || self.subagents.iter().any(|s| s.stopped.is_some_and(|at| now - at < SUBAGENT_FADE))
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

    /// A subagent's rank among its agent's subagents of the same name (1 for the first started): a
    /// task that starts the same as far as the graph shows it (`view::TITLE_CHARS`), or without a
    /// task the same type. Names are then unique, cut or whole.
    pub fn ordinal(&self, s: &Subagent) -> usize {
        let cut = super::view::TITLE_CHARS;
        let same = |o: &Subagent| match (&s.task, &o.task) {
            (Some(a), Some(b)) => a.chars().take(cut).eq(b.chars().take(cut)),
            (None, None) => o.kind == s.kind,
            _ => false,
        };
        self.subagents.iter().filter(|o| o.card == s.card && same(o) && (o.started, &o.id) < (s.started, &s.id)).count() + 1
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
            let look = NodeLook::Subagent { kind: parent.kind, name: s.kind.clone(), ordinal: self.ordinal(s), task: s.task.clone(), running, action: s.action.clone().filter(|_| running) };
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
                Motion::Spark { from, to, .. } | Motion::Return { from, to } | Motion::Prompt { from, to } => scene.node(from).is_some() && scene.node(to).is_some(),
                Motion::Ring { at, .. } => scene.node(at).is_some(),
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
        ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: card.into(), subagent: subagent.map(String::from), tool: "Edit".into(), target: Target::File(path.into()) }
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
        // Launched through a runtime or a package runner.
        assert_eq!(AgentKind::of_command("npx @anthropic-ai/claude-code"), Some(AgentKind::ClaudeCode));
        assert_eq!(AgentKind::of_command("node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"), Some(AgentKind::ClaudeCode));
        assert_eq!(AgentKind::of_command("npx @google/gemini-cli"), Some(AgentKind::Gemini));
        assert_eq!(AgentKind::of_command("bunx codex-cli"), Some(AgentKind::Codex));
        assert_eq!(AgentKind::of_command("node server.js"), None);
    }

    #[test]
    fn actions_read_in_a_few_words() {
        let a = |tool: &str, target| Action::new(tool, target);
        assert_eq!(a("Edit", Target::File("src/invoice/pdf.rs".into())).words(), "Edit pdf.rs");
        assert_eq!(a("Bash", Target::Command("cargo test".into())).words(), "Bash cargo test");
        assert_eq!(a("Grep", Target::Search("checkout".into())).words(), "Grep \"checkout\"");
        assert_eq!(a("TodoWrite", Target::None).words(), "TodoWrite");
        let long = a("Bash", Target::Command("x".repeat(80))).words();
        assert_eq!(long.chars().count(), "Bash ".len() + TARGET_CHARS, "cut: {long}");
        assert_eq!(a("Bash", Target::Command("a\u{1b}[2Jb".into())).words(), "Bash a<U+001B>[2Jb", "a control character written out");
        assert_eq!(a("Read", Target::File("src/\u{202E}gnp.rs".into())).words(), "Read <U+202E>gnp.rs", "a bidi override written out");
        assert_eq!(a("Task", Target::Text("Find the PDF code".into())).words(), "Task \"Find the PDF code\"");
        assert_eq!(a(&"T".repeat(100), Target::None).words().chars().count(), TOOL_CHARS, "the tool's name cut too");
        assert_eq!(a("Bash", Target::Command("  \n ".into())).words(), "Bash", "nothing to show: the tool alone");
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
    fn a_tool_call_of_a_subagent_never_seen_starts_it_under_its_agent() {
        let mut g = Graph::default();
        // Seven subagents that started before the hooks told: each appears at its next tool call.
        for n in 0..7 {
            let id = format!("s{n}");
            g.apply(
                ActivityInput::Tool {
                    delegated: None,
                    card: "c1".into(),
                    subagent: Some(id),
                    subagent_kind: Some("Explore".into()),
                    tool: "Read".into(),
                    target: Target::File(format!("f{n}.rs")),
                    failed: false,
                },
                0.0,
            );
        }
        assert_eq!(g.running_subagents(), 7);
        assert_eq!(g.action("c1"), None, "not on the parent");
        assert_eq!(g.tool_calls("c1"), 7, "counted for its agent");
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 0.1);
        let key = NodeKey::Subagent("c1".into(), "s3".into());
        assert!(linked(&s, &NodeKey::Agent("c1".into()), &key), "hung on its agent");
        assert!(matches!(&s.node(&key).unwrap().look, NodeLook::Subagent { name, ordinal: 4, running: true, .. } if name == "Explore"));
        assert!(s.motions.iter().any(|(m, _)| matches!(m, Motion::Spark { from, .. } if *from == key)));
        // Without its type: a subagent all the same, named later by nothing.
        g.apply(tool("c1", Some("anon"), "a.rs"), 0.2);
        assert!(matches!(&g.scene(&[hub("api")], &[agent("c1", "api")], 0.3).node(&NodeKey::Subagent("c1".into(), "anon".into())).unwrap().look, NodeLook::Subagent { name, .. } if name.is_empty()));
        // A call that lands after its stop draws from it, and does not start it again.
        g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: "s0".into() }, 1.0);
        g.apply(tool("c1", Some("s0"), "late.rs"), 1.1);
        assert_eq!(g.running_subagents(), 7);
    }

    #[test]
    fn what_happened_before_the_view_opened_builds_the_graph_without_moving() {
        let mut g = Graph::default();
        g.record(started("c1", "a"), 10.0, false);
        g.record(tool("c1", Some("a"), "a.rs"), 11.0, false);
        g.record(
            ActivityInput::Tool { delegated: None, card: "c1".into(), subagent: None, subagent_kind: None, tool: "Bash".into(), target: Target::Command("make".into()), failed: true },
            12.0,
            false,
        );
        g.record(ActivityInput::Prompt { card: "c1".into() }, 9.0, false);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 12.1);
        assert!(s.motions.is_empty(), "nothing replayed");
        assert_eq!(g.files(), 1);
        let action = g.action("c1").expect("an older prompt does not clear a newer action");
        assert!(action.failed && action.words() == "Bash make");
        assert_eq!(g.last_seen("c1"), Some(12.0));
        // Live, a failed call rings red.
        g.apply(ActivityInput::Tool { delegated: None, card: "c1".into(), subagent: None, subagent_kind: None, tool: "Bash".into(), target: Target::Command("make".into()), failed: true }, 13.0);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 13.1);
        assert!(s.motions.iter().any(|(m, _)| *m == Motion::Ring { at: NodeKey::Agent("c1".into()), failed: true }));
        assert!(g.moving(13.1) && !g.moving(13.0 + FILE_LIFE));
    }

    fn task(card: &str, text: &str, to: Option<&str>) -> ActivityInput {
        ActivityInput::Tool { card: card.into(), subagent: None, subagent_kind: None, tool: "Task".into(), target: Target::Text(text.into()), failed: false, delegated: to.map(String::from) }
    }

    fn task_of<'a>(g: &'a Graph, id: &str) -> Option<&'a str> {
        g.subagents.iter().find(|s| s.id == id).and_then(|s| s.task.as_deref())
    }

    #[test]
    fn a_task_names_the_subagent_it_went_to() {
        let mut g = Graph::default();
        // Parallel subagents: each task's answer says which one it went to, in any order.
        for id in ["a", "b", "c"] {
            g.apply(started("c1", id), 0.0);
        }
        g.apply(task("c1", "Find \u{202E}the PDF", Some("b")), 1.0);
        g.apply(task("c1", "Check the totals", Some("a")), 1.0);
        assert_eq!((task_of(&g, "a"), task_of(&g, "b"), task_of(&g, "c")), (Some("Check the totals"), Some("Find <U+202E>the PDF"), None));
        // Launched in the background: its answer may come before its start.
        g.apply(task("c1", "Read the docs", Some("d")), 2.0);
        g.apply(started("c1", "d"), 2.1);
        assert_eq!(task_of(&g, "d"), Some("Read the docs"));
        // Another card's subagent of the same id is another one.
        g.apply(task("c2", "Elsewhere", Some("c")), 3.0);
        assert_eq!(task_of(&g, "c"), None);
    }

    #[test]
    fn a_subagent_ends_named_by_its_task_whatever_the_order() {
        let agents = [agent("c1", "api")];
        let named = |g: &Graph, id: &str| match g.scene(&[hub("api")], &agents, 5.2).node(&NodeKey::Subagent("c1".into(), id.into())).map(|n| n.look.clone()) {
            Some(NodeLook::Subagent { task, name, ordinal, .. }) => (task, name, ordinal),
            other => panic!("{other:?}"),
        };
        let mut g = Graph::default();
        // In the background: the task's answer comes at its launch, before or after its start.
        g.apply(task("c1", "Resolve PR 111 merge conflicts", Some("bg1")), 1.0);
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "bg1".into(), kind: "general-purpose".into() }, 1.0);
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "bg2".into(), kind: "general-purpose".into() }, 2.0);
        g.apply(task("c1", "Review the branch", Some("bg2")), 2.0);
        // In the foreground: its answer comes once it is over.
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "fg".into(), kind: "general-purpose".into() }, 3.0);
        g.apply(
            ActivityInput::Tool {
                card: "c1".into(),
                subagent: Some("fg".into()),
                subagent_kind: Some("general-purpose".into()),
                tool: "Bash".into(),
                target: Target::Command("make".into()),
                failed: false,
                delegated: None,
            },
            3.5,
        );
        g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: "fg".into() }, 4.0);
        g.apply(task("c1", "Resolve PR 111 merge conflicts", Some("fg")), 4.0);
        // Seen first by a tool call, then named, then its start told late: still named.
        g.apply(
            ActivityInput::Tool { card: "c1".into(), subagent: Some("late".into()), subagent_kind: None, tool: "Read".into(), target: Target::File("a.rs".into()), failed: false, delegated: None },
            5.0,
        );
        g.apply(task("c1", "Read the docs", Some("late")), 5.0);
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "late".into(), kind: "Explore".into() }, 5.1);
        let gp = "general-purpose".to_string();
        assert_eq!(named(&g, "bg1"), (Some("Resolve PR 111 merge conflicts".into()), gp.clone(), 1));
        assert_eq!(named(&g, "bg2"), (Some("Review the branch".into()), gp.clone(), 1), "its rank is among the same task, not the same type");
        assert_eq!(named(&g, "fg"), (Some("Resolve PR 111 merge conflicts".into()), gp, 2), "the same task twice: told apart by its rank");
        assert_eq!(named(&g, "late").0.as_deref(), Some("Read the docs"));
    }

    #[test]
    fn untrusted_tasks_name_subagents_safely_and_apart() {
        let agents = [agent("c1", "api")];
        let look = |g: &Graph, id: &str| match g.scene(&[hub("api")], &agents, 9.0).node(&NodeKey::Subagent("c1".into(), id.into())).map(|n| n.look.clone()) {
            Some(NodeLook::Subagent { task, ordinal, .. }) => (task, ordinal),
            other => panic!("{other:?}"),
        };
        let mut g = Graph::default();
        let start = |g: &mut Graph, id: &str, at: f64| g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: id.into(), kind: "general-purpose".into() }, at);
        // Two given the very same description.
        for (n, id) in ["same1", "same2"].into_iter().enumerate() {
            start(&mut g, id, n as f64);
            g.apply(task("c1", "Review the branch", Some(id)), n as f64);
        }
        assert_eq!((look(&g, "same1").1, look(&g, "same2").1), (1, 2));
        // Two that differ only past what the graph shows of them: told apart too.
        let long = "Resolve the merge conflicts of the branch in crates/app";
        start(&mut g, "long1", 2.0);
        g.apply(task("c1", &format!("{long} first"), Some("long1")), 2.0);
        start(&mut g, "long2", 3.0);
        g.apply(task("c1", &format!("{long} second"), Some("long2")), 3.0);
        assert_eq!((look(&g, "long1").1, look(&g, "long2").1), (1, 2));
        // A huge description full of bidi controls: cut, and written out.
        let huge = "\u{202E}evil\u{2066}".repeat(800);
        start(&mut g, "huge", 4.0);
        g.apply(task("c1", &huge, Some("huge")), 4.0);
        let named = look(&g, "huge").0.unwrap();
        assert!(named.chars().count() <= PROMPT_CHARS, "{}", named.chars().count());
        assert!(named.starts_with("<U+202E>evil<U+2066>") && !named.chars().any(crate::shell::widgets::is_hidden), "{named}");
        // A description without words names nothing: its type stays its name.
        start(&mut g, "blank", 5.0);
        g.apply(task("c1", " \u{200B}\n", Some("blank")), 5.0);
        g.apply(task("c1", "", Some("blank")), 5.0);
        assert_eq!(look(&g, "blank"), (Some("<U+200B>".into()), 1));
        start(&mut g, "empty", 6.0);
        g.apply(task("c1", "  \n\t", Some("empty")), 6.0);
        assert_eq!(look(&g, "empty"), (None, 1));
    }

    #[test]
    fn without_its_id_a_task_names_only_the_one_stopped_subagent_it_can_be() {
        let mut g = Graph::default();
        g.apply(started("c1", "a"), 0.0);
        // Its answer comes once its subagent stopped; one that still runs is never named by a guess.
        g.apply(task("c1", "Too early", None), 0.5);
        assert_eq!(task_of(&g, "a"), None);
        g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: "a".into() }, 1.0);
        g.apply(started("c1", "b"), 1.0);
        g.apply(task("c1", "Find the PDF", None), 1.1);
        assert_eq!((task_of(&g, "a"), task_of(&g, "b")), (Some("Find the PDF"), None), "the stopped one, never the one that runs");
        // Two stopped and unnamed: which one is unknown, neither is named.
        g.apply(started("c1", "x"), 2.0);
        for id in ["b", "x"] {
            g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: id.into() }, 3.0);
        }
        g.apply(task("c1", "Which one", None), 3.1);
        assert_eq!((task_of(&g, "b"), task_of(&g, "x")), (None, None));
    }

    #[test]
    fn a_backfill_from_before_the_view_started_keeps_its_times() {
        // Right after the app started (its clock near 0), a tool call of twenty minutes ago.
        let mut g = Graph::default();
        let bash = ActivityInput::Tool { card: "c1".into(), subagent: None, subagent_kind: None, tool: "Bash".into(), target: Target::Command("make".into()), failed: false, delegated: None };
        g.record(bash, 1.0 - 20.0 * 60.0, false);
        assert_eq!(g.action("c1").map(Action::words).as_deref(), Some("Bash make"), "its last action is kept");
        assert_eq!(g.last_seen("c1"), Some(1.0 - 20.0 * 60.0));
        let active = super::super::stats::active_projects(&[agent("c1", "api")].map(|a| AgentSeen { state: AgentState::Idle, ..a }), |c| g.last_seen(c), 1.0);
        assert!(active.is_empty(), "twenty minutes ago is not active");
        // An older prompt does not clear it; a subagent from before does not make it look recent.
        g.record(ActivityInput::Prompt { card: "c1".into() }, -2000.0, false);
        g.record(started("c1", "s"), -1500.0, false);
        assert!(g.action("c1").is_some());
        assert_eq!(g.last_seen("c1"), Some(1.0 - 20.0 * 60.0));
        assert_eq!(Graph::default().last_seen("c1"), None);
    }

    #[test]
    fn subagents_of_one_type_are_told_apart_by_their_rank() {
        let mut g = Graph::default();
        for id in ["x", "y"] {
            g.apply(started("c1", id), 0.0);
        }
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "z".into(), kind: "Plan".into() }, 0.0);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 0.1);
        let ordinal = |id: &str| match &s.node(&NodeKey::Subagent("c1".into(), id.into())).unwrap().look {
            NodeLook::Subagent { ordinal, .. } => *ordinal,
            _ => 0,
        };
        assert_eq!((ordinal("x"), ordinal("y"), ordinal("z")), (1, 2, 1));
    }

    #[test]
    fn a_silent_subagent_is_forgotten_and_the_last_event_falls_back() {
        let mut g = Graph::default();
        g.apply(started("c1", "a"), 0.0);
        g.apply(tool("c1", None, "a.rs"), 1.0);
        g.apply(tool("gone", None, "b.rs"), 2.0);
        g.prune(SUBAGENT_SILENT - 1.0, |c| c != "gone");
        assert_eq!(g.running_subagents(), 1);
        assert_eq!(g.last_event().map(|l| l.card.as_str()), Some("c1"), "the one before the gone card's");
        g.prune(SUBAGENT_SILENT + 1.0, |_| true);
        assert_eq!(g.running_subagents(), 0, "silent too long");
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
        let bash = |t: f64, g: &mut Graph| {
            g.apply(
                ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: "c1".into(), subagent: None, tool: "Bash".into(), target: Target::Command("cargo test".into()) },
                t,
            )
        };
        bash(0.0, &mut g);
        bash(30.0, &mut g);
        bash(61.0, &mut g);
        assert_eq!(g.tool_calls_per_minute(61.0), 2);
        let s = g.scene(&[hub("api")], &[agent("c1", "api")], 61.2);
        assert!(s.motions.iter().any(|(m, along)| *m == Motion::Ring { at: NodeKey::Agent("c1".into()), failed: false } && *along > 0.0));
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
        g.apply(ActivityInput::Agent { card: "c1".into(), kind: AgentKind::Codex, command: None }, 0.0);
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
        g.apply(ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: "c1".into(), subagent: None, tool: String::new(), target: Target::File(String::new()) }, 0.0);
        g.apply(ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: "c1".into(), subagent: None, tool: "Edit".into(), target: Target::File("dir/".into()) }, 0.1);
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
    fn separators_tags_and_variation_selectors_are_written_out() {
        assert_eq!(shown("a\u{2028}b\u{2029}c", 50), "a<U+2028>b<U+2029>c");
        // Tag characters can spell a hidden text ("hi").
        assert_eq!(shown("ok\u{E0068}\u{E0069}\u{E007F}", 50), "ok<U+E0068><U+E0069><U+E007F>");
        assert_eq!(shown("x\u{FE00}y\u{FE0F}z\u{E0100}w\u{E01EF}", 80), "x<U+FE00>y<U+FE0F>z<U+E0100>w<U+E01EF>");
        assert_eq!(shown("caf\u{e9} \u{1F600}", 50), "caf\u{e9} \u{1F600}", "what is seen stays");
    }

    #[test]
    fn untrusted_tool_names_and_targets_are_cut_and_shown_safely() {
        let a = Action::new(&"T".repeat(10_000), Target::Command("rm \u{202E}fdp.exe".into()));
        let words = a.words();
        assert!(words.chars().count() <= 2 * TARGET_CHARS, "cut: {} chars", words.chars().count());
        assert!(!words.contains('\u{202E}'), "an override would flip what is drawn after it: {words:?}");
        let a = Action::new("Ed\u{1b}[2Jit\u{200B}", Target::None);
        assert!(!a.words().chars().any(|c| c.is_control() || c == '\u{200B}'), "{:?}", a.words());
    }

    #[test]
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
    fn what_moves_is_forgotten_even_while_the_view_is_closed() {
        let mut g = Graph::default();
        // An hour of a busy agent, the view closed (nothing calls `prune`).
        for n in 0..36_000 {
            g.apply(
                ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: "c1".into(), subagent: None, tool: "Bash".into(), target: Target::Command("ls".into()) },
                n as f64 * 0.1,
            );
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
        let told = BTreeMap::from([("sh".to_string(), (AgentKind::Codex, None))]);
        assert_eq!(agents_of(&w, &told).len(), 1, "told by hooks, but back to its shell");
        // Told under a command that tells nothing: an agent while that command runs, not after.
        let sh = w.cards.iter_mut().find(|c| c.id == "sh").unwrap();
        sh.set_info(SessionInfo { command: Some("node agent.js".into()), last_prompt: None, ..info(TermStatus::Running, None, false) });
        let told = BTreeMap::from([("sh".to_string(), (AgentKind::Codex, Some("node agent.js".to_string())))]);
        assert_eq!(agents_of(&w, &told).iter().find(|a| a.card == "sh").map(|a| a.kind), Some(AgentKind::Codex));
        let sh = w.cards.iter_mut().find(|c| c.id == "sh").unwrap();
        sh.set_info(SessionInfo { command: Some("vim notes.md".into()), last_prompt: None, ..info(TermStatus::Running, None, false) });
        assert_eq!(agents_of(&w, &told).len(), 1, "another program in the same terminal is no agent");
    }
}
