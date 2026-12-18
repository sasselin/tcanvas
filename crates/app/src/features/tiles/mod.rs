//! Tiled terminals: the open project's terminals share all the room between the header and the
//! status bar, as tiles of a split tree (`tree`). This module holds the model and its operations,
//! free of UI, and where each tile goes on screen; the tiles are drawn by the terminal cards, the
//! lines between them by `view`.

pub mod actions;
pub mod ask;
pub mod drop;
pub mod header;
pub mod menu;
pub mod tree;
pub mod view;

pub use actions::{TextChange, full_screen_target, handle};
pub use tree::{Branch, Dir, Layout, LeafRect, Node, Path, Preset, Side, SplitRule, Splitter, Tiles, grid};

use egui::{Rect, Vec2, vec2};

use crate::features::settings::{MinTile, Placement};
use crate::features::terminal_card::{PAD, TITLE_H};
use crate::shell::world::CardId;

/// Between the room's edge and the tiles.
pub const ROOM_PAD: f32 = 4.0;
/// Around each tile: two tiles side by side are twice this apart.
pub const TILE_PAD: f32 = 4.0;
/// Cell size used before the first frame measured it.
const FALLBACK_CELL: Vec2 = Vec2::new(8.0, 17.0);

/// The smallest tile of the settings, in points: its columns and rows of `cell`, with the title bar
/// and the margins of a card.
pub fn min_tile(min: MinTile, cell: Vec2) -> Vec2 {
    let cell = if cell.x > 0.0 && cell.y > 0.0 { cell } else { FALLBACK_CELL };
    let (cols, rows) = min.cells();
    vec2(cols as f32 * cell.x + 2.0 * PAD + 2.0 * TILE_PAD, rows as f32 * cell.y + TITLE_H + 2.0 * PAD + 2.0 * TILE_PAD)
}

/// Puts a new terminal in the tiles by the placement setting: `Split` splits the tile of `target`
/// (else the last one), `Grid` rebuilds an even grid. `Ask` splits too, until its zones exist.
/// `busy`: a terminal the user is answering, whose tile a split leaves alone (`add_split_around`).
pub fn place(tiles: &mut Tiles, id: &str, target: Option<&str>, room: Rect, rule: SplitRule, placement: Placement, busy: Option<&str>) {
    match placement {
        Placement::Grid => tiles.add_grid(id),
        Placement::Split | Placement::Ask => {
            tiles.add_split_around(id, target, inner(room), rule, busy);
        }
    }
}

/// Where the user said a new terminal goes, next to a terminal (the active one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Beside(Side),
    Tab,
}

/// How a new terminal is placed: by the placement setting, where the user said, or where the user
/// will say (the zones over the active tile).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Setting,
    At(Spot),
    Ask,
}

/// Puts a new terminal at `spot` of the tile of `target` (else the last one): beside it, which
/// keeps `keep` of its room, or as a tab; `show`: in front, else behind the tab the tile shows
/// (added in the background, `Tiles::add_tab_with`).
pub fn put(tiles: &mut Tiles, id: &str, target: Option<&str>, spot: Spot, keep: f32, show: bool) {
    let target = target.unwrap_or_default();
    match spot {
        Spot::Beside(side) => tiles.add_beside(id, target, side, keep),
        Spot::Tab => tiles.add_tab_with(id, target, show),
    }
}

/// A change of a project's tiles asked for by the user (`Event::ArrangeTiles`).
#[derive(Clone, Debug, PartialEq)]
pub enum Arrange {
    Preset(Preset),
    EvenAll,
    /// `moving` goes to `side` of the tile of `target` (a title bar dropped near an edge).
    Dock {
        moving: CardId,
        target: CardId,
        side: Side,
    },
    /// The two terminals trade places (a title bar dropped in the middle of another tile).
    Swap(CardId, CardId),
}

