//! Data shared by all slices: cards, projects, wires between projects, camera.
//! Every slice reads the world; cross-cutting changes go through `Event`.

use std::collections::BTreeMap;

use egui::{Pos2, Rect, Vec2};
use protocol::{Priority, SESSION_PREFIX, SessionInfo, TaskList, TermStatus};
use serde::{Deserialize, Serialize};

use super::i18n::t;

pub type CardId = String;
pub type ProjectId = String;

/// Wall clock in Unix seconds (age of modified files).
pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    /// World point shown at the center of the screen.
    pub center: Pos2,
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { center: Pos2::ZERO, zoom: 1.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub id: CardId,
    /// Name chosen by the user; otherwise the title is derived from the command or folder.
    pub name: Option<String>,
    pub rect: Rect,
    /// Starting folder (updated from the agent for restoring).
    pub cwd: Option<String>,
    /// Group (project) the terminal belongs to: always set once in the `World`, missing only from
    /// older layouts (see `World::recover_cards`).
    #[serde(default)]
    pub project: Option<ProjectId>,
    #[serde(skip)]
    pub info: Option<SessionInfo>,
    /// A notification is waiting for the user to look at this terminal.
    #[serde(skip)]
    pub attention: bool,
    /// This card's tmux client has exited (session killed, `exit`…).
    #[serde(skip)]
    pub pty_dead: bool,
    #[serde(skip)]
    pub z: u64,
}

impl Card {
    pub fn new(rect: Rect, cwd: Option<String>) -> Self {
        Self::with_id(new_id(), rect, cwd)
    }

    pub fn with_id(id: CardId, rect: Rect, cwd: Option<String>) -> Self {
        Self { id, name: None, rect, cwd, project: None, info: None, attention: false, pty_dead: false, z: 0 }
    }

    pub fn session(&self) -> String {
        format!("{SESSION_PREFIX}{}", self.id)
    }

