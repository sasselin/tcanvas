//! The header above the tiles, all about the open project: its name and menu, its branch, its
//! folder, its linked projects, then the new terminal button. The shell lays the parts out
//! (`App::header_ui`): each slice says how wide its part is, `fit` shares the room, each slice
//! draws its part. The branch comes from `worktrees`, the links from `wires`, the rest from here.

use egui::text::CCursor;
use egui::text_selection::CCursorRange;
use egui::{CornerRadius, FontId, Frame, Id, Key, Margin, Panel, Popup, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, pos2, vec2};

use super::{Editing, Projects, menu_name};
use crate::features::settings::Placement;
use crate::features::tiles::{Place, Side, Spot};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::repo::RepoKey;
use crate::shell::theme;
use crate::shell::widgets::{self, CONTROL_H, ICON, MENU_ICON, MENU_PAD};
use crate::shell::world::{Project, World};

pub const HEIGHT: f32 = 52.0;
/// Between two parts.
pub const GAP: f32 = 10.0;
/// Left and right ends of the header.
const LEFT: f32 = 18.0;
const RIGHT: f32 = 12.0;

/// Between the name and its "..." button, and the width of that button.
const MENU_GAP: f32 = 4.0;
const MORE_W: f32 = 26.0;
/// Widest name; what it keeps while the other parts give way; its least.
const NAME_MAX: f32 = 360.0;
const NAME_KEPT: f32 = 110.0;
const NAME_MIN: f32 = 40.0;
/// The field the name is typed in: its width, its least.
const FIELD_W: f32 = 240.0;
const FIELD_MIN: f32 = 160.0;

/// Around the folder's icon and text, and between them.
const PAD: f32 = 8.0;
const ICON_GAP: f32 = 6.0;
const FOLDER_MAX: f32 = 320.0;
/// Shorter than this, a path says nothing: the icon alone.
const FOLDER_MIN: f32 = 48.0;
/// Shortest branch name, before everything else has given way.
const BRANCH_MIN: f32 = 96.0;

/// Between an icon and a text of the new terminal button, and the width of its arrow.
const PLUS_GAP: f32 = 7.0;
const ARROW_W: f32 = 28.0;
/// "One Claude per repository": what it runs, and up to how many repositories it is offered.
const AGENT_COMMAND: &str = "claude";
const MAX_AGENTS: usize = 4;
/// Width of the menus.
const TERMINAL_MENU_W: f32 = 250.0;

/// How wide each part would be with all the room it wants.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub name: f32,
    /// The name is being typed: its field must stay usable.
    pub typing: bool,
    /// The branch, "and 2 more", and what the button needs around them. `None`: not in git.
    pub branch: Option<[f32; 3]>,
    /// The folder's text.
    pub folder: f32,
    /// The text of the new terminal button.
    pub terminal: f32,
    /// The Layout button with its word, and with its icon alone (`[0, 0]`: none).
    pub layout: [f32; 2],
    /// A terminal is full screen: what says so (`features::tiles::header`).
    pub full_screen: Option<FullScreenWanted>,
    /// The project's tokens and cost, then its cost alone (`features::usage`; `None`: nothing known).
    pub usage: Option<[f32; 2]>,
    /// The buttons of its repositories, when it has several (`branch` is then `None`).
    pub repos: Option<ReposWanted>,
}

/// The buttons of a project's repositories (`features::worktrees::menu`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReposWanted {
    /// Each one's width: whole, then without its branch.
    pub buttons: Vec<[f32; 2]>,
    /// The "+N" button of those left out.
    pub more: f32,
    /// The one the Changes tab shows, which always has its button.
    pub kept: Option<usize>,
}

/// Which of `total` repositories have a button when `n` do, in their order: the first ones, the last
/// place going to the one `kept` when it would be left out.
pub fn repos_shown(total: usize, kept: Option<usize>, n: usize) -> Vec<usize> {
    let n = n.min(total);
    let kept = kept.filter(|&k| n > 0 && k >= n && k < total);
    (0..if kept.is_some() { n - 1 } else { n }).chain(kept).collect()
}

/// The buttons shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReposFit {
    /// How many repositories have their button; "+N" says the others.
    pub shown: usize,
    pub branches: bool,
}

impl ReposWanted {
    fn width(&self, f: ReposFit) -> f32 {
        let more = if f.shown < self.buttons.len() { self.more + GAP } else { 0.0 };
        repos_shown(self.buttons.len(), self.kept, f.shown).into_iter().map(|i| self.buttons[i][usize::from(!f.branches)] + GAP).sum::<f32>() + more
    }
}

