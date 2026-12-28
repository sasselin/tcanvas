//! Data shared by all slices: cards, projects (with their tiles), wires between projects.
//! Every slice reads the world; cross-cutting changes go through `Event`.

use std::collections::BTreeMap;

use egui::{Pos2, Rect, Vec2};

use crate::features::settings::Placement;
use crate::features::tiles::{self, Tiles};
use protocol::{Priority, SESSION_PREFIX, SessionInfo, TaskList, TermStatus, WaitingFor};
use serde::{Deserialize, Serialize};

use super::i18n::t;
use super::repo::RepoKey;

pub type CardId = String;
pub type ProjectId = String;

/// Wall clock in Unix seconds (age of modified files).
pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub id: CardId,
    /// Name chosen by the user; otherwise the title is derived from the command or folder.
    pub name: Option<String>,
    /// Starting folder (updated from the agent for restoring).
    pub cwd: Option<String>,
    /// Group (project) the terminal belongs to: always set once in the `World`, missing only from
    /// older layouts (see `World::recover_cards`).
    #[serde(default)]
    pub project: Option<ProjectId>,
    /// Where its tile was drawn at the last frame: `None` when it is not on screen (another
    /// project, a tab behind another one, another terminal full screen).
    #[serde(skip)]
    pub screen: Option<Rect>,
    #[serde(skip)]
    pub info: Option<SessionInfo>,
    /// A notification is waiting for the user to look at this terminal.
    #[serde(skip)]
    pub attention: bool,
    /// This card's tmux client has exited (session killed, `exit`…).
    #[serde(skip)]
    pub pty_dead: bool,
    /// When it last got the keyboard (`World::note_focus`): the jump palette lists the latest first.
    #[serde(skip)]
    pub recent: u64,
    /// The coding agent's wait for a message that the user already looked at (`Card::wait_seen`).
    /// In memory only: after a restart, a wait shows as new once.
    #[serde(skip)]
    pub seen: Option<SeenWait>,
}

/// Which wait for a message the user looked at: while it was on, its terminal got the keyboard or
/// the user typed or clicked in it (`World::engage`). Having looked is the answer; a new turn end is
/// a new wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeenWait {
    /// The turn that ended (`SessionInfo::agent_turn_mark`): seen for as long as the mark stays.
    Turn(String),
    /// No turn mark (no hooks, an older agent): seen until the wait ends.
    Untracked,
}

impl Card {
    pub fn new(cwd: Option<String>) -> Self {
        Self::with_id(new_id(), cwd)
    }

    pub fn with_id(id: CardId, cwd: Option<String>) -> Self {
        Self { id, name: None, cwd, project: None, screen: None, info: None, attention: false, pty_dead: false, recent: 0, seen: None }
    }

    pub fn session(&self) -> String {
        format!("{SESSION_PREFIX}{}", self.id)
    }

    /// What the terminal asks of the user: its status, except that a wait for a message already
    /// looked at (`wait_seen`) asks nothing and counts as idle.
    pub fn status(&self) -> Option<TermStatus> {
        if self.pty_dead {
            return Some(TermStatus::Dead);
        }
        if self.wait_seen() {
            return Some(TermStatus::Idle);
        }
        self.info.as_ref().map(|i| i.status)
    }

    /// Its coding agent's turn is over and it expects a message (not a permission nor a choice,
    /// nor anything unknown: those stay until answered).
    pub fn waits_for_message(&self) -> bool {
        !self.pty_dead && self.info.as_ref().is_some_and(|i| i.status == TermStatus::WaitingInput && i.waiting_for == Some(WaitingFor::Message))
    }

    /// It waits for a message, and the user already looked at this very wait (same turn).
    pub fn wait_seen(&self) -> bool {
        let Some(info) = self.info.as_ref().filter(|_| self.waits_for_message()) else { return false };
        match (&self.seen, &info.agent_turn_mark) {
            (Some(SeenWait::Turn(seen)), Some(mark)) => seen == mark,
            (Some(SeenWait::Untracked), None) => true,
            _ => false,
        }
    }

    /// Its coding agent's turn is over but its background work runs (shown as running).
    pub fn in_background(&self) -> bool {
        !self.pty_dead && self.info.as_ref().is_some_and(|i| i.background && i.status == TermStatus::Running)
    }

    /// The word of its status: "agent ready" for a wait already looked at, "in background" while
    /// its agent's background work runs.
    pub fn status_word(&self) -> Option<&'static str> {
        if self.wait_seen() {
            return Some(t().status_agent_ready);
        }
        if self.in_background() {
            return Some(t().status_background);
        }
        self.status().map(|s| t().status(s))
    }

    /// The user acts on it (`World::engage`): a wait for a message on now is seen.
    pub fn see(&mut self) {
        if self.waits_for_message() && !self.wait_seen() {
            let mark = self.info.as_ref().and_then(|i| i.agent_turn_mark.clone());
            self.seen = Some(mark.map_or(SeenWait::Untracked, SeenWait::Turn));
        }
    }

    /// Takes what the agent says of its session. A seen wait is forgotten once it is over for good:
    /// another turn mark, or, without marks, the end of the wait. A wait that starts is never seen
    /// at once, even in the terminal that has the keyboard: the user may be reading another tile, or
    /// be away. A turn over with background work running calls nobody: an alert left from before
    /// (the wait it may have had) is dropped (`attention`, the rail's bell, the border).
    pub fn set_info(&mut self, info: SessionInfo) {
        let over = match &self.seen {
            Some(SeenWait::Turn(seen)) => info.agent_turn_mark.as_ref() != Some(seen),
            Some(SeenWait::Untracked) => info.agent_turn_mark.is_some() || info.status != TermStatus::WaitingInput || info.waiting_for != Some(WaitingFor::Message),
            None => false,
        };
        if over {
            self.seen = None;
        }
        let was_background = self.in_background();
        self.info = Some(info);
        if self.in_background() && !was_background {
            self.attention = false;
        }
    }

    pub fn current_cwd(&self) -> Option<&str> {
        self.info.as_ref().and_then(|i| i.cwd.as_deref()).or(self.cwd.as_deref())
    }

    pub fn title(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        if let Some(cmd) = self.info.as_ref().and_then(|i| i.command.as_deref()) {
            return short_command(cmd);
        }
        match self.current_cwd() {
            Some(cwd) => basename(cwd).to_string(),
            None => "terminal".into(),
        }
    }
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("/")
}

