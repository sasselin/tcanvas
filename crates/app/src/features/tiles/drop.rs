//! Dropping a terminal's title bar (or one of its tabs) on another tile: near an edge, it goes to
//! that side of the tile, half of its room; in the middle, the two terminals trade places. Pure:
//! the terminal cards draw the preview and send the change (`Arrange`).

use egui::{Pos2, Rect};

use super::{Arrange, OnScreen, Side, Tiles};
use crate::features::terminal_card::TITLE_H;
use crate::shell::world::CardId;

/// Half the side of the middle zone, as a share of the tile (the middle fifth around the center,
/// each way, is 0.2).
const CENTER: f32 = 0.2;
/// How far the pointer must go from where it was pressed before a tab can leave its own tile.
pub const LEAVE: f32 = 24.0;

/// Where in a tile the pointer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Edge(Side),
    Center,
}

/// The zone of `rect` under `p`: the middle, else the closest edge.
pub fn zone_at(rect: Rect, p: Pos2) -> Zone {
    let (u, v) = ((p.x - rect.min.x) / rect.width().max(1.0), (p.y - rect.min.y) / rect.height().max(1.0));
    if (u - 0.5).abs() < CENTER && (v - 0.5).abs() < CENTER {
        return Zone::Center;
    }
    let edges = [(Side::Left, u), (Side::Right, 1.0 - u), (Side::Top, v), (Side::Bottom, 1.0 - v)];
    Zone::Edge(edges.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).map_or(Side::Right, |(s, _)| s))
}

/// What the preview covers: the half of the tile on that side, or the whole tile for a swap.
pub fn preview(rect: Rect, zone: Zone) -> Rect {
    let c = rect.center();
    match zone {
        Zone::Center => rect,
        Zone::Edge(Side::Left) => rect.with_max_x(c.x),
        Zone::Edge(Side::Right) => rect.with_min_x(c.x),
        Zone::Edge(Side::Top) => rect.with_max_y(c.y),
        Zone::Edge(Side::Bottom) => rect.with_min_y(c.y),
    }
}

/// A drop the pointer points at.
#[derive(Clone, Debug, PartialEq)]
pub struct Drop {
    /// The terminal shown in the tile under the pointer.
    pub target: CardId,
    pub zone: Zone,
    /// That tile.
    pub tile: Rect,
}

impl Drop {
    /// The change it makes to the tiles.
    pub fn change(&self, moving: &str) -> Arrange {
        match self.zone {
            Zone::Center => Arrange::Swap(moving.into(), self.target.clone()),
            Zone::Edge(side) => Arrange::Dock { moving: moving.into(), target: self.target.clone(), side },
        }
    }
}

/// Where `moving` would go if dropped at `p`, the drag pressed at `origin`. Nothing outside every
/// tile (between them too), nor on its own tile; a tab dropped on its own tile's edge leaves it for
/// that side, never in the middle, and only once the pointer left the title bar and went `LEAVE`
/// points from where it was pressed (a slow or shaky click on a tab moves nothing).
pub fn drop_at(screens: &[OnScreen], moving: &str, p: Pos2, origin: Pos2) -> Option<Drop> {
    let tile = screens.iter().find(|s| s.rect.contains(p))?;
    let zone = zone_at(tile.rect, p);
    let own = tile.tabs.iter().any(|t| t == moving);
    let still = p.y < tile.rect.min.y + TITLE_H || p.distance(origin) < LEAVE;
    if tile.card == moving || (own && (zone == Zone::Center || still)) {
        return None;
    }
    Some(Drop { target: tile.card.clone(), zone, tile: tile.rect })
}

