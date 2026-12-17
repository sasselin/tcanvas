//! The lines between the open project's tiles: dragged, they share the room again (never below the
//! smallest tile when there is room for it); double-clicked, both sides get the same room.

use egui::{CornerRadius, CursorIcon, Id, Sense, Ui, Vec2, pos2};

use super::tree::{Branch, Dir, Node};
use super::{TILE_PAD, splitters};
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::world::World;

/// How wide the area that grabs a line is: the gap between two tiles and a little more.
const HANDLE: f32 = 2.0 * TILE_PAD + 4.0;
/// The mark drawn in the middle of a line.
const GRIP_LEN: f32 = 44.0;
const GRIP_W: f32 = 3.0;

/// Draws the lines of the open project and lets them be dragged. Call after the tiles: the lines
/// get the pointer over the edges they share with them.
pub fn splitters_ui(ui: &mut Ui, world: &mut World) {
    let Some(project) = world.space.clone() else { return };
    let room = world.tiles_room();
    let rule = world.split_rule();
    let Some(tiles) = world.project(&project).map(|p| p.tiles.clone()) else { return };
    let mut changed = false;
    for s in splitters(&tiles, room) {
        let (a, b) = sides(&tiles, &s.path, world);
        let r = ui.interact(s.handle(HANDLE), Id::unique(("splitter", &project, path_key(&s.path))), Sense::click_and_drag());
        let name = (t().splitter_a11y)(&a, &b);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, &name));
        let active = r.hovered() || r.dragged();
        if active {
            ui.ctx().set_cursor_icon(match s.dir {
                Dir::Row => CursorIcon::ResizeHorizontal,
                Dir::Column => CursorIcon::ResizeVertical,
            });
        }
        let Some(t) = world.tiles_mut(&project) else { return };
        if r.double_clicked() {
            changed |= t.even(&s.path);
        } else if r.dragged()
            && let Some(pointer) = r.interact_pointer_pos()
        {
            let min = match s.dir {
                Dir::Row => rule.min.x,
                Dir::Column => rule.min.y,
            };
            changed |= t.set_ratio(&s.path, s.ratio_at(pointer, min));
        }
        let mid = s.span.center();
        let grip = match s.dir {
            Dir::Row => egui::Rect::from_center_size(pos2(s.at, mid.y), Vec2::new(GRIP_W, GRIP_LEN)),
            Dir::Column => egui::Rect::from_center_size(pos2(mid.x, s.at), Vec2::new(GRIP_LEN, GRIP_W)),
        };
        ui.painter().rect_filled(grip, CornerRadius::same(2), if active { theme::FOCUS } else { theme::LINE });
    }
    if changed {
        world.touch();
    }
}

/// The titles of the first terminal on each side of the split at `path` (what its line is named by).
fn sides(tiles: &super::Tiles, path: &[Branch], world: &World) -> (String, String) {
    let title = |node: Option<&Node>| node.and_then(|n| n.cards().into_iter().next()).and_then(|id| world.card(&id).map(|c| world.told_apart(c))).unwrap_or_default();
    match tiles.root.as_ref().and_then(|r| r.at(path)) {
        Some(Node::Split { first, second, .. }) => (title(Some(first)), title(Some(second))),
        _ => (String::new(), String::new()),
    }
}

/// A path as a short text (an id part).
fn path_key(path: &[Branch]) -> String {
    path.iter()
        .map(|b| match b {
            Branch::First => '0',
            Branch::Second => '1',
        })
        .collect()
}
