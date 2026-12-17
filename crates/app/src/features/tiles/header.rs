//! The header's part while a terminal of the open project is full screen: "Full screen: name",
//! then "Back to layout" with its shortcut. The shell sets its place (`App::header_ui`) and
//! `projects::header::fit` its room.

use egui::{CornerRadius, FontId, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::features::projects::header::{FullScreenFit, FullScreenWanted, GAP};
use crate::features::shortcuts::keymap::{Shortcut, combo_of};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets::{self, CONTROL_H, ICON};
use crate::shell::world::World;

/// Around the button's icon and text, and between them.
const PAD: f32 = 10.0;
const ICON_GAP: f32 = 7.0;
/// Between the button's text and its shortcut.
const HINT_GAP: f32 = 10.0;
/// Between "Full screen:" and the name.
const NAME_GAP: f32 = 5.0;
/// The least of the name, elided.
const NAME_MIN: f32 = 40.0;

fn font() -> FontId {
    FontId::proportional(13.0)
}

fn name_font() -> FontId {
    FontId::new(13.0, fonts::strong())
}

fn hint_font() -> FontId {
    FontId::proportional(11.0)
}

/// The terminal full screen in the open project, and its name.
fn full_screen(world: &World) -> Option<(String, String)> {
    let tiles = &world.open_group()?.tiles;
    let id = tiles.full_screen.clone().filter(|id| tiles.contains(id))?;
    let name = world.card(&id).map(|c| world.told_apart(c))?;
    Some((id, name))
}

/// How much room the part wants; `None` without a terminal full screen.
pub fn wanted(ui: &Ui, world: &World) -> Option<FullScreenWanted> {
    let (_, name) = full_screen(world)?;
    let prefix = widgets::text_width(ui, t().full_screen_label, &font()).ceil() + NAME_GAP;
    let name = widgets::text_width(ui, &name, &name_font()).ceil() + 1.0;
    let text = widgets::text_width(ui, t().back_to_layout, &font()).ceil();
    let hint = widgets::text_width(ui, &combo_of(Shortcut::FullScreen).format(), &hint_font()).ceil();
    Some(FullScreenWanted { label: prefix + name, label_min: prefix + name.min(NAME_MIN), button: 2.0 * PAD + ICON + ICON_GAP + text, hint: HINT_GAP + hint })
}

/// Draws the part, its right end at `right`.
pub fn header_ui(ui: &mut Ui, world: &World, wanted: FullScreenWanted, fit: FullScreenFit, right: f32, events: &mut Vec<Event>) {
    let Some((id, name)) = full_screen(world) else { return };
    let y = ui.max_rect().center().y;
    let width = wanted.button + if fit.hint { wanted.hint } else { 0.0 };
    let rect = Rect::from_min_size(pos2(right - width, y - CONTROL_H / 2.0), vec2(width, CONTROL_H));
    let combo = combo_of(Shortcut::FullScreen).format();
    let button = widgets::named(ui.interact(rect, Id::unique(("back-to-layout", &id)), Sense::click()), t().back_to_layout);
    let corners = CornerRadius::same(theme::RADIUS);
    if button.hovered() {
        ui.painter().rect_filled(rect, corners, theme::SURFACE_HI);
    }
    let ring = if button.has_focus() { Stroke::new(1.5, theme::FOCUS) } else { Stroke::new(1.0, theme::LINE) };
    ui.painter().rect_stroke(rect, corners, ring, StrokeKind::Inside);
    let mut x = rect.min.x + PAD;
    widgets::icon_at(ui, x, y, ICON, Icon::Restore, theme::TEXT);
    x += ICON + ICON_GAP;
    let text = widgets::line(ui, t().back_to_layout, font(), theme::TEXT, rect.max.x - x);
    let text_w = text.size().x;
    widgets::text_at(ui, x, y, text);
    if fit.hint {
        let hint = widgets::line(ui, &combo, hint_font(), theme::TEXT_DIM, wanted.hint);
        widgets::text_at(ui, x + text_w + HINT_GAP, y, hint);
    }
    if button.on_hover_text(&combo).clicked() {
        events.push(Event::ToggleFullScreen(id.clone()));
    }

    let Some(label) = fit.label else { return };
    let x0 = rect.min.x - GAP - label;
    let prefix = widgets::line(ui, t().full_screen_label, font(), theme::TEXT_DIM, label);
    let prefix_w = prefix.size().x + NAME_GAP;
    widgets::text_at(ui, x0, y, prefix);
    let room = label - prefix_w;
    let shown = widgets::line(ui, &name, name_font(), theme::TEXT, room.max(0.0));
    widgets::text_at(ui, x0 + prefix_w, y, shown);
    let area = Rect::from_min_max(pos2(x0, y - CONTROL_H / 2.0), pos2(x0 + label, y + CONTROL_H / 2.0));
    let full = format!("{} {name}", t().full_screen_label);
    let r = ui.interact(area, Id::unique(("full-screen-label", &id)), Sense::hover()).on_hover_text(&full);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &full));
}