    pub fn status(&self) -> Option<TermStatus> {
        if self.pty_dead {
            return Some(TermStatus::Dead);
        }
        self.info.as_ref().map(|i| i.status)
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
    /// Area of the canvas its terminals cover (`World::refit_projects`), what the view frames.
    pub rect: Rect,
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
    pub camera: Camera,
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
    /// Last file modification seen in each project's linked folder (Unix seconds).
    pub file_activity: BTreeMap<ProjectId, u64>,
    /// Number of uncommitted files in each project's linked folder.
    pub change_counts: BTreeMap<ProjectId, usize>,
    /// Worktree folder the "Changes" tab shows instead of the group's folder (kept by the
    /// `changes` slice, picked in the branch menu).
    pub viewed_worktrees: BTreeMap<ProjectId, String>,
    /// Worktree folder whose branch that tab reviews, for the groups in review mode (kept by the
    /// `changes` slice).
    pub reviewed_worktrees: BTreeMap<ProjectId, String>,
    /// The git worktree each card's folder is in (kept by the `worktrees` slice).
    pub card_worktrees: BTreeMap<CardId, CardWorktree>,
    /// The task each card was started for (kept by the `tasks` slice).
    pub card_tasks: BTreeMap<CardId, CardTask>,
    /// The task list each group shows (kept by the `tasks` slice, for the groups it follows).
    pub task_lists: BTreeMap<ProjectId, TaskList>,
    /// Goes up whenever `task_lists` changes.
    pub task_lists_rev: u64,
    /// What needs the user now, in order (kept by the `queue` slice).
    pub queue: Vec<QueueEntry>,
    /// Groups whose folder is in a git repository (kept by the `worktrees` slice): they offer
    /// to create a worktree.
    pub git_groups: std::collections::BTreeSet<ProjectId>,
    /// The connected agent cannot review branches (an older one; kept by the `changes` slice):
    /// the "Review" actions are disabled.
    pub review_unsupported: bool,
    pub window_focused: bool,
    /// Incremented on every change that needs saving.
    pub revision: u64,
    next_z: u64,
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

    /// Brings the card to the front.
    pub fn raise(&mut self, id: &str) {
        self.next_z += 1;
        let z = self.next_z;
        if let Some(c) = self.card_mut(id) {
            c.z = z;
        }
    }

    pub fn add_card(&mut self, card: Card) {
        let id = card.id.clone();
        self.cards.push(card);
        self.raise(&id);
        self.touch();
    }

    pub fn remove_card(&mut self, id: &str) {
        self.cards.retain(|c| c.id != id);
        if self.focused.as_deref() == Some(id) {
            self.focused = None;
        }
        self.touch();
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
            rect: Rect::from_center_size(Pos2::ZERO, EMPTY_PROJECT),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: TaskSettings::default(),
            merge_strategy: None,
        });
        self.touch();
        id
    }

    /// Puts the terminals without a group in the group of recovered terminals, created when there
    /// is none: a terminal outside every group could not be reached.
    pub fn recover_cards(&mut self) {
        if self.cards.iter().all(|c| c.project.is_some()) {
            return;
        }
        if self.project(RECOVERED_PROJECT).is_none() {
            self.add_project(RECOVERED_PROJECT.into(), t().recovered_project.into());
        }
        for i in 0..self.cards.len() {
            if self.cards[i].project.is_none() {
                let rect = self.cards[i].rect;
                self.cards[i].rect = self.free_spot(RECOVERED_PROJECT, rect.center(), rect.size());
                self.cards[i].project = Some(RECOVERED_PROJECT.into());
            }
        }
        self.touch();
    }

    /// The card is part of the open group.
    pub fn shows_card(&self, card: &Card) -> bool {
        card.project.is_some() && card.project.as_deref() == self.open_group().map(|p| p.id.as_str())
    }

    /// The terminal `anchor` was just placed (or resized): it keeps its spot and the other
    /// members of its group that overlap it move aside, cascading, along the shortest axis.
    /// Nothing outside the group moves. Returns `true` if a card moved.
    pub fn settle(&mut self, anchor: &str) -> bool {
        let Some(project) = self.card(anchor).and_then(|c| c.project.clone()) else { return false };
        let members: Vec<usize> = (0..self.cards.len()).filter(|&i| self.cards[i].project.as_ref() == Some(&project)).collect();
        let Some(&a) = members.iter().find(|&&i| self.cards[i].id == anchor) else { return false };
        let mut queue = std::collections::VecDeque::from([a]);
        let mut moved = false;
        // Safety net: a pathological layout must never freeze the UI.
        let mut budget = 50 * members.len();
        while let Some(c) = queue.pop_front() {
            for &m in &members {
                if m == c || budget == 0 {
                    continue;
                }
                let (fixed, mobile) = if m == a { (m, c) } else { (c, m) };
                if fixed == mobile {
                    continue;
                }
                let push = separation(self.cards[fixed].rect, self.cards[mobile].rect, CARD_GAP);
                if push != Vec2::ZERO {
                    budget -= 1;
                    self.cards[mobile].rect = self.cards[mobile].rect.translate(push);
                    moved = true;
                    queue.push_back(mobile);
                }
            }
        }
        if moved {
            self.touch();
        }
        moved
    }

    /// The open group: it is the whole canvas. `None` only without any group.
    pub fn open_group(&self) -> Option<&Project> {
        self.space.as_deref().and_then(|id| self.project(id))
    }

    /// Fits each group's area to its terminals (plus a margin). An empty group keeps a minimum
    /// size around its last center. Groups are never shown together: their areas may overlap.
    pub fn refit_projects(&mut self) {
        let mut changed = false;
        for p in &mut self.projects {
            let fit = self
                .cards
                .iter()
                .filter(|c| c.project.as_ref() == Some(&p.id))
                .map(|c| c.rect)
                .reduce(|a, b| a.union(b))
                .map(|r| r.expand(PROJECT_PAD))
                .unwrap_or_else(|| Rect::from_center_size(p.rect.center(), EMPTY_PROJECT));
            if fit != p.rect {
                p.rect = fit;
                changed = true;
            }
        }
        if changed {
            self.touch();
        }
    }

    /// Draw order: from back to front.
    pub fn cards_by_z(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.cards.len()).collect();
        order.sort_by_key(|&i| self.cards[i].z);
        order
    }

    /// A free spot near `near` for a card of size `size` in this group (step-by-step spiral).
    pub fn free_spot(&self, project: &str, near: Pos2, size: Vec2) -> Rect {
        let step = 40.0;
        for ring in 0..60 {
            for i in 0..(ring * 8).max(1) {
                let angle = i as f32 / (ring * 8).max(1) as f32 * std::f32::consts::TAU;
                let offset = Vec2::angled(angle) * ring as f32 * step;
                let r = Rect::from_center_size(near + offset, size);
                if !self.members(project).any(|c| c.rect.expand(16.0).intersects(r)) {
                    return r;
                }
            }
        }
        Rect::from_center_size(near, size)
    }
}

/// Minimum spacing between two terminals of the same group.
pub const CARD_GAP: f32 = 24.0;

/// Offset to apply to `mobile` so it no longer overlaps `fixed` (`gap` included):
/// along the axis needing the least movement, away from the center of `fixed`.
pub fn separation(fixed: Rect, mobile: Rect, gap: f32) -> Vec2 {
    let f = fixed.expand(gap / 2.0);
    let m = mobile.expand(gap / 2.0);
    if !f.intersects(m) || f.max.x <= m.min.x || m.max.x <= f.min.x || f.max.y <= m.min.y || m.max.y <= f.min.y {
        return Vec2::ZERO;
    }
    let right = f.max.x - m.min.x;
    let left = m.max.x - f.min.x;
    let down = f.max.y - m.min.y;
    let up = m.max.y - f.min.y;
    let dx = if mobile.center().x >= fixed.center().x { right } else { -left };
    let dy = if mobile.center().y >= fixed.center().y { down } else { -up };
    if dx.abs() <= dy.abs() { Vec2::new(dx, 0.0) } else { Vec2::new(0.0, dy) }
}

