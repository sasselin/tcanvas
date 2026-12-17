//! "Choose each time": zones over the active tile say where the new terminal goes. Pure: where
//! each button is; the terminal cards draw them and keep the terminal waiting to be created.

use egui::{Rect, Vec2, pos2};

use super::{Side, Spot};

/// Between a button and the edge of the tile.
const MARGIN: f32 = 14.0;
/// Between "As a tab here" and "Cancel" under it.
const UNDER: f32 = 6.0;

/// A button of the zones: a spot, or cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    At(Spot),
    Cancel,
}

impl Choice {
    pub const ALL: [Choice; 6] = [
        Choice::At(Spot::Beside(Side::Top)),
        Choice::At(Spot::Beside(Side::Left)),
        Choice::At(Spot::Tab),
        Choice::At(Spot::Beside(Side::Right)),
        Choice::Cancel,
        Choice::At(Spot::Beside(Side::Bottom)),
    ];
}

/// Where each button goes in `tile`, its size given by `size`: each side's in the middle of that
/// edge, "As a tab here" in the middle with "Cancel" under it.
pub fn buttons(tile: Rect, size: impl Fn(Choice) -> Vec2) -> Vec<(Choice, Rect)> {
    let c = tile.center();
    let tab = size(Choice::At(Spot::Tab));
    Choice::ALL
        .into_iter()
        .map(|choice| {
            let s = size(choice);
            let center = match choice {
                Choice::At(Spot::Beside(Side::Top)) => pos2(c.x, tile.min.y + MARGIN + s.y / 2.0),
                Choice::At(Spot::Beside(Side::Bottom)) => pos2(c.x, tile.max.y - MARGIN - s.y / 2.0),
                Choice::At(Spot::Beside(Side::Left)) => pos2(tile.min.x + MARGIN + s.x / 2.0, c.y),
                Choice::At(Spot::Beside(Side::Right)) => pos2(tile.max.x - MARGIN - s.x / 2.0, c.y),
                Choice::At(Spot::Tab) => c,
                Choice::Cancel => pos2(c.x, c.y + tab.y / 2.0 + UNDER + s.y / 2.0),
            };
            (choice, Rect::from_center_size(pos2(center.x.round(), center.y.round()), s))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    #[test]
    fn each_button_on_its_side_inside_the_tile_and_none_over_another() {
        let tile = Rect::from_min_size(pos2(300.0, 60.0), vec2(670.0, 780.0));
        let size = |c: Choice| match c {
            Choice::At(Spot::Tab) => vec2(126.0, 40.0),
            Choice::Cancel => vec2(70.0, 24.0),
            _ => vec2(80.0, 40.0),
        };
        let b = buttons(tile, size);
        assert_eq!(b.len(), 6);
        let at = |c: Choice| b.iter().find(|(x, _)| *x == c).map(|(_, r)| *r).unwrap();
        for (_, r) in &b {
            assert!(tile.contains_rect(*r), "{r:?}");
            assert_eq!(b.iter().filter(|(_, o)| o.intersects(*r)).count(), 1, "{r:?} overlaps another");
        }
        let (top, left, right, bottom, tab, cancel) = (
            at(Choice::At(Spot::Beside(Side::Top))),
            at(Choice::At(Spot::Beside(Side::Left))),
            at(Choice::At(Spot::Beside(Side::Right))),
            at(Choice::At(Spot::Beside(Side::Bottom))),
            at(Choice::At(Spot::Tab)),
            at(Choice::Cancel),
        );
        assert!(top.max.y < tab.min.y && bottom.min.y > cancel.max.y && left.max.x < tab.min.x && right.min.x > tab.max.x);
        assert!(cancel.min.y > tab.max.y && (cancel.center().x - tab.center().x).abs() < 1.0, "cancel under the tab button");
    }
}
