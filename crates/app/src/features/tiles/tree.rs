//! The split tree of a project's terminals, with no UI: every tile is a leaf holding one or more
//! terminals (tabs), every split shares its room between two children, side by side (`Dir::Row`)
//! or stacked (`Dir::Column`). Rectangles come from `egui`'s math types only.
//!
//! A project keeps one `Tiles`: its tree, the terminal shown full screen (the tree stays as it is
//! meanwhile) and the text size of each terminal. Every operation keeps the tree valid: a leaf
//! always has at least one tab and its active tab is one of them, a card is in it at most once.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Pos2, Rect, Vec2, pos2};
use serde::{Deserialize, Serialize};

use crate::shell::world::CardId;

/// Least and most share a split gives its first child once the user set it.
pub const MIN_RATIO: f32 = 0.15;
pub const MAX_RATIO: f32 = 0.85;
/// A tile wider than its height times this is split side by side, otherwise stacked.
pub const WIDE: f32 = 1.25;
/// Share the first terminal of "Main + stack" and of "Main on top" takes.
pub const MAIN_SHARE: f32 = 0.6;
pub const MAIN_ON_TOP_SHARE: f32 = 0.62;
/// Text size of a terminal, in percent.
pub const TEXT_DEFAULT: u32 = 100;
pub const TEXT_MIN: u32 = 60;
pub const TEXT_MAX: u32 = 220;
pub const TEXT_STEP: u32 = 10;
/// Most the text grows in full screen ("Larger text in full screen").
pub const FULL_SCREEN_MAX_FACTOR: f32 = 1.8;

/// How a split shares its room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    /// Side by side: the first child on the left.
    Row,
    /// Stacked: the first child on top.
    Column,
}

/// A side of a tile, where a terminal goes next to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    pub fn dir(self) -> Dir {
        match self {
            Side::Left | Side::Right => Dir::Row,
            Side::Top | Side::Bottom => Dir::Column,
        }
    }

    /// The terminal that comes goes first (left or on top).
    pub fn comes_first(self) -> bool {
        matches!(self, Side::Left | Side::Top)
    }

    /// The unit step towards that side on screen (y grows downwards).
    pub fn step(self) -> Vec2 {
        match self {
            Side::Left => Vec2::new(-1.0, 0.0),
            Side::Right => Vec2::new(1.0, 0.0),
            Side::Top => Vec2::new(0.0, -1.0),
            Side::Bottom => Vec2::new(0.0, 1.0),
        }
    }
}

/// A node of the tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Node {
    Split {
        dir: Dir,
        /// Share of the room of `first`, 0..1.
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
    /// A tile: its terminals (at least one), the one shown.
    Leaf { tabs: Vec<CardId>, active: CardId },
}

/// Which child of a split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Branch {
    First,
    Second,
}

/// Where a node is, from the root.
pub type Path = Vec<Branch>;

impl Node {
    pub fn leaf(id: impl Into<CardId>) -> Node {
        let id = id.into();
        Node::Leaf { tabs: vec![id.clone()], active: id }
    }

    pub fn split(dir: Dir, ratio: f32, first: Node, second: Node) -> Node {
        Node::Split { dir, ratio, first: Box::new(first), second: Box::new(second) }
    }

    /// Every terminal, in tree order (first child first), the tabs of a tile in their order.
    pub fn cards(&self) -> Vec<CardId> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<CardId>) {
        match self {
            Node::Leaf { tabs, .. } => out.extend(tabs.iter().cloned()),
            Node::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        match self {
            Node::Leaf { tabs, .. } => tabs.iter().any(|t| t == id),
            Node::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    /// The path of the tile holding `id`.
    pub fn path_of(&self, id: &str) -> Option<Path> {
        match self {
            Node::Leaf { tabs, .. } => tabs.iter().any(|t| t == id).then(Vec::new),
            Node::Split { first, second, .. } => {
                for (branch, child) in [(Branch::First, first), (Branch::Second, second)] {
                    if let Some(mut path) = child.path_of(id) {
                        path.insert(0, branch);
                        return Some(path);
                    }
                }
                None
            }
        }
    }

    pub fn at(&self, path: &[Branch]) -> Option<&Node> {
        match (path.split_first(), self) {
            (None, _) => Some(self),
            (Some((Branch::First, rest)), Node::Split { first, .. }) => first.at(rest),
            (Some((Branch::Second, rest)), Node::Split { second, .. }) => second.at(rest),
            (Some(_), Node::Leaf { .. }) => None,
        }
    }

    pub fn at_mut(&mut self, path: &[Branch]) -> Option<&mut Node> {
        match (path.split_first(), self) {
            (None, node) => Some(node),
            (Some((Branch::First, rest)), Node::Split { first, .. }) => first.at_mut(rest),
            (Some((Branch::Second, rest)), Node::Split { second, .. }) => second.at_mut(rest),
            (Some(_), Node::Leaf { .. }) => None,
        }
    }

    /// The tree without `id`: a tile left without tabs goes, and its sibling takes the whole
    /// room of their parent. `None`: nothing left.
    fn without(self, id: &str) -> Option<Node> {
        match self {
            Node::Leaf { mut tabs, active } => {
                tabs.retain(|t| t != id);
                let active = if active == id || !tabs.contains(&active) { tabs.first()?.clone() } else { active };
                Some(Node::Leaf { tabs, active })
            }
            Node::Split { dir, ratio, first, second } => match (first.without(id), second.without(id)) {
                (Some(a), Some(b)) => Some(Node::split(dir, ratio, a, b)),
                (a, b) => a.or(b),
            },
        }
    }

    /// Calls `f` on every tile.
    fn leaves_mut(&mut self, f: &mut impl FnMut(&mut Vec<CardId>, &mut CardId)) {
        match self {
            Node::Leaf { tabs, active } => f(tabs, active),
            Node::Split { first, second, .. } => {
                first.leaves_mut(f);
                second.leaves_mut(f);
            }
        }
    }

    /// Calls `f` on the ratio of every split.
    fn splits_mut(&mut self, f: &mut impl FnMut(&mut f32)) {
        if let Node::Split { ratio, first, second, .. } = self {
            f(ratio);
            first.splits_mut(f);
            second.splits_mut(f);
        }
    }

    /// Replaces the node at `path` with what `f` makes of it.
    fn replace_at(&mut self, path: &[Branch], f: impl FnOnce(Node) -> Node) {
        if let Some(node) = self.at_mut(path) {
            let old = std::mem::replace(node, Node::leaf(String::new()));
            *node = f(old);
        }
    }

    /// The least room this node needs along `dir` for each of its tiles to get `min`: tiles side by
    /// side along `dir` add up, tiles across it share the same room (the largest need counts).
    pub fn min_along(&self, dir: Dir, min: Vec2) -> f32 {
        match self {
            Node::Leaf { .. } => match dir {
                Dir::Row => min.x,
                Dir::Column => min.y,
            },
            Node::Split { dir: d, first, second, .. } if *d == dir => first.min_along(dir, min) + second.min_along(dir, min),
            Node::Split { first, second, .. } => first.min_along(dir, min).max(second.min_along(dir, min)),
        }
    }

    /// How many tiles follow each other along `dir` in this node: a split along `dir` adds up its
    /// children, anything else counts as one.
    fn chain_len(&self, dir: Dir) -> usize {
        match self {
            Node::Split { dir: d, first, second, .. } if *d == dir => first.chain_len(dir) + second.chain_len(dir),
            _ => 1,
        }
    }

    fn even_all(&mut self) {
        if let Node::Split { dir, ratio, first, second } = self {
            let (a, b) = (first.chain_len(*dir), second.chain_len(*dir));
            *ratio = a as f32 / (a + b) as f32;
            first.even_all();
            second.even_all();
        }
    }

    fn lay(&self, rect: Rect, path: &mut Path, out: &mut Layout) {
        match self {
            Node::Leaf { tabs, active } => out.leaves.push(LeafRect { path: path.clone(), rect, tabs: tabs.clone(), active: active.clone() }),
            Node::Split { dir, ratio, first, second } => {
                let (a, b, at) = cut(rect, *dir, *ratio);
                path.push(Branch::First);
                first.lay(a, path, out);
                path.pop();
                path.push(Branch::Second);
                second.lay(b, path, out);
                path.pop();
                out.splitters.push(Splitter { path: path.clone(), dir: *dir, span: rect, at });
            }
        }
    }
}

/// `rect` cut along `dir` at `ratio`: the two parts, and where the line is (x or y).
fn cut(rect: Rect, dir: Dir, ratio: f32) -> (Rect, Rect, f32) {
    match dir {
        Dir::Row => {
            let x = rect.min.x + rect.width() * ratio;
            (Rect::from_min_max(rect.min, pos2(x, rect.max.y)), Rect::from_min_max(pos2(x, rect.min.y), rect.max), x)
        }
        Dir::Column => {
            let y = rect.min.y + rect.height() * ratio;
            (Rect::from_min_max(rect.min, pos2(rect.max.x, y)), Rect::from_min_max(pos2(rect.min.x, y), rect.max), y)
        }
    }
}

/// A tile on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct LeafRect {
    pub path: Path,
    pub rect: Rect,
    pub tabs: Vec<CardId>,
    pub active: CardId,
}

/// The line between the two children of a split.
#[derive(Clone, Debug, PartialEq)]
pub struct Splitter {
    /// The split it belongs to (`Tiles::set_ratio`).
    pub path: Path,
    pub dir: Dir,
    /// The room of the whole split.
    pub span: Rect,
    /// Where the line is: an x for a row, a y for a column.
    pub at: f32,
}

impl Splitter {
    /// The area that grabs it, `thickness` across the line.
    pub fn handle(&self, thickness: f32) -> Rect {
        let half = thickness / 2.0;
        match self.dir {
            Dir::Row => Rect::from_min_max(pos2(self.at - half, self.span.min.y), pos2(self.at + half, self.span.max.y)),
            Dir::Column => Rect::from_min_max(pos2(self.span.min.x, self.at - half), pos2(self.span.max.x, self.at + half)),
        }
    }

    /// The ratio that puts the line under `pointer`: between `MIN_RATIO` and `MAX_RATIO`, and
    /// leaving at least `mins` (pixels along the split, the first side's then the second's:
    /// `Tiles::side_mins`) to each side when the split is wide enough for both.
    pub fn ratio_at(&self, pointer: Pos2, mins: (f32, f32)) -> f32 {
        let (start, len, pos) = match self.dir {
            Dir::Row => (self.span.min.x, self.span.width(), pointer.x),
            Dir::Column => (self.span.min.y, self.span.height(), pointer.y),
        };
        if len <= 0.0 {
            return 0.5;
        }
        let mut ratio = clamp_ratio((pos - start) / len);
        let (a, b) = mins;
        if len >= a + b {
            ratio = ratio.clamp(a / len, 1.0 - b / len);
        }
        ratio
    }
}

/// Every tile and every line between tiles, in a room.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// In tree order.
    pub leaves: Vec<LeafRect>,
    pub splitters: Vec<Splitter>,
}

