//! The app's settings (`Settings`, kept in `World::settings` and saved in `layout.json`) and the
//! "Settings" window that changes them. Opened by `Event::OpenSettings` (the gear of the status bar
//! on General, "Layout settings..." of the Layout menu on Layout);
//! a change goes through `Event::SetSettings`. Three sections: "General" (the language of the
//! interface, applied at once), "Layout" (how the tiles take a new terminal, read by the tiles) and
//! "Costs" (the price table that estimates what the coding agents' tokens are worth, `prices`).

pub mod prices;

use egui::{Button, ComboBox, DragValue, Frame, Grid, Id, Label, Margin, Modal, RichText, ScrollArea, Sense, Slider, Stroke, TextEdit, Ui, WidgetInfo};
use serde::{Deserialize, Serialize};

use crate::shell::event::Event;
use crate::shell::i18n::{self, Lang, t};
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::World;
pub use prices::{Cost, PriceRow, PriceTable};

/// Where a new terminal goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// The active tile is split along its longer side.
    #[default]
    Split,
    /// Every tile is rebuilt into an even grid on each add and close.
    Grid,
    /// Zones over the active tile let the user pick.
    Ask,
}

/// The smallest tile before a new terminal becomes a tab instead of a split. Saved by its size
/// ("40x10"), so that the names can change. Older apps saved "small" (60 x 15), "medium" (80 x 20)
/// and "large" (100 x 25): each reads as the option of the same size, the largest one as the
/// nearest that is left (80 x 20).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MinTile {
    /// 40 columns by 10 rows: two terminals side by side on a usual screen at the usual text size.
    #[default]
    #[serde(rename = "40x10")]
    Small,
    #[serde(rename = "60x15", alias = "small")]
    Medium,
    #[serde(rename = "80x20", alias = "medium", alias = "large")]
    Large,
}

impl MinTile {
    pub const ALL: [MinTile; 3] = [MinTile::Small, MinTile::Medium, MinTile::Large];

    /// Columns and rows.
    pub fn cells(self) -> (u32, u32) {
        match self {
            MinTile::Small => (40, 10),
            MinTile::Medium => (60, 15),
            MinTile::Large => (80, 20),
        }
    }

    pub fn label(self) -> String {
        let (cols, rows) = self.cells();
        (t().settings_min_tile_size)(cols, rows)
    }
}

/// The language of the interface. Saved by its code ("en", "fr"); "system" follows the system's
/// language, as the app always did before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    En,
    Fr,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::System, Language::En, Language::Fr];

    /// The language chosen, `None` for the system's.
    pub fn lang(self) -> Option<Lang> {
        match self {
            Language::System => None,
            Language::En => Some(Lang::En),
            Language::Fr => Some(Lang::Fr),
        }
    }

    /// A language by its own name; the system's says which one it gives (`system`).
    pub fn label(self, system: Lang) -> String {
        match self.lang() {
            Some(lang) => i18n::texts(lang).language_name.to_string(),
            None => (t().settings_language_system)(i18n::texts(system).language_name),
        }
    }
}

/// Share the split terminal keeps: bounds, step and default.
pub const KEEP_MIN: f32 = 0.50;
pub const KEEP_MAX: f32 = 0.75;
pub const KEEP_STEP: f32 = 0.05;
pub const KEEP_DEFAULT: f32 = 0.60;

/// The app's settings. A field missing from the file, or one this version cannot read (a newer
/// app's choice), takes its default: never a reason to set the layout aside.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Settings {
    pub placement: Placement,
    /// Share of its room the split terminal keeps (`KEEP_MIN..=KEEP_MAX`).
    pub keep: f32,
    /// The text of a full screen terminal grows to keep about as many columns as its tile had.
    pub larger_text_in_full_screen: bool,
    /// A terminal going full screen closes the drawer (the bottom panel).
    pub close_drawer_in_full_screen: bool,
    pub min_tile: MinTile,
    pub language: Language,
    /// What a million tokens of each model would cost through its API. Saved only once changed:
    /// until then, the defaults of the running version (newer models priced as they come).
    #[serde(skip_serializing_if = "PriceTable::is_default")]
    pub prices: PriceTable,
    /// The activity view moves (sparks, glows, a layout that settles); off, it is drawn still.
    pub animate_activity: bool,
    /// The activity view shows only the projects at work (#110): set from its header.
    pub activity_only_active: bool,
    /// The dispatcher may start tasks (`AgentEvent::StartTaskRequest`); off (the default, and for
    /// older files), the app refuses every such start. "New dispatcher" turns it on.
    pub agents_start_tasks: bool,
    /// The dispatcher's project (`dispatch`): only its terminals may ask for a start. Set by "New
    /// dispatcher", never by a folder's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatcher: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            placement: Placement::Split,
            keep: KEEP_DEFAULT,
            larger_text_in_full_screen: false,
            close_drawer_in_full_screen: true,
            min_tile: MinTile::Small,
            language: Language::System,
            prices: PriceTable::default(),
            animate_activity: true,
            activity_only_active: false,
            agents_start_tasks: false,
            dispatcher: None,
        }
    }
}

