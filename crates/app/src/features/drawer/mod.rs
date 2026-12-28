//! The drawer under the tiles: one panel with two tabs, "Changes" and "Tasks", one open at a time
//! or none. This slice owns which one is open, its height, and its part of the status bar
//! (`status_bar`); what a tab holds is drawn by its slice (`Changes::body_ui`, `Tasks::body_ui`).
//!
//! Whatever asks for a tab opens it, even when the other one is open: `ShowChanges`, `ShowTask`,
//! the toggles. Closing the drawer gives the keyboard back to the terminal it was borrowed from.

pub mod status_bar;

use egui::{CursorIcon, Frame, Id, Panel, Rect, Sense, Ui, WidgetInfo, pos2};

use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::world::World;

/// Share of the room (between the header and the status bar) it takes by default, and enlarged.
const DEFAULT_SHARE: f32 = 0.45;
const ENLARGED_SHARE: f32 = 0.70;
const MIN_HEIGHT: f32 = 180.0;
/// Always left to the tiles.
const MIN_ROOM: f32 = 160.0;
/// Height of its top edge, where it can be dragged.
const EDGE_H: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Changes,
    Tasks,
}

/// The tab shown: none without any project.
pub fn open_tab(world: &World) -> Option<Tab> {
    world.open_group()?;
    if world.changes_open { Some(Tab::Changes) } else { world.tasks_open.then_some(Tab::Tasks) }
}

/// Opens `tab` in place of the other one, or closes the drawer.
pub fn set_tab(world: &mut World, tab: Option<Tab>) {
    let open = (tab == Some(Tab::Changes), tab == Some(Tab::Tasks));
    if (world.changes_open, world.tasks_open) != open {
        (world.changes_open, world.tasks_open) = open;
        world.touch();
    }
}

/// Height of the drawer in a room of `avail`: as `set` by hand, or a share of it, or more when
/// `enlarged`. It keeps a usable height and leaves room to the tiles; a room too short for both is
/// shared in half.
pub fn height(avail: f32, set: Option<f32>, enlarged: bool) -> f32 {
    let avail = avail.max(0.0);
    if avail < MIN_HEIGHT + MIN_ROOM {
        return avail / 2.0;
    }
    let chosen = set.unwrap_or(avail * DEFAULT_SHARE);
    let wanted = if enlarged { chosen.max(avail * ENLARGED_SHARE) } else { chosen };
    wanted.round().clamp(MIN_HEIGHT, avail - MIN_ROOM)
}

#[derive(Default)]
pub struct Drawer {
    /// Taller than its own height, until asked otherwise (for this run only).
    enlarged: bool,
    bar: status_bar::StatusBar,
}

impl Drawer {
    /// The drawer, if a tab is open. Call after the status bar and before the tiles: it takes its
    /// room from it.
    pub fn ui(&self, ui: &mut Ui, world: &World, events: &mut Vec<Event>, body: impl FnOnce(&mut Ui, Tab, &mut Vec<Event>)) {
        let Some(tab) = open_tab(world) else { return };
        // The line of a project with several repositories stands between it and the tiles.
        let avail = ui.available_height() - crate::features::repo_work::strip_height(world);
        let panel = Panel::bottom("drawer").resizable(false).exact_size(height(avail, world.drawer_height, self.enlarged)).frame(Frame::new().fill(theme::SURFACE));
        panel.show(ui, |ui| {
            let area = ui.max_rect();
            body(ui, tab, events);
            edge_ui(ui, area, avail, events);
        });
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        // From the activity view (it closes next), a tab's shortcut shows that tab.
        let toggled = |tab| (world.activity_open || open_tab(world) != Some(tab)).then_some(tab);
        match ev {
            // No project, no drawer: the next one must not open with it.
            Event::ToggleChanges | Event::ToggleTasks if world.open_group().is_none() => {}
            Event::ToggleChanges | Event::ToggleTasks => {
                let tab = toggled(if matches!(ev, Event::ToggleChanges) { Tab::Changes } else { Tab::Tasks });
                set_tab(world, tab);
                // The filter keeps the keyboard while one types in it: Escape gives it back.
                if tab.is_none() && !world.filter_typing {
                    out.push(Event::ReturnKeyboard);
                }
            }
            Event::CloseDrawer => {
                let was_open = open_tab(world).is_some();
                set_tab(world, None);
                if was_open && !world.filter_typing {
                    out.push(Event::ReturnKeyboard);
                }
            }
            Event::ShowChanges => set_tab(world, Some(Tab::Changes)),
            Event::ShowTask { .. } => set_tab(world, Some(Tab::Tasks)),
            Event::SetDrawerHeight(height) => {
                self.enlarged = false;
                world.drawer_height = *height;
                world.touch();
            }
            _ => {}
        }
    }
}