impl Layout {
    /// The tile holding `id`.
    pub fn leaf_of(&self, id: &str) -> Option<&LeafRect> {
        self.leaves.iter().find(|l| l.tabs.iter().any(|t| t == id))
    }
}

pub fn clamp_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() { ratio.clamp(MIN_RATIO, MAX_RATIO) } else { 0.5 }
}

/// What "split the active terminal" needs to know.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitRule {
    /// Share the split terminal keeps (0.5..0.75 from the settings).
    pub keep: f32,
    /// Smallest tile, in pixels (the setting's columns and rows times the cell size).
    pub min: Vec2,
}

/// The layout presets: rebuilt from the terminals in tree order, tabs taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// The first one on the left (60 %), the others stacked on the right.
    MainStack,
    Columns,
    Rows,
    Grid,
    /// The first one on top (62 %), the others side by side under it.
    MainOnTop,
}

impl Preset {
    pub const ALL: [Preset; 5] = [Preset::MainStack, Preset::Columns, Preset::Rows, Preset::Grid, Preset::MainOnTop];

    pub fn build(self, ids: &[CardId]) -> Option<Node> {
        let (main, rest) = ids.split_first()?;
        Some(match self {
            Preset::Columns => chain(ids, Dir::Row)?,
            Preset::Rows => chain(ids, Dir::Column)?,
            Preset::Grid => grid(ids)?,
            Preset::MainStack => match chain(rest, Dir::Column) {
                Some(stack) => Node::split(Dir::Row, MAIN_SHARE, Node::leaf(main.clone()), stack),
                None => Node::leaf(main.clone()),
            },
            Preset::MainOnTop => match chain(rest, Dir::Row) {
                Some(row) => Node::split(Dir::Column, MAIN_ON_TOP_SHARE, Node::leaf(main.clone()), row),
                None => Node::leaf(main.clone()),
            },
        })
    }
}

/// The terminals one after the other along `dir`, each with the same room.
pub fn chain(ids: &[CardId], dir: Dir) -> Option<Node> {
    let (head, rest) = ids.split_first()?;
    Some(match chain(rest, dir) {
        None => Node::leaf(head.clone()),
        Some(tail) => Node::split(dir, 1.0 / ids.len() as f32, Node::leaf(head.clone()), tail),
    })
}

/// An even grid: `ceil(sqrt(n))` columns, rows filled left to right, top to bottom.
pub fn grid(ids: &[CardId]) -> Option<Node> {
    if ids.is_empty() {
        return None;
    }
    let cols = (ids.len() as f32).sqrt().ceil() as usize;
    let rows: Vec<Node> = ids.chunks(cols).filter_map(|row| chain(row, Dir::Row)).collect();
    stack(rows)
}

/// Nodes stacked, each with the same room.
fn stack(mut rows: Vec<Node>) -> Option<Node> {
    if rows.len() <= 1 {
        return rows.pop();
    }
    let n = rows.len();
    let first = rows.remove(0);
    Some(Node::split(Dir::Column, 1.0 / n as f32, first, stack(rows)?))
}

/// The text grows in full screen to keep about as many columns as the tile had.
pub fn full_screen_factor(room_width: f32, tile_width: f32) -> f32 {
    if tile_width <= 0.0 || !room_width.is_finite() || !tile_width.is_finite() {
        return 1.0;
    }
    (room_width / tile_width).clamp(1.0, FULL_SCREEN_MAX_FACTOR)
}

pub fn clamp_text_size(percent: u32) -> u32 {
    let stepped = percent.saturating_add(TEXT_STEP / 2) / TEXT_STEP * TEXT_STEP;
    stepped.clamp(TEXT_MIN, TEXT_MAX)
}

fn one() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

/// A project's tiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tiles {
    /// `None`: no terminal.
    #[serde(default)]
    pub root: Option<Node>,
    /// The terminal that takes the whole room; the tree is kept as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_screen: Option<CardId>,
    /// How much larger its text is meanwhile (1: as in its tile): the room's width over its tile's
    /// when it went full screen, applied while the setting asks for larger text.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub full_screen_factor: f32,
    /// Text size of the terminals not at `TEXT_DEFAULT`, in percent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub text_sizes: BTreeMap<CardId, u32>,
}

impl Default for Tiles {
    fn default() -> Self {
        Tiles { root: None, full_screen: None, full_screen_factor: 1.0, text_sizes: BTreeMap::new() }
    }
}

impl Tiles {
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Every terminal, in tree order, tabs flattened.
    pub fn cards(&self) -> Vec<CardId> {
        self.root.as_ref().map(Node::cards).unwrap_or_default()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.root.as_ref().is_some_and(|r| r.contains(id))
    }

    pub fn layout(&self, room: Rect) -> Layout {
        let mut out = Layout::default();
        if let Some(root) = &self.root {
            root.lay(room, &mut Vec::new(), &mut out);
        }
        out
    }

    /// The tile `id` is in, else the last one in tree order: where a new terminal goes.
    pub fn target_or_last(&self, target: Option<&str>) -> Option<CardId> {
        let root = self.root.as_ref()?;
        target.filter(|t| root.contains(t)).map(String::from).or_else(|| root.cards().pop())
    }

    /// "Split the active terminal": the tile of `target` (or the last one) is split along its
    /// longer side; it keeps `rule.keep` and `new` gets the rest. When that half would be smaller
    /// than `rule.min`, the other direction, else a tab in that tile.
    /// With `busy` (a terminal the user is answering), around it: its tile is never the one split
    /// while there is another (the last other one in tree order is), and when it is the only one it
    /// is split even below the smallest tile, never covered by a tab. A tab added elsewhere does not
    /// come to the front then.
    pub fn add_split_around(&mut self, new: &str, target: Option<&str>, room: Rect, rule: SplitRule, busy: Option<&str>) {
        if self.contains(new) {
            return;
        }
        let Some(mut target) = self.target_or_last(target) else {
            self.root = Some(Node::leaf(new));
            return;
        };
        let busy_tile = busy.and_then(|b| self.root.as_ref()?.path_of(b));
        let tile_of = |t: &Tiles, id: &str| t.root.as_ref().and_then(|r| r.path_of(id));
        let mut only_tile = false;
        if busy_tile.is_some() && tile_of(self, &target) == busy_tile {
            match self.cards().into_iter().rev().find(|c| tile_of(self, c) != busy_tile) {
                Some(other) => target = other,
                None => only_tile = true,
            }
        }
        let rect = self.layout(room).leaf_of(&target).map(|l| l.rect).unwrap_or(room);
        let small = rule.keep.min(1.0 - rule.keep);
        let fits_right = rect.width() * small >= rule.min.x && rect.height() >= rule.min.y;
        let fits_down = rect.height() * small >= rule.min.y && rect.width() >= rule.min.x;
        let wide = rect.width() >= rect.height() * WIDE;
        let order = if wide { [(fits_right, Side::Right), (fits_down, Side::Bottom)] } else { [(fits_down, Side::Bottom), (fits_right, Side::Right)] };
        let side = order.into_iter().find(|(fits, _)| *fits).map(|(_, side)| side);
        // The only tile, someone answering in it: split anyway, along its longer side.
        let side = side.or(only_tile.then_some(if wide { Side::Right } else { Side::Bottom }));
        match side {
            Some(side) => self.add_beside(new, &target, side, rule.keep),
            None => self.add_tab_with(new, &target, busy.is_none()),
        }
    }