/// `keep` on a step, within its bounds.
pub fn clamp_keep(keep: f32) -> f32 {
    if !keep.is_finite() {
        return KEEP_DEFAULT;
    }
    // Divided last: 13.0 / 20.0 is the closest float to 0.65, 13.0 * 0.05 is not.
    ((keep / KEEP_STEP).round() / (1.0 / KEEP_STEP).round()).clamp(KEEP_MIN, KEEP_MAX)
}

impl Settings {
    /// What the file holds, field by field: what is missing or unreadable takes its default.
    pub fn from_value(value: &serde_json::Value) -> Settings {
        fn field<T: serde::de::DeserializeOwned>(value: &serde_json::Value, name: &str, default: T) -> T {
            value.get(name).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(default)
        }
        let d = Settings::default();
        Settings {
            placement: field(value, "placement", d.placement),
            keep: clamp_keep(field(value, "keep", d.keep)),
            larger_text_in_full_screen: field(value, "larger_text_in_full_screen", d.larger_text_in_full_screen),
            close_drawer_in_full_screen: field(value, "close_drawer_in_full_screen", d.close_drawer_in_full_screen),
            min_tile: field(value, "min_tile", d.min_tile),
            language: field(value, "language", d.language),
            prices: value.get("prices").map_or(d.prices, PriceTable::from_value),
            animate_activity: field(value, "animate_activity", d.animate_activity),
            activity_only_active: field(value, "activity_only_active", d.activity_only_active),
            agents_start_tasks: field(value, "agents_start_tasks", d.agents_start_tasks),
            dispatcher: field::<Option<String>>(value, "dispatcher", None).filter(|id| !id.trim().is_empty()),
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Settings::default()
    }

    /// The keep share in percent, as the slider shows it.
    pub fn keep_percent(&self) -> u32 {
        (clamp_keep(self.keep) * 100.0).round() as u32
    }
}

impl<'de> Deserialize<'de> for Settings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Settings::from_value(&serde_json::Value::deserialize(d)?))
    }
}

const WIDTH: f32 = 600.0;
const SIDEBAR: f32 = 160.0;
/// About the height of the tallest section (Layout), so that the window keeps its size and place
/// from one section to another; the tallest one seen since grows it.
const MIN_HEIGHT: f32 = 484.0;

fn gear_button() -> widgets::BarButton<'static> {
    widgets::BarButton { mark: Some(widgets::Mark::Icon(Icon::Gear)), text: "", strong: false, on: false, dim: true }
}

/// A section of the window, listed in its sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    General,
    Layout,
    Costs,
}

impl Section {
    const ALL: [Section; 3] = [Section::General, Section::Layout, Section::Costs];

    fn title(self) -> &'static str {
        match self {
            Section::General => t().settings_general,
            Section::Layout => t().settings_layout,
            Section::Costs => t().settings_costs,
        }
    }
}

/// The "Settings" window.
#[derive(Default)]
pub struct SettingsWindow {
    open: bool,
    section: Section,
    /// The tallest section seen while the app runs.
    height: f32,
    /// What the General section shows, read when the window opens: the language `TCANVAS_LANG`
    /// forces, and the system's.
    forced: Option<Lang>,
    system: Option<Lang>,
    /// The price table as typed in the Costs section, a row without its pattern yet included (the
    /// settings get it cleaned); read again from the settings when the window opens.
    prices: Option<Vec<PriceRow>>,
    /// A row was just added: its pattern field takes the keyboard (and comes into view).
    focus_new_row: bool,
}

