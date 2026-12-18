//! What is asked of the tiles through events: full screen, text sizes, the neighbors of the focused
//! terminal, the user's changes of a project's layout (`Event::ToggleFullScreen`, `TextSize`,
//! `FocusNeighbor`, `SwapNeighbor`, `ArrangeTiles`).

use super::Side;
use crate::shell::event::Event;
use crate::shell::world::World;

/// A change of a terminal's text size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextChange {
    Larger,
    Smaller,
    Normal,
}

pub fn handle(ev: &Event, world: &mut World, out: &mut Vec<Event>) {
    match ev {
        Event::ToggleFullScreen(id) => toggle_full_screen(world, id, out),
        Event::TextSize(id, change) => {
            let Some(project) = world.card(id).and_then(|c| c.project.clone()) else { return };
            let Some(tiles) = world.tiles_mut(&project) else { return };
            let before = tiles.text_size(id);
            let after = match change {
                TextChange::Larger => tiles.larger_text(id),
                TextChange::Smaller => tiles.smaller_text(id),
                TextChange::Normal => tiles.normal_text(id),
            };
            if after != before {
                world.touch();
            }
        }
        Event::FocusNeighbor(side) => {
            if let Some(next) = neighbor(world, *side) {
                out.push(Event::GoToCard(next));
            }
        }
        Event::ArrangeTiles(project, how) => {
            if world.tiles_mut(project).is_some_and(|tiles| super::arrange(tiles, how)) {
                world.touch();
            }
        }
        Event::SwapNeighbor(side) => {
            let (Some(id), Some(next)) = (world.focused.clone(), neighbor(world, *side)) else { return };
            let Some(project) = world.space.clone() else { return };
            // Full screen hides the layout: nothing to rearrange in sight.
            if world.tiles_mut(&project).is_some_and(|t| t.full_screen.is_none() && t.swap(&id, &next)) {
                world.touch();
            }
        }
        _ => {}
    }
}

/// Full screen for `id`, or back to the layout when its project shows one. Entering gives it the
/// keyboard: it is the terminal the user wants to work in.
fn toggle_full_screen(world: &mut World, id: &str, out: &mut Vec<Event>) {
    let Some(project) = world.card(id).and_then(|c| c.project.clone()) else { return };
    let room = world.tiles_room();
    let Some(tiles) = world.tiles_mut(&project) else { return };
    // The factor is always measured; the setting applies when drawing (`text_scale`), at once.
    if !tiles.toggle_full_screen(id, room, true) {
        return;
    }
    let entered = tiles.full_screen.as_deref() == Some(id);
    world.touch();
    if entered && world.settings.close_drawer_in_full_screen {
        // Full screen takes the whole room: the drawer closes (it can be opened again meanwhile).
        out.push(Event::CloseDrawer);
    }
    if entered && world.focused.as_deref() != Some(id) {
        out.push(Event::FocusCard(id.to_string()));
    }
}

/// The terminal in the tile next to the focused one's, on `side`, in the open project.
fn neighbor(world: &World, side: Side) -> Option<String> {
    let id = world.focused.as_deref()?;
    let tiles = world.open_group().map(|p| &p.tiles).filter(|t| t.contains(id))?;
    tiles.neighbor(id, side, world.tiles_room())
}

/// The terminal the full screen shortcut is about in the open project: the one full screen (to go
/// back), else the focused one.
pub fn full_screen_target(world: &World) -> Option<String> {
    let tiles = &world.open_group()?.tiles;
    tiles.full_screen.clone().filter(|id| tiles.contains(id)).or_else(|| world.focused.clone().filter(|id| tiles.contains(id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::Card;
    use egui::{Pos2, Rect, Vec2};

    /// Two terminals side by side in an open project, `a` focused.
    fn world() -> (World, String, String) {
        let mut w = World::default();
        w.room = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(2000.0, 900.0)));
        let p = w.new_project("api".into());
        w.space = Some(p.clone());
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut c = Card::new(None);
            c.project = Some(p.clone());
            ids.push(c.id.clone());
            w.add_card(c);
        }
        w.tiles_mut(&p).unwrap().apply_preset(super::super::Preset::Columns);
        w.focused = Some(ids[0].clone());
        (w, ids[0].clone(), ids[1].clone())
    }

    fn run(w: &mut World, ev: Event) -> Vec<Event> {
        let mut out = Vec::new();
        handle(&ev, w, &mut out);
        out
    }

    #[test]
    fn full_screen_toggles_and_focuses_the_terminal_it_is_for() {
        let (mut w, a, b) = world();
        assert_eq!(full_screen_target(&w), Some(a.clone()), "the focused one");
        let out = run(&mut w, Event::ToggleFullScreen(b.clone()));
        assert!(matches!(out.as_slice(), [Event::CloseDrawer, Event::FocusCard(id)] if *id == b));
        assert_eq!(w.open_group().unwrap().tiles.full_screen, Some(b.clone()));
        assert_eq!(full_screen_target(&w), Some(b.clone()), "the one full screen, to go back");
        assert!(run(&mut w, Event::ToggleFullScreen(b)).is_empty());
        assert_eq!(w.open_group().unwrap().tiles.full_screen, None);
    }

    #[test]
    fn text_sizes_step_and_neighbors_are_reached_and_swapped() {
        let (mut w, a, b) = world();
        run(&mut w, Event::TextSize(a.clone(), TextChange::Larger));
        run(&mut w, Event::TextSize(a.clone(), TextChange::Larger));
        assert_eq!(w.open_group().unwrap().tiles.text_size(&a), 120);
        run(&mut w, Event::TextSize(a.clone(), TextChange::Smaller));
        assert_eq!(w.open_group().unwrap().tiles.text_size(&a), 110);
        run(&mut w, Event::TextSize(a.clone(), TextChange::Normal));
        assert_eq!(w.open_group().unwrap().tiles.text_size(&a), 100);

        assert!(run(&mut w, Event::FocusNeighbor(Side::Left)).is_empty(), "nothing on the left");
        assert!(matches!(run(&mut w, Event::FocusNeighbor(Side::Right)).as_slice(), [Event::GoToCard(id)] if *id == b));
        run(&mut w, Event::SwapNeighbor(Side::Right));
        assert_eq!(w.open_group().unwrap().tiles.cards(), [b.clone(), a.clone()]);
        // Full screen: the hidden layout stays as it is.
        run(&mut w, Event::ToggleFullScreen(a.clone()));
        run(&mut w, Event::SwapNeighbor(Side::Left));
        assert_eq!(w.open_group().unwrap().tiles.cards(), [b, a]);
    }

    #[test]
    fn the_full_screen_factor_is_measured_whatever_the_setting() {
        let (mut w, a, _) = world();
        assert!(!w.settings.larger_text_in_full_screen, "off by default");
        run(&mut w, Event::ToggleFullScreen(a.clone()));
        let tiles = &w.open_group().unwrap().tiles;
        assert!(tiles.full_screen_factor > 1.0, "kept for when the setting is ticked: {}", tiles.full_screen_factor);
        assert_eq!(crate::features::terminal_card::text_scale(tiles, &a, false), 1.0);
        assert_eq!(crate::features::terminal_card::text_scale(tiles, &a, true), tiles.full_screen_factor);
    }
}