/// The top edge of the drawer, `area`: dragged, it sets the height; a double-click gives the default
/// one back. Drawn last: it comes before what the tab shows.
fn edge_ui(ui: &Ui, area: Rect, avail: f32, events: &mut Vec<Event>) {
    let edge = Rect::from_min_max(area.min, pos2(area.max.x, area.min.y + EDGE_H));
    let resp = ui.interact(edge, Id::unique("drawer-edge"), Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        ui.painter().hline(edge.x_range(), edge.min.y + 1.0, ui.visuals().widgets.hovered.fg_stroke);
    }
    let resp = resp.on_hover_and_drag_cursor(CursorIcon::ResizeVertical).on_hover_text(t().drawer_edge_hint);
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Splitter, true, t().drawer_edge_hint));
    if resp.double_clicked() {
        events.push(Event::SetDrawerHeight(None));
    } else if let Some(pointer) = resp.interact_pointer_pos().filter(|_| resp.dragged() && resp.drag_delta().y != 0.0)
        // Too short to choose anything: the height set in a taller window is kept.
        && avail >= MIN_HEIGHT + MIN_ROOM
    {
        events.push(Event::SetDrawerHeight(Some(height(avail, Some(area.max.y - pointer.y + EDGE_H / 2.0), false))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::{Card, CardId};

    fn world() -> World {
        let mut w = World::default();
        let id = w.new_project("api".into());
        w.space = Some(id);
        w
    }

    fn handle(w: &mut World, ev: Event) -> Vec<Event> {
        let mut out = vec![];
        Drawer::default().handle(&ev, w, &mut out);
        out
    }

    #[test]
    fn the_drawer_always_leaves_room_for_the_tiles() {
        assert_eq!(height(800.0, None, false), 360.0, "by default");
        assert_eq!(height(800.0, None, true), 560.0, "enlarged");
        assert_eq!(height(800.0, Some(300.0), false), 300.0, "set by hand");
        assert_eq!(height(800.0, Some(600.0), true), 600.0, "enlarging never makes it smaller");
        for avail in [340.0, 384.0, 500.0, 804.0, 2000.0] {
            for set in [None, Some(-50.0), Some(0.0), Some(200.0), Some(f32::MAX)] {
                for enlarged in [false, true] {
                    let h = height(avail, set, enlarged);
                    assert!((MIN_HEIGHT..=avail - MIN_ROOM).contains(&h), "{h} of {avail}, set to {set:?}, enlarged: {enlarged}");
                }
            }
        }
    }

    #[test]
    fn a_short_window_is_shared_in_half() {
        for (avail, half) in [(339.0, 169.5), (200.0, 100.0), (0.0, 0.0), (-10.0, 0.0)] {
            assert_eq!(height(avail, None, false), half);
            assert_eq!(height(avail, Some(900.0), true), half);
        }
    }

    #[test]
    fn opening_a_tab_closes_the_other() {
        let mut w = world();
        assert_eq!(open_tab(&w), None, "closed by default");
        for (ev, tab) in [
            (Event::ToggleChanges, Some(Tab::Changes)),
            (Event::ToggleTasks, Some(Tab::Tasks)),
            (Event::ShowChanges, Some(Tab::Changes)),
            (Event::ShowChanges, Some(Tab::Changes)),
            (Event::ShowTask { project: "p".into(), task: "t".into() }, Some(Tab::Tasks)),
            (Event::ToggleTasks, None),
            (Event::ToggleTasks, Some(Tab::Tasks)),
        ] {
            handle(&mut w, ev.clone());
            assert_eq!(open_tab(&w), tab, "{ev:?}");
            assert!(!(w.changes_open && w.tasks_open));
        }
        w.space = None;
        assert_eq!(open_tab(&w), None, "nothing to show without a project");
        handle(&mut w, Event::ToggleTasks);
        handle(&mut w, Event::ToggleChanges);
        w.space = Some(w.projects[0].id.clone());
        assert_eq!(open_tab(&w), Some(Tab::Tasks), "as it was before");
    }

    #[test]
    fn close_drawer_closes_whatever_tab_is_open() {
        let mut w = world();
        assert!(handle(&mut w, Event::CloseDrawer).is_empty(), "already closed");
        handle(&mut w, Event::ToggleTasks);
        handle(&mut w, Event::CloseDrawer);
        assert_eq!(open_tab(&w), None);
        handle(&mut w, Event::ToggleChanges);
        handle(&mut w, Event::CloseDrawer);
        assert_eq!(open_tab(&w), None);
    }

    #[test]
    fn closing_it_gives_the_keyboard_back() {
        let mut w = world();
        let mut card = Card::new(None);
        card.project = w.space.clone();
        let id: CardId = card.id.clone();
        w.add_card(card);
        w.focused = Some(id);
        assert!(handle(&mut w, Event::ToggleTasks).is_empty());
        assert!(handle(&mut w, Event::ToggleChanges).is_empty(), "another tab: still open");
        assert!(matches!(handle(&mut w, Event::ToggleChanges).as_slice(), [Event::ReturnKeyboard]));
        w.filter_typing = true;
        handle(&mut w, Event::ToggleChanges);
        assert!(handle(&mut w, Event::ToggleChanges).is_empty(), "not from the filter field");
    }

    #[test]
    fn a_height_set_by_hand_ends_the_enlarged_one() {
        let mut w = world();
        let mut d = Drawer { enlarged: true, ..Default::default() };
        d.handle(&Event::SetDrawerHeight(Some(250.0)), &mut w, &mut vec![]);
        assert_eq!((w.drawer_height, d.enlarged), (Some(250.0), false));
    }
}