/// The language the list shows as chosen: the forced one wins, as it does on screen.
pub fn shown_language(forced: Option<Lang>, chosen: Language) -> Language {
    match forced {
        Some(Lang::En) => Language::En,
        Some(Lang::Fr) => Language::Fr,
        None => chosen,
    }
}

impl SettingsWindow {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World) {
        match ev {
            Event::OpenSettings(section) => {
                self.open = true;
                self.section = *section;
                self.forced = i18n::forced();
                self.system = Some(i18n::system());
                self.prices = None;
            }
            Event::SetSettings(s) => {
                let s = Settings { keep: clamp_keep(s.keep), prices: s.prices.cleaned(), ..s.clone() };
                if world.settings.language != s.language {
                    i18n::choose(s.language.lang());
                }
                if world.settings != s {
                    world.settings = s;
                    world.touch();
                }
            }
            _ => {}
        }
    }

    /// Width of the gear button that opens the window.
    pub fn button_width(ui: &Ui) -> f32 {
        gear_button().width(ui)
    }

    /// The gear button (in the status bar), in `rect`.
    pub fn button_ui(&self, ui: &Ui, rect: egui::Rect, events: &mut Vec<Event>) {
        let button = widgets::BarButton { on: self.open, ..gear_button() };
        if button.show(ui, Id::unique("settings-button"), rect, t().settings_a11y).on_hover_text(t().settings_a11y).clicked() {
            events.push(Event::OpenSettings(Section::General));
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        if !self.open {
            return;
        }
        let mut s = world.settings.clone();
        let prices = self.prices.get_or_insert_with(|| world.settings.prices.0.clone());
        let mut close = false;
        let modal = Modal::new(Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(WIDTH);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(SIDEBAR);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for section in Section::ALL {
                            let on = self.section == section;
                            let fill = if on { theme::SURFACE_HI } else { egui::Color32::TRANSPARENT };
                            let text = RichText::new(section.title()).color(if on { theme::TEXT } else { theme::TEXT_DIM });
                            let row = Button::selectable(on, text).fill(fill).frame_when_inactive(on).min_size(egui::vec2(ui.available_width(), 30.0));
                            if ui.add(row).clicked() {
                                self.section = section;
                            }
                        }
                    });
                });
                ui.separator();
                let content = ui.vertical(|ui| {
                    ui.set_min_height(self.height.max(MIN_HEIGHT));
                    // `Sides`, not a right-to-left layout in a row: that one grows the modal every frame.
                    egui::Sides::new().show(ui, |ui| ui.label(widgets::strong(self.section.title(), 18.0)), |ui| close = widgets::icon_button(ui, Icon::Close, t().settings_close, false).clicked());
                    ui.add_space(6.0);
                    match self.section {
                        Section::General => {
                            general_section(ui, &mut s, self.forced, self.system.unwrap_or(Lang::En));
                            if dispatch_section(ui, &mut s, crate::features::dispatch::dispatcher_project(world).is_some()) {
                                events.push(Event::NewDispatcher);
                                close = true;
                            }
                        }
                        Section::Layout => layout_section(ui, &mut s),
                        Section::Costs => {
                            if costs_section(ui, prices, &mut self.focus_new_row) {
                                s.prices = PriceTable(prices.clone()).cleaned();
                            }
                        }
                    }
                });
                self.height = self.height.max(content.response.rect.height());
            });
        });
        if s != world.settings {
            events.push(Event::SetSettings(s));
        }
        if close || modal.should_close() {
            self.open = false;
        }
    }
}

/// The "General" section: the language of the interface, the activity view's motion.
fn general_section(ui: &mut Ui, s: &mut Settings, forced: Option<Lang>, system: Lang) {
    ui.label(widgets::strong(t().settings_language, 14.0));
    // What `TCANVAS_LANG` forces shows as chosen, and cannot be changed.
    let shown = shown_language(forced, s.language);
    ui.add_enabled_ui(forced.is_none(), |ui| {
        let mut picked = shown;
        ComboBox::from_id_salt("settings-language").selected_text(shown.label(system)).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
            for l in Language::ALL {
                ui.selectable_value(&mut picked, l, l.label(system));
            }
        });
        if picked != shown {
            s.language = picked;
        }
    });
    if forced.is_some() {
        ui.add(Label::new(RichText::new(t().settings_language_forced).small().color(theme::TEXT_DIM)).wrap());
    }
    ui.add_space(10.0);
    ui.checkbox(&mut s.animate_activity, t().settings_animate_activity);
    help_line(ui, t().settings_animate_activity_help);
}