/// The full screen part: "Full screen: name", then the "Back to layout" button and its shortcut.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FullScreenWanted {
    /// The whole label, and the least it is elided to.
    pub label: f32,
    pub label_min: f32,
    /// The button without its shortcut, and what the shortcut adds.
    pub button: f32,
    pub hint: f32,
}

/// What the full screen part gets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FullScreenFit {
    /// Width of the label (`None`: gone).
    pub label: Option<f32>,
    pub hint: bool,
}

impl FullScreenWanted {
    fn width(&self, f: &FullScreenFit) -> f32 {
        GAP + self.button + if f.hint { self.hint } else { 0.0 } + f.label.map_or(0.0, |l| l + GAP)
    }
}

/// What each part gets.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub name: f32,
    /// Only the field is drawn: the window is too narrow for the rest while the name is typed.
    pub alone: bool,
    pub branch: f32,
    pub others: bool,
    /// Width of its text (0: its icon alone). `None`: hidden, the project's menu has it.
    pub folder: Option<f32>,
    /// Linked projects shown, before their "+N".
    pub chips: usize,
    pub terminal_text: bool,
    pub layout_text: bool,
    /// The Layout button is there at all.
    pub layout: bool,
    pub full_screen: Option<FullScreenFit>,
    /// The project's usage: with its tokens (`true`), its cost alone, or gone (`None`).
    pub usage: Option<bool>,
    pub repos: Option<ReposFit>,
}

/// Shares `room` between the parts. In order, until it all fits: the project's usage keeps only its
/// cost; the folder shrinks; the usage goes; then the folder keeps
/// only its icon; the branch name shrinks; "Layout" keeps only its icon; the linked projects go to
/// their "+N", the last first; "Terminal" keeps only its plus; "and 2 more" goes; the project's name
/// shrinks; the branch keeps only its icon; the folder goes; the project's name shrinks to a few
/// letters; the Layout button goes. While a terminal is full screen, its part gives way too: the shortcut of "Back to layout"
/// goes first; the label is elided once the folder kept only its icon, and goes once the name
/// shrank; the button always stays. `split(room)`: how many linked projects show as chips in that
/// room; `links(n)`: the width they take then. The buttons of several repositories lose their branches
/// where the one branch would shrink, then go to their "+N" one by one after "Terminal" lost its word.
pub fn fit(room: f32, w: &Wanted, split: impl Fn(f32) -> usize, links: impl Fn(usize) -> f32) -> Fit {
    let chips = split(f32::INFINITY);
    let full_screen = w.full_screen.map(|fs| FullScreenFit { label: Some(fs.label), hint: true });
    let mut f = Fit {
        name: w.name,
        alone: false,
        branch: w.branch.map_or(0.0, |b| b[0]),
        others: w.branch.is_some_and(|b| b[1] > 0.0),
        folder: Some(w.folder),
        chips,
        terminal_text: true,
        layout_text: true,
        layout: true,
        full_screen,
        usage: w.usage.map(|_| true),
        repos: w.repos.as_ref().map(|r| ReposFit { shown: r.buttons.len(), branches: true }),
    };
    let over = |f: &Fit| {
        let branch = w.branch.map_or(0.0, |b| f.branch + if f.others { b[1] } else { 0.0 } + b[2] + GAP);
        let folder = f.folder.map_or(0.0, |text| folder_width(text) + GAP);
        let full_screen = w.full_screen.zip(f.full_screen).map_or(0.0, |(w, f)| w.width(&f));
        let usage = w.usage.zip(f.usage).map_or(0.0, |(u, full)| (if full { u[0] } else { u[1] }) + GAP);
        f.name
            + MENU_GAP
            + MORE_W
            + GAP
            + branch
            + w.repos.as_ref().zip(f.repos).map_or(0.0, |(w, f)| w.width(f))
            + folder
            + usage
            + links(f.chips)
            + full_screen
            + GAP
            + layout_width(w, f.layout.then_some(f.layout_text))
            + terminal_width(w.terminal, f.terminal_text, true)
            - room
    };
    // What a width becomes when it gives way, down to `min`.
    let give = |width: f32, over: f32, min: f32| if over > 0.0 { (width - over).max(min).min(width) } else { width };
    let min_name = if w.typing { FIELD_MIN } else { NAME_MIN };

    let hint = over(&f) <= 0.0;
    if let Some(fs) = &mut f.full_screen {
        fs.hint = hint;
    }
    if over(&f) > 0.0 {
        f.usage = f.usage.map(|_| false);
    }
    f.folder = Some(give(w.folder, over(&f), FOLDER_MIN));
    if over(&f) > 0.0 {
        f.usage = None;
    }
    if over(&f) > 0.0 {
        f.folder = Some(0.0);
    }
    if let (Some(wanted), Some(fs)) = (w.full_screen, f.full_screen) {
        let label = give(wanted.label, over(&f), wanted.label_min.min(wanted.label));
        f.full_screen = Some(FullScreenFit { label: Some(label), ..fs });
    }
    f.branch = give(f.branch, over(&f), BRANCH_MIN);
    if let Some(r) = f.repos {
        f.repos = Some(ReposFit { branches: over(&f) <= 0.0, ..r });
    }
    f.layout_text = over(&f) <= 0.0;
    if over(&f) > 0.0 {
        f.chips = split(links(f.chips) - over(&f));
    }
    f.terminal_text = over(&f) <= 0.0;
    while over(&f) > 0.0
        && let Some(r) = f.repos.filter(|r| r.shown > 0)
    {
        f.repos = Some(ReposFit { shown: r.shown - 1, ..r });
    }
    f.others &= over(&f) <= 0.0;
    f.name = give(f.name, over(&f), NAME_KEPT.max(min_name));
    if over(&f) > 0.0
        && let Some(fs) = f.full_screen
    {
        f.full_screen = Some(FullScreenFit { label: None, ..fs });
    }
    if over(&f) > 0.0 {
        f.branch = 0.0;
    }
    if over(&f) > 0.0 {
        f.folder = None;
    }
    f.name = give(f.name, over(&f), min_name);
    // Last, the Layout button goes (the terminals keep their layout, and their title bars move them).
    f.layout = f.layout && over(&f) <= 0.0;
    // A part that went as a whole may leave more than was missing: the branch, then the folder, take
    // it back.
    if let Some(b) = w.branch.filter(|_| f.branch > 0.0) {
        f.branch = (f.branch - over(&f)).clamp(f.branch, b[0].max(f.branch));
    }
    let text = -over(&f) - ICON_GAP;
    if f.folder == Some(0.0) && text >= FOLDER_MIN {
        f.folder = Some(text.min(w.folder));
    }
    if w.typing && over(&f) > 0.0 {
        f.alone = true;
        // "Back to layout" stays, without its shortcut nor the label.
        f.full_screen = w.full_screen.map(|_| FullScreenFit { label: None, hint: false });
        let full_screen = w.full_screen.zip(f.full_screen).map_or(0.0, |(w, f)| w.width(&f));
        f.name = w.name.min(room - GAP - layout_width(w, f.layout.then_some(f.layout_text)) - terminal_width(w.terminal, f.terminal_text, true) - full_screen);
    }
    f
}

