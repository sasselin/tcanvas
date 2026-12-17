//! Tiled terminals: the open project's terminals share all the room between the header and the
//! status bar, as tiles of a split tree (`tree`). This module holds the model and its operations,
//! free of UI, and where each tile goes on screen; the tiles are drawn by the terminal cards, the
//! lines between them by `view`.

pub mod actions;
pub mod header;
pub mod tree;
pub mod view;

pub use actions::{TextChange, full_screen_target, handle};
pub use tree::{Branch, Dir, Layout, LeafRect, Node, Path, Placed, Preset, Side, SplitRule, Splitter, Tiles, grid};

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
pub fn place(tiles: &mut Tiles, id: &str, target: Option<&str>, room: Rect, rule: SplitRule, placement: Placement) {
    match placement {
        Placement::Grid => tiles.add_grid(id),
        Placement::Split | Placement::Ask => {
            tiles.add_split(id, target, inner(room), rule);
        }
    }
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

/// Every terminal on screen and its tile: the one full screen alone, else the shown tab of each
/// tile, in tree order.
pub fn screens(tiles: &Tiles, room: Rect) -> Vec<OnScreen> {
    let room = inner(room);
    if let Some(id) = tiles.full_screen.as_ref().filter(|id| tiles.contains(id)) {
        return vec![OnScreen { card: id.clone(), rect: room.shrink(TILE_PAD), tabs: vec![id.clone()] }];
    }
    tiles.layout(room).leaves.into_iter().map(|l| OnScreen { card: l.active, rect: l.rect.shrink(TILE_PAD), tabs: l.tabs }).collect()
}

/// Where the tile of `id` is (a tab behind another: its tile's), full screen aside.
pub fn tile_rect(tiles: &Tiles, id: &str, room: Rect) -> Option<Rect> {
    if tiles.full_screen.as_deref() == Some(id) {
        return Some(inner(room).shrink(TILE_PAD));
    }
    tiles.layout(inner(room)).leaf_of(id).map(|l| l.rect.shrink(TILE_PAD))
}

/// The lines between tiles (none while a terminal is full screen).
pub fn splitters(tiles: &Tiles, room: Rect) -> Vec<Splitter> {
    if tiles.full_screen.as_ref().is_some_and(|id| tiles.contains(id)) {
        return Vec::new();
    }
    tiles.layout(inner(room)).splitters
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
        place(&mut t, "a", None, room(), rule, Placement::Split);
        let alone = |id: &str| vec![OnScreen { card: id.into(), rect: room().shrink(ROOM_PAD + TILE_PAD), tabs: vec![id.into()] }];
        assert_eq!(screens(&t, room()), alone("a"), "alone: the whole room");
        place(&mut t, "b", None, room(), rule, Placement::Split);
        let s = screens(&t, room());
        let (a, b) = (s[0].rect, s[1].rect);
        assert_eq!(b.min.x - a.max.x, 2.0 * TILE_PAD);
        assert_eq!((a.width(), b.width()), (592.0, 592.0));
        assert_eq!(tile_rect(&t, "b", room()), Some(b));
        assert_eq!(splitters(&t, room()).len(), 1);
        t.full_screen = Some("b".into());
        assert_eq!(screens(&t, room()), alone("b"));
        assert!(splitters(&t, room()).is_empty());
        t.full_screen = None;
        t.add_tab("c", "b");
        assert_eq!(screens(&t, room())[1].tabs, ["b", "c"], "a tab shows with its tile's others");
        assert_eq!(screens(&t, room())[1].card, "c");
    }

    #[test]
    fn grid_placement_rebuilds_the_grid_and_the_smallest_tile_counts_the_chrome() {
        let mut t = Tiles::default();
        let rule = SplitRule { keep: 0.6, min: Vec2::splat(10.0) };
        for id in ["a", "b", "c"] {
            place(&mut t, id, Some("a"), room(), rule, Placement::Grid);
        }
        assert_eq!(t.root, grid(&["a".into(), "b".into(), "c".into()]));
        let min = min_tile(MinTile::Medium, Vec2::new(8.0, 16.0));
        assert_eq!(min, vec2(640.0 + 12.0 + 8.0, 320.0 + TITLE_H + 12.0 + 8.0));
        assert_eq!(min_tile(MinTile::Medium, Vec2::ZERO), min_tile(MinTile::Medium, FALLBACK_CELL), "before the first frame");
    }
}