/// Applies a change of the tiles. A layout preset and "Even all sizes" leave full screen: the user
/// wants to see the layout they change.
pub fn arrange(tiles: &mut Tiles, how: &Arrange) -> bool {
    let before = tiles.clone();
    match how {
        Arrange::Preset(preset) => {
            tiles.leave_full_screen();
            tiles.apply_preset(*preset);
        }
        Arrange::EvenAll => {
            tiles.leave_full_screen();
            tiles.even_all();
        }
        Arrange::Dock { moving, target, side } => {
            tiles.dock(moving, target, *side);
        }
        Arrange::Swap(a, b) => {
            tiles.swap(a, b);
        }
    }
    *tiles != before
}

/// Whether a terminal put on `side` of `target`'s tile would leave both halves at least
/// `rule.min` (the split keeps `rule.keep`).
pub fn fits_beside(tiles: &Tiles, target: &str, side: Side, room: Rect, rule: SplitRule) -> bool {
    let Some(rect) = tiles.layout(inner(room)).leaf_of(target).map(|l| l.rect) else { return false };
    let small = rule.keep.min(1.0 - rule.keep);
    match side.dir() {
        Dir::Row => rect.width() * small >= rule.min.x && rect.height() >= rule.min.y,
        Dir::Column => rect.height() * small >= rule.min.y && rect.width() >= rule.min.x,
    }
}

/// The room without its margin: where the tree is laid out.
fn inner(room: Rect) -> Rect {
    room.shrink(ROOM_PAD)
}

/// A terminal on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct OnScreen {
    pub card: CardId,
    pub rect: Rect,
    /// The tabs of its tile, itself included (itself alone while it is full screen).
    pub tabs: Vec<CardId>,
}

/// What a frame draws of a project's tiles, laid out once: the terminals and the lines between them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub screens: Vec<OnScreen>,
    pub splitters: Vec<Splitter>,
}

/// The project's tiles laid out once for a frame (`screens` and `splitters` together).
pub fn frame(tiles: &Tiles, room: Rect) -> Frame {
    let room = inner(room);
    if let Some(id) = tiles.full_screen.as_ref().filter(|id| tiles.contains(id)) {
        return Frame { screens: vec![OnScreen { card: id.clone(), rect: room.shrink(TILE_PAD), tabs: vec![id.clone()] }], splitters: Vec::new() };
    }
    let layout = tiles.layout(room);
    Frame { screens: layout.leaves.into_iter().map(|l| OnScreen { card: l.active, rect: l.rect.shrink(TILE_PAD), tabs: l.tabs }).collect(), splitters: layout.splitters }
}

/// Every terminal on screen and its tile: the one full screen alone, else the shown tab of each
/// tile, in tree order.
pub fn screens(tiles: &Tiles, room: Rect) -> Vec<OnScreen> {
    frame(tiles, room).screens
}