/// The Layout button (with its word or not; `None`: gone) and the gap after it.
fn layout_width(w: &Wanted, text: Option<bool>) -> f32 {
    let width = match text {
        Some(true) => w.layout[0],
        Some(false) => w.layout[1],
        None => 0.0,
    };
    if width > 0.0 { width + GAP } else { 0.0 }
}

/// The room the new terminal button takes at the right end of the header, a project open.
pub fn terminal_button_width(text: f32, show_text: bool) -> f32 {
    terminal_width(text, show_text, true)
}

fn folder_width(text: f32) -> f32 {
    2.0 * PAD + ICON + if text > 0.0 { ICON_GAP + text } else { 0.0 }
}

/// The new terminal button, with its arrow when a project is open.
fn terminal_width(text: f32, show_text: bool, arrow: bool) -> f32 {
    2.0 * MENU_PAD + MENU_ICON + if show_text { PLUS_GAP + text } else { 0.0 } + if arrow { 1.0 + ARROW_W } else { 0.0 }
}

fn name_font() -> FontId {
    FontId::new(18.0, fonts::strong())
}

fn font() -> FontId {
    FontId::proportional(14.0)
}

fn terminal_font() -> FontId {
    FontId::new(14.0, fonts::strong())
}

/// What the folder button says: the whole path, or how to link one.
fn folder_text(p: &Project) -> &str {
    p.cwd.as_deref().unwrap_or(t().link_a_folder)
}

/// The header's panel: draw it right after the rail.
pub fn panel() -> Panel {
    let frame = Frame::new().fill(theme::SURFACE).inner_margin(Margin { left: LEFT as i8, right: RIGHT as i8, top: 0, bottom: 0 });
    Panel::top("header").resizable(false).exact_size(HEIGHT).frame(frame)
}