/// The dispatcher's part of the "General" section: whether agents may start tasks, and the button
/// that makes (or opens) the dispatcher's project. Returns whether that button was clicked.
fn dispatch_section(ui: &mut Ui, s: &mut Settings, exists: bool) -> bool {
    ui.add_space(14.0);
    ui.label(widgets::strong(t().settings_dispatch, 14.0));
    ui.add_space(2.0);
    ui.checkbox(&mut s.agents_start_tasks, t().settings_agent_starts);
    help_line(ui, t().settings_agent_starts_help);
    ui.add_space(8.0);
    let clicked = ui.button(if exists { t().settings_open_dispatcher } else { t().settings_new_dispatcher }).clicked();
    help_line(ui, t().settings_dispatcher_help);
    clicked
}

/// The "Layout" section.
fn layout_section(ui: &mut Ui, s: &mut Settings) {
    ui.label(widgets::strong(t().settings_placement, 14.0));
    ui.add_space(2.0);
    for (placement, title, help) in
        [(Placement::Split, t().settings_split, t().settings_split_help), (Placement::Grid, t().settings_grid, t().settings_grid_help), (Placement::Ask, t().settings_ask, t().settings_ask_help)]
    {
        if choice(ui, s.placement == placement, title, help) {
            s.placement = placement;
        }
    }
    ui.add_space(10.0);
    let mut percent = s.keep_percent();
    ui.label(widgets::strong((t().settings_keep)(percent), 14.0));
    ui.spacing_mut().slider_width = ui.available_width() - 8.0;
    let slider = ui.add(Slider::new(&mut percent, 50..=75).step_by(5.0).show_value(false));
    slider.widget_info(|| WidgetInfo::slider(true, percent as f64, t().settings_keep_a11y));
    if slider.changed() {
        s.keep = clamp_keep(percent as f32 / 100.0);
    }
    ui.add_space(10.0);
    ui.checkbox(&mut s.larger_text_in_full_screen, t().settings_larger_text);
    help_line(ui, t().settings_larger_text_help);
    ui.add_space(10.0);
    ui.checkbox(&mut s.close_drawer_in_full_screen, t().settings_close_drawer);
    help_line(ui, t().settings_close_drawer_help);
    ui.add_space(10.0);
    ui.label(widgets::strong(t().settings_min_tile, 14.0));
    ComboBox::from_id_salt("settings-min-tile").selected_text(s.min_tile.label()).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
        for m in MinTile::ALL {
            ui.selectable_value(&mut s.min_tile, m, m.label());
        }
    });
}

