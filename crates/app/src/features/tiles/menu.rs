//! The header's "Layout" button and its menu: the layout presets (rebuilt from the terminals in tree
//! order), "Even all sizes" and the way to the layout settings. Under two terminals, only the way
//! to the settings works: there is nothing to arrange.

use egui::{CornerRadius, FontId, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use super::{Arrange, Preset};
use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets::{self, CONTROL_H, MENU_ICON, MENU_PAD};
use crate::shell::world::Project;

/// Between the icon and the word.
const ICON_GAP: f32 = 7.0;
/// Width of the menu.
const MENU_W: f32 = 270.0;

fn font() -> FontId {
    FontId::proportional(14.0)
}

/// The button's width with its word, and with its icon alone (what `header::fit` shares).
pub fn widths(ui: &Ui) -> [f32; 2] {
    let icon = 2.0 * MENU_PAD + MENU_ICON;
    [icon + ICON_GAP + widgets::text_width(ui, t().layout_button, &font()).ceil(), icon]
}

pub fn preset_icon(p: Preset) -> Icon {
    match p {
        Preset::MainStack => Icon::MainStack,
        Preset::Columns => Icon::Columns,
        Preset::Rows => Icon::Rows,
        Preset::Grid => Icon::Grid,
        Preset::MainOnTop => Icon::MainOnTop,
    }
}

pub fn preset_name(p: Preset) -> &'static str {
    match p {
        Preset::MainStack => t().preset_main_stack,
        Preset::Columns => t().preset_columns,
        Preset::Rows => t().preset_rows,
        Preset::Grid => t().preset_grid,
        Preset::MainOnTop => t().preset_main_on_top,
    }
}

/// The button, its right end at `right`, and its menu. Returns where it is.
pub fn layout_button(ui: &mut Ui, p: &Project, right: f32, show_text: bool, events: &mut Vec<Event>) -> Rect {
    let [full, icon] = widths(ui);
    let width = if show_text { full } else { icon };
    let rect = Rect::from_min_size(pos2(right - width, ui.max_rect().center().y - CONTROL_H / 2.0), vec2(width, CONTROL_H));
    let count = p.tiles.cards().len();
    let arrangeable = count >= 2;
    let id = Id::unique(("layout-menu", &p.id));
    let resp = widgets::named(ui.interact(rect, id, Sense::click()), t().layout_a11y);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let corners = CornerRadius::same(theme::RADIUS);
    if open || resp.hovered() {
        ui.painter().rect_filled(rect, corners, theme::SURFACE_HI);
    }
    ui.painter().rect_stroke(rect, corners, Stroke::new(1.0, if resp.has_focus() { theme::FOCUS } else { theme::LINE }), StrokeKind::Inside);
    let color = theme::TEXT;
    let (x, y) = (rect.min.x + MENU_PAD, rect.center().y);
    widgets::icon_at(ui, x, y, MENU_ICON, Icon::Layout, color);
    if show_text {
        let galley = widgets::line(ui, t().layout_button, font(), color, full);
        widgets::text_at(ui, x + MENU_ICON + ICON_GAP, y, galley);
    }
    let resp = resp.on_hover_text(t().layout_hint);
    widgets::menu(&resp, MENU_W, true, |ui| {
        let title = if arrangeable { (t().layout_title)(count) } else { t().layout_disabled_hint.to_string() };
        widgets::menu_title(ui, &title, 7.0, 5.0);
        for preset in Preset::ALL {
            if widgets::menu_row_enabled(ui, Some(preset_icon(preset)), preset_name(preset), arrangeable).clicked() {
                events.push(Event::ArrangeTiles(p.id.clone(), Arrange::Preset(preset)));
                ui.close();
            }
        }
        widgets::menu_rule(ui);
        if widgets::menu_row_enabled(ui, None, t().even_all_sizes, arrangeable).clicked() {
            events.push(Event::ArrangeTiles(p.id.clone(), Arrange::EvenAll));
            ui.close();
        }
        if widgets::menu_row(ui, None, t().layout_settings).clicked() {
            events.push(Event::OpenSettings(crate::features::settings::Section::Layout));
            ui.close();
        }
    });
    rect
}