impl Projects {
    /// How much room the parts drawn here want (the branch is its slice's).
    pub fn header_wanted(&self, ui: &Ui, p: &Project) -> Wanted {
        let typing = self.editing.as_ref().is_some_and(|e| e.id == p.id);
        let name = widgets::text_width(ui, &p.name, &name_font()).ceil();
        Wanted {
            name: if typing { name.clamp(FIELD_W, NAME_MAX) } else { name.min(NAME_MAX) },
            typing,
            branch: None,
            folder: (widgets::text_width(ui, folder_text(p), &font()).ceil() + 1.0).min(FOLDER_MAX),
            terminal: widgets::text_width(ui, t().new_terminal_button, &terminal_font()).ceil(),
            layout: crate::features::tiles::menu::widths(ui),
            full_screen: None,
            usage: None,
            repos: None,
        }
    }

    /// Another group was opened while a name was typed: its field is gone, which counts as a click
    /// elsewhere (`fresh`: the group to rename opens at the end of this frame).
    pub fn keep_typed_name(&mut self, world: &World, events: &mut Vec<Event>) {
        if let Some(e) = self.editing.take_if(|e| !e.fresh && world.space.as_ref() != Some(&e.id)) {
            events.extend(rename_event(e));
        }
    }

    /// The project's name (or the field to change it), then its menu unless the field is `alone`.
    pub fn name_ui(&mut self, ui: &mut Ui, world: &World, p: &Project, width: f32, alone: bool, events: &mut Vec<Event>) {
        ui.spacing_mut().item_spacing.x = MENU_GAP;
        if self.editing.as_ref().is_some_and(|e| e.id == p.id) {
            let (_, rect) = ui.allocate_space(vec2(width, CONTROL_H));
            self.edit_name(ui, rect, events);
        } else {
            let (_, rect) = ui.allocate_space(vec2(width, CONTROL_H));
            let name = widgets::named(ui.interact(rect, Id::unique(("project-title", &p.id)), Sense::click()), &(t().project_title_a11y)(&p.name));
            if name.has_focus() {
                ui.painter().rect_stroke(rect.expand2(vec2(4.0, 0.0)), CornerRadius::same(theme::RADIUS), Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
            }
            let text = widgets::line(ui, &p.name, name_font(), theme::TEXT, width + 1.0);
            let hint = if text.elided { format!("{}\n{}", p.name, t().group_header_hint) } else { t().group_header_hint.to_string() };
            widgets::text_at(ui, rect.min.x, rect.center().y, text);
            let name = name.on_hover_text(hint);
            if name.double_clicked() {
                self.start_rename(p);
            }
            name.context_menu(|ui| self.menu(ui, world, p, events));
        }
        if alone {
            return;
        }
        let more = widgets::area_button(ui, Id::unique(("project-menu", &p.id)), vec2(MORE_W, 30.0), &(t().project_menu_a11y)(&p.name));
        widgets::icon_at(ui, more.rect.center().x - ICON / 2.0, more.rect.center().y, ICON, Icon::More, theme::TEXT_DIM);
        Popup::menu(&more).gap(6.0).show(|ui| self.menu(ui, world, p, events));
    }

    /// The field in place of the name. Enter or click elsewhere: confirm; Escape: cancel.
    fn edit_name(&mut self, ui: &mut Ui, rect: Rect, events: &mut Vec<Event>) {
        let Some(editing) = &mut self.editing else { return };
        ui.painter().rect(rect, CornerRadius::same(theme::RADIUS), theme::BG, Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
        let text_id = Id::unique(("project-name", &editing.id));
        let edit = TextEdit::singleline(&mut editing.text).id(text_id).frame(Frame::NONE).font(name_font()).text_color(theme::TEXT).desired_width(rect.width() - 16.0);
        let mut output = ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(8.0, 4.0))), |ui| edit.show(ui)).inner;
        if editing.fresh {
            editing.fresh = false;
            output.response.request_focus();
            let all = CCursorRange::two(CCursor::new(0), CCursor::new(editing.text.chars().count()));
            output.state.cursor.set_char_range(Some(all));
            output.state.store(ui.ctx(), text_id);
            return;
        }
        if output.response.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
            let editing = self.editing.take().expect("editing in progress");
            if !cancelled {
                events.extend(rename_event(editing));
            }
        }
    }

    /// The linked folder, `width` points of its path: a click opens the picker.
    pub fn folder_ui(&mut self, ui: &mut Ui, world: &World, p: &Project, width: f32, events: &mut Vec<Event>) {
        let button = widgets::area_button(ui, Id::unique(("project-folder", &p.id)), vec2(folder_width(width), CONTROL_H), &(t().group_folder_a11y)(&p.name));
        let (x, y) = (button.rect.min.x + PAD, button.rect.center().y);
        widgets::icon_at(ui, x, y, ICON, Icon::Folder, theme::TEXT_DIM);
        if width > 0.0 {
            let shown = widgets::elide_to_width(folder_text(p), width, widgets::elide_start, |s| widgets::text_width(ui, s, &font()));
            widgets::text_at(ui, x + ICON + ICON_GAP, y, widgets::line(ui, &shown, font(), theme::TEXT_DIM, width + 1.0));
        }
        let hint = match &p.cwd {
            Some(path) => format!("{path}\n{}", t().folder_linked_hint),
            None => t().folder_unlinked_hint.to_string(),
        };
        let button = button.on_hover_text(hint);
        if button.clicked() {
            button.surrender_focus();
            self.open_picker(world, &p.id, events);
        }
    }

    /// The new terminal button, at the right end of `ui`, and its menu when a project is open.
    /// Returns where it is.
    pub fn terminal_button(&mut self, ui: &mut Ui, world: &World, show_text: bool, events: &mut Vec<Event>) -> Rect {
        let project = world.open_group();
        let text = widgets::text_width(ui, t().new_terminal_button, &terminal_font()).ceil();
        let size = vec2(terminal_width(text, show_text, project.is_some()), CONTROL_H);
        let area = ui.max_rect();
        let rect = Rect::from_min_size(pos2(area.max.x - size.x, area.center().y - CONTROL_H / 2.0), size);
        let (main, arrow) = match project {
            Some(_) => rect.split_left_right_at_x(rect.max.x - ARROW_W),
            None => (rect, Rect::NOTHING),
        };
        let r = theme::RADIUS;
        let part = |ui: &Ui, resp: &egui::Response, rect: Rect, corners: CornerRadius| {
            let fill = if resp.hovered() { theme::FOCUS.lerp_to_gamma(theme::TEXT, 0.25) } else { theme::FOCUS };
            ui.painter().rect_filled(rect, corners, fill);
            if resp.has_focus() {
                ui.painter().rect_stroke(rect.shrink(2.0), corners, Stroke::new(1.5, theme::ON_ACCENT), StrokeKind::Inside);
            }
        };

        let main = if project.is_some() { main.with_max_x(main.max.x - 1.0) } else { main };
        let add = widgets::named(ui.interact(main, Id::unique("new-terminal"), Sense::click()), t().new_terminal_button);
        part(ui, &add, main, if project.is_some() { CornerRadius { nw: r, sw: r, ne: 0, se: 0 } } else { CornerRadius::same(r) });
        widgets::icon_at(ui, main.min.x + MENU_PAD, main.center().y, MENU_ICON, Icon::Plus, theme::ON_ACCENT);
        if show_text {
            let galley = widgets::line(ui, t().new_terminal_button, terminal_font(), theme::ON_ACCENT, text + 1.0);
            widgets::text_at(ui, main.min.x + MENU_PAD + MENU_ICON + PLUS_GAP, main.center().y, galley);
        }
        let hint = match project.and_then(|p| Some((world.active_repo(&p.id)?, world.active_folder(&p.id)?))) {
            Some((key, folder)) => format!("{}\n{}", (t().new_terminal_in_repo_hint)(&world.repo_name(key)), widgets::visible_text(folder)),
            None => t().new_terminal_hint.to_string(),
        };
        let add = add.on_hover_text(hint);
        if add.clicked() {
            // Reached with Tab and Enter: the keyboard goes to the new terminal.
            add.surrender_focus();
            events.push(Event::NewCard { project: None, command: None, setup: None, cwd: None });
        }
        let Some(p) = project else { return rect };
        let more = widgets::named(ui.interact(arrow, Id::unique(("new-terminal-menu", &p.id)), Sense::click()), &(t().new_terminal_menu_a11y)(&p.name));
        part(ui, &more, arrow, CornerRadius { nw: 0, sw: 0, ne: r, se: r });
        widgets::icon_at(ui, arrow.center().x - MENU_ICON / 2.0, arrow.center().y, MENU_ICON, Icon::Down, theme::ON_ACCENT);
        let more = more.on_hover_text(t().new_terminal_menu_hint);
        widgets::menu(&more, TERMINAL_MENU_W, true, |ui| self.terminal_menu(ui, world, p, events));
        rect
    }

    /// Where to open a terminal in a project with several repositories: its whole folder,
    /// one of them, or a coding agent in each.
    fn repos_menu(&mut self, ui: &mut Ui, world: &World, p: &Project, repos: &[RepoKey], events: &mut Vec<Event>) {
        widgets::menu_title(ui, t().new_terminal_in, 7.0, 3.0);
        // The project's own repository has its row below.
        let whole = world.roots.get(&p.id).is_none_or(|(_, git)| !git);
        if whole && widgets::menu_row(ui, Some(Icon::Folder), t().whole_folder).on_hover_text(t().whole_folder_hint).clicked() {
            events.push(Event::NewCardIn { repo: p.id.clone(), command: None });
            ui.close();
        }
        egui::ScrollArea::vertical().id_salt("terminal-repos").max_height(6.0 * CONTROL_H).show(ui, |ui| {
            for repo in repos {
                let row = ui.push_id(repo, |ui| widgets::menu_row(ui, Some(Icon::Branch), &menu_name(&world.repo_name(repo)))).inner;
                if row.on_hover_text(widgets::visible_text(world.folder_of(repo).unwrap_or_default())).clicked() {
                    events.push(Event::NewCardIn { repo: repo.clone(), command: None });
                    ui.close();
                }
            }
        });
        if (2..=MAX_AGENTS).contains(&repos.len()) && widgets::menu_row(ui, Some(Icon::Layout), t().agent_per_repo).on_hover_text(t().agent_per_repo_hint).clicked() {
            events.extend(repos.iter().map(|repo| Event::NewCardIn { repo: repo.clone(), command: Some(AGENT_COMMAND.into()) }));
            ui.close();
        }
    }

    /// The other ways to open a terminal: in a new worktree when the group's folder is in a git
    /// repository, or running one of the group's command templates; then their editor.
    fn terminal_menu(&mut self, ui: &mut Ui, world: &World, p: &Project, events: &mut Vec<Event>) {
        let repos = world.repos(&p.id);
        if !repos.is_empty() {
            self.repos_menu(ui, world, p, &repos, events);
            widgets::menu_rule(ui);
        }
        // A plain terminal placed as said, this time only.
        widgets::menu_title(ui, t().new_terminal_once, 7.0, 3.0);
        let spots = [
            (t().split_right_menu, Place::At(Spot::Beside(Side::Right))),
            (t().split_down_menu, Place::At(Spot::Beside(Side::Bottom))),
            (t().new_tab_menu, Place::At(Spot::Tab)),
            (t().choose_where_menu, Place::Ask),
        ];
        for (text, place) in spots {
            if widgets::menu_row(ui, None, text).clicked() {
                events.push(Event::NewCardAt(place));
                ui.close();
            }
        }
        let how = match world.settings.placement {
            Placement::Split => t().placement_split_short,
            Placement::Grid => t().placement_grid_short,
            Placement::Ask => t().placement_ask_short,
        };
        widgets::menu_title(ui, &(t().placement_default)(how), 3.0, 5.0);
        widgets::menu_rule(ui);
        if world.git_groups.contains(&p.id) && world.repos(&p.id).is_empty() && widgets::menu_row(ui, Some(Icon::Branch), t().terminal_in_worktree).on_hover_text(t().new_worktree_hint).clicked() {
            events.push(Event::NewWorktree(p.id.clone()));
            ui.close();
        }
        widgets::menu_title(ui, t().project_commands, 9.0, 5.0);
        if p.templates.is_empty() {
            Frame::new().inner_margin(Margin::symmetric(MENU_PAD as i8, 4)).show(ui, |ui| ui.label(RichText::new(t().no_templates).color(theme::TEXT_DIM)));
        }
        let room = (ui.ctx().content_rect().height() - 220.0).max(2.0 * CONTROL_H);
        egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room).show(ui, |ui| {
            for tpl in &p.templates {
                let hover = RichText::new(format!("{}\n\n{}", tpl.name, tpl.command)).monospace();
                if widgets::menu_row(ui, None, &menu_name(&tpl.name)).on_hover_text(hover).clicked() {
                    events.push(Event::NewCard { project: Some(p.id.clone()), command: Some(tpl.command.clone()), setup: None, cwd: None });
                    ui.close();
                }
            }
        });
        widgets::menu_rule(ui);
        if widgets::menu_row(ui, None, t().edit_templates).clicked() {
            self.edit_templates(p);
            ui.close();
        }
    }
}