/// Where `moving` lands if dropped as `d` says: the tile it gets once the tiles changed (a dock
/// takes it out of its own tile first, which gives its room to the others), the target's for a
/// swap.
pub fn landing(tiles: &Tiles, moving: &str, d: &Drop, room: Rect) -> Rect {
    let mut after = tiles.clone();
    if super::arrange(&mut after, &d.change(moving))
        && let Some(rect) = super::tile_rect(&after, moving, room)
    {
        return rect;
    }
    preview(d.tile, d.zone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    fn rect() -> Rect {
        Rect::from_min_size(pos2(100.0, 100.0), vec2(400.0, 200.0))
    }

    #[test]
    fn the_middle_swaps_and_elsewhere_the_closest_edge_docks() {
        let r = rect();
        assert_eq!(zone_at(r, r.center()), Zone::Center);
        assert_eq!(zone_at(r, pos2(300.0 + 0.19 * 400.0, 200.0 - 0.19 * 200.0)), Zone::Center, "inside the middle fifth each way");
        assert_eq!(zone_at(r, pos2(300.0 + 0.21 * 400.0, 200.0)), Zone::Edge(Side::Right));
        assert_eq!(zone_at(r, pos2(110.0, 200.0)), Zone::Edge(Side::Left));
        assert_eq!(zone_at(r, pos2(300.0, 110.0)), Zone::Edge(Side::Top));
        assert_eq!(zone_at(r, pos2(300.0, 290.0)), Zone::Edge(Side::Bottom));
        // Compared as shares: on a wide tile, 40 points from the left is closer than 30 from the top.
        assert_eq!(zone_at(r, pos2(140.0, 130.0)), Zone::Edge(Side::Left));
        assert_eq!(preview(r, Zone::Edge(Side::Left)), Rect::from_min_size(r.min, vec2(200.0, 200.0)));
        assert_eq!(preview(r, Zone::Edge(Side::Bottom)), Rect::from_min_size(pos2(100.0, 200.0), vec2(400.0, 100.0)));
        assert_eq!(preview(r, Zone::Center), r);
    }

    #[test]
    fn a_drop_needs_another_tile() {
        let a = OnScreen { card: "a".into(), rect: rect(), tabs: vec!["a".into(), "t".into()] };
        let b = OnScreen { card: "b".into(), rect: rect().translate(vec2(420.0, 0.0)), tabs: vec!["b".into()] };
        let screens = [a, b];
        let at = |id: &str, p: Pos2| drop_at(&screens, id, p, pos2(150.0, 110.0));
        assert_eq!(at("b", pos2(110.0, 200.0)), Some(Drop { target: "a".into(), zone: Zone::Edge(Side::Left), tile: rect() }));
        assert_eq!(at("b", pos2(300.0, 200.0)).map(|d| d.change("b")), Some(Arrange::Swap("b".into(), "a".into())));
        assert_eq!(at("b", pos2(110.0, 200.0)).map(|d| d.change("b")), Some(Arrange::Dock { moving: "b".into(), target: "a".into(), side: Side::Left }));
        assert_eq!(at("b", pos2(510.0, 200.0)), None, "between the tiles");
        assert_eq!(at("b", pos2(600.0, 200.0)), None, "on itself");
        assert_eq!(at("a", pos2(110.0, 200.0)), None, "on itself, whatever its tabs");
        assert_eq!(at("t", pos2(300.0, 200.0)), None, "a tab in the middle of its own tile");
        assert_eq!(at("t", pos2(110.0, 200.0)).map(|d| d.zone), Some(Zone::Edge(Side::Left)), "a tab to the edge of its own tile: out of it");
        let from = |p: Pos2, origin: Pos2| drop_at(&screens, "t", p, origin);
        assert_eq!(from(pos2(110.0, 110.0), pos2(300.0, 110.0)), None, "a tab released in its own title bar");
        assert_eq!(from(pos2(110.0, 150.0), pos2(120.0, 140.0)), None, "a tab hardly moved");
        assert!(from(pos2(110.0, 150.0), pos2(150.0, 110.0)).is_some());
    }

    #[test]
    fn a_dock_shows_where_the_terminal_lands_once_out_of_its_tile() {
        use super::super::{Dir, Node, screens};
        let room = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0));
        let t = Tiles { root: Some(Node::split(Dir::Row, 0.5, Node::leaf("a"), Node::leaf("b"))), ..Default::default() };
        let on = screens(&t, room);
        let a = on[0].rect;
        let d = drop_at(&on, "b", pos2(a.center().x, a.max.y - 10.0), pos2(900.0, 10.0)).expect("a's bottom");
        assert_eq!(d.zone, Zone::Edge(Side::Bottom));
        let lands = landing(&t, "b", &d, room);
        assert!(lands.width() > 900.0 && lands.min.y > 250.0 && lands.min.y < 350.0, "the bottom half of the room, not a quarter: {lands:?}");
        let swap = drop_at(&on, "b", a.center(), pos2(900.0, 10.0)).unwrap();
        assert_eq!(landing(&t, "b", &swap, room), a);
    }
}