    /// The whole tree rebuilt as a grid, `new` last.
    pub fn add_grid(&mut self, new: &str) {
        if self.contains(new) {
            return;
        }
        let mut ids = self.cards();
        ids.push(new.into());
        self.root = grid(&ids);
    }

    /// `new` on `side` of the tile of `target` (or the last one), which keeps `keep` of its room.
    pub fn add_beside(&mut self, new: &str, target: &str, side: Side, keep: f32) {
        if self.contains(new) {
            return;
        }
        let Some(target) = self.target_or_last(Some(target)) else {
            self.root = Some(Node::leaf(new));
            return;
        };
        self.insert_beside(Node::leaf(new), &target, side, keep);
    }

    fn insert_beside(&mut self, node: Node, target: &str, side: Side, keep: f32) {
        let Some(path) = self.root.as_ref().and_then(|r| r.path_of(target)) else { return };
        let keep = keep.clamp(0.0, 1.0);
        if let Some(root) = &mut self.root {
            root.replace_at(&path, |old| if side.comes_first() { Node::split(side.dir(), 1.0 - keep, node, old) } else { Node::split(side.dir(), keep, old, node) });
        }
    }

    /// `new` as a tab of the tile of `target` (or the last one); `show`: in front, else behind the
    /// tab the tile shows (added in the background).
    pub fn add_tab_with(&mut self, new: &str, target: &str, show: bool) {
        if self.contains(new) {
            return;
        }
        let Some(target) = self.target_or_last(Some(target)) else {
            self.root = Some(Node::leaf(new));
            return;
        };
        let Some(path) = self.root.as_ref().and_then(|r| r.path_of(&target)) else { return };
        if let Some(Node::Leaf { tabs, active }) = self.root.as_mut().and_then(|r| r.at_mut(&path)) {
            tabs.push(new.into());
            if show {
                *active = new.into();
            }
        }
    }

    /// Takes `id` out of the tree only: its tile goes when it was its last tab.
    fn take(&mut self, id: &str) -> bool {
        if !self.contains(id) {
            return false;
        }
        self.root = self.root.take().and_then(|r| r.without(id));
        true
    }

    /// A terminal closed: out of the tree, out of full screen, its text size forgotten. The caller
    /// rebuilds the grid after it in that mode (`rebuild_grid`).
    pub fn remove(&mut self, id: &str) -> bool {
        let removed = self.take(id);
        if self.full_screen.as_deref() == Some(id) {
            self.leave_full_screen();
        }
        self.text_sizes.remove(id);
        removed
    }

    pub fn rebuild_grid(&mut self) {
        self.root = grid(&self.cards());
    }

    /// The two terminals trade places. Two tabs of one tile trade their order only: the tile goes
    /// on showing the same terminal.
    pub fn swap(&mut self, a: &str, b: &str) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        let path = self.root.as_ref().and_then(|r| r.path_of(a));
        if path.is_some() && path == self.root.as_ref().and_then(|r| r.path_of(b)) {
            if let Some(Node::Leaf { tabs, .. }) = self.root.as_mut().and_then(|r| r.at_mut(&path.unwrap_or_default())) {
                let (i, j) = (tabs.iter().position(|t| t == a), tabs.iter().position(|t| t == b));
                if let (Some(i), Some(j)) = (i, j) {
                    tabs.swap(i, j);
                }
            }
            return true;
        }
        let other = |id: &CardId| {
            if id == a {
                b.to_string()
            } else if id == b {
                a.to_string()
            } else {
                id.clone()
            }
        };
        if let Some(root) = &mut self.root {
            root.leaves_mut(&mut |tabs, active| {
                for t in tabs.iter_mut() {
                    *t = other(t);
                }
                *active = other(active);
            });
        }
        true
    }

    /// `moving` leaves its place for `side` of the tile of `target`, half of its room.
    pub fn dock(&mut self, moving: &str, target: &str, side: Side) -> bool {
        if moving == target || !self.contains(moving) || !self.contains(target) {
            return false;
        }
        self.take(moving);
        if self.root.is_none() || !self.contains(target) {
            // Unreachable: `target` stays when `moving` goes. Keep the terminal anyway.
            self.root = Some(Node::leaf(moving));
            return true;
        }
        self.insert_beside(Node::leaf(moving), target, side, 0.5);
        true
    }

    /// Sets the ratio of the split at `path`, between `MIN_RATIO` and `MAX_RATIO`.
    pub fn set_ratio(&mut self, path: &[Branch], ratio: f32) -> bool {
        match self.root.as_mut().and_then(|r| r.at_mut(path)) {
            Some(Node::Split { ratio: r, .. }) => {
                *r = clamp_ratio(ratio);
                true
            }
            _ => false,
        }
    }

    /// The least room each side of the split at `path` needs along it so that none of its tiles is
    /// smaller than `min` (`Node::min_along`); `(0, 0)` when there is no split there.
    pub fn side_mins(&self, path: &[Branch], min: Vec2) -> (f32, f32) {
        match self.root.as_ref().and_then(|r| r.at(path)) {
            Some(Node::Split { dir, first, second, .. }) => (first.min_along(*dir, min), second.min_along(*dir, min)),
            _ => (0.0, 0.0),
        }
    }

    /// Both sides of the split at `path` get the same room.
    pub fn even(&mut self, path: &[Branch]) -> bool {
        self.set_ratio(path, 0.5)
    }

    /// Every tile of a chain (splits along the same direction) gets the same room.
    pub fn even_all(&mut self) {
        if let Some(root) = &mut self.root {
            root.even_all();
        }
    }

    pub fn apply_preset(&mut self, preset: Preset) {
        self.root = preset.build(&self.cards());
    }

    /// Whether `id` is on screen when its project is open: the terminal full screen, else the tab its
    /// tile shows.
    pub fn shows(&self, id: &str) -> bool {
        if let Some(full) = self.full_screen.as_deref().filter(|f| self.contains(f)) {
            return full == id;
        }
        let Some(root) = &self.root else { return false };
        root.path_of(id).and_then(|path| root.at(&path)).is_some_and(|n| matches!(n, Node::Leaf { active, .. } if active == id))
    }

    /// Shows `id` in its tile (a tab).
    pub fn set_active(&mut self, id: &str) -> bool {
        let Some(path) = self.root.as_ref().and_then(|r| r.path_of(id)) else { return false };
        if let Some(Node::Leaf { active, .. }) = self.root.as_mut().and_then(|r| r.at_mut(&path)) {
            *active = id.into();
        }
        true
    }

    /// The terminal shown in the tile next to that of `id` on `side`, never diagonally: only a tile
    /// beyond that edge whose span across the direction overlaps that of `id`'s tile counts. The
    /// closest edge wins, then the longest overlap, then the top one (or the left one): without a
    /// history of focus, a tie goes to the first in reading order.
    pub fn neighbor(&self, id: &str, side: Side, room: Rect) -> Option<CardId> {
        const EPS: f32 = 0.5;
        let layout = self.layout(room);
        let me = layout.leaf_of(id)?;
        let m = me.rect;
        // Along: distance from my edge to theirs; across: their span and mine on the other axis.
        let measure = |r: Rect| -> (f32, f32, f32) {
            match side {
                Side::Left => (m.min.x - r.max.x, (r.max.y.min(m.max.y) - r.min.y.max(m.min.y)), r.min.y),
                Side::Right => (r.min.x - m.max.x, (r.max.y.min(m.max.y) - r.min.y.max(m.min.y)), r.min.y),
                Side::Top => (m.min.y - r.max.y, (r.max.x.min(m.max.x) - r.min.x.max(m.min.x)), r.min.x),
                Side::Bottom => (r.min.y - m.max.y, (r.max.x.min(m.max.x) - r.min.x.max(m.min.x)), r.min.x),
            }
        };
        layout
            .leaves
            .iter()
            .filter(|l| l.path != me.path)
            .filter_map(|l| {
                let (distance, overlap, across_start) = measure(l.rect);
                (distance >= -EPS && overlap > EPS).then_some((distance.max(0.0), overlap, across_start, l))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(b.1.total_cmp(&a.1)).then(a.2.total_cmp(&b.2)))
            .map(|(.., l)| l.active.clone())
    }

    /// Makes the tree hold exactly `cards`, each once: the others go (and what was kept about them),
    /// the missing ones are added by `place`, in the order of `cards`. Returns whether it changed.
    /// It starts by repairing what a file may hold (`sanitize`), which counts as a change.
    pub fn ensure(&mut self, cards: &[CardId], mut place: impl FnMut(&mut Tiles, &str)) -> bool {
        let wanted: BTreeSet<&str> = cards.iter().map(String::as_str).collect();
        let mut changed = self.sanitize();
        let extra: Vec<CardId> = self.cards().into_iter().filter(|id| !wanted.contains(id.as_str())).collect();
        for id in extra {
            changed = true;
            self.remove(&id);
        }
        self.text_sizes.retain(|id, _| wanted.contains(id.as_str()));
        if self.full_screen.as_deref().is_some_and(|id| !wanted.contains(id)) {
            self.leave_full_screen();
        }
        for id in cards {
            if !self.contains(id) {
                place(self, id);
                changed = true;
            }
        }
        changed
    }

    /// Repairs what a file read from disk may hold (a hand edit, an older or newer app): a card
    /// twice keeps its first place, a tile without tabs goes (its sibling takes the room), an active
    /// tab that is not one of its tile's becomes the first, a ratio outside 0..1 is clamped (not a
    /// number: even), text sizes go back within their bounds and the full screen factor within
    /// `1..=FULL_SCREEN_MAX_FACTOR`; full screen of a terminal not in the tree ends. Returns whether
    /// anything changed.
    pub fn sanitize(&mut self) -> bool {
        let before = self.clone();
        let mut seen = BTreeSet::new();
        if let Some(root) = &mut self.root {
            root.leaves_mut(&mut |tabs, active| {
                tabs.retain(|t| seen.insert(t.clone()));
                if !tabs.contains(active)
                    && let Some(first) = tabs.first()
                {
                    *active = first.clone();
                }
            });
            root.splits_mut(&mut |ratio| {
                if !(*ratio > 0.0 && *ratio < 1.0) {
                    *ratio = clamp_ratio(*ratio);
                }
            });
        }
        self.root = self.root.take().and_then(prune);
        let sizes = std::mem::take(&mut self.text_sizes);
        for (id, size) in sizes {
            self.set_text_size(&id, size);
        }
        self.full_screen_factor = if self.full_screen_factor.is_finite() { self.full_screen_factor.clamp(1.0, FULL_SCREEN_MAX_FACTOR) } else { 1.0 };
        if self.full_screen.as_deref().is_some_and(|id| !self.contains(id)) {
            self.leave_full_screen();
        }
        // NaN is never equal to itself: a ratio or factor that was one counts as a change.
        *self != before
    }

    pub fn text_size(&self, id: &str) -> u32 {
        self.text_sizes.get(id).copied().unwrap_or(TEXT_DEFAULT)
    }

    /// Sets the text size of `id` (rounded to `TEXT_STEP`, within `TEXT_MIN..=TEXT_MAX`); returns
    /// the size it got.
    pub fn set_text_size(&mut self, id: &str, percent: u32) -> u32 {
        let size = clamp_text_size(percent);
        if size == TEXT_DEFAULT {
            self.text_sizes.remove(id);
        } else {
            self.text_sizes.insert(id.into(), size);
        }
        size
    }

    pub fn larger_text(&mut self, id: &str) -> u32 {
        self.set_text_size(id, self.text_size(id) + TEXT_STEP)
    }

    pub fn smaller_text(&mut self, id: &str) -> u32 {
        self.set_text_size(id, self.text_size(id).saturating_sub(TEXT_STEP))
    }

    pub fn normal_text(&mut self, id: &str) -> u32 {
        self.set_text_size(id, TEXT_DEFAULT)
    }

    /// `id` takes the whole room. With `larger_text`, its text grows to keep about as many columns
    /// as its tile had (`full_screen_factor`).
    pub fn enter_full_screen(&mut self, id: &str, room: Rect, larger_text: bool) -> bool {
        if !self.contains(id) {
            return false;
        }
        let tile = self.layout(room).leaf_of(id).map_or(room.width(), |l| l.rect.width());
        self.full_screen_factor = if larger_text { full_screen_factor(room.width(), tile) } else { 1.0 };
        self.full_screen = Some(id.into());
        self.set_active(id);
        true
    }

    pub fn leave_full_screen(&mut self) {
        self.full_screen = None;
        self.full_screen_factor = 1.0;
    }

    pub fn toggle_full_screen(&mut self, id: &str, room: Rect, larger_text: bool) -> bool {
        if self.full_screen.is_some() {
            self.leave_full_screen();
            return true;
        }
        self.enter_full_screen(id, room, larger_text)
    }

    /// Going to `id` on purpose while another terminal is full screen moves full screen to it.
    pub fn follow_to(&mut self, id: &str, room: Rect, larger_text: bool) -> bool {
        match &self.full_screen {
            Some(current) if current != id && self.contains(id) => {
                // The factor is measured on the tile of the new one.
                self.full_screen = None;
                self.enter_full_screen(id, room, larger_text)
            }
            _ => false,
        }
    }

    /// The tree of an older layout, from its cards' rectangles (`from_rects`).
    pub fn from_rects(cards: &[(CardId, Rect)]) -> Tiles {
        Tiles { root: from_rects(cards), ..Default::default() }
    }
}