/// `/usr/bin/python3 -m http.server` → `python3 -m http.server`, truncated to 40 characters.
fn short_command(cmd: &str) -> String {
    let mut parts = cmd.splitn(2, ' ');
    let prog = basename(parts.next().unwrap_or_default());
    let full = match parts.next() {
        Some(rest) => format!("{prog} {rest}"),
        None => prog.to_string(),
    };
    if full.chars().count() > 40 { format!("{}…", full.chars().take(39).collect::<String>()) } else { full }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub color: [u8; 3],
    /// Its terminals as tiles: each of its cards exactly once (`World::sync_tiles`). Missing from
    /// older layouts: rebuilt from the cards' old rectangles (see `persistence`).
    #[serde(default)]
    pub tiles: Tiles,
    /// Linked folder: the project's new terminals open there, and its changes are tracked.
    pub cwd: Option<String>,
    /// Commands offered when adding a terminal to the group (missing from older layouts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<CommandTemplate>,
    /// Texts offered in the menu of the group's terminals (missing from older layouts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<QuickMessage>,
    /// Where the group's new worktrees go: a template (`protocol::parse_location`); `None`:
    /// `protocol::DEFAULT_WORKTREE_LOCATION` (missing from older layouts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_location: Option<String>,
    /// How the group starts its tasks (missing from older layouts: the defaults).
    #[serde(default, skip_serializing_if = "TaskSettings::is_default")]
    pub task_settings: TaskSettings,
    /// How the group's branches were last merged from the review, offered first next time
    /// (`None`: never; missing from older layouts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_strategy: Option<protocol::MergeStrategy>,
    /// Repositories of its folder that are not shown nor watched (absolute paths; see `shell::repo`;
    /// missing from older layouts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_repos: Vec<String>,
    /// Those the agent held (`World::held_repos`) that the user asked to follow all the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_repos: Vec<String>,
    /// Repositories the user added to the project wherever they are (absolute paths), besides those
    /// found in its folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_repos: Vec<String>,
}

/// How a group starts its tasks (see `features::tasks::start`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSettings {
    /// What the task's agent gets as its prompt, with placeholders (`None`: the default one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// What the branch names of the group's tasks start with (`None`: the default one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_prefix: Option<String>,
    /// Start without the confirmation (it still shows when a dependency is not finished).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_confirm: bool,
}

impl TaskSettings {
    pub fn is_default(&self) -> bool {
        *self == TaskSettings::default()
    }
}

/// A named command line a group's new terminal can start with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandTemplate {
    pub name: String,
    pub command: String,
    /// The group starts its tasks with this one (at most one per group; missing from older
    /// layouts).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub task: bool,
}

/// A named text a group's terminals can be sent from their menu, as one paste.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickMessage {
    pub name: String,
    pub text: String,
    /// Press Enter after the text (submits it).
    #[serde(default = "press_enter")]
    pub enter: bool,
}

fn press_enter() -> bool {
    true
}

impl Default for QuickMessage {
    fn default() -> Self {
        Self { name: String::new(), text: String::new(), enter: press_enter() }
    }
}

/// Id of the group holding the terminals found without one.
pub const RECOVERED_PROJECT: &str = "recovered";

/// Orange the palette offered before amber came to mean "waiting": a saved group that holds it is
/// shown with the brown that took its place.
pub const RETIRED_ORANGE: [u8; 3] = [230, 150, 60];

pub const PROJECT_COLORS: [[u8; 3]; 8] = [[94, 129, 244], [46, 170, 140], [173, 124, 92], [200, 90, 160], [130, 110, 220], [220, 80, 80], [70, 160, 200], [160, 170, 70]];

/// A link between two groups (projects).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wire {
    pub from: ProjectId,
    pub to: ProjectId,
}

impl Wire {
    pub fn touches(&self, id: &str) -> bool {
        self.from == id || self.to == id
    }
    pub fn same_as(&self, a: &str, b: &str) -> bool {
        (self.from == a && self.to == b) || (self.from == b && self.to == a)
    }
    /// The end that is not `id`.
    pub fn other(&self, id: &str) -> &str {
        if self.from == id { &self.to } else { &self.from }
    }
}

/// The task a card was started for: what its header shows next to its title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardTask {
    pub reference: String,
    pub title: String,
}

/// The git worktree holding a card's folder: what its branch badge shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardWorktree {
    /// Folder of the worktree.
    pub path: String,
    /// `None`: detached HEAD.
    pub branch: Option<String>,
    /// Folder name of a linked worktree; `None` for the main checkout.
    pub linked: Option<String>,
}

/// Tokens and what they would cost through the API (an estimate; kept by the `usage` slice).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UsageFigures {
    pub tokens: protocol::Tokens,
    pub cost: crate::features::settings::Cost,
}

/// What a card's coding agent used (its current or last conversation), and what its title bar
/// shows of it (kept by the `usage` slice).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardUsage {
    /// The model's short name (`Opus 5.5`).
    pub model: Option<String>,
    pub conversation: UsageFigures,
    /// The chip: model, tokens and cost; then the cost alone, for a narrow title bar.
    pub chip: String,
    pub chip_short: String,
    /// Its hover text (every figure) and its accessibility name.
    pub hint: String,
    pub a11y: String,
}

/// What a project's cards used, and how the header says it (kept by the `usage` slice).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectUsage {
    pub figures: UsageFigures,
    /// Tokens and cost; then the cost alone.
    pub text: String,
    pub short: String,
    pub hint: String,
    pub a11y: String,
}

/// Why a row is in the "Your turn" queue, in the queue's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QueueKind {
    /// A terminal or its coding agent asks for permission or input.
    Waiting,
    /// A task in review.
    Review,
    /// A terminal failed or ended, not looked at yet.
    Alert,
    /// A task to do that waits for nothing unfinished.
    Ready,
}

impl QueueKind {
    /// Someone waits for the user (the count of "Your turn" holds these; ready tasks only wait to be started).
    pub fn needs_user(self) -> bool {
        self != QueueKind::Ready
    }
}

/// What a queue row is about: the identity its row keeps while others come and go.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum QueueKey {
    Card(CardId),
    /// A task of the list `list` (its key: groups of one repository share it).
    Task {
        list: String,
        task: String,
    },
}

/// A task named by a queue row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueTask {
    /// The group whose list shows it.
    pub project: ProjectId,
    pub id: String,
    pub reference: String,
    /// One line.
    pub title: String,
    pub priority: Priority,
}