/// The new name typed, unless it is empty.
fn rename_event(editing: Editing) -> Option<Event> {
    let name = editing.text.trim().to_string();
    (!name.is_empty()).then_some(Event::RenameProject(editing.id, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted() -> Wanted {
        Wanted { name: 300.0, typing: false, branch: Some([240.0, 90.0, 62.0]), folder: 250.0, terminal: 56.0, layout: [92.0, 38.0], full_screen: None, usage: None, repos: None }
    }

    const LINKS: [f32; 3] = [66.0, 180.0, 320.0];

    fn links(n: usize) -> f32 {
        LINKS[n]
    }

    fn split(room: f32) -> usize {
        LINKS.iter().rposition(|w| *w <= room).unwrap_or(0)
    }

    /// The room the parts take.
    fn used(w: &Wanted, f: &Fit) -> f32 {
        let branch = w.branch.map_or(0.0, |b| f.branch + if f.others { b[1] } else { 0.0 } + b[2] + GAP);
        let full_screen = w.full_screen.zip(f.full_screen).map_or(0.0, |(w, f)| w.width(&f));
        f.name
            + MENU_GAP
            + MORE_W
            + GAP
            + branch
            + w.repos.as_ref().zip(f.repos).map_or(0.0, |(w, f)| w.width(f))
            + f.folder.map_or(0.0, |t| folder_width(t) + GAP)
            + w.usage.zip(f.usage).map_or(0.0, |(u, full)| (if full { u[0] } else { u[1] }) + GAP)
            + links(f.chips)
            + full_screen
            + GAP
            + layout_width(w, f.layout.then_some(f.layout_text))
            + terminal_width(w.terminal, f.terminal_text, true)
    }

    #[test]
    fn the_parts_give_way_in_order_and_always_fit() {
        let w = wanted();
        let full = fit(5000.0, &w, split, links);
        assert_eq!(
            full,
            Fit {
                name: 300.0,
                alone: false,
                branch: 240.0,
                others: true,
                folder: Some(250.0),
                chips: 2,
                terminal_text: true,
                layout_text: true,
                layout: true,
                full_screen: None,
                usage: None,
                repos: None
            }
        );
        let mut last = full.clone();
        let mut gone: Vec<&str> = Vec::new();
        for room in (300..5000).rev() {
            let f = fit(room as f32, &w, split, links);
            assert!(used(&w, &f) <= room as f32 + 0.01, "{room}: {f:?}");
            for (what, hit) in [
                ("folder", f.folder < last.folder && last.folder == full.folder),
                ("branch", f.branch < last.branch && last.branch == full.branch),
                ("links", f.chips < last.chips && last.chips == full.chips),
                ("layout", f.layout_text != last.layout_text),
                ("terminal", f.terminal_text != last.terminal_text),
                ("others", f.others != last.others),
                ("name", f.name < last.name && last.name == full.name),
                ("layout button", !f.layout),
            ] {
                if hit && !gone.contains(&what) {
                    gone.push(what);
                }
            }
            last = f;
        }
        assert_eq!(gone, ["folder", "branch", "layout", "links", "terminal", "others", "name", "layout button"]);
        assert!(last.name >= NAME_MIN && last.chips == 0, "{last:?}");
    }

    #[test]
    fn the_repository_shown_always_has_its_button() {
        assert_eq!(repos_shown(4, None, 2), [0, 1]);
        assert_eq!(repos_shown(4, Some(1), 2), [0, 1]);
        assert_eq!(repos_shown(4, Some(3), 2), [0, 3]);
        assert_eq!(repos_shown(4, Some(3), 1), [3]);
        assert!(repos_shown(4, Some(3), 0).is_empty());
        assert_eq!(repos_shown(2, Some(9), 5), [0, 1]);
    }

    #[test]
    fn the_repositories_lose_their_branches_then_go_to_their_menu() {
        // The one shown is the widest, and comes last: its room counts as soon as it takes a place.
        let repos = ReposWanted { buttons: vec![[220.0, 130.0], [220.0, 130.0], [300.0, 210.0]], more: 90.0, kept: Some(2) };
        let w = Wanted { branch: None, repos: Some(repos), ..wanted() };
        let mut last = fit(5000.0, &w, split, links).repos.unwrap();
        assert_eq!(last, ReposFit { shown: 3, branches: true });
        let mut seen = vec![last];
        // The narrowest window leaves the header 560 points or so.
        for room in (400..5000).rev() {
            let f = fit(room as f32, &w, split, links);
            assert!(used(&w, &f) <= room as f32 + 0.01, "{room}: {f:?}");
            if f.repos.unwrap() != last {
                last = f.repos.unwrap();
                seen.push(last);
            }
        }
        assert_eq!(seen.iter().map(|r| (r.shown, r.branches)).collect::<Vec<_>>(), [(3, true), (3, false), (2, false), (1, false), (0, false)]);
    }

    #[test]
    fn the_usage_keeps_its_cost_then_goes_before_the_folder_keeps_its_icon() {
        let w = Wanted { usage: Some([180.0, 70.0]), ..wanted() };
        let full = fit(5000.0, &w, split, links);
        assert_eq!((full.usage, full.folder), (Some(true), Some(250.0)));
        let mut seen = Vec::new();
        for room in (300..5000).rev() {
            let f = fit(room as f32, &w, split, links);
            assert!(used(&w, &f) <= room as f32 + 0.01, "{room}: {f:?}");
            let state = (f.usage, f.folder == Some(250.0), f.folder.is_some_and(|t| t > 0.0));
            if seen.last() != Some(&state) {
                seen.push(state);
            }
        }
        // Whole, then its cost alone while the folder is whole, then the folder shrinks, then the
        // usage goes before the folder keeps its icon alone.
        assert_eq!(seen[..4], [(Some(true), true, true), (Some(false), true, true), (Some(false), false, true), (None, false, true)]);
        assert!(seen.iter().skip(4).all(|s| s.0.is_none()), "it never comes back: {seen:?}");
    }

    #[test]
    fn without_git_there_is_no_room_kept_for_a_branch() {
        let w = Wanted { branch: None, ..wanted() };
        let f = fit(5000.0, &w, |_| 0, links);
        assert_eq!((f.branch, f.others), (0.0, false));
        assert!(used(&w, &f) < used(&wanted(), &fit(5000.0, &wanted(), |_| 0, links)));
    }

    #[test]
    fn a_name_being_typed_keeps_a_usable_field() {
        let w = Wanted { name: FIELD_W, typing: true, ..wanted() };
        for room in 322..2000 {
            let f = fit(room as f32, &w, split, links);
            assert!(f.name >= FIELD_MIN, "{room}: {f:?}");
            assert!(f.alone || used(&w, &f) <= room as f32 + 0.01, "{room}: {f:?}");
        }
        assert!(fit(322.0, &w, split, links).alone && !fit(900.0, &w, split, links).alone);
    }

    #[test]
    fn the_full_screen_part_gives_way_in_its_turn_and_its_button_stays() {
        let fs = FullScreenWanted { label: 180.0, label_min: 110.0, button: 140.0, hint: 90.0 };
        let w = Wanted { full_screen: Some(fs), ..wanted() };
        let full = fit(5000.0, &w, split, links);
        assert_eq!(full.full_screen, Some(FullScreenFit { label: Some(180.0), hint: true }));
        let mut last = full.clone();
        let mut gone: Vec<&str> = Vec::new();
        for room in (480..5000).rev() {
            let f = fit(room as f32, &w, split, links);
            assert!(used(&w, &f) <= room as f32 + 0.01, "{room}: {f:?}");
            let (now, before) = (f.full_screen.expect("the button stays"), last.full_screen.unwrap());
            assert!(now.label.unwrap_or(0.0) <= before.label.unwrap_or(0.0) && now.hint <= before.hint, "{room}: nothing comes back");
            for (what, hit) in [
                ("hint", !now.hint && before.hint),
                ("folder", f.folder < last.folder && last.folder == full.folder),
                ("label", now.label < Some(180.0) && before.label == Some(180.0)),
                ("branch", f.branch < last.branch && last.branch == full.branch),
                ("layout", f.layout_text != last.layout_text),
                ("name", f.name < last.name && last.name == full.name),
                ("label gone", now.label.is_none() && before.label.is_some()),
            ] {
                if hit && !gone.contains(&what) {
                    gone.push(what);
                }
            }
            last = f;
        }
        assert_eq!(gone, ["hint", "folder", "label", "branch", "layout", "name", "label gone"]);
        assert!(fit(5000.0, &wanted(), split, links).full_screen.is_none(), "no part without a terminal full screen");
        // The name typed in a narrow header: the button stays, next to the field.
        let typing = Wanted { name: FIELD_W, typing: true, ..w };
        let f = fit(500.0, &typing, split, links);
        assert!(f.alone && f.full_screen == Some(FullScreenFit { label: None, hint: false }), "{f:?}");
        assert!(f.name + GAP + fs.button + GAP + layout_width(&typing, f.layout.then_some(f.layout_text)) + terminal_width(typing.terminal, f.terminal_text, true) <= 500.0 + 0.01, "{f:?}");
    }
}