/// The tree without its tiles that have no tabs.
fn prune(node: Node) -> Option<Node> {
    match node {
        Node::Leaf { tabs, .. } if tabs.is_empty() => None,
        leaf @ Node::Leaf { .. } => Some(leaf),
        Node::Split { dir, ratio, first, second } => match (prune(*first), prune(*second)) {
            (Some(a), Some(b)) => Some(Node::split(dir, ratio, a, b)),
            (a, b) => a.or(b),
        },
    }
}

/// Least gap between two groups of cards for a cut, in points: a little overlap still cuts.
const CUT_SLACK: f32 = -2.0;

/// The tree of cards placed freely on a canvas: cut along the widest clean gap (a line crossing no
/// card), each side again, the ratio from where the gap is; Main + stack in reading order where no
/// such line exists.
pub fn from_rects(cards: &[(CardId, Rect)]) -> Option<Node> {
    let mut seen = BTreeSet::new();
    let cards: Vec<(CardId, Rect)> = cards.iter().filter(|(id, _)| seen.insert(id.clone())).cloned().collect();
    guillotine(cards)
}

fn guillotine(mut cards: Vec<(CardId, Rect)>) -> Option<Node> {
    match cards.len() {
        0 => return None,
        1 => return Some(Node::leaf(cards.remove(0).0)),
        _ => {}
    }
    let bounds = cards.iter().fold(Rect::NOTHING, |acc, (_, r)| acc.union(*r));
    let best = [Dir::Row, Dir::Column].into_iter().filter_map(|dir| widest_gap(&cards, dir).map(|g| (dir, g))).max_by(|a, b| a.1.width.total_cmp(&b.1.width));
    let fallback = |mut cards: Vec<(CardId, Rect)>| {
        cards.sort_by(|a, b| a.1.min.y.total_cmp(&b.1.min.y).then(a.1.min.x.total_cmp(&b.1.min.x)));
        let ids: Vec<CardId> = cards.into_iter().map(|(id, _)| id).collect();
        Preset::MainStack.build(&ids)
    };
    let Some((dir, gap)) = best else { return fallback(cards) };
    let start = |r: &Rect| if dir == Dir::Row { r.min.x } else { r.min.y };
    // Split by where the cards start, the card after the gap opening the second side: a card that
    // overlaps the one before it by a little never lands on the first side again.
    let (first, second): (Vec<_>, Vec<_>) = cards.iter().cloned().partition(|(_, r)| start(r) < gap.after);
    if first.is_empty() || second.is_empty() {
        // Cannot happen with cards of some size; never recurse on the same cards, never lose one.
        return fallback(cards);
    }
    let (low, len) = if dir == Dir::Row { (bounds.min.x, bounds.width()) } else { (bounds.min.y, bounds.height()) };
    let ratio = if len > 0.0 { clamp_ratio((gap.line - low) / len) } else { 0.5 };
    Some(Node::split(dir, ratio, guillotine(first)?, guillotine(second)?))
}

/// A clean gap between cards along a direction.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Gap {
    /// Its width (negative: the cards overlap by that much, within `CUT_SLACK`).
    width: f32,
    /// Where its middle is: the line of the cut, for the ratio.
    line: f32,
    /// Where the card after it starts: that card and every one starting at it or later go second.
    after: f32,
}