/// The "Costs" section: the price table, row by row. Returns whether it was changed.
fn costs_section(ui: &mut Ui, rows: &mut Vec<PriceRow>, focus_new_row: &mut bool) -> bool {
    let mut changed = false;
    ui.add(Label::new(RichText::new(t().settings_costs_help).color(theme::TEXT_DIM)).wrap());
    ui.add_space(8.0);
    let mut remove = None;
    ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
        Grid::new("settings-prices").num_columns(6).spacing(egui::vec2(6.0, 4.0)).show(ui, |ui| {
            let mut model_head = None;
            for head in [t().settings_price_model, t().settings_price_input, t().settings_price_output, t().settings_price_cache_read, t().settings_price_cache_write] {
                let label = ui.label(RichText::new(head).small().color(theme::TEXT_DIM));
                model_head.get_or_insert(label.id);
            }
            ui.end_row();
            let count = rows.len();
            for (i, row) in rows.iter_mut().enumerate() {
                let pattern = TextEdit::singleline(&mut row.pattern).desired_width(100.0).hint_text(t().settings_price_pattern_hint).char_limit(prices::MAX_PATTERN);
                let mut field = ui.add(pattern);
                if let Some(head) = model_head {
                    field = field.labelled_by(head);
                }
                if *focus_new_row && i + 1 == count {
                    *focus_new_row = false;
                    field.request_focus();
                    field.scroll_to_me(None);
                }
                changed |= field.changed();
                for price in [&mut row.input, &mut row.output, &mut row.cache_read, &mut row.cache_write] {
                    let drag = DragValue::new(price).range(0.0..=prices::MAX_PRICE).speed(0.01).max_decimals(3).min_decimals(2);
                    changed |= ui.add_sized(egui::vec2(58.0, 20.0), drag).changed();
                }
                // Named by its pattern, or by its place while it has none: every name stays unique.
                let name = match row.pattern.trim() {
                    "" => (t().settings_price_remove_row)(i + 1),
                    pattern => (t().settings_price_remove)(pattern),
                };
                if widgets::icon_button(ui, Icon::Close, &name, false).clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
    });
    if let Some(i) = remove {
        rows.remove(i);
        changed = true;
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(rows.len() < prices::MAX_ROWS, Button::new(t().settings_price_add)).clicked() {
            rows.push(PriceRow::new("", 0.0, 0.0, 0.0, 0.0));
            *focus_new_row = true;
        }
        if ui.button(t().settings_price_reset).clicked() {
            *rows = PriceTable::default().0;
            changed = true;
        }
    });
    changed
}

/// A help line under a radio button or a checkbox, lined up with its text.
fn help_line(ui: &mut Ui, text: &str) {
    let pad = ui.spacing().icon_width + ui.spacing().icon_spacing;
    ui.horizontal_top(|ui| {
        ui.add_space(pad);
        ui.add(Label::new(RichText::new(text).small().color(theme::TEXT_DIM)).wrap());
    });
}