/// One row of the "Your turn" queue (kept by the `queue` slice, in its order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueEntry {
    pub key: QueueKey,
    pub kind: QueueKind,
    /// Its group (`None`: a terminal outside any group).
    pub project: Option<ProjectId>,
    /// The card it is about, or the live card of its task.
    pub card: Option<CardId>,
    /// The task it is about, or the task its card was started for.
    pub task: Option<QueueTask>,
    /// The card's status (the one that put it here, or its task's card's).
    pub status: Option<TermStatus>,
    /// The card failed or stopped, its alert not looked at (shown on a task's row too).
    pub card_alert: bool,
    /// One line from the terminal: the question it shows, or the last prompt it was given.
    pub detail: Option<String>,
    /// Unix seconds: since when its cause has been seen (a card's), or the task's last change.
    pub since: u64,
}

#[derive(Default)]
pub struct World {
    pub cards: Vec<Card>,
    pub projects: Vec<Project>,
    pub wires: Vec<Wire>,
    /// The room the open project's tiles share (between the header, the rail, the drawer and the
    /// status bar), measured at each frame. `None` until the first one (`tiles_room`).
    pub room: Option<Rect>,
    /// Size of a terminal cell at the normal text size, measured at each frame (zero until the
    /// first one): it turns the smallest tile of the settings into points.
    pub cell: Vec2,
    /// The open project, the only one displayed. `None` only without any project (and until the
    /// first frame, see `Spaces::keep_open`).
    pub space: Option<ProjectId>,
    /// Card that receives keyboard input.
    pub focused: Option<CardId>,
    /// The card that had the keyboard before something borrowed it (`Event::BorrowKeyboard`).
    pub keyboard_owner: Option<CardId>,
    /// The filter field of the status bar has the keyboard (by filters).
    pub filter_typing: bool,
    /// The terminal being answered from "Your turn", while the reply's field is open (by queue), with
    /// the keyboard or not: only a click on a terminal, or going to one, gives a terminal the
    /// keyboard.
    pub replying_to: Option<CardId>,
    /// That field has the keyboard (by queue).
    pub reply_typing: bool,
    /// The rail is collapsed (saved). A narrow window shows it collapsed too, without changing this.
    pub rail_collapsed: bool,
    /// The list of the "Your turn" queue is hidden in the rail (saved).
    pub queue_hidden: bool,
    /// The activity view takes the room of the tiles (only the `activity` slice sets it).
    pub activity_open: bool,
    /// The drawer's open tab (saved), at most one of the two: only the `drawer` slice sets them
    /// (`drawer::open_tab` reads them).
    pub changes_open: bool,
    pub tasks_open: bool,
    /// Height of the drawer once set by hand (saved). `None`: a share of the room.
    pub drawer_height: Option<f32>,
    /// Width of the list next to the diff once set by hand (saved). `None`: the default one.
    pub changes_list_width: Option<f32>,
    /// Long diff lines wrap inside the drawer (saved).
    pub changes_wrap: bool,
    /// Diffs show the old text next to the new one, where the drawer is wide enough (saved).
    pub diff_side_by_side: bool,
    /// The app's settings (saved; only the `settings` slice changes them).
    pub settings: crate::features::settings::Settings,
    /// Last file modification seen in each project's linked folder (Unix seconds), and in each of its
    /// repositories (`shell::repo::key`).
    pub file_activity: BTreeMap<ProjectId, u64>,
    /// Number of uncommitted files in each project's linked folder (all its repositories together),
    /// and in each of its repositories (`shell::repo::key`).
    pub change_counts: BTreeMap<ProjectId, usize>,
    /// The repositories found in the folder of each project that is outside git, hidden ones included
    /// (absolute paths, kept by the `changes` slice; read them with `shell::repo`).
    pub found_repos: BTreeMap<ProjectId, Vec<String>>,
    /// Those whose own git configuration runs programs: not shown before the user says so.
    pub held_repos: BTreeMap<ProjectId, Vec<String>>,
    /// Each project's folder as the agent resolved it (the top of its repository when it is in git), and
    /// whether it is in git (kept by the `changes` slice).
    pub roots: BTreeMap<ProjectId, (String, bool)>,
    /// Why the agent cannot read a watched folder, by repository key (kept by the `changes` slice).
    pub folder_problems: BTreeMap<RepoKey, protocol::Problem>,
    /// Where a new repository of each project can go (`ChangeSet::place`).
    pub places: BTreeMap<ProjectId, String>,
    /// The linked worktrees of each repository of those projects (kept by the `worktrees` slice).
    pub repo_worktrees: BTreeMap<RepoKey, Vec<String>>,
    /// Who works in each of these repositories now (kept by the `repo_work` slice; no entry: nobody).
    pub repo_work: BTreeMap<RepoKey, Vec<crate::features::repo_work::Work>>,
    /// In the projects with several repositories: the one the "Changes" tab shows (kept by the
    /// `changes` slice): the header always has its button.
    pub shown_repos: BTreeMap<ProjectId, RepoKey>,
    /// The one the user picked (kept by the `changes` slice; no entry: the whole folder): new terminals
    /// open in it (`World::active_repo`, `active_folder`).
    pub active_repos: BTreeMap<ProjectId, RepoKey>,
    /// Worktree folder the "Changes" tab shows instead of the group's folder (kept by the
    /// `changes` slice, picked in the branch menu). By repository key, like the two below.
    pub viewed_worktrees: BTreeMap<RepoKey, String>,
    /// Worktree folder whose branch that tab reviews, for the groups in review mode (kept by the
    /// `changes` slice).
    pub reviewed_worktrees: BTreeMap<RepoKey, String>,
    /// The git worktree each card's folder is in (kept by the `worktrees` slice).
    pub card_worktrees: BTreeMap<CardId, CardWorktree>,
    /// What each card's coding agent used, priced (kept by the `usage` slice; no entry: nothing known).
    pub card_usage: BTreeMap<CardId, CardUsage>,
    /// The same, for each project's cards together.
    pub project_usage: BTreeMap<ProjectId, ProjectUsage>,
    /// The task each card was started for (kept by the `tasks` slice).
    pub card_tasks: BTreeMap<CardId, CardTask>,
    /// The task list each group shows (kept by the `tasks` slice, for the groups it follows).
    pub task_lists: BTreeMap<ProjectId, TaskList>,
    /// Goes up whenever `task_lists` changes.
    pub task_lists_rev: u64,
    /// What needs the user now, in order (kept by the `queue` slice).
    pub queue: Vec<QueueEntry>,
    /// Repository keys known to be in git: the groups whose folder is, and each repository of those
    /// whose folder holds several (kept by the `worktrees` slice): they offer
    /// to create a worktree.
    pub git_groups: std::collections::BTreeSet<RepoKey>,
    /// The connected agent cannot review branches (an older one; kept by the `changes` slice):
    /// the "Review" actions are disabled.
    pub review_unsupported: bool,
    pub window_focused: bool,
    /// Incremented on every change that needs saving.
    pub revision: u64,
    next_focus: u64,
    /// The revision and the numbers of cards and projects at the last `recover_cards`: nothing to
    /// check again while they stay the same.
    recovered_at: Option<(u64, usize, usize)>,
}