/// Where the tile of `id` is (a tab behind another: its tile's), full screen aside.
pub fn tile_rect(tiles: &Tiles, id: &str, room: Rect) -> Option<Rect> {
    if tiles.full_screen.as_deref() == Some(id) {
        return Some(inner(room).shrink(TILE_PAD));
    }
    tiles.layout(inner(room)).leaf_of(id).map(|l| l.rect.shrink(TILE_PAD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    fn room() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), Vec2::new(1208.0, 808.0))
    }

    #[test]
    fn tiles_fill_the_room_with_a_gap_between_them() {
        let mut t = Tiles::default();
        let rule = SplitRule { keep: 0.5, min: Vec2::splat(10.0) };
        place(&mut t, "a", None, room(), rule, Placement::Split, None);
        let alone = |id: &str| vec![OnScreen { card: id.into(), rect: room().shrink(ROOM_PAD + TILE_PAD), tabs: vec![id.into()] }];
        assert_eq!(screens(&t, room()), alone("a"), "alone: the whole room");
        place(&mut t, "b", None, room(), rule, Placement::Split, None);
        let s = screens(&t, room());
        let (a, b) = (s[0].rect, s[1].rect);
        assert_eq!(b.min.x - a.max.x, 2.0 * TILE_PAD);
        assert_eq!((a.width(), b.width()), (592.0, 592.0));
        assert_eq!(tile_rect(&t, "b", room()), Some(b));
        assert_eq!(frame(&t, room()).splitters.len(), 1);
        t.full_screen = Some("b".into());
        assert_eq!(screens(&t, room()), alone("b"));
        assert!(frame(&t, room()).splitters.is_empty());
        t.full_screen = None;
        t.add_tab_with("c", "b", true);
        assert_eq!(screens(&t, room())[1].tabs, ["b", "c"], "a tab shows with its tile's others");
        assert_eq!(screens(&t, room())[1].card, "c");
    }

    #[test]
    fn a_spot_said_by_the_user_and_the_changes_of_the_layout_menu() {
        let ids = |t: &Tiles| t.cards();
        let mut t = Tiles::default();
        put(&mut t, "a", None, Spot::Tab, 0.6, true);
        assert_eq!(t.root, Some(Node::leaf("a")), "alone: the whole room");
        put(&mut t, "b", Some("a"), Spot::Beside(Side::Left), 0.5, true);
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.5, Node::leaf("b"), Node::leaf("a"))));
        put(&mut t, "c", Some("gone"), Spot::Tab, 0.6, true);
        assert_eq!(t.layout(room()).leaf_of("c").map(|l| l.tabs.clone()), Some(vec!["a".to_string(), "c".to_string()]), "an unknown target: the last tile");
        assert!(arrange(&mut t, &Arrange::Swap("b".into(), "c".into())));
        assert_eq!(ids(&t), ["c", "a", "b"]);
        assert!(arrange(&mut t, &Arrange::Dock { moving: "b".into(), target: "c".into(), side: Side::Bottom }));
        assert_eq!(t.root, Some(Node::split(Dir::Row, 0.5, Node::split(Dir::Column, 0.5, Node::leaf("c"), Node::leaf("b")), Node::leaf("a"))));
        t.full_screen = Some("a".into());
        assert!(arrange(&mut t, &Arrange::Preset(Preset::Columns)));
        assert_eq!((t.root.clone(), t.full_screen.clone()), (crate::features::tiles::tree::chain(&["c".into(), "b".into(), "a".into()], Dir::Row), None));
        assert!(!arrange(&mut t, &Arrange::EvenAll), "already even");
        t.full_screen = Some("a".into());
        assert!(arrange(&mut t, &Arrange::EvenAll), "out of full screen, even when already even");
        assert_eq!(t.full_screen, None);
        assert!(!arrange(&mut t, &Arrange::Swap("a".into(), "a".into())));
    }

    /// The terminal shown in each tile.
    fn shown(t: &Tiles) -> Vec<CardId> {
        screens(t, room()).into_iter().map(|s| s.card).collect()
    }

    #[test]
    fn a_tab_added_in_the_background_stays_behind_the_shown_one() {
        let mut t = Tiles::default();
        put(&mut t, "a", None, Spot::Tab, 0.6, true);
        put(&mut t, "b", Some("a"), Spot::Beside(Side::Right), 0.6, true);
        put(&mut t, "c", Some("a"), Spot::Tab, 0.6, true);
        assert_eq!(shown(&t), ["c", "b"], "a tab goes to the front");
        put(&mut t, "d", Some("c"), Spot::Tab, 0.6, false);
        assert_eq!(shown(&t), ["c", "b"], "unless nobody went to it");
        assert_eq!(t.cards(), ["a", "c", "d", "b"]);
    }

    #[test]
    fn grid_placement_rebuilds_the_grid_and_the_smallest_tile_counts_the_chrome() {
        let mut t = Tiles::default();
        let rule = SplitRule { keep: 0.6, min: Vec2::splat(10.0) };
        for id in ["a", "b", "c"] {
            place(&mut t, id, Some("a"), room(), rule, Placement::Grid, None);
        }
        assert_eq!(t.root, grid(&["a".into(), "b".into(), "c".into()]));
        let min = min_tile(MinTile::Large, Vec2::new(8.0, 16.0));
        assert_eq!(min, vec2(640.0 + 12.0 + 8.0, 320.0 + TITLE_H + 12.0 + 8.0));
        assert_eq!(min_tile(MinTile::Small, Vec2::new(8.0, 16.0)), vec2(320.0 + 12.0 + 8.0, 160.0 + TITLE_H + 12.0 + 8.0));
        assert_eq!(min_tile(MinTile::Large, Vec2::ZERO), min_tile(MinTile::Large, FALLBACK_CELL), "before the first frame");
    }
}
