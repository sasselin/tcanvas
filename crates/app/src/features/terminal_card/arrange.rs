//! Moving terminals between tiles, and choosing where a new one goes: a title bar (or a tab)
//! dragged onto another tile shows where it would land and moves there when released (Escape, or a
//! release outside every other tile, cancels); with "Choose each time", a new terminal waits while
//! zones over the active tile offer its place (Escape or "Cancel": not created). Escape is taken
//! from the input before anything else sees it (`App::route_input`, then `cancel`).

use egui::{Align2, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, vec2};

use super::pty::Start;
use crate::features::tiles::{self, Spot, ask, drop};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::{CardId, ProjectId, World};

/// A terminal being dragged by its title bar or its tab.
#[derive(Clone, Debug, PartialEq)]
pub struct TileDrag {
    pub card: CardId,
    pub project: ProjectId,
    /// Where the pointer was pressed.
    pub origin: Pos2,
}

/// A new terminal waiting for the user to say where it goes.
pub struct Pending {
    pub project: ProjectId,
    pub cwd: Option<String>,
    pub start: Option<Start>,
    /// The terminal whose tile the zones cover.
    pub target: Option<CardId>,
}

#[derive(Default)]
pub struct Arrange {
    pub drag: Option<TileDrag>,
    pub pending: Option<Pending>,
    /// Where the dragged terminal would land, as last shown.
    pub preview: Option<Rect>,
}

impl Arrange {
    /// Something here wants Escape (and keeps the keys from the terminals meanwhile).
    pub fn busy(&self) -> bool {
        self.drag.is_some() || self.pending.is_some()
    }

    /// Escape: the drag ends where it started, the new terminal waiting for its place is not created.
    pub fn cancel(&mut self) {
        (self.drag, self.pending, self.preview) = (None, None, None);
    }

    /// Draws what is going on over the tiles of the open project (after them).
    pub fn ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        self.drag_ui(ui, world, events);
        self.ask_ui(ui, world, events);
    }

    fn drag_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        self.preview = None;
        let Some(drag) = self.drag.clone() else { return };
        let tiles = world.project(&drag.project).map(|p| p.tiles.clone());
        let (down, pointer) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos()));
        let gone = world.space.as_deref() != Some(drag.project.as_str()) || world.card(&drag.card).is_none();
        let (Some(tiles), Some(p), false) = (tiles, pointer, gone) else {
            self.drag = None;
            return;
        };
        let screens = tiles::screens(&tiles, world.tiles_room());
        let target = drop::drop_at(&screens, &drag.card, p, drag.origin);
        if !down {
            self.drag = None;
            if let Some(d) = target {
                events.push(Event::ArrangeTiles(drag.project.clone(), d.change(&drag.card)));
            }
            return;
        }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let painter = ui.painter();
        let name = world.card(&drag.card).map(|c| world.told_apart(c)).unwrap_or_default();
        if let Some(d) = &target {
            let area = drop::landing(&tiles, &drag.card, d, world.tiles_room());
            self.preview = Some(area);
            let radius = CornerRadius::same(theme::RADIUS_CARD);
            painter.rect_filled(area, radius, theme::FOCUS.gamma_multiply(0.18));
            painter.rect_stroke(area, radius, Stroke::new(2.0, theme::FOCUS), StrokeKind::Inside);
            let label = match d.zone {
                drop::Zone::Center => (t().drop_swap)(&world.card(&d.target).map(|c| world.told_apart(c)).unwrap_or_default()),
                drop::Zone::Edge(_) => (t().drop_here)(&name),
            };
            painter.text(area.center(), Align2::CENTER_CENTER, label, FontId::new(15.0, fonts::strong()), theme::TEXT);
        }
        // The name of the terminal, next to the pointer.
        let galley = painter.layout_no_wrap(name, FontId::new(13.0, fonts::strong()), theme::TEXT);
        let ghost = Rect::from_min_size(p + vec2(14.0, 10.0), galley.size() + vec2(20.0, 12.0));
        painter.rect(ghost, CornerRadius::same(theme::RADIUS), theme::SURFACE_HI, Stroke::new(1.0, theme::FOCUS), StrokeKind::Inside);
        painter.galley(ghost.min + vec2(10.0, 6.0), galley, theme::TEXT);
        ui.ctx().request_repaint();
    }

    fn ask_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        let Some(pending) = &self.pending else { return };
        let Some(tiles) = world.project(&pending.project).filter(|_| world.space.as_deref() == Some(pending.project.as_str())).map(|p| &p.tiles) else {
            // Another project opened meanwhile: the terminal is not created.
            events.push(Event::NewCardSpot(None));
            return;
        };
        // Full screen, the zones cover the terminal in view.
        let full = tiles.full_screen.clone().filter(|id| tiles.contains(id));
        let target = full.or_else(|| pending.target.clone().filter(|id| tiles.contains(id))).or_else(|| tiles.cards().pop());
        let Some(tile) = target.as_deref().and_then(|id| tiles::tile_rect(tiles, id, world.tiles_room())) else {
            // No tile left: the terminal fills the room.
            events.push(Event::NewCardSpot(Some(Spot::Tab)));
            return;
        };
        // The tile is covered: a click or a drag there goes to the zones, not to the terminal.
        ui.interact(tile, Id::unique("ask-zones"), Sense::click_and_drag());
        let painter = ui.painter();
        let radius = CornerRadius::same(theme::RADIUS_CARD);
        painter.rect_filled(tile, radius, theme::BG.gamma_multiply(0.75));
        painter.rect_stroke(tile, radius, Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
        let text = |c: ask::Choice| match c {
            ask::Choice::At(Spot::Beside(tiles::Side::Left)) => t().ask_left,
            ask::Choice::At(Spot::Beside(tiles::Side::Right)) => t().ask_right,
            ask::Choice::At(Spot::Beside(tiles::Side::Top)) => t().ask_above,
            ask::Choice::At(Spot::Beside(tiles::Side::Bottom)) => t().ask_below,
            ask::Choice::At(Spot::Tab) => t().ask_tab,
            ask::Choice::Cancel => t().ask_cancel,
        };
        let font = FontId::proportional(14.0);
        let size = |c: ask::Choice| {
            let w = widgets::text_width(ui, text(c), &font).ceil();
            if c == ask::Choice::Cancel { vec2(w + 16.0, 24.0) } else { vec2(w + 36.0, 40.0) }
        };
        for (choice, rect) in ask::buttons(tile, size) {
            let resp = ui.interact(rect, Id::unique(("ask-zone", format!("{choice:?}"))), Sense::click_and_drag());
            let name = if choice == ask::Choice::Cancel { t().ask_cancel_a11y } else { text(choice) };
            let resp = widgets::named(resp, name);
            let hot = resp.hovered();
            if choice == ask::Choice::Cancel {
                painter.text(rect.center(), Align2::CENTER_CENTER, text(choice), font.clone(), if hot { theme::TEXT } else { theme::TEXT_DIM });
            } else {
                let fill = if hot { theme::SURFACE_HI.lerp_to_gamma(theme::FOCUS, 0.2) } else { theme::SURFACE_HI };
                painter.rect(rect, CornerRadius::same(8), fill, Stroke::new(1.0, theme::FOCUS), StrokeKind::Inside);
                painter.text(rect.center(), Align2::CENTER_CENTER, text(choice), font.clone(), theme::TEXT);
            }
            if resp.clicked() {
                events.push(Event::NewCardSpot(match choice {
                    ask::Choice::At(spot) => Some(spot),
                    ask::Choice::Cancel => None,
                }));
            }
        }
    }
}