/// The widest gap that leaves cards on both sides along `dir` (x for a row).
fn widest_gap(cards: &[(CardId, Rect)], dir: Dir) -> Option<Gap> {
    let span = |r: &Rect| if dir == Dir::Row { (r.min.x, r.max.x) } else { (r.min.y, r.max.y) };
    let mut spans: Vec<(f32, f32)> = cards.iter().map(|(_, r)| span(r)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut reach = spans[0].1;
    let mut best: Option<Gap> = None;
    for &(start, end) in &spans[1..] {
        let width = start - reach;
        // Strictly after the first card's start: some card is left on the first side.
        if width >= CUT_SLACK && start > spans[0].0 && best.is_none_or(|g| width > g.width) {
            best = Some(Gap { width, line: (start + reach) / 2.0, after: start });
        }
        reach = reach.max(end);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    fn ids(names: &[&str]) -> Vec<CardId> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn room() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(1200.0, 800.0))
    }

    fn rule() -> SplitRule {
        SplitRule { keep: 0.6, min: vec2(400.0, 240.0) }
    }

    /// Where `add_split_around` put a new terminal, read from the tree.
    #[derive(Debug, PartialEq)]
    enum Placed {
        Alone,
        Beside(Side),
        Tab,
        /// Nowhere: it was in the tree already, nothing changed.
        Already,
    }

    fn split_around(t: &mut Tiles, new: &str, target: Option<&str>, room: Rect, rule: SplitRule, busy: Option<&str>) -> Placed {
        let before = t.clone();
        t.add_split_around(new, target, room, rule, busy);
        if *t == before {
            return Placed::Already;
        }
        let root = t.root.as_ref().expect("a tree");
        let path = root.path_of(new).expect("placed");
        if matches!(root.at(&path), Some(Node::Leaf { tabs, .. }) if tabs.len() > 1) {
            return Placed::Tab;
        }
        let Some((last, parent)) = path.split_last() else { return Placed::Alone };
        match (root.at(parent), last) {
            (Some(Node::Split { dir: Dir::Row, .. }), Branch::First) => Placed::Beside(Side::Left),
            (Some(Node::Split { dir: Dir::Row, .. }), Branch::Second) => Placed::Beside(Side::Right),
            (Some(Node::Split { dir: Dir::Column, .. }), Branch::First) => Placed::Beside(Side::Top),
            _ => Placed::Beside(Side::Bottom),
        }
    }

    fn split(t: &mut Tiles, new: &str, target: Option<&str>, room: Rect, rule: SplitRule) -> Placed {
        split_around(t, new, target, room, rule, None)
    }

    fn tab(t: &mut Tiles, new: &str, target: &str) {
        t.add_tab_with(new, target, true);
    }

    fn with(names: &[&str]) -> Tiles {
        let mut t = Tiles::default();
        for n in names {
            split(&mut t, n, None, room(), rule());
        }
        t
    }

    fn leaf_rect(t: &Tiles, id: &str) -> Rect {
        t.layout(room()).leaf_of(id).expect("in the tree").rect
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// Checks what every tree must be: tabs not empty, the active one among them, each card once.
    fn valid(t: &Tiles) {
        let mut seen = BTreeSet::new();
        for l in t.layout(room()).leaves {
            assert!(!l.tabs.is_empty(), "a tile without tabs");
            assert!(l.tabs.contains(&l.active), "{} is not a tab of {:?}", l.active, l.tabs);
            for id in l.tabs {
                assert!(seen.insert(id.clone()), "{id} twice");
            }
        }
    }

    #[test]
    fn the_first_terminal_fills_the_room() {
        let mut t = Tiles::default();
        assert_eq!(split(&mut t, "a", None, room(), rule()), Placed::Alone);
        let layout = t.layout(room());
        assert_eq!(layout.leaves.len(), 1);
        assert_eq!(layout.leaves[0].rect, room());
        assert!(layout.splitters.is_empty());
        assert!(Tiles::default().layout(room()).leaves.is_empty());
    }

    #[test]
    fn a_second_then_a_third_give_one_large_left_and_two_stacked_right() {
        let mut t = with(&["a"]);
        assert_eq!(split(&mut t, "b", Some("a"), room(), rule()), Placed::Beside(Side::Right));
        assert_eq!(split(&mut t, "c", Some("b"), room(), rule()), Placed::Beside(Side::Bottom));
        let expected = Node::split(Dir::Row, 0.6, Node::leaf("a"), Node::split(Dir::Column, 0.6, Node::leaf("b"), Node::leaf("c")));
        assert_eq!(t.root, Some(expected));
        assert!(close(leaf_rect(&t, "a").width(), 720.0), "the split terminal keeps 60 %");
        assert_eq!(t.cards(), ids(&["a", "b", "c"]));
        valid(&t);
    }

    #[test]
    fn without_a_target_the_last_tile_is_split() {
        let mut t = with(&["a", "b"]);
        split(&mut t, "c", Some("gone"), room(), rule());
        assert_eq!(t.root.as_ref().unwrap().path_of("c"), Some(vec![Branch::Second, Branch::Second]));
    }

    #[test]
    fn a_split_below_the_smallest_tile_tries_the_other_way_then_makes_a_tab() {
        // Wide but low: no room under it, room on its right.
        let low = Rect::from_min_size(Pos2::ZERO, vec2(2000.0, 400.0));
        let mut t = Tiles::default();
        split(&mut t, "a", None, low, rule());
        assert_eq!(split(&mut t, "b", Some("a"), low, rule()), Placed::Beside(Side::Right));
        // Narrow and tall: preferred under it, which fits.
        let tall = Rect::from_min_size(Pos2::ZERO, vec2(700.0, 1200.0));
        let mut t = Tiles::default();
        split(&mut t, "a", None, tall, rule());
        assert_eq!(split(&mut t, "b", Some("a"), tall, rule()), Placed::Beside(Side::Bottom));
        // Wide enough to prefer the side, too narrow for it: below.
        let wide = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0));
        let mut t = Tiles::default();
        split(&mut t, "a", None, wide, rule());
        assert_eq!(split(&mut t, "b", Some("a"), wide, rule()), Placed::Beside(Side::Bottom));
        // Too small both ways: a tab, shown.
        let small = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 500.0));
        let mut t = Tiles::default();
        split(&mut t, "a", None, small, rule());
        assert_eq!(split(&mut t, "b", Some("a"), small, rule()), Placed::Tab);
        assert_eq!(t.root, Some(Node::Leaf { tabs: ids(&["a", "b"]), active: "b".into() }));
        valid(&t);
    }

    #[test]
    fn a_terminal_added_while_another_is_answered_leaves_its_tile_alone() {
        // Splitting the focused one would split the one answered: the last other tile is.
        let mut t = with(&["a", "b"]);
        assert_eq!(split_around(&mut t, "c", Some("a"), room(), rule(), Some("a")), Placed::Beside(Side::Bottom));
        assert_eq!(t.root.as_ref().unwrap().path_of("c"), Some(vec![Branch::Second, Branch::Second]));
        let before = t.layout(room()).leaf_of("a").unwrap().rect;
        // Too small there: a tab behind the one shown.
        let tight = SplitRule { keep: 0.6, min: vec2(700.0, 700.0) };
        assert_eq!(split_around(&mut t, "d", Some("a"), room(), tight, Some("a")), Placed::Tab);
        assert_eq!(t.layout(room()).leaf_of("a").unwrap().rect, before, "never resized");
        let leaf = t.layout(room()).leaf_of("d").unwrap().clone();
        assert!(leaf.tabs == ["c", "d"] && leaf.active == "c", "added behind the last other one: {leaf:?}");
        // A tab of the answered tile counts as that tile.
        let mut t = with(&["a"]);
        tab(&mut t, "b", "a");
        split(&mut t, "c", Some("a"), room(), rule());
        assert_eq!(split_around(&mut t, "d", Some("b"), room(), rule(), Some("a")), Placed::Beside(Side::Bottom));
        assert_eq!(t.root.as_ref().unwrap().path_of("d"), Some(vec![Branch::Second, Branch::Second]));
        // The only tile, too small to split: split anyway, never a tab over it.
        let small = Rect::from_min_size(Pos2::ZERO, vec2(500.0, 300.0));
        let mut t = Tiles::default();
        split(&mut t, "a", None, small, rule());
        assert_eq!(split_around(&mut t, "b", None, small, rule(), Some("a")), Placed::Beside(Side::Right));
        assert!(t.shows("a") && t.shows("b"));
        // Nobody answered: as before.
        let mut t = Tiles::default();
        split(&mut t, "a", None, small, rule());
        assert_eq!(split_around(&mut t, "b", None, small, rule(), None), Placed::Tab);
        assert!(t.shows("b"));
        valid(&t);
    }

    #[test]
    fn adding_a_terminal_already_there_changes_nothing() {
        let mut t = with(&["a", "b"]);
        let before = t.clone();
        assert_eq!(split(&mut t, "a", None, room(), rule()), Placed::Already);
        t.add_grid("b");
        t.add_beside("a", "b", Side::Left, 0.6);
        tab(&mut t, "b", "a");
        assert_eq!(t, before);
    }

    #[test]
    fn a_grid_fills_rows_left_to_right() {
        let mut t = Tiles::default();
        for n in ["a", "b", "c", "d", "e"] {
            t.add_grid(n);
        }
        let layout = t.layout(room());
        let rects: Vec<Rect> = ["a", "b", "c", "d", "e"].iter().map(|id| layout.leaf_of(id).unwrap().rect).collect();
        // 3 columns, 2 rows.
        assert!(close(rects[0].width(), 400.0) && close(rects[0].height(), 400.0));
        assert!(close(rects[2].min.x, 900.0) && close(rects[3].min.y, 450.0));
        assert!(close(rects[3].width(), 600.0), "the last row shares its own width");
        assert_eq!(t.cards(), ids(&["a", "b", "c", "d", "e"]));
        t.remove("c");
        t.rebuild_grid();
        let layout = t.layout(room());
        assert_eq!(layout.leaves.len(), 4);
        assert!(layout.leaves.iter().all(|l| close(l.rect.width(), 600.0) && close(l.rect.height(), 400.0)), "2 x 2");
    }

    #[test]
    fn a_terminal_goes_on_any_side_of_a_target() {
        for (side, at) in [
            (Side::Left, vec![Branch::Second, Branch::First]),
            (Side::Right, vec![Branch::Second, Branch::Second]),
            (Side::Top, vec![Branch::Second, Branch::First]),
            (Side::Bottom, vec![Branch::Second, Branch::Second]),
        ] {
            let mut t = with(&["a", "b"]);
            t.add_beside("n", "b", side, 0.7);
            let root = t.root.as_ref().unwrap();
            assert_eq!(root.path_of("n"), Some(at), "{side:?}");
            let Some(Node::Split { dir, ratio, .. }) = root.at(&[Branch::Second]) else { panic!("b was split") };
            assert_eq!(*dir, side.dir());
            assert!(close(*ratio, if side.comes_first() { 0.3 } else { 0.7 }), "b keeps 70 %");
            valid(&t);
        }
    }

    #[test]
    fn a_tab_goes_in_the_tile_of_its_target() {
        let mut t = with(&["a", "b"]);
        tab(&mut t, "n", "a");
        assert_eq!(t.root.as_ref().unwrap().at(&[Branch::First]), Some(&Node::Leaf { tabs: ids(&["a", "n"]), active: "n".into() }));
        assert_eq!(t.cards(), ids(&["a", "n", "b"]));
        assert!(t.set_active("a"));
        assert_eq!(t.layout(room()).leaf_of("n").unwrap().active, "a");
    }

    #[test]
    fn closing_a_terminal_gives_its_room_to_its_sibling() {
        let mut t = with(&["a", "b", "c"]);
        t.text_sizes.insert("b".into(), 140);
        assert!(t.remove("b"));
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.6, Node::leaf("a"), Node::leaf("c"))));
        assert!(t.text_sizes.is_empty(), "its text size is forgotten");
        assert!(!t.remove("b"));
        t.remove("a");
        assert_eq!(t.root, Some(Node::leaf("c")));
        t.remove("c");
        assert!(t.is_empty());
    }

    #[test]
    fn closing_a_tab_shows_another_one_and_keeps_the_tile() {
        let mut t = with(&["a"]);
        tab(&mut t, "b", "a");
        tab(&mut t, "c", "a");
        t.remove("c");
        assert_eq!(t.root, Some(Node::Leaf { tabs: ids(&["a", "b"]), active: "a".into() }));
    }

    #[test]
    fn closing_the_full_screen_terminal_leaves_full_screen() {
        let mut t = with(&["a", "b"]);
        assert!(t.enter_full_screen("b", room(), true));
        t.remove("a");
        assert_eq!(t.full_screen.as_deref(), Some("b"), "another one closing changes nothing");
        t.remove("b");
        assert_eq!((t.full_screen.as_deref(), t.full_screen_factor), (None, 1.0));
    }

    #[test]
    fn two_terminals_swap_their_places() {
        let mut t = with(&["a", "b", "c"]);
        let before = t.layout(room());
        assert!(t.swap("a", "c"));
        let after = t.layout(room());
        assert_eq!(after.leaf_of("c").unwrap().rect, before.leaf_of("a").unwrap().rect);
        assert_eq!(after.leaf_of("a").unwrap().rect, before.leaf_of("c").unwrap().rect);
        assert!(!t.swap("a", "a") && !t.swap("a", "zz"));
        // Two tabs of one tile trade their order, the tile goes on showing the same one.
        let mut t = with(&["a"]);
        tab(&mut t, "b", "a");
        tab(&mut t, "c", "a");
        t.set_active("b");
        assert!(t.swap("a", "c"));
        assert_eq!(t.root, Some(Node::Leaf { tabs: ids(&["c", "b", "a"]), active: "b".into() }));
        assert!(t.swap("b", "a"));
        assert_eq!(t.root, Some(Node::Leaf { tabs: ids(&["c", "a", "b"]), active: "b".into() }));
        valid(&t);
    }

    #[test]
    fn a_terminal_docks_next_to_another_with_half_its_room() {
        let mut t = with(&["a", "b", "c"]);
        assert!(t.dock("c", "a", Side::Bottom));
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.6, Node::split(Dir::Column, 0.5, Node::leaf("a"), Node::leaf("c")), Node::leaf("b"))));
        assert!(t.dock("b", "a", Side::Left));
        assert_eq!(t.cards(), ids(&["b", "a", "c"]));
        assert!(!t.dock("a", "a", Side::Top) && !t.dock("zz", "a", Side::Top));
        valid(&t);
        // A tab docks out of its own tile.
        let mut t = with(&["a"]);
        tab(&mut t, "b", "a");
        t.dock("b", "a", Side::Right);
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::leaf("b"))));
    }

    #[test]
    fn a_splitter_moves_within_its_bounds_and_evens() {
        let mut t = with(&["a", "b", "c"]);
        let layout = t.layout(room());
        assert_eq!(layout.splitters.len(), 2);
        let main = layout.splitters.iter().find(|s| s.path.is_empty()).unwrap().clone();
        assert_eq!(main.dir, Dir::Row);
        assert!(close(main.at, 820.0));
        assert!(main.handle(8.0).contains(pos2(820.0, 400.0)));
        assert!(close(main.ratio_at(pos2(400.0, 0.0), (0.0, 0.0)), 0.25));
        assert!(close(main.ratio_at(pos2(0.0, 0.0), (0.0, 0.0)), MIN_RATIO), "clamped");
        assert!(close(main.ratio_at(pos2(1290.0, 0.0), (0.0, 0.0)), MAX_RATIO));
        assert!(close(main.ratio_at(pos2(200.0, 0.0), (300.0, 300.0)), 0.25), "never under the smallest tile");
        assert!(close(main.ratio_at(pos2(200.0, 0.0), (700.0, 700.0)), MIN_RATIO), "unless it cannot");
        assert!(t.set_ratio(&main.path, 0.95));
        assert!(close(leaf_rect(&t, "a").width(), 1200.0 * MAX_RATIO));
        assert!(t.even(&[Branch::Second]));
        assert!(close(leaf_rect(&t, "b").height(), 400.0));
        assert!(!t.set_ratio(&[Branch::First], 0.3), "a tile has no ratio");
        let column = t.layout(room()).splitters.into_iter().find(|s| s.dir == Dir::Column).unwrap();
        assert!(column.handle(6.0).contains(pos2(1200.0, 450.0)) && !column.handle(6.0).contains(pos2(1000.0, 450.0)));
    }

    #[test]
    fn a_line_leaves_the_smallest_tile_to_every_tile_on_each_side() {
        // Row[a, Row[b, c]]: the second side holds two tiles side by side.
        let t = Tiles { root: Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::split(Dir::Row, 0.5, Node::leaf("b"), Node::leaf("c")))), ..Default::default() };
        let min = vec2(200.0, 150.0);
        assert_eq!(t.side_mins(&[], min), (200.0, 400.0));
        let main = t.layout(room()).splitters.into_iter().find(|s| s.path.is_empty()).unwrap();
        let ratio = main.ratio_at(pos2(1300.0, 0.0), t.side_mins(&[], min));
        assert!(close(ratio, 1.0 - 400.0 / 1200.0), "b and c keep 200 each: {ratio}");
        assert!(close(main.ratio_at(pos2(100.0, 0.0), t.side_mins(&[], min)), MIN_RATIO.max(200.0 / 1200.0)));
        // Across the line, tiles share its room: a column needs its largest tile's width.
        let t = Tiles {
            root: Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::split(Dir::Column, 0.5, Node::split(Dir::Row, 0.5, Node::leaf("b"), Node::leaf("c")), Node::leaf("d")))),
            ..Default::default()
        };
        assert_eq!(t.side_mins(&[], min), (200.0, 400.0));
        assert_eq!(t.side_mins(&[Branch::Second], min), (150.0, 150.0));
        assert_eq!(t.side_mins(&[Branch::First], min), (0.0, 0.0), "a tile has no line");
        // Not wide enough for both: only the bounds of any line.
        let narrow = vec2(700.0, 150.0);
        let main = t.layout(room()).splitters.into_iter().find(|s| s.path.is_empty()).unwrap();
        assert!(close(main.ratio_at(pos2(1300.0, 0.0), t.side_mins(&[], narrow)), MAX_RATIO));
    }

    #[test]
    fn even_all_gives_each_tile_of_a_chain_the_same_room() {
        let mut t = Tiles {
            root: Some(Node::split(Dir::Row, 0.8, Node::leaf("a"), Node::split(Dir::Row, 0.2, Node::leaf("b"), Node::split(Dir::Column, 0.9, Node::leaf("c"), Node::leaf("d"))))),
            ..Default::default()
        };
        t.even_all();
        let layout = t.layout(room());
        for id in ["a", "b", "c"] {
            assert!(close(layout.leaf_of(id).unwrap().rect.width(), 400.0), "{id}: a third each");
        }
        assert!(close(layout.leaf_of("c").unwrap().rect.height(), 400.0));
        // Same-direction splits on both sides count every tile.
        let mut t = Tiles { root: Some(Node::split(Dir::Row, 0.1, Node::split(Dir::Row, 0.3, Node::leaf("a"), Node::leaf("b")), Node::leaf("c"))), ..Default::default() };
        t.even_all();
        let layout = t.layout(room());
        assert!(["a", "b", "c"].iter().all(|id| close(layout.leaf_of(id).unwrap().rect.width(), 400.0)));
    }

    #[test]
    fn presets_rebuild_in_tree_order_and_take_tabs_apart() {
        let mut t = with(&["a", "b"]);
        tab(&mut t, "c", "b");
        tab(&mut t, "d", "a");
        let order = t.cards();
        assert_eq!(order, ids(&["a", "d", "b", "c"]));
        t.apply_preset(Preset::MainStack);
        let layout = t.layout(room());
        assert_eq!(layout.leaves.len(), 4);
        assert!(close(layout.leaf_of("a").unwrap().rect.width(), 720.0));
        assert!(["d", "b", "c"].iter().all(|id| close(layout.leaf_of(id).unwrap().rect.height(), 800.0 / 3.0)));
        assert_eq!(t.cards(), order);
        t.apply_preset(Preset::Columns);
        assert!(t.layout(room()).leaves.iter().all(|l| close(l.rect.width(), 300.0) && close(l.rect.height(), 800.0)));
        t.apply_preset(Preset::Rows);
        assert!(t.layout(room()).leaves.iter().all(|l| close(l.rect.height(), 200.0)));
        t.apply_preset(Preset::Grid);
        assert!(t.layout(room()).leaves.iter().all(|l| close(l.rect.width(), 600.0) && close(l.rect.height(), 400.0)));
        t.apply_preset(Preset::MainOnTop);
        let layout = t.layout(room());
        assert!(close(layout.leaf_of("a").unwrap().rect.height(), 800.0 * MAIN_ON_TOP_SHARE));
        assert!(close(layout.leaf_of("c").unwrap().rect.width(), 400.0));
        assert_eq!(t.cards(), order);
        for p in Preset::ALL {
            assert_eq!(p.build(&ids(&["x"])), Some(Node::leaf("x")));
            assert_eq!(p.build(&[]), None);
        }
    }

    #[test]
    fn neighbors_are_found_by_where_tiles_are() {
        let t = with(&["a", "b", "c"]);
        assert_eq!(t.neighbor("a", Side::Right, room()).as_deref(), Some("b"), "the closest across");
        assert_eq!(t.neighbor("b", Side::Bottom, room()).as_deref(), Some("c"));
        assert_eq!(t.neighbor("c", Side::Top, room()).as_deref(), Some("b"));
        assert_eq!(t.neighbor("c", Side::Left, room()).as_deref(), Some("a"));
        assert_eq!(t.neighbor("a", Side::Left, room()), None);
        assert_eq!(t.neighbor("b", Side::Right, room()), None);
        assert_eq!(t.neighbor("zz", Side::Right, room()), None);
        // Never diagonally: a, b stacked on the left, c the whole height on the right.
        let t = Tiles { root: Some(Node::split(Dir::Row, 0.5, Node::split(Dir::Column, 0.5, Node::leaf("a"), Node::leaf("b")), Node::leaf("c"))), ..Default::default() };
        assert_eq!(t.neighbor("c", Side::Top, room()), None);
        assert_eq!(t.neighbor("c", Side::Bottom, room()), None);
        assert_eq!(t.neighbor("a", Side::Right, room()).as_deref(), Some("c"));
        assert_eq!(t.neighbor("b", Side::Right, room()).as_deref(), Some("c"));
        assert_eq!(t.neighbor("a", Side::Bottom, room()).as_deref(), Some("b"));
        assert_eq!(t.neighbor("a", Side::Top, room()), None);
        // Both overlap c as much: the top one.
        assert_eq!(t.neighbor("c", Side::Left, room()).as_deref(), Some("a"));
        // Otherwise the longest overlap: b takes most of the left side's height.
        let t = Tiles { root: Some(Node::split(Dir::Row, 0.5, Node::split(Dir::Column, 0.3, Node::leaf("a"), Node::leaf("b")), Node::leaf("c"))), ..Default::default() };
        assert_eq!(t.neighbor("c", Side::Left, room()).as_deref(), Some("b"));
        // The closest edge first: across a tile in between, never beyond it.
        let t = Tiles { root: chain(&ids(&["a", "b", "c"]), Dir::Row), ..Default::default() };
        assert_eq!(t.neighbor("a", Side::Right, room()).as_deref(), Some("b"));
        assert_eq!(t.neighbor("c", Side::Left, room()).as_deref(), Some("b"));
        // A tile with tabs answers with the one it shows.
        let mut t = with(&["a", "b"]);
        tab(&mut t, "c", "b");
        assert_eq!(t.neighbor("a", Side::Right, room()).as_deref(), Some("c"));
    }

    #[test]
    fn ensure_makes_the_tree_hold_exactly_the_cards() {
        let mut t = with(&["a", "b", "gone"]);
        t.text_sizes.insert("gone".into(), 150);
        t.full_screen = Some("gone".into());
        let cards = ids(&["a", "b", "new"]);
        let changed = t.ensure(&cards, |t, id| {
            split(t, id, None, room(), rule());
        });
        assert!(changed);
        assert_eq!(t.cards(), cards);
        assert!(t.text_sizes.is_empty() && t.full_screen.is_none());
        assert!(!t.ensure(&cards, |_, _| panic!("nothing to add")), "already right");
        // A card twice in a hand-edited file keeps its first place.
        let mut t = Tiles { root: Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::Leaf { tabs: ids(&["b", "a"]), active: "a".into() })), ..Default::default() };
        assert!(t.ensure(&ids(&["a", "b"]), |_, _| panic!("nothing missing")));
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::leaf("b"))));
        valid(&t);
        // Empty.
        let mut t = Tiles::default();
        assert!(!t.ensure(&[], |_, _| {}));
        assert!(t.ensure(&ids(&["x"]), |t, id| t.add_grid(id)));
        assert_eq!(t.root, Some(Node::leaf("x")));
    }

    #[test]
    fn a_tree_read_from_a_file_is_repaired() {
        let json = r#"{
            "root": {"split": {"dir": "row", "ratio": 1.7,
                "first": {"leaf": {"tabs": [], "active": "z"}},
                "second": {"split": {"dir": "column", "ratio": -0.5,
                    "first": {"leaf": {"tabs": ["a", "a", "b"], "active": "q"}},
                    "second": {"split": {"dir": "row", "ratio": 0.0,
                        "first": {"leaf": {"tabs": ["c"], "active": "c"}},
                        "second": {"leaf": {"tabs": ["b", "d"], "active": "b"}}}}}}}},
            "full_screen": "d",
            "full_screen_factor": 25.0,
            "text_sizes": {"a": 4000000000, "c": 3, "d": 100}
        }"#;
        let mut t: Tiles = serde_json::from_str(json).unwrap();
        let cards = ids(&["a", "b", "c", "d"]);
        assert!(t.ensure(&cards, |_, _| panic!("nothing missing")), "repaired: a change");
        let expected = Node::split(Dir::Column, MIN_RATIO, Node::Leaf { tabs: ids(&["a", "b"]), active: "a".into() }, Node::split(Dir::Row, MIN_RATIO, Node::leaf("c"), Node::leaf("d")));
        assert_eq!(t.root, Some(expected));
        assert_eq!(t.text_sizes, BTreeMap::from([("a".to_string(), TEXT_MAX), ("c".to_string(), TEXT_MIN)]));
        assert_eq!((t.full_screen.as_deref(), t.full_screen_factor), (Some("d"), FULL_SCREEN_MAX_FACTOR));
        valid(&t);
        assert!(!t.ensure(&cards, |_, _| panic!("nothing missing")), "already right");
        // A ratio that is not a number evens; a factor below 1, or one with no full screen, goes.
        let mut t = Tiles { root: Some(Node::split(Dir::Row, f32::NAN, Node::leaf("a"), Node::leaf("b"))), full_screen: Some("gone".into()), full_screen_factor: 0.2, ..Default::default() };
        assert!(t.sanitize());
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::leaf("b"))));
        assert_eq!((t.full_screen.as_deref(), t.full_screen_factor), (None, 1.0));
        let mut t: Tiles = serde_json::from_str(r#"{"root": {"leaf": {"tabs": [], "active": "a"}}, "full_screen_factor": 0.5}"#).unwrap();
        assert!(t.sanitize());
        assert_eq!(t, Tiles::default());
        // Valid ratios a preset makes (a tenth each) stay as they are.
        let mut t = Tiles { root: chain(&ids(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]), Dir::Row), ..Default::default() };
        assert!(!t.sanitize());
    }

    #[test]
    fn text_sizes_go_by_steps_within_bounds() {
        let mut t = with(&["a"]);
        assert_eq!(t.text_size("a"), 100);
        assert_eq!(t.larger_text("a"), 110);
        assert_eq!(t.text_sizes.get("a"), Some(&110));
        for _ in 0..20 {
            t.larger_text("a");
        }
        assert_eq!(t.text_size("a"), TEXT_MAX);
        assert_eq!(t.normal_text("a"), 100);
        assert!(t.text_sizes.is_empty(), "the default is not stored");
        for _ in 0..20 {
            t.smaller_text("a");
        }
        assert_eq!(t.text_size("a"), TEXT_MIN);
        assert_eq!(t.set_text_size("a", 134), 130);
        assert_eq!(t.set_text_size("a", 0), TEXT_MIN);
        assert_eq!(t.set_text_size("a", 1000), TEXT_MAX);
        assert_eq!(t.set_text_size("a", u32::MAX), TEXT_MAX, "no overflow");
        assert_eq!(clamp_text_size(u32::MAX), TEXT_MAX);
    }

    #[test]
    fn full_screen_grows_the_text_as_much_as_the_tile_was_narrow() {
        assert_eq!(full_screen_factor(1200.0, 1200.0), 1.0);
        assert!(close(full_screen_factor(1200.0, 800.0), 1.5));
        assert_eq!(full_screen_factor(1200.0, 300.0), FULL_SCREEN_MAX_FACTOR);
        assert_eq!(full_screen_factor(1200.0, 0.0), 1.0);
        let mut t = with(&["a", "b", "c"]);
        let tree = t.root.clone();
        assert!(t.enter_full_screen("b", room(), true));
        assert!(close(t.full_screen_factor, 1200.0 / 480.0_f32.max(1200.0 / FULL_SCREEN_MAX_FACTOR)));
        assert_eq!(t.root, tree, "the tree is kept");
        t.leave_full_screen();
        assert!(t.toggle_full_screen("a", room(), false));
        assert_eq!((t.full_screen.as_deref(), t.full_screen_factor), (Some("a"), 1.0));
        assert!(t.follow_to("c", room(), true));
        assert_eq!(t.full_screen.as_deref(), Some("c"));
        assert!(close(t.full_screen_factor, 1200.0 / 480.0_f32.max(1200.0 / FULL_SCREEN_MAX_FACTOR)));
        assert!(!t.follow_to("c", room(), true) && !t.follow_to("zz", room(), true));
        assert!(t.toggle_full_screen("c", room(), true));
        assert_eq!(t.full_screen, None);
        assert!(!t.follow_to("a", room(), true), "nothing to follow outside full screen");
        assert!(!t.enter_full_screen("zz", room(), true));
    }

    #[test]
    fn full_screen_shows_a_tab_that_was_hidden() {
        let mut t = with(&["a"]);
        tab(&mut t, "b", "a");
        assert!(t.shows("b") && !t.shows("a"));
        t.enter_full_screen("a", room(), true);
        assert_eq!(t.layout(room()).leaves[0].active, "a");
        assert!(t.shows("a") && !t.shows("b") && !t.shows("zz"));
        let mut t = with(&["a", "b"]);
        assert!(t.shows("a") && t.shows("b"));
        t.enter_full_screen("b", room(), true);
        assert!(!t.shows("a") && t.shows("b"), "another one full screen hides it");
    }

    #[test]
    fn tiles_survive_a_json_round_trip_and_defaults_stay_out() {
        let mut t = with(&["a", "b", "c"]);
        tab(&mut t, "d", "c");
        t.set_text_size("b", 130);
        t.enter_full_screen("a", room(), true);
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Tiles>(&json).unwrap(), t);
        let plain = serde_json::to_string(&with(&["a"])).unwrap();
        assert!(!plain.contains("full_screen") && !plain.contains("text_sizes"), "{plain}");
        assert_eq!(serde_json::from_str::<Tiles>("{}").unwrap(), Tiles::default());
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn cards(list: &[(&str, Rect)]) -> Vec<(CardId, Rect)> {
        list.iter().map(|(id, r)| (id.to_string(), *r)).collect()
    }

    #[test]
    fn migration_keeps_one_large_left_and_two_stacked_right() {
        // As in a real layout: the main terminal, then two smaller ones on its right.
        let old = cards(&[("b", rect(1010.0, 0.0, 600.0, 380.0)), ("main", rect(0.0, 0.0, 980.0, 780.0)), ("c", rect(1010.0, 400.0, 600.0, 380.0))]);
        let Some(Node::Split { dir, ratio, first, second }) = from_rects(&old) else { panic!("a split") };
        assert_eq!((dir, *first), (Dir::Row, Node::leaf("main")));
        assert!((0.55..0.65).contains(&ratio), "{ratio}");
        let Node::Split { dir, ratio, first, second } = *second else { panic!("a stack") };
        assert_eq!((dir, *first, *second), (Dir::Column, Node::leaf("b"), Node::leaf("c")));
        assert!(close(ratio, 0.5));
    }

    #[test]
    fn migration_of_a_two_by_two_grid() {
        let old = cards(&[("a", rect(0.0, 0.0, 500.0, 300.0)), ("b", rect(520.0, 0.0, 500.0, 300.0)), ("c", rect(0.0, 330.0, 500.0, 300.0)), ("d", rect(520.0, 330.0, 500.0, 300.0))]);
        let t = Tiles::from_rects(&old);
        let room = rect(0.0, 0.0, 1000.0, 600.0);
        let layout = t.layout(room);
        assert_eq!(layout.leaves.len(), 4);
        assert!(layout.leaves.iter().all(|l| (l.rect.width() - 500.0).abs() < 20.0 && (l.rect.height() - 300.0).abs() < 20.0), "{layout:?}");
        let at = |id| layout.leaf_of(id).unwrap().rect.center();
        assert!(at("a").x < at("b").x && at("a").y < at("c").y && at("d").x > at("c").x && at("d").y > at("b").y);
    }

    #[test]
    fn overlapping_cards_fall_back_to_main_and_stack_in_reading_order() {
        let old = cards(&[("late", rect(300.0, 250.0, 500.0, 300.0)), ("first", rect(0.0, 0.0, 500.0, 300.0)), ("mid", rect(150.0, 120.0, 500.0, 300.0))]);
        assert_eq!(from_rects(&old), Preset::MainStack.build(&ids(&["first", "mid", "late"])));
    }

    /// Every card once, and the tree valid.
    fn keeps_all(node: &Option<Node>, names: &[&str]) {
        let mut got = node.as_ref().map(Node::cards).unwrap_or_default();
        got.sort();
        let mut want = ids(names);
        want.sort();
        assert_eq!(got, want);
        valid(&Tiles { root: node.clone(), ..Default::default() });
    }

    #[test]
    fn migration_of_cards_overlapping_by_a_point_or_two_ends() {
        // Side by side, overlapping by one point: still a cut between them.
        let old = cards(&[("a", rect(0.0, 0.0, 500.0, 400.0)), ("b", rect(499.0, 0.0, 500.0, 400.0))]);
        let node = from_rects(&old);
        assert_eq!(node, Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::leaf("b"))));
        let old = cards(&[("a", rect(0.0, 0.0, 500.0, 400.0)), ("b", rect(0.0, 398.0, 500.0, 400.0))]);
        assert_eq!(from_rects(&old).map(|n| n.cards()), Some(ids(&["a", "b"])));
        // One large on the left, two stacked on the right, one of them starting a point before the
        // large one ends.
        let old = cards(&[("a", rect(0.0, 0.0, 500.0, 800.0)), ("b", rect(501.0, 0.0, 400.0, 390.0)), ("c", rect(499.0, 401.0, 400.0, 390.0))]);
        let node = from_rects(&old);
        keeps_all(&node, &["a", "b", "c"]);
        let Some(Node::Split { dir: Dir::Row, first, second, .. }) = node else { panic!("a cut side by side: {node:?}") };
        assert_eq!(*first, Node::leaf("a"));
        assert!(matches!(*second, Node::Split { dir: Dir::Column, .. }), "{second:?}");
        assert_eq!(second.cards(), ids(&["b", "c"]));
        // Two cards in the very same place: no cut, both kept.
        let old = cards(&[("a", rect(0.0, 0.0, 500.0, 400.0)), ("b", rect(0.0, 0.0, 500.0, 400.0)), ("c", rect(0.0, 0.0, 1.0, 1.0))]);
        keeps_all(&from_rects(&old), &["a", "b", "c"]);
        // Tiny cards that overlap everywhere by less than the slack.
        let old = cards(&[("a", rect(0.0, 0.0, 1.0, 1.0)), ("b", rect(0.5, 0.5, 1.0, 1.0)), ("c", rect(1.0, 1.0, 1.0, 1.0)), ("d", rect(0.0, 0.0, 0.0, 0.0))]);
        keeps_all(&from_rects(&old), &["a", "b", "c", "d"]);
    }

    #[test]
    fn migration_of_one_card_or_none() {
        assert_eq!(from_rects(&cards(&[("a", rect(40.0, 40.0, 10.0, 10.0))])), Some(Node::leaf("a")));
        assert_eq!(from_rects(&[]), None);
        assert!(Tiles::from_rects(&[]).is_empty());
        // The same card twice keeps one place.
        assert_eq!(from_rects(&cards(&[("a", rect(0.0, 0.0, 10.0, 10.0)), ("a", rect(50.0, 0.0, 10.0, 10.0))])), Some(Node::leaf("a")));
    }
}