/// Margin between the terminals and the edge of their group's area.
pub const PROJECT_PAD: f32 = 40.0;
/// Size of a group with no terminal.
pub const EMPTY_PROJECT: Vec2 = Vec2::new(600.0, 400.0);

/// Smallest area containing the point (migration of old layouts).
pub fn project_at(projects: &[Project], p: Pos2) -> Option<&Project> {
    projects.iter().filter(|pr| pr.rect.contains(p)).min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    fn card_at(x: f32, y: f32) -> Card {
        Card::new(Rect::from_min_size(pos2(x, y), Vec2::new(100.0, 60.0)), None)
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
                rect: Rect::ZERO,
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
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
        let mut c = card_at(0.0, 0.0);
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
            message_to: None,
        });
        assert_eq!(c.title(), "python3 -m http.server");
        c.name = Some("API".into());
        assert_eq!(c.title(), "API");
    }

    #[test]
    fn long_commands_are_shortened() {
        let t = short_command(&format!("cargo {}", "x".repeat(80)));
        assert_eq!(t.chars().count(), 40);
        assert!(t.ends_with('…'));
    }

    fn project(id: &str, rect: Rect) -> Project {
        Project {
            id: id.into(),
            name: id.into(),
            color: [0; 3],
            rect,
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        }
    }

    fn member(x: f32, y: f32, project: &str) -> Card {
        let mut c = card_at(x, y);
        c.project = Some(project.into());
        c
    }

    #[test]
    fn smallest_containing_project_wins() {
        let projects = [project("big", Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.0))), project("small", Rect::from_min_size(pos2(100.0, 100.0), Vec2::splat(300.0)))];
        let at = |x, y| project_at(&projects, pos2(x, y)).map(|p| p.id.as_str());
        assert_eq!((at(150.0, 150.0), at(700.0, 700.0), at(5000.0, 0.0)), (Some("small"), Some("big"), None));
    }

    #[test]
    fn membership_decides_the_group_not_geometry() {
        let mut w = World { projects: vec![project("api", Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.0)))], ..Default::default() };
        w.add_card(member(5000.0, 0.0, "api"));
        w.add_card(card_at(100.0, 100.0));
        let groups: Vec<Option<&str>> = w.cards.iter().map(|c| w.project_of(c).map(|p| p.id.as_str())).collect();
        assert_eq!(groups, vec![Some("api"), None]);
        assert_eq!(w.members("api").count(), 1);
    }

    #[test]
    fn a_project_space_shows_only_its_members() {
        let mut w = World {
            projects: vec![project("api", Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.0))), project("web", Rect::from_min_size(pos2(5000.0, 0.0), Vec2::splat(1000.0)))],
            ..Default::default()
        };
        w.add_card(member(150.0, 150.0, "api"));
        w.add_card(member(5100.0, 100.0, "web"));
        w.add_card(card_at(-9000.0, 0.0));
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
    fn refit_hugs_members_growing_and_shrinking() {
        let mut w = World { projects: vec![project("api", Rect::from_min_size(Pos2::ZERO, Vec2::splat(5000.0)))], ..Default::default() };
        w.add_card(member(100.0, 100.0, "api"));
        w.add_card(member(400.0, 100.0, "api"));
        w.refit_projects();
        let expected = Rect::from_min_max(pos2(100.0, 100.0), pos2(500.0, 160.0)).expand(PROJECT_PAD);
        assert_eq!(w.projects[0].rect, expected, "shrinks around the members");
        w.cards[1].rect = w.cards[1].rect.translate(vec2(1000.0, 0.0));
        w.refit_projects();
        assert_eq!(w.projects[0].rect.max.x, 1500.0 + PROJECT_PAD, "grows with them");
        let rev = w.revision;
        w.refit_projects();
        assert_eq!(w.revision, rev, "stable: nothing to save");
    }

    #[test]
    fn an_empty_group_keeps_a_minimum_area() {
        let mut w = World::default();
        let id = w.new_project("api".into());
        w.add_card(member(0.0, 0.0, &id));
        w.refit_projects();
        let center = w.projects[0].rect.center();
        w.cards.clear();
        w.refit_projects();
        assert_eq!(w.projects[0].rect, Rect::from_center_size(center, EMPTY_PROJECT));
    }

    #[test]
    fn terminals_without_a_group_are_recovered_in_one_group() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut w = World::default();
        w.new_project("api".into());
        w.recover_cards();
        assert_eq!(w.projects.len(), 1, "nothing to recover: no group");
        // Two at the same spot: the second one moves aside.
        w.add_card(card_at(50.0, 50.0));
        w.add_card(card_at(50.0, 50.0));
        w.recover_cards();
        assert_eq!((w.projects.len(), w.projects[1].name.as_str()), (2, "Terminaux retrouvés"));
        assert_eq!(w.members(RECOVERED_PROJECT).count(), 2);
        assert_eq!(w.cards[0].rect, card_at(50.0, 50.0).rect, "stays where it was when there is room");
        assert!(!w.cards[0].rect.intersects(w.cards[1].rect));
        w.projects[1].name = "Misc".into();
        w.add_card(card_at(0.0, 0.0));
        w.recover_cards();
        assert_eq!((w.projects.len(), w.members(RECOVERED_PROJECT).count()), (2, 3), "reused, even renamed");
    }

    #[test]
    fn a_dropped_card_keeps_its_place_and_pushes_its_neighbours_aside() {
        let mut w = World::default();
        // a and b side by side; c dropped right on top of a.
        let (a, b, c) = (member(0.0, 0.0, "api"), member(130.0, 0.0, "api"), member(30.0, 20.0, "api"));
        let outsider = card_at(40.0, 10.0);
        let (ia, ic, io) = (a.id.clone(), c.id.clone(), outsider.id.clone());
        for card in [a, b, c, outsider] {
            w.add_card(card);
        }
        let dropped = w.card(&ic).unwrap().rect;
        assert!(w.settle(&ic));
        assert_eq!(w.card(&ic).unwrap().rect, dropped, "the dropped card keeps its spot");
        let rects: Vec<Rect> = w.members("api").map(|c| c.rect).collect();
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                assert!(!rects[i].expand(CARD_GAP / 2.0 - 0.01).intersects(rects[j].expand(CARD_GAP / 2.0 - 0.01)), "overlap {i}/{j}: {rects:?}");
            }
        }
        assert_eq!(w.card(&io).unwrap().rect.min, pos2(40.0, 10.0), "outside the group: untouched");
        assert!(w.card(&ia).unwrap().rect.min != pos2(0.0, 0.0), "a moved aside");
        let rev = w.revision;
        assert!(!w.settle(&ic), "already settled: nothing moves");
        assert_eq!(w.revision, rev);
    }

    #[test]
    fn separation_moves_along_the_shortest_axis_away_from_the_fixed_card() {
        let fixed = Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 60.0));
        assert_eq!(separation(fixed, Rect::from_min_size(pos2(90.0, 0.0), Vec2::new(100.0, 60.0)), 0.0), vec2(10.0, 0.0));
        assert_eq!(separation(fixed, Rect::from_min_size(pos2(0.0, -50.0), Vec2::new(100.0, 60.0)), 0.0), vec2(0.0, -10.0));
        assert_eq!(separation(fixed, Rect::from_min_size(pos2(105.0, 0.0), Vec2::new(100.0, 60.0)), 10.0), vec2(5.0, 0.0), "the gap counts");
        assert_eq!(separation(fixed, Rect::from_min_size(pos2(300.0, 0.0), Vec2::new(100.0, 60.0)), 10.0), Vec2::ZERO);
    }

    #[test]
    fn removing_a_card_drops_its_focus() {
        let mut w = World::default();
        let (a, b) = (card_at(0.0, 0.0), card_at(500.0, 0.0));
        let ia = a.id.clone();
        w.add_card(a);
        w.add_card(b);
        w.focused = Some(ia.clone());
        w.remove_card(&ia);
        assert_eq!(w.focused, None);
        assert_eq!(w.cards.len(), 1);
    }

    #[test]
    fn raise_orders_cards() {
        let mut w = World::default();
        let (a, b) = (card_at(0.0, 0.0), card_at(10.0, 0.0));
        let ia = a.id.clone();
        w.add_card(a);
        w.add_card(b);
        w.raise(&ia);
        assert_eq!(w.cards[*w.cards_by_z().last().unwrap()].id, ia);
    }

    #[test]
    fn free_spot_avoids_overlap() {
        let mut w = World::default();
        let size = Vec2::new(100.0, 60.0);
        w.add_card(member(-50.0, -30.0, "web"));
        assert_eq!(w.free_spot("api", Pos2::ZERO, size).center(), Pos2::ZERO, "another group's terminals do not count");
        for _ in 0..5 {
            let r = w.free_spot("api", Pos2::ZERO, size);
            assert!(w.members("api").all(|c| !c.rect.intersects(r)));
            let mut c = Card::new(r, None);
            c.project = Some("api".into());
            w.add_card(c);
        }
    }
}