impl World {
    pub fn touch(&mut self) {
        self.revision += 1;
    }

    pub fn card(&self, id: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.id == id)
    }

    pub fn card_mut(&mut self, id: &str) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.id == id)
    }

    pub fn card_by_session(&self, session: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.session() == session)
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The user acts on this terminal: it gets the keyboard (a click, `GoToCard`, Ctrl+Shift+J, a
    /// row, the keyboard given back), or they type or click in it. Its wait for a message on now is
    /// seen (`Card::see`): it leaves "Your turn" and calls nobody any more. Merely keeping the
    /// keyboard from before the wait started is no look. Only in a focused window, and not while a
    /// reply to it is open: the user is answering it from its row.
    pub fn engage(&mut self, id: &str) {
        if !self.window_focused || self.replying_to.as_deref() == Some(id) {
            return;
        }
        if let Some(card) = self.card_mut(id) {
            card.see();
        }
    }

    /// The card just got the keyboard.
    pub fn note_focus(&mut self, id: &str) {
        self.next_focus += 1;
        let at = self.next_focus;
        if let Some(c) = self.card_mut(id) {
            c.recent = at;
        }
    }

    /// Adds a card; in a project, its tile is placed at once (`place_tile`).
    /// It counts as the latest one used (`Card::recent`), even opened in the background: the jump
    /// palette lists it first.
    pub fn add_card(&mut self, card: Card) {
        let id = card.id.clone();
        let placed = card.project.is_some();
        self.cards.push(card);
        self.note_focus(&id);
        if placed {
            self.place_tile(&id);
        }
        self.touch();
    }

    /// Adds a card in its project at `spot` of the tile of `target` (else the last one), as the user
    /// said: the placement setting is not asked. Beside a tile whose new half would be smaller than
    /// the smallest tile, it becomes a tab of it instead ("Split right" in a small tile). Like
    /// `add_card`, it counts as the latest one used, and a tab it makes while a reply is open stays
    /// behind the shown one.
    pub fn add_card_at(&mut self, card: Card, spot: tiles::Spot, target: Option<&str>) {
        let (id, project, keep) = (card.id.clone(), card.project.clone(), self.settings.keep);
        let (show, room, rule) = (self.replying_to.is_none(), self.tiles_room(), self.split_rule());
        self.cards.push(card);
        self.note_focus(&id);
        if let Some(p) = project.and_then(|project| self.projects.iter_mut().find(|p| p.id == project)) {
            let spot = match spot {
                tiles::Spot::Beside(side) => match p.tiles.target_or_last(target) {
                    Some(t) if !tiles::fits_beside(&p.tiles, &t, side, room, rule) => tiles::Spot::Tab,
                    _ => spot,
                },
                tiles::Spot::Tab => spot,
            };
            tiles::put(&mut p.tiles, &id, target, spot, keep, show);
        }
        self.touch();
    }

    /// The focused terminal, when it is in `project`: the tile a new terminal goes next to.
    pub fn focused_in(&self, project: &str) -> Option<CardId> {
        self.focused.clone().filter(|f| self.card(f).is_some_and(|c| c.project.as_deref() == Some(project)))
    }

    /// Removes a card and its tile: its tile's room goes to its neighbor (in Grid mode, the grid
    /// is rebuilt).
    pub fn remove_card(&mut self, id: &str) {
        self.take_tile(id);
        self.cards.retain(|c| c.id != id);
        if self.focused.as_deref() == Some(id) {
            self.focused = None;
        }
        self.touch();
    }

    /// Moves a card to another project: out of its tiles, into the other's, by the placement rule.
    pub fn move_card(&mut self, id: &str, project: &str) {
        if self.project(project).is_none() || self.card(id).is_none_or(|c| c.project.as_deref() == Some(project)) {
            return;
        }
        // Its text size goes with it.
        let size = self.tiles_of(id).map(|t| t.text_size(id));
        self.take_tile(id);
        if let Some(c) = self.card_mut(id) {
            c.project = Some(project.to_string());
        }
        self.place_tile(id);
        if let (Some(size), Some(t)) = (size, self.tiles_mut(project)) {
            t.set_text_size(id, size);
        }
        self.touch();
    }

    /// The room the tiles are laid out in: the measured one, or a usual window's until the first
    /// frame.
    pub fn tiles_room(&self) -> Rect {
        self.room.filter(|r| r.is_positive()).unwrap_or(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0)))
    }

    /// How a new terminal splits the active one, from the settings.
    pub fn split_rule(&self) -> tiles::SplitRule {
        tiles::SplitRule { keep: self.settings.keep, min: tiles::min_tile(self.settings.min_tile, self.cell) }
    }

    /// Puts the card in its project's tiles by the placement setting, next to the focused terminal
    /// when that one is in the same project (else the last tile). Nothing when it is already there.
    fn place_tile(&mut self, id: &str) {
        let Some(project) = self.card(id).and_then(|c| c.project.clone()) else { return };
        let target = self.focused_in(&project).filter(|f| f != id);
        let (room, rule, placement) = (self.tiles_room(), self.split_rule(), self.settings.placement);
        let busy = self.replying_to.clone();
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project) {
            tiles::place(&mut p.tiles, id, target.as_deref(), room, rule, placement, busy.as_deref());
        }
    }

    /// Takes the card out of its project's tiles (the grid rebuilt in Grid mode).
    fn take_tile(&mut self, id: &str) {
        let Some(project) = self.card(id).and_then(|c| c.project.clone()) else { return };
        let grid = self.settings.placement == Placement::Grid;
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project)
            && p.tiles.remove(id)
            && grid
        {
            p.tiles.rebuild_grid();
        }
    }

    /// Makes every project's tiles hold exactly its cards, each once: the missing ones are placed
    /// by the placement setting, the unknown ones go. Returns whether anything changed.
    pub fn sync_tiles(&mut self) -> bool {
        let (room, rule, placement) = (self.tiles_room(), self.split_rule(), self.settings.placement);
        let busy = self.replying_to.as_deref();
        let mut changed = false;
        for p in &mut self.projects {
            let ids: Vec<CardId> = self.cards.iter().filter(|c| c.project.as_deref() == Some(p.id.as_str())).map(|c| c.id.clone()).collect();
            changed |= p.tiles.ensure(&ids, |t, id| tiles::place(t, id, None, room, rule, placement, busy));
        }
        if changed {
            self.touch();
        }
        changed
    }

    /// The tiles of the card's project.
    pub fn tiles_of(&self, card: &str) -> Option<&Tiles> {
        self.card(card).and_then(|c| self.project_of(c)).map(|p| &p.tiles)
    }

    /// The tiles of a project, to change them.
    pub fn tiles_mut(&mut self, project: &str) -> Option<&mut Tiles> {
        self.projects.iter_mut().find(|p| p.id == project).map(|p| &mut p.tiles)
    }

    /// Where the card's tile is when its project is open (its tile's, for a tab behind another).
    pub fn tile_rect(&self, card: &str) -> Option<Rect> {
        let tiles = self.tiles_of(card)?;
        tiles::tile_rect(tiles, card, self.tiles_room())
    }

    /// Shows the card in its tile (its tab in front) and, when another terminal of its project is
    /// full screen, moves full screen to it: going to a terminal on purpose.
    /// A terminal it hides keeps no keyboard: the focused one loses it, the one waiting to get it
    /// back no longer does, so that nothing is typed into a terminal out of sight.
    pub fn show_in_tile(&mut self, card: &str) {
        let Some(project) = self.card(card).and_then(|c| c.project.clone()) else { return };
        let room = self.tiles_room();
        if let Some(t) = self.tiles_mut(&project) {
            let before = t.clone();
            t.set_active(card);
            // The factor is always measured; the setting applies when drawing (`text_scale`).
            t.follow_to(card, room, true);
            if *t != before {
                self.touch();
            }
        }
        if self.focused.as_deref().is_some_and(|f| !self.visible_in_tile(f)) {
            self.focused = None;
        }
        if self.keyboard_owner.as_deref().is_some_and(|f| !self.visible_in_tile(f)) {
            self.keyboard_owner = None;
        }
    }

    /// The card is on screen: its project open, and its tile shows it (no other tab in front, no
    /// other terminal full screen). Unlike `Card::screen`, true as soon as the tree says so.
    pub fn visible_in_tile(&self, card: &str) -> bool {
        self.card(card).is_some_and(|c| self.shows_card(c)) && self.tiles_of(card).is_some_and(|t| t.shows(card))
    }

    /// Group the card belongs to.
    pub fn project_of(&self, card: &Card) -> Option<&Project> {
        card.project.as_deref().and_then(|id| self.project(id))
    }

    /// Member terminals of the group.
    pub fn members<'a>(&'a self, project: &'a str) -> impl Iterator<Item = &'a Card> + 'a {
        self.cards.iter().filter(move |c| c.project.as_deref() == Some(project))
    }

    /// The card's title, with its rank when other terminals of its project have the same one.
    pub fn told_apart(&self, card: &Card) -> String {
        let title = card.title();
        let mut same = self.cards.iter().filter(|c| c.project == card.project && (c.id == card.id || c.title() == title));
        let rank = same.by_ref().position(|c| c.id == card.id);
        match rank {
            Some(at) if at > 0 || same.next().is_some() => format!("{title} ({})", at + 1),
            _ => title,
        }
    }

    /// Every group reachable from `id` through the wires, each with the neighbor of `id` the
    /// shortest way goes through (itself when it is linked directly).
    fn chain<'a>(&'a self, id: &'a str) -> Vec<(&'a str, &'a str)> {
        let mut seen: Vec<(&str, &str)> = vec![(id, id)];
        let mut next = 0;
        while next < seen.len() {
            let (at, via) = seen[next];
            next += 1;
            for w in self.wires.iter().filter(|w| w.touches(at)) {
                let other = w.other(at);
                if !seen.iter().any(|(s, _)| *s == other) && self.project(other).is_some() {
                    seen.push((other, if at == id { other } else { via }));
                }
            }
        }
        seen.remove(0);
        seen
    }

    /// Every group reachable from `id` through the wires (directly or through other groups),
    /// without `id` itself, sorted by name.
    pub fn linked_groups(&self, id: &str) -> Vec<&Project> {
        let mut out: Vec<&Project> = self.chain(id).into_iter().filter_map(|(p, _)| self.project(p)).collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        out
    }

    /// The group linked to `id` that leads to `other`. `None`: linked directly, or not at all.
    pub fn linked_through(&self, id: &str, other: &str) -> Option<&Project> {
        self.chain(id).into_iter().find(|(p, via)| *p == other && via != p).and_then(|(_, via)| self.project(via))
    }

    /// Adds an empty group, in the next color. Returns its id.
    pub fn new_project(&mut self, name: String) -> ProjectId {
        self.add_project(new_id(), name)
    }

    fn add_project(&mut self, id: ProjectId, name: String) -> ProjectId {
        self.projects.push(Project {
            id: id.clone(),
            name,
            color: PROJECT_COLORS[self.projects.len() % PROJECT_COLORS.len()],
            tiles: Tiles::default(),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: TaskSettings::default(),
            merge_strategy: None,
            hidden_repos: Vec::new(),
            trusted_repos: Vec::new(),
            added_repos: Vec::new(),
        });
        self.touch();
        id
    }

    /// Puts the terminals without a group in the group of recovered terminals, created when there
    /// is none (a terminal outside every group could not be reached), then makes every project's
    /// tiles hold exactly its cards (`sync_tiles`).
    /// Runs after every dispatch: nothing is done while no change was made since the last time (the
    /// revision, the numbers of cards and projects).
    pub fn recover_cards(&mut self) {
        let mark = |w: &World| (w.revision, w.cards.len(), w.projects.len());
        if self.recovered_at == Some(mark(self)) {
            return;
        }
        if self.cards.iter().any(|c| c.project.is_none()) {
            if self.project(RECOVERED_PROJECT).is_none() {
                self.add_project(RECOVERED_PROJECT.into(), t().recovered_project.into());
            }
            for c in self.cards.iter_mut().filter(|c| c.project.is_none()) {
                c.project = Some(RECOVERED_PROJECT.into());
            }
            self.touch();
        }
        self.sync_tiles();
        self.recovered_at = Some(mark(self));
    }

    /// The card is part of the open group.
    pub fn shows_card(&self, card: &Card) -> bool {
        card.project.is_some() && card.project.as_deref() == self.open_group().map(|p| p.id.as_str())
    }

    /// The open group: the only one shown. `None` only without any group.
    pub fn open_group(&self) -> Option<&Project> {
        self.space.as_deref().and_then(|id| self.project(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> Card {
        Card::new(None)
    }

    fn linked_names(w: &World, id: &str) -> Vec<String> {
        w.linked_groups(id).into_iter().map(|p| p.name.clone()).collect()
    }

    #[test]
    fn linked_groups_follow_the_whole_chain_sorted_by_name() {
        let mut w = World::default();
        for (id, name) in [("s", "shop"), ("w", "Wordpress"), ("o", "outils"), ("x", "alone")] {
            w.projects.push(Project {
                id: id.into(),
                name: name.into(),
                color: [0; 3],
                tiles: Tiles::default(),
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
        }
        let wire = |a: &str, b: &str| Wire { from: a.into(), to: b.into() };
        w.wires = vec![wire("s", "w"), wire("w", "o"), wire("o", "gone")];
        assert_eq!(linked_names(&w, "s"), ["outils", "Wordpress"], "through wordpress, case-insensitive order");
        assert_eq!(linked_names(&w, "o"), ["shop", "Wordpress"]);
        assert!(linked_names(&w, "x").is_empty(), "isolated group");
        // A cycle does not loop or repeat a group.
        w.wires.push(wire("o", "s"));
        assert_eq!(linked_names(&w, "w"), ["outils", "shop"]);
    }

    #[test]
    fn an_indirect_link_names_the_neighbor_it_goes_through() {
        let mut w = World::default();
        let ids: Vec<String> = ["a", "b", "c", "d"].map(|n| w.new_project(n.into())).to_vec();
        let wire = |a: usize, b: usize| Wire { from: ids[a].clone(), to: ids[b].clone() };
        w.wires = vec![wire(0, 1), wire(2, 1), wire(2, 3)];
        let via = |w: &World, a: usize, b: usize| w.linked_through(&ids[a], &ids[b]).map(|p| p.name.clone());
        assert_eq!(via(&w, 0, 1), None, "linked directly");
        assert_eq!(via(&w, 0, 2).as_deref(), Some("b"));
        assert_eq!(via(&w, 0, 3).as_deref(), Some("b"), "the neighbor, not the last step");
        assert_eq!(via(&w, 3, 0).as_deref(), Some("c"));
        w.wires.push(wire(3, 0));
        assert_eq!(via(&w, 0, 3), None, "its own link now");
        assert_eq!(via(&w, 0, 0), None);
    }

    #[test]
    fn titles_fall_back_from_name_to_command_to_cwd() {
        let mut c = card();
        assert_eq!(c.title(), "terminal");
        c.cwd = Some("/home/me/project/".into());
        assert_eq!(c.title(), "project");
        c.info = Some(SessionInfo {
            session: c.session(),
            status: TermStatus::Running,
            command: Some("/usr/bin/python3 -m http.server".into()),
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
        });
        assert_eq!(c.title(), "python3 -m http.server");
        c.name = Some("API".into());
        assert_eq!(c.title(), "API");
    }

    fn agent_info(status: TermStatus, waiting_for: Option<WaitingFor>, turn: Option<&str>) -> SessionInfo {
        SessionInfo {
            session: "tc_a".into(),
            status,
            waiting_for,
            message_to: None,
            background: false,
            command: Some("claude".into()),
            cwd: None,
            last_exit: None,
            last_duration_secs: None,
            tail: vec![],
            agent_session_id: Some("s".into()),
            agent_transcript: None,
            last_prompt: None,
            agent_prompt_mark: None,
            agent_turn_mark: turn.map(String::from),
            agent_prompt_head: None,
            agent_turn_head: None,
        }
    }

    #[test]
    fn a_wait_for_a_message_once_looked_at_stays_seen_for_its_turn_only() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        use TermStatus::*;
        let message = |turn| agent_info(WaitingInput, Some(WaitingFor::Message), turn);
        let mut c = card();
        c.set_info(message(Some("t1")));
        assert_eq!((c.status(), c.wait_seen()), (Some(WaitingInput), false), "not looked at yet");
        c.see();
        assert_eq!((c.status(), c.status_word()), (Some(Idle), Some("agent prêt")), "looked at: calm, still named");
        // Back to work for a moment and waiting again in the same turn: still the wait looked at.
        c.set_info(agent_info(Running, None, Some("t1")));
        assert_eq!(c.status(), Some(Running));
        c.set_info(message(Some("t1")));
        assert!(c.wait_seen());
        // A new turn end is a new wait.
        c.set_info(message(Some("t2")));
        assert_eq!((c.status(), c.seen.clone()), (Some(WaitingInput), None));
        // Not even one that starts in the terminal with the keyboard: the user may look elsewhere.
        c.set_info(message(Some("t3")));
        assert!(!c.wait_seen());
        // A dead terminal is dead, seen or not.
        c.pty_dead = true;
        assert_eq!(c.status(), Some(Dead));
    }

    #[test]
    fn without_turn_marks_a_seen_wait_lasts_until_the_wait_ends() {
        use TermStatus::*;
        let message = agent_info(WaitingInput, Some(WaitingFor::Message), None);
        let mut c = card();
        c.set_info(message.clone());
        c.see();
        assert_eq!(c.seen, Some(SeenWait::Untracked));
        c.set_info(message.clone());
        assert!(c.wait_seen(), "the same wait, reported again");
        c.set_info(agent_info(Running, None, None));
        assert_eq!(c.seen, None);
        c.set_info(message);
        assert!(!c.wait_seen(), "the next wait is new");
    }

    #[test]
    fn looking_never_settles_a_question_nor_an_unknown_wait() {
        use TermStatus::*;
        for waiting_for in [Some(WaitingFor::Choice), None] {
            let mut c = card();
            c.set_info(agent_info(WaitingInput, waiting_for, Some("t1")));
            c.see();
            assert_eq!((c.status(), c.wait_seen(), c.seen.clone()), (Some(WaitingInput), false, None), "{waiting_for:?}");
        }
    }

    #[test]
    fn background_work_shows_as_running_with_its_word() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        let mut c = card();
        c.set_info(SessionInfo { background: true, ..agent_info(TermStatus::Running, None, Some("t1")) });
        assert_eq!((c.status(), c.in_background(), c.status_word()), (Some(TermStatus::Running), true, Some("in background")));
        c.set_info(agent_info(TermStatus::Running, None, Some("t1")));
        assert_eq!(c.status_word(), Some("active"));
    }

    #[test]
    fn a_wait_is_seen_when_the_user_acts_on_its_terminal_in_a_focused_window() {
        let mut w = World::default();
        let mut c = card();
        let id = c.id.clone();
        c.set_info(agent_info(TermStatus::WaitingInput, Some(WaitingFor::Message), Some("t1")));
        w.cards.push(c);
        // Keeping the keyboard is no look.
        w.focused = Some(id.clone());
        w.window_focused = true;
        assert!(!w.cards[0].wait_seen(), "nothing done yet");
        w.window_focused = false;
        w.engage(&id);
        assert!(!w.cards[0].wait_seen(), "the user is away");
        w.window_focused = true;
        w.replying_to = Some(id.clone());
        w.engage(&id);
        assert!(!w.cards[0].wait_seen(), "being answered from its row");
        w.replying_to = None;
        w.engage(&id);
        assert!(w.cards[0].wait_seen());
    }

    #[test]
    fn background_work_drops_the_alert_of_the_wait_before_it() {
        let mut c = card();
        c.set_info(agent_info(TermStatus::WaitingInput, Some(WaitingFor::Message), Some("t1")));
        c.attention = true;
        c.set_info(agent_info(TermStatus::Running, None, Some("t1")));
        assert!(c.attention, "at work again: a missed wait still rings");
        c.set_info(SessionInfo { background: true, ..agent_info(TermStatus::Running, None, Some("t2")) });
        assert!(!c.attention, "its turn over, work running behind: nobody is called");
        // Dropped when it goes into the background only: an alert raised since stays.
        c.attention = true;
        c.set_info(SessionInfo { background: true, ..agent_info(TermStatus::Running, None, Some("t2")) });
        assert!(c.attention);
    }

    #[test]
    fn long_commands_are_shortened() {
        let t = short_command(&format!("cargo {}", "x".repeat(80)));
        assert_eq!(t.chars().count(), 40);
        assert!(t.ends_with('…'));
    }

    fn project(id: &str) -> Project {
        Project {
            id: id.into(),
            name: id.into(),
            color: [0; 3],
            tiles: Tiles::default(),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
            hidden_repos: Vec::new(),
            trusted_repos: Vec::new(),
            added_repos: Vec::new(),
        }
    }

    fn member(project: &str) -> Card {
        let mut c = card();
        c.project = Some(project.into());
        c
    }

    #[test]
    fn membership_decides_the_group_not_geometry() {
        let mut w = World { projects: vec![project("api")], ..Default::default() };
        w.add_card(member("api"));
        w.add_card(card());
        let groups: Vec<Option<&str>> = w.cards.iter().map(|c| w.project_of(c).map(|p| p.id.as_str())).collect();
        assert_eq!(groups, vec![Some("api"), None]);
        assert_eq!(w.members("api").count(), 1);
    }

    #[test]
    fn a_project_space_shows_only_its_members() {
        let mut w = World { projects: vec![project("api"), project("web")], ..Default::default() };
        w.add_card(member("api"));
        w.add_card(member("web"));
        w.add_card(card());
        let shown = |w: &World| w.cards.iter().map(|c| w.shows_card(c)).collect::<Vec<_>>();
        assert_eq!(shown(&w), vec![false; 3], "no open group: nothing");
        w.space = Some("api".into());
        assert_eq!(shown(&w), vec![true, false, false]);
        w.space = Some("web".into());
        assert_eq!(shown(&w), vec![false, true, false]);
        w.space = Some("gone".into());
        assert_eq!(shown(&w), vec![false; 3]);
    }

    #[test]
    fn terminals_without_a_group_are_recovered_in_one_group() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut w = World::default();
        w.new_project("api".into());
        w.recover_cards();
        assert_eq!(w.projects.len(), 1, "nothing to recover: no group");
        w.add_card(card());
        w.add_card(card());
        w.recover_cards();
        assert_eq!((w.projects.len(), w.projects[1].name.as_str()), (2, "Terminaux retrouvés"));
        assert_eq!(w.members(RECOVERED_PROJECT).count(), 2);
        let ids: Vec<CardId> = w.cards.iter().map(|c| c.id.clone()).collect();
        assert_eq!(w.projects[1].tiles.cards(), ids, "each in a tile of the group");
        w.projects[1].name = "Misc".into();
        w.add_card(card());
        w.recover_cards();
        assert_eq!((w.projects.len(), w.members(RECOVERED_PROJECT).count()), (2, 3), "reused, even renamed");
    }

    #[test]
    fn removing_a_card_drops_its_focus() {
        let mut w = World::default();
        let (a, b) = (card(), card());
        let ia = a.id.clone();
        w.add_card(a);
        w.add_card(b);
        w.focused = Some(ia.clone());
        w.remove_card(&ia);
        assert_eq!(w.focused, None);
        assert_eq!(w.cards.len(), 1);
    }

    #[test]
    fn showing_a_terminal_that_hides_the_focused_one_takes_its_keyboard() {
        let mut w = World { projects: vec![project("api")], space: Some("api".into()), ..Default::default() };
        let (a, b, c) = (member("api"), member("api"), member("api"));
        let (ia, ib, ic) = (a.id.clone(), b.id.clone(), c.id.clone());
        w.add_card(a);
        w.add_card(b);
        w.add_card(c);
        // a and b tabs of one tile, b shown and focused; c in a tile of its own.
        w.projects[0].tiles = Tiles {
            root: Some(tiles::Node::split(tiles::Dir::Row, 0.5, tiles::Node::Leaf { tabs: vec![ia.clone(), ib.clone()], active: ib.clone() }, tiles::Node::leaf(ic.clone()))),
            ..Default::default()
        };
        w.focused = Some(ib.clone());
        assert!(w.visible_in_tile(&ib) && !w.visible_in_tile(&ia));
        w.show_in_tile(&ia);
        assert!(w.visible_in_tile(&ia) && !w.visible_in_tile(&ib));
        assert_eq!(w.focused, None, "nothing typed into a terminal out of sight");
        // Another tile shown: the focused one stays.
        w.focused = Some(ic.clone());
        w.show_in_tile(&ib);
        assert_eq!(w.focused.as_deref(), Some(ic.as_str()));
        // The one waiting to get the keyboard back, hidden: it no longer will.
        (w.focused, w.keyboard_owner) = (None, Some(ib.clone()));
        w.show_in_tile(&ia);
        assert_eq!(w.keyboard_owner, None);
        // Full screen moved to another one hides the focused one too.
        w.focused = Some(ic.clone());
        w.projects[0].tiles.full_screen = Some(ic.clone());
        w.show_in_tile(&ia);
        assert_eq!((w.projects[0].tiles.full_screen.as_deref(), w.focused.as_deref()), (Some(ia.as_str()), None));
    }

    #[test]
    fn a_terminal_opened_during_a_reply_leaves_the_answered_one_as_it_is() {
        let mut w = World { projects: vec![project("api")], space: Some("api".into()), ..Default::default() };
        w.room = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 900.0)));
        w.cell = Vec2::new(7.0, 14.0);
        let (a, b) = (member("api"), member("api"));
        let (ia, ib) = (a.id.clone(), b.id.clone());
        w.add_card(a);
        w.add_card(b);
        let rect_of = |w: &World, id: &str| w.projects[0].tiles.layout(w.tiles_room()).leaf_of(id).unwrap().rect;
        let before = rect_of(&w, &ib);
        // Answering the last one, focused before: the other tile is split.
        (w.focused, w.replying_to) = (Some(ib.clone()), Some(ib.clone()));
        let c = member("api");
        let ic = c.id.clone();
        w.add_card(c);
        assert_eq!(rect_of(&w, &ib), before, "not resized while typing");
        assert!(w.visible_in_tile(&ib) && w.visible_in_tile(&ia) && w.visible_in_tile(&ic));
    }

    #[test]
    fn a_terminal_opened_in_the_background_counts_as_the_latest_used() {
        let mut w = World::default();
        let (a, b) = (card(), card());
        let (ia, ib) = (a.id.clone(), b.id.clone());
        w.add_card(a);
        w.note_focus(&ia);
        w.add_card(b);
        let recent = |w: &World, id: &str| w.card(id).unwrap().recent;
        assert!(recent(&w, &ib) > recent(&w, &ia), "never focused, still ahead");
    }

    #[test]
    fn recovering_is_skipped_while_nothing_changed() {
        let mut w = World { projects: vec![project("api")], ..Default::default() };
        w.add_card(member("api"));
        w.recover_cards();
        let rev = w.revision;
        // Changed behind its back, without a revision: not looked at again.
        let tree = w.projects[0].tiles.clone();
        w.projects[0].tiles = Tiles::default();
        w.recover_cards();
        assert!(w.projects[0].tiles.is_empty() && w.revision == rev, "skipped");
        // Any change: checked again, and put right.
        w.touch();
        w.recover_cards();
        assert_eq!(w.projects[0].tiles, tree);
        // A card pushed without a revision counts too.
        w.cards.push(member("api"));
        w.recover_cards();
        assert_eq!(w.projects[0].tiles.cards().len(), 2);
    }

    fn ids(w: &World, project: &str) -> Vec<CardId> {
        w.project(project).map(|p| p.tiles.cards()).unwrap_or_default()
    }

    #[test]
    fn every_path_keeps_each_project_s_tiles_holding_exactly_its_cards() {
        let mut w = World { projects: vec![project("api"), project("web")], ..Default::default() };
        w.room = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 900.0)));
        w.cell = Vec2::new(7.0, 14.0);
        let (a, b, c) = (member("api"), member("api"), member("web"));
        let (ia, ib, ic) = (a.id.clone(), b.id.clone(), c.id.clone());
        for card in [a, b, c] {
            w.add_card(card);
        }
        assert_eq!((ids(&w, "api"), ids(&w, "web")), (vec![ia.clone(), ib.clone()], vec![ic.clone()]));
        let layout = w.projects[0].tiles.layout(w.tiles_room());
        let (ra, rb) = (layout.leaf_of(&ia).unwrap().rect, layout.leaf_of(&ib).unwrap().rect);
        assert!((ra.width() - 960.0).abs() < 0.5 && (rb.width() - 640.0).abs() < 0.5, "side by side, 60/40: {ra:?} {rb:?}");
        w.move_card(&ib, "web");
        assert_eq!((ids(&w, "api"), ids(&w, "web")), (vec![ia.clone()], vec![ic.clone(), ib.clone()]));
        w.remove_card(&ic);
        assert_eq!(ids(&w, "web"), vec![ib.clone()], "the room goes back to the other one");
        // A tree that went astray (a hand-edited file): put right.
        w.projects[0].tiles = Tiles::from_rects(&[("gone".into(), Rect::ZERO)]);
        assert!(w.sync_tiles());
        assert_eq!(ids(&w, "api"), vec![ia]);
        assert!(!w.sync_tiles(), "stable");
    }

    #[test]
    fn a_new_terminal_splits_the_focused_one_and_closing_rebuilds_the_grid_in_grid_mode() {
        let mut w = World { projects: vec![project("api")], ..Default::default() };
        w.room = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 900.0)));
        w.cell = Vec2::new(7.0, 14.0);
        let cards: Vec<Card> = (0..3).map(|_| member("api")).collect();
        let id: Vec<CardId> = cards.iter().map(|c| c.id.clone()).collect();
        let mut cards = cards.into_iter();
        w.add_card(cards.next().unwrap());
        w.add_card(cards.next().unwrap());
        w.focused = Some(id[0].clone());
        w.add_card(cards.next().unwrap());
        let layout = w.projects[0].tiles.layout(w.tiles_room());
        let (r0, r2) = (layout.leaf_of(&id[0]).unwrap().rect, layout.leaf_of(&id[2]).unwrap().rect);
        assert_eq!(r0.min.x, r2.min.x, "the focused one was split, stacked: {r0:?} {r2:?}");
        w.settings.placement = Placement::Grid;
        let extra = member("api");
        let ie = extra.id.clone();
        w.add_card(extra);
        w.remove_card(&ie);
        assert_eq!(w.projects[0].tiles.root, tiles::grid(&w.projects[0].tiles.cards()), "a grid again");
    }
}