/// One of the choices of a radio group, in a box with its help line; a click anywhere on it picks it.
fn choice(ui: &mut Ui, on: bool, title: &str, help: &str) -> bool {
    let stroke = Stroke::new(1.0, if on { theme::FOCUS } else { theme::LINE });
    let inner = Frame::new().stroke(stroke).corner_radius(theme::RADIUS).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let radio = ui.radio(on, title);
        help_line(ui, help);
        radio.clicked()
    });
    // Under the radio button: the button keeps its clicks, the rest of the box picks too.
    let whole = ui.interact(inner.response.rect, Id::unique(("settings-choice", title)), Sense::click());
    ui.add_space(4.0);
    inner.inner || whole.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n::{self, Lang};

    #[test]
    fn defaults_are_those_of_the_spec() {
        let s = Settings::default();
        assert_eq!((s.placement, s.keep, s.larger_text_in_full_screen, s.min_tile), (Placement::Split, 0.60, false, MinTile::Small));
        assert!(s.close_drawer_in_full_screen, "on by default");
        assert_eq!(s.min_tile.cells(), (40, 10));
        assert_eq!(s.keep_percent(), 60);
        assert_eq!(s.language, Language::System, "the system's, as before the setting");
        assert!(s.animate_activity, "the activity view moves by default");
        let still: Settings = serde_json::from_str(r#"{"animate_activity": false}"#).unwrap();
        assert!(!still.animate_activity && !still.is_default());
        assert!(!s.activity_only_active, "every project shown by default");
        let only: Settings = serde_json::from_str(r#"{"activity_only_active": true}"#).unwrap();
        assert!(only.activity_only_active && only.animate_activity);
        assert!(s.is_default());
    }

    #[test]
    fn the_language_is_saved_by_its_code_and_an_unknown_one_is_the_systems() {
        for (l, code) in [(Language::System, "system"), (Language::En, "en"), (Language::Fr, "fr")] {
            assert_eq!(serde_json::to_value(l).unwrap(), serde_json::json!(code));
            assert_eq!(serde_json::from_str::<Settings>(&format!(r#"{{"language": "{code}"}}"#)).unwrap().language, l);
        }
        let s: Settings = serde_json::from_str(r#"{"language": "de", "placement": "grid"}"#).unwrap();
        assert_eq!((s.language, s.placement), (Language::System, Placement::Grid), "a language this version lacks");
        assert_eq!((Language::System.lang(), Language::En.lang(), Language::Fr.lang()), (None, Some(Lang::En), Some(Lang::Fr)));
    }

    #[test]
    fn each_language_is_named_in_itself_and_the_system_says_which_it_gives() {
        i18n::set(Lang::En);
        assert_eq!(Language::Fr.label(Lang::En), "Fran\u{e7}ais");
        assert_eq!(Language::System.label(Lang::Fr), "System language (Fran\u{e7}ais)");
        i18n::set(Lang::Fr);
        assert_eq!(Language::En.label(Lang::Fr), "English");
        assert_eq!(Language::System.label(Lang::En), "Langue du syst\u{e8}me (English)");
    }

    #[test]
    fn missing_or_unknown_fields_take_their_defaults() {
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), Settings::default());
        let s: Settings = serde_json::from_str(r#"{"placement": "spiral", "keep": 0.9, "min_tile": "80x20", "larger_text_in_full_screen": "yes"}"#).unwrap();
        assert_eq!(s, Settings { keep: KEEP_MAX, min_tile: MinTile::Large, ..Settings::default() });
        let s: Settings = serde_json::from_str(r#"{"min_tile": "120x40"}"#).unwrap();
        assert_eq!(s.min_tile, MinTile::Small, "a size this version does not offer");
        let s: Settings = serde_json::from_str(r#"{"placement": "grid", "keep": 0.66, "larger_text_in_full_screen": true}"#).unwrap();
        assert_eq!((s.placement, s.keep, s.larger_text_in_full_screen), (Placement::Grid, 0.65, true));
        assert_eq!(serde_json::from_str::<Settings>("null").unwrap(), Settings::default());
    }

    #[test]
    fn smallest_tiles_of_an_older_app_read_as_the_same_size_or_the_nearest() {
        let read = |name: &str| serde_json::from_str::<Settings>(&format!(r#"{{"min_tile": "{name}"}}"#)).unwrap().min_tile;
        assert_eq!(read("small").cells(), (60, 15));
        assert_eq!(read("medium").cells(), (80, 20));
        assert_eq!(read("large").cells(), (80, 20), "100 x 25 is gone: the nearest");
        for m in MinTile::ALL {
            let (cols, rows) = m.cells();
            assert_eq!(serde_json::to_value(m).unwrap(), serde_json::json!(format!("{cols}x{rows}")), "saved by its size");
            assert_eq!(read(&format!("{cols}x{rows}")), m);
        }
    }

    #[test]
    fn agents_start_no_task_unless_turned_on() {
        let s: Settings = serde_json::from_str(r#"{"placement": "grid"}"#).unwrap();
        assert!(!s.agents_start_tasks && s.dispatcher.is_none(), "an older file: off");
        let s: Settings = serde_json::from_str(r#"{"agents_start_tasks": true, "dispatcher": "p7"}"#).unwrap();
        assert!(s.agents_start_tasks && s.dispatcher.as_deref() == Some("p7") && !s.is_default());
        let s: Settings = serde_json::from_str(r#"{"agents_start_tasks": "yes", "dispatcher": 3}"#).unwrap();
        assert!(!s.agents_start_tasks && s.dispatcher.is_none(), "unreadable values take their defaults");
        let s: Settings = serde_json::from_str(r#"{"dispatcher": " "}"#).unwrap();
        assert!(s.dispatcher.is_none());
        assert!(!serde_json::to_string(&Settings::default()).unwrap().contains("dispatcher"));
    }

    #[test]
    fn the_drawer_setting_is_on_when_an_older_file_lacks_it() {
        let s: Settings = serde_json::from_str(r#"{"placement": "grid"}"#).unwrap();
        assert!(s.close_drawer_in_full_screen);
        let s: Settings = serde_json::from_str(r#"{"close_drawer_in_full_screen": false}"#).unwrap();
        assert!(!s.close_drawer_in_full_screen && !s.is_default());
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let s = Settings {
            placement: Placement::Ask,
            keep: 0.7,
            larger_text_in_full_screen: true,
            close_drawer_in_full_screen: false,
            min_tile: MinTile::Small,
            language: Language::Fr,
            prices: Default::default(),
            animate_activity: false,
            activity_only_active: true,
            agents_start_tasks: true,
            dispatcher: Some("p1".into()),
        };
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
        assert!(!serde_json::to_string(&s).unwrap().contains("prices"), "the default prices are not saved: the next version's apply");
        let prices = PriceTable(vec![PriceRow::new("opus", 1.0, 2.0, 0.1, 1.25)]);
        let s = Settings { prices, ..s };
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&s).unwrap()).unwrap(), s, "changed prices are");
    }

    #[test]
    fn prices_set_in_the_window_are_cleaned() {
        let mut w = World::default();
        let mut window = SettingsWindow::default();
        let prices = PriceTable(vec![PriceRow::new(" opus ", 1.0, -1.0, 0.0, 0.0), PriceRow::new("", 1.0, 1.0, 1.0, 1.0)]);
        window.handle(&Event::SetSettings(Settings { prices, ..Settings::default() }), &mut w);
        assert_eq!(w.settings.prices, PriceTable(vec![PriceRow::new("opus", 1.0, 0.0, 0.0, 0.0)]));
        let s: Settings = serde_json::from_str(r#"{"prices": "odd", "placement": "grid"}"#).unwrap();
        assert!(s.prices.is_default() && s.placement == Placement::Grid, "prices that do not read: the defaults, the rest kept");
    }

    #[test]
    fn the_keep_share_goes_by_steps_within_bounds() {
        assert_eq!(clamp_keep(0.3), KEEP_MIN);
        assert_eq!(clamp_keep(0.62), 0.60);
        assert_eq!(clamp_keep(0.73), 0.75);
        assert_eq!(clamp_keep(f32::NAN), KEEP_DEFAULT);
    }

    #[test]
    fn events_open_the_window_and_change_the_world() {
        let mut w = World::default();
        let mut window = SettingsWindow::default();
        window.handle(&Event::Unfocus, &mut w);
        assert!(!window.is_open());
        window.handle(&Event::OpenSettings(Section::General), &mut w);
        assert!(window.is_open());
        assert_eq!(window.section, Section::General);
        window.handle(&Event::OpenSettings(Section::Layout), &mut w);
        assert_eq!(window.section, Section::Layout, "the Layout menu opens on its section");
        let rev = w.revision;
        window.handle(&Event::SetSettings(Settings { placement: Placement::Grid, keep: 0.9, ..Settings::default() }), &mut w);
        assert_eq!((w.settings.placement, w.settings.keep), (Placement::Grid, KEEP_MAX));
        assert!(w.revision > rev, "saved");
        let rev = w.revision;
        window.handle(&Event::SetSettings(w.settings.clone()), &mut w);
        assert_eq!(w.revision, rev, "the same settings: nothing to save");
    }

    #[test]
    fn a_forced_language_shows_as_chosen_whatever_was_saved() {
        for chosen in Language::ALL {
            assert_eq!(shown_language(None, chosen), chosen);
            assert_eq!(shown_language(Some(Lang::Fr), chosen), Language::Fr);
            assert_eq!(shown_language(Some(Lang::En), chosen), Language::En);
        }
        let mut w = World::default();
        let mut window = SettingsWindow::default();
        window.handle(&Event::OpenSettings(Section::General), &mut w);
        assert_eq!((window.forced, window.system), (i18n::forced(), Some(i18n::system())), "read once, on opening");
    }

    #[test]
    fn choosing_a_language_shows_it_at_once() {
        if i18n::forced().is_some() {
            return; // TCANVAS_LANG wins over the setting.
        }
        let mut w = World::default();
        let mut window = SettingsWindow::default();
        i18n::set(Lang::En);
        window.handle(&Event::SetSettings(Settings { language: Language::Fr, ..Settings::default() }), &mut w);
        assert_eq!((i18n::lang(), w.settings.language), (Lang::Fr, Language::Fr));
        window.handle(&Event::SetSettings(Settings { language: Language::En, ..Settings::default() }), &mut w);
        assert_eq!(i18n::lang(), Lang::En);
        window.handle(&Event::SetSettings(Settings::default()), &mut w);
        assert_eq!(i18n::lang(), i18n::system(), "back to the system's");
    }

    #[test]
    fn smallest_tiles_say_their_size() {
        i18n::set(Lang::Fr);
        assert_eq!(MinTile::Large.label(), "80 colonnes × 20 lignes");
        i18n::set(Lang::En);
        assert_eq!(MinTile::Small.label(), "40 columns × 10 rows");
    }
}
