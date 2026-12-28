//! The rail on the left of the window: every project in its saved order (so Ctrl+Shift+1 to 9 never
//! move), the open one with its terminals, what each has going on, and a footer. A list chip keeps
//! only the projects with an agent at work or waiting, or with changes. Above them, the "Your turn"
//! queue, drawn by its own slice (`App::rail_ui` sets the order).
//!
//! Collapsed, it keeps the queue's count and one square per project where something waits, plus the
//! open one. A window
//! too narrow shows it collapsed whatever was chosen, without changing the choice; it can still be
//! expanded there, until it is collapsed again or the window gets wide enough.

use egui::{Align, Button, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Margin, Panel, Pos2, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use protocol::TermStatus;
use protocol::coding_agent::is_coding_agent;

use super::{drop_index, is_sorted_by_name};
use crate::shell::event::{Event, alert};
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::repo;
use crate::shell::theme;
use crate::shell::widgets;
pub use crate::shell::widgets::{line, row_background, text_at};
use crate::shell::world::{Card, Project, ProjectId, World, unix_now};

/// Width of the rail, and once collapsed.
pub const WIDTH: f32 = 288.0;
pub const COLLAPSED_WIDTH: f32 = 56.0;
/// Below this window width, the rail shows collapsed.
const NARROW_WINDOW: f32 = 1000.0;

/// Heights of a project's row and of a terminal's under it.
const ROW_H: f32 = 27.0;
const CARD_ROW_H: f32 = 25.0;
/// Around the rows, then inside one.
pub const SIDE: f32 = 10.0;
pub const ROW_PAD: f32 = 8.0;
const FOOTER_H: f32 = 44.0;
/// Side of an icon of the rail, of a mark in a project's row, of a terminal's status.
pub const ICON: f32 = 16.0;
const MARK: f32 = 9.0;
const CARD_MARK: f32 = 8.0;
/// Side of a square in the collapsed rail.
pub const SQUARE: f32 = 38.0;
/// Gap between the items of the collapsed rail.
const GAP: f32 = 8.0;
/// How far the waiting dot of a square sticks out of it.
const DOT_OUT: f32 = 4.0;
/// A dragged row this close to an end of the list scrolls it, this fast (points per second).
const EDGE: f32 = 24.0;
const EDGE_SPEED: f32 = 500.0;

/// Files modified more recently than this: the project is "writing".
const WRITING_SECS: u64 = 30;

/// Which projects the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RailList {
    #[default]
    All,
    /// With a coding agent waiting or at work.
    Agents,
    /// With changes in their linked folder.
    Modified,
}

impl RailList {
    pub const ALL: [RailList; 3] = [RailList::All, RailList::Agents, RailList::Modified];

    fn holds(self, world: &World, p: &Project) -> bool {
        match self {
            RailList::All => true,
            RailList::Agents => world.members(&p.id).any(agent_active),
            RailList::Modified => p.cwd.is_some() && world.change_counts.get(&p.id).is_some_and(|&n| n > 0),
        }
    }
}

/// A coding agent works or waits in this terminal (a wait already looked at included).
pub fn agent_active(card: &Card) -> bool {
    let Some(info) = card.info.as_ref() else { return false };
    let agent = info.agent_session_id.is_some() || info.command.as_deref().is_some_and(is_coding_agent);
    agent && (matches!(card.status(), Some(TermStatus::WaitingInput | TermStatus::Running)) || card.wait_seen())
}

fn waits(world: &World, p: &Project) -> bool {
    world.members(&p.id).any(|c| c.status() == Some(TermStatus::WaitingInput))
}

/// The projects of `list`, in their saved order (indexes into `world.projects`).
pub fn listed(world: &World, list: RailList) -> Vec<usize> {
    (0..world.projects.len()).filter(|&i| list.holds(world, &world.projects[i])).collect()
}

/// The projects the collapsed rail keeps: the open one, and those with something to look at (a
/// question, an alert not looked at yet).
pub fn collapsed_groups(world: &World) -> Vec<usize> {
    let calls = |p: &Project| waits(world, p) || world.members(&p.id).any(rings);
    (0..world.projects.len()).filter(|&i| world.space.as_ref() == Some(&world.projects[i].id) || calls(&world.projects[i])).collect()
}

/// Whether the rail shows collapsed: as chosen (`saved`), always in a narrow window.
pub fn shown_collapsed(saved: bool, window_width: f32) -> bool {
    saved || window_width < NARROW_WINDOW
}

/// Where a row dropped at place `at` of the list `listed` goes among all the `total` projects.
fn drop_target(listed: &[usize], at: usize, total: usize) -> usize {
    listed.get(at).copied().unwrap_or_else(|| listed.last().map_or(total, |last| last + 1))
}

/// What a project's row says besides its name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// A terminal waits for an answer.
    waiting: bool,
    running: bool,
    /// A terminal of another project has an alert not looked at yet that the "Your turn" queue does
    /// not list: a long command finished.
    calling: bool,
    /// Files just modified in another project's folder.
    writing: bool,
}

pub fn marks(world: &World, p: &Project, now: u64) -> Marks {
    let open = world.space.as_ref() == Some(&p.id);
    let mut m = Marks { writing: !open && world.file_activity.get(&p.id).is_some_and(|&t| now.saturating_sub(t) < WRITING_SECS), ..Marks::default() };
    for c in world.members(&p.id) {
        let status = c.status();
        m.waiting |= status == Some(TermStatus::WaitingInput);
        m.running |= status == Some(TermStatus::Running);
        m.calling |= !open && rings(c);
    }
    m
}

/// The terminal has an alert not looked at yet that the "Your turn" queue does not list (it lists
/// those of a status that calls for the user: a question, a failure, an end).
fn rings(card: &Card) -> bool {
    card.attention && card.status().and_then(alert).is_none()
}

impl Marks {
    /// The one disc of a row: waiting before running.
    fn disc(self) -> Option<TermStatus> {
        if self.waiting { Some(TermStatus::WaitingInput) } else { self.running.then_some(TermStatus::Running) }
    }

    /// What the marks say, in words.
    fn words(self) -> Vec<&'static str> {
        [self.disc().map(|s| t().status(s)), self.writing.then_some(t().project_writing), self.calling.then_some(t().project_calling)].into_iter().flatten().collect()
    }
}

/// The accessibility name of a project's row: what it opens, then what its marks say.
fn row_name(name: &str, marks: Marks) -> String {
    std::iter::once((t().open_project_a11y)(name)).chain(marks.words().into_iter().map(String::from)).collect::<Vec<_>>().join(", ")
}

/// What a row or a square says on hover: the whole name, its marks, then what can be done.
fn row_hint(name: &str, marks: Marks, n: usize, drag: bool) -> String {
    let what = std::iter::once(name).chain(marks.words()).collect::<Vec<_>>().join(" · ");
    let key = if n < 9 { (t().open_project_shortcut)(n + 1) } else { t().open_project.to_string() };
    let gestures = if drag { t().project_row_gestures } else { t().project_square_gestures };
    format!("{what}\n{key} · {gestures}")
}

/// A button of the rail without a background until it is hovered: an icon, and its text when
/// `show_text`. `label` is its accessibility name.
pub fn button(ui: &mut Ui, icon: Icon, label: &str, show_text: bool, size: Vec2) -> Response {
    let icon = icons::atom(icon, ICON, Some(theme::TEXT_DIM));
    let button = if show_text { Button::new((icon, RichText::new(label).color(theme::TEXT_DIM))).gap(7.0) } else { Button::new(icon) };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(if show_text { 11.0 } else { 0.0 }, 0.0);
        widgets::named(ui.add(button.frame_when_inactive(false).min_size(size)), label)
    })
    .inner
}

/// The rail's panel. Draw it before any other one: it takes the whole height.
pub fn panel(collapsed: bool) -> Panel {
    let width = if collapsed { COLLAPSED_WIDTH } else { WIDTH };
    Panel::left("rail").resizable(false).exact_size(width).frame(Frame::new().fill(theme::SURFACE))
}

/// First row of the rail: the way to the palette (`go_to`, in the width left), then the button that
/// collapses the rail.
pub fn head(ui: &mut Ui, go_to: impl FnOnce(&mut Ui), events: &mut Vec<Event>) {
    Frame::new().inner_margin(Margin::same(SIDE as i8)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), egui::Layout::right_to_left(Align::Center), |ui| {
            toggle(ui, t().collapse_rail, events);
            go_to(ui);
        });
    });
}

/// The button that collapses or expands the rail.
fn toggle(ui: &mut Ui, label: &str, events: &mut Vec<Event>) {
    if button(ui, Icon::Rail, label, false, vec2(32.0, 34.0)).on_hover_text(label).clicked() {
        events.push(Event::ToggleRail);
    }
}

/// Last row of the rail: "+ Project", then what `rest` adds from the right.
pub fn footer(ui: &mut Ui, rest: impl FnOnce(&mut Ui), events: &mut Vec<Event>) {
    let frame = Frame::new().fill(theme::SURFACE).inner_margin(Margin::symmetric(ROW_PAD as i8, 0));
    Panel::bottom("rail-footer").resizable(false).exact_size(FOOTER_H).frame(frame).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal_centered(|ui| {
            if button(ui, Icon::Plus, t().new_project_button, true, vec2(0.0, 32.0)).on_hover_text(t().new_project_hint).clicked() {
                events.push(Event::NewProject);
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), rest);
        });
    });
}

/// A row of the rail above its footer (and above the rows added before it), drawn by `add`.
pub fn above_footer(ui: &mut Ui, id: &'static str, add: impl FnOnce(&mut Ui)) {
    let frame = Frame::new().fill(theme::SURFACE).inner_margin(Margin { left: SIDE as i8, right: SIDE as i8, top: 6, bottom: 6 });
    Panel::bottom(id).resizable(false).show_separator_line(false).frame(frame).show(ui, add);
}

/// The group menu, drawn by the slice that owns it.
pub type GroupMenu<'a> = &'a mut dyn FnMut(&mut Ui, &Project, &mut Vec<Event>);

/// Right-click on a project: its menu, then the entry that sorts them all.
fn project_menu(resp: &Response, world: &World, p: &Project, menu: GroupMenu<'_>, events: &mut Vec<Event>) {
    resp.context_menu(|ui| {
        menu(ui, p, events);
        ui.separator();
        if ui.add_enabled(!is_sorted_by_name(&world.projects), Button::new(t().sort_projects)).clicked() {
            events.push(Event::SortProjects);
            ui.close();
        }
    });
}

/// Opens the project (or frames it again). The second click of a double-click does nothing: opening
/// a project moves the rows below it, another one may be under the pointer by then. On the open one,
/// with a repository picked: its whole folder again (but the click that leaves the activity view only
/// does that).
fn open_on_click(ui: &Ui, resp: &Response, world: &World, p: &Project, events: &mut Vec<Event>) {
    let again = ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary) || i.pointer.button_triple_clicked(egui::PointerButton::Primary));
    if resp.clicked() && !again {
        if world.space.as_ref() == Some(&p.id) && !world.activity_open && world.active_repo(&p.id).is_some() {
            events.push(Event::PickRepo(p.id.clone()));
        }
        events.push(Event::EnterSpace(p.id.clone()));
    }
}

#[derive(Default)]
pub struct Rail {
    list: RailList,
    /// The window is too narrow for the expanded rail (last frame).
    narrow: bool,
    /// Expanded by hand in a narrow window (never saved).
    expanded_narrow: bool,
    /// It shows collapsed (last frame).
    shows_collapsed: bool,
    /// The open project and the list when that project was last scrolled into view.
    revealed: Option<(Option<ProjectId>, RailList)>,
    /// The same for its square in the collapsed rail.
    revealed_square: Option<Option<ProjectId>>,
}

impl Rail {
    /// Whether the rail shows collapsed this frame, in a window this wide.
    pub fn collapsed(&mut self, world: &World, window_width: f32) -> bool {
        self.narrow = window_width < NARROW_WINDOW;
        self.expanded_narrow &= self.narrow;
        self.shows_collapsed = shown_collapsed(world.rail_collapsed, window_width) && !self.expanded_narrow;
        self.shows_collapsed
    }

    /// Shows or hides the list of the "Your turn" queue (saved). From the collapsed rail, where no
    /// list shows, always shows it.
    pub fn toggle_queue(&mut self, world: &mut World) {
        let hidden = !self.shows_collapsed && !world.queue_hidden;
        if self.shows_collapsed {
            self.toggle(world);
        }
        if world.queue_hidden != hidden {
            world.queue_hidden = hidden;
            world.touch();
        }
    }

    /// Collapses or expands the rail. The choice is saved, except in a narrow window: there, it only
    /// lasts while the window stays narrow.
    pub fn toggle(&mut self, world: &mut World) {
        if self.narrow {
            self.expanded_narrow = !self.expanded_narrow;
        } else {
            world.rail_collapsed = !world.rail_collapsed;
            world.touch();
        }
        // Until the next frame: two toggles before it undo each other.
        self.shows_collapsed = !self.shows_collapsed;
    }

    /// The list chips, then the projects, in the room left.
    pub fn list_ui(&mut self, ui: &mut Ui, world: &World, menu: GroupMenu<'_>, events: &mut Vec<Event>) {
        if world.projects.is_empty() {
            ui.add_space(4.0);
            self.note(ui, t().no_projects);
            return;
        }
        self.lists_ui(ui, world);
        let rows = listed(world, self.list);
        if rows.is_empty() {
            self.note(ui, if self.list == RailList::Agents { t().no_agent_projects } else { t().no_modified_projects });
        }
        let now = unix_now();
        if world.file_activity.values().any(|&t| now.saturating_sub(t) < WRITING_SECS) {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
        }
        let state = (world.space.clone(), self.list);
        let reveal = self.revealed.as_ref() != Some(&state);
        self.revealed = Some(state);
        self.revealed_square = None;
        ScrollArea::vertical().id_salt("rail-projects").auto_shrink(false).show(ui, |ui| {
            Frame::new().inner_margin(Margin { left: SIDE as i8, right: SIDE as i8, top: 0, bottom: SIDE as i8 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let mut rects = Vec::with_capacity(rows.len());
                // The bottom of each row's block: the open project's terminals are part of it.
                let mut bottoms = Vec::with_capacity(rows.len());
                let mut dragged = None;
                for (k, &n) in rows.iter().enumerate() {
                    let p = &world.projects[n];
                    let open = world.space.as_ref() == Some(&p.id);
                    let resp = project_row(ui, p, n, open, marks(world, p, now));
                    if resp.dragged() || resp.drag_stopped() {
                        dragged = Some((k, resp.drag_stopped()));
                    }
                    open_on_click(ui, &resp, world, p, events);
                    project_menu(&resp, world, p, &mut *menu, events);
                    rects.push(resp.rect);
                    let mut block = resp.rect;
                    if open {
                        for c in world.members(&p.id) {
                            block = block.union(card_row(ui, c, &world.told_apart(c), events));
                        }
                        for key in world.repos(&p.id) {
                            block = block.union(repo_row(ui, world, &key, events));
                        }
                        if reveal {
                            // Its terminals too, when they all fit.
                            let all = block.height() <= ui.clip_rect().height();
                            ui.scroll_to_rect(if all { block } else { resp.rect }, (!all).then_some(Align::Min));
                        }
                    }
                    bottoms.push(block.max.y);
                }
                if let Some((k, released)) = dragged {
                    drag_ui(ui, world, &rows, (&rects, &bottoms), k, released, events);
                }
            });
        });
    }

    /// The chips that choose which projects are listed, each with its count.
    fn lists_ui(&mut self, ui: &mut Ui, world: &World) {
        Frame::new().inner_margin(Margin { left: SIDE as i8, right: SIDE as i8, top: 8, bottom: 4 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding = vec2(ROW_PAD, 0.0);
            ui.horizontal(|ui| {
                for list in RailList::ALL {
                    let (label, hint) = match list {
                        RailList::All => (t().rail_all, t().rail_all_hint),
                        RailList::Agents => (t().rail_agents, t().rail_agents_hint),
                        RailList::Modified => (t().rail_modified, t().rail_modified_hint),
                    };
                    let on = self.list == list;
                    let (color, fill) = if on { (theme::TEXT, theme::SURFACE_HI) } else { (theme::TEXT_DIM, Color32::TRANSPARENT) };
                    let text = widgets::strong(label(listed(world, list).len()), 13.0).color(color);
                    if ui.add(Button::selectable(on, text).fill(fill).min_size(vec2(0.0, 26.0))).on_hover_text(hint).clicked() {
                        self.list = list;
                    }
                }
            });
        });
    }

    /// A dimmed line in place of the rows.
    fn note(&self, ui: &mut Ui, text: &str) {
        Frame::new().inner_margin(Margin::symmetric((SIDE + ROW_PAD) as i8, 4)).show(ui, |ui| ui.label(RichText::new(text).size(13.0).color(theme::TEXT_DIM)));
    }

    /// The collapsed rail: expand, the palette and the queue's count (`top`), then the squares and
    /// how many projects they leave out.
    pub fn collapsed_ui(&mut self, ui: &mut Ui, world: &World, top: impl FnOnce(&mut Ui, &mut Vec<Event>), menu: GroupMenu<'_>, events: &mut Vec<Event>) {
        // Expanded again: the open project comes into view.
        self.revealed = None;
        let reveal = self.revealed_square.as_ref() != Some(&world.space);
        self.revealed_square = Some(world.space.clone());
        ui.spacing_mut().item_spacing.y = GAP;
        ui.vertical_centered(|ui| {
            ui.add_space(SIDE);
            toggle(ui, t().expand_rail, events);
            top(ui, events);
            let shown = collapsed_groups(world);
            if world.projects.is_empty() {
                if button(ui, Icon::Plus, t().new_project_button, false, vec2(SQUARE, 34.0)).on_hover_text(t().new_project_hint).clicked() {
                    events.push(Event::NewProject);
                }
                return;
            }
            // The dot of the first square sticks out of it: the list starts a little above.
            ui.spacing_mut().item_spacing.y = GAP - DOT_OUT;
            let (rule, _) = ui.allocate_exact_size(vec2(24.0, 1.0), Sense::hover());
            ui.painter().rect_filled(rule, CornerRadius::ZERO, theme::LINE);
            let others = world.projects.len() - shown.len();
            ui.spacing_mut().item_spacing.y = GAP;
            // "+N" and the new project button stay under the squares.
            let room = ui.available_height() - (34.0 + GAP) * if others > 0 { 2.0 } else { 1.0 };
            let now = unix_now();
            ScrollArea::vertical().id_salt("rail-squares").max_height(room).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = GAP;
                    ui.add_space(DOT_OUT);
                    for n in shown {
                        let p = &world.projects[n];
                        let open = world.space.as_ref() == Some(&p.id);
                        let mut marks = marks(world, p, now);
                        // Its terminals have no row of their own here to ring on.
                        marks.calling |= open && world.members(&p.id).any(rings);
                        let resp = square(ui, p, n, open, marks);
                        if open && reveal {
                            resp.scroll_to_me(None);
                        }
                        open_on_click(ui, &resp, world, p, events);
                        project_menu(&resp, world, p, &mut *menu, events);
                    }
                });
            });
            if others > 0 {
                let text = RichText::new(format!("+{others}")).color(theme::TEXT_DIM);
                let more = ui.add(Button::new(text).frame_when_inactive(false).min_size(vec2(SQUARE, 34.0)));
                if widgets::named(more, &(t().hidden_projects_a11y)(others)).on_hover_text(t().expand_rail).clicked() {
                    events.push(Event::ToggleRail);
                }
            }
            if button(ui, Icon::Plus, t().new_project_button, false, vec2(SQUARE, 34.0)).on_hover_text(t().new_project_hint).clicked() {
                events.push(Event::NewProject);
            }
        });
    }
}

/// A project's row: its color, its name, its marks, then the digit that opens it.
fn project_row(ui: &mut Ui, p: &Project, n: usize, open: bool, marks: Marks) -> Response {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW_H));
    // Id from the project: a drag survives the rows moving.
    let resp = ui.interact(rect, Id::unique(("rail-project", &p.id)), Sense::click_and_drag());
    let resp = widgets::named(resp, &row_name(&p.name, marks));
    if ui.is_rect_visible(rect) {
        row_background(ui, &resp, rect, open);
        let y = rect.center().y;
        widgets::project_mark(ui.painter(), pos2(rect.min.x + ROW_PAD + 5.0, y), theme::rgb(p.color));
        // From the right: the digit, the status disc, the bell, the pencil.
        let mut right = rect.max.x - ROW_PAD - MARK;
        if n < 9 {
            text_at(ui, right, y, line(ui, &(n + 1).to_string(), FontId::proportional(12.0), theme::TEXT_DIM, 2.0 * MARK));
        }
        if let Some(status) = marks.disc() {
            right -= SIDE + MARK;
            widgets::status_mark(ui.painter(), pos2(right + MARK / 2.0, y), MARK, Some(status));
        }
        for (on, icon, color) in [(marks.calling, Icon::Bell, theme::WARNING), (marks.writing, Icon::Edit, theme::TEXT_DIM)] {
            if on {
                right -= ROW_PAD + widgets::ICON;
                icons::paint(ui.painter(), Rect::from_center_size(pos2(right + widgets::ICON / 2.0, y), Vec2::splat(widgets::ICON)), icon, color);
            }
        }
        let x = rect.min.x + 28.0;
        let font = if open { FontId::new(14.0, fonts::strong()) } else { FontId::proportional(14.0) };
        text_at(ui, x, y, line(ui, &p.name, font, theme::TEXT, right - SIDE - x));
    }
    if resp.dragged() { resp } else { resp.on_hover_text(row_hint(&p.name, marks, n, true)) }
}

/// The title of a terminal's row keeps at least this much room: its calm word gives way first.
const TITLE_MIN_W: f32 = 72.0;

/// The word a terminal's row shows beside its title: only a coding agent's calm states, a turn over
/// already looked at ("agent ready") and background work ("in background"). The other statuses say
/// enough by their mark (and the queue lists what waits).
fn calm_word(card: &Card) -> Option<&'static str> {
    (card.wait_seen() || card.in_background()).then(|| card.status_word()).flatten()
}

/// A repository of the open project, under its terminals: its name and its uncommitted files. A click
/// picks it: they show, and new terminals open there.
fn repo_row(ui: &mut Ui, world: &World, key: &str, events: &mut Vec<Event>) -> Rect {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), CARD_ROW_H));
    let resp = ui.interact(rect, Id::unique(("rail-repo", key)), Sense::click());
    let (name, n) = (world.repo_name(key), world.change_counts.get(key).copied().unwrap_or_default());
    let working = world.repo_work.contains_key(key).then_some(t().repo_working);
    let picked = world.active_repo(repo::project_of(key)).is_some_and(|k| k == key);
    let label = std::iter::once((t().rail_repo_a11y)(&name, n)).chain(working.map(String::from)).chain(picked.then(|| t().repo_picked.to_string())).collect::<Vec<_>>().join(", ");
    let resp = widgets::named(resp, &label);
    if ui.is_rect_visible(rect) {
        row_background(ui, &resp, rect, picked);
        let y = rect.center().y;
        let mut right = rect.max.x - ROW_PAD;
        if n > 0 {
            let count = line(ui, &format!("±{n}"), FontId::proportional(12.0), theme::TEXT_DIM, f32::INFINITY);
            right -= count.size().x;
            text_at(ui, right, y, count);
            right -= ROW_PAD;
        }
        if world.repo_work.contains_key(key) {
            right -= MARK;
            widgets::status_mark(ui.painter(), pos2(right + MARK / 2.0, y), MARK, Some(TermStatus::Running));
            right -= ROW_PAD;
        }
        let x = rect.min.x + 28.0 - 3.0;
        widgets::icon_at(ui, x, y, widgets::ICON, Icon::Branch, theme::TEXT_DIM);
        let x = x + widgets::ICON + 6.0;
        text_at(ui, x, y, line(ui, &name, FontId::proportional(14.0), if picked { theme::TEXT } else { theme::TEXT_DIM }, right - x));
    }
    let resp = resp.on_hover_text(format!("{}\n{}", widgets::visible_text(world.folder_of(key).unwrap_or_default()), t().pick_repo_hint));
    if resp.clicked() {
        events.extend([Event::ViewWorktree(key.to_string(), None), Event::PickRepo(key.to_string())]);
    }
    rect
}

/// A terminal of the open project: its status and its `title`; a click goes to it. Returns its
/// rect.
fn card_row(ui: &mut Ui, c: &Card, title: &str, events: &mut Vec<Event>) -> Rect {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), CARD_ROW_H));
    let resp = ui.interact(rect, Id::unique(("rail-card", &c.id)), Sense::click());
    let words: Vec<&str> = c.status_word().into_iter().chain(rings(c).then_some(t().project_calling)).collect();
    let name = std::iter::once((t().rail_terminal_a11y)(title)).chain(words.iter().map(|w| w.to_string())).collect::<Vec<_>>().join(", ");
    let resp = widgets::named(resp, &name);
    if ui.is_rect_visible(rect) {
        row_background(ui, &resp, rect, false);
        let y = rect.center().y;
        let mut right = rect.max.x - ROW_PAD;
        if rings(c) {
            right -= widgets::ICON;
            icons::paint(ui.painter(), Rect::from_center_size(pos2(right + widgets::ICON / 2.0, y), Vec2::splat(widgets::ICON)), Icon::Bell, theme::WARNING);
            right -= ROW_PAD;
        }
        // Half a point down: the edges of the mark fall between pixels.
        widgets::status_mark(ui.painter(), pos2(rect.min.x + 28.0 + CARD_MARK / 2.0, y + 0.5), CARD_MARK, c.status());
        let x = rect.min.x + 28.0 + CARD_MARK + 9.0;
        // A coding agent's calm state has its word, where the title keeps room enough: its mark
        // alone would say no more than an idle shell's (or a command's).
        if let Some(word) = calm_word(c) {
            let font = FontId::proportional(12.0);
            let width = widgets::text_width(ui, word, &font).ceil();
            if right - width - ROW_PAD - x >= TITLE_MIN_W {
                right -= width;
                text_at(ui, right, y, line(ui, word, font, theme::TEXT_DIM, width + 1.0));
                right -= ROW_PAD;
            }
        }
        text_at(ui, x, y, line(ui, title, FontId::proportional(14.0), theme::TEXT_DIM, right - x));
    }
    let hint = std::iter::once(title).chain(words).collect::<Vec<_>>().join(" · ");
    let resp = resp.on_hover_text(format!("{hint}\n{}", t().go_to_terminal));
    if resp.clicked() {
        // Reached with Tab and Enter: the keyboard goes to the terminal, not to the row.
        resp.surrender_focus();
        events.push(Event::GoToCard(c.id.clone()));
    }
    rect
}

/// A project in the collapsed rail: its place in the list over its color, ringed when open, with a
/// dot when something waits in it, a bell for an alert not looked at.
fn square(ui: &mut Ui, p: &Project, n: usize, open: bool, marks: Marks) -> Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(SQUARE), Sense::hover());
    let resp = ui.interact(rect, Id::unique(("rail-square", &p.id)), Sense::click());
    let resp = widgets::named(resp, &row_name(&p.name, marks));
    let painter = ui.painter();
    let corners = CornerRadius::same(theme::RADIUS);
    painter.rect_filled(rect, corners, if resp.hovered() { theme::LINE } else { theme::SURFACE_HI });
    let ring = if resp.has_focus() { Some(theme::FOCUS) } else { open.then_some(theme::TEXT) };
    if let Some(color) = ring {
        painter.rect_stroke(rect, corners, Stroke::new(2.0, color), StrokeKind::Inside);
    }
    let bar = Rect::from_min_max(pos2(rect.min.x + 9.0, rect.max.y - 9.0), pos2(rect.max.x - 9.0, rect.max.y - 6.0));
    painter.rect_filled(bar, CornerRadius::same(2), theme::rgb(p.color));
    let number = line(ui, &(n + 1).to_string(), FontId::new(14.0, fonts::strong()), theme::TEXT, SQUARE);
    painter.galley(rect.center() - number.size() / 2.0, number, theme::TEXT);
    let at = rect.right_top() + vec2(-4.5, 4.5);
    if marks.waiting {
        painter.circle_filled(at, 7.5, theme::SURFACE);
        widgets::status_mark(painter, at, 11.0, Some(TermStatus::WaitingInput));
    } else if marks.calling {
        painter.circle_filled(at, 8.5, theme::SURFACE);
        icons::paint(painter, Rect::from_center_size(at, Vec2::splat(13.0)), Icon::Bell, theme::WARNING);
    }
    resp.on_hover_text(row_hint(&p.name, marks, n, false))
}

/// While a row is dragged (`k`: its place in the list): highlights it and shows where it would land;
/// near an end of the list, scrolls. On release, moves the project.
fn drag_ui(ui: &Ui, world: &World, rows: &[usize], (rects, bottoms): (&[Rect], &[f32]), k: usize, released: bool, events: &mut Vec<Event>) {
    let Some(pointer) = ui.ctx().pointer_latest_pos() else { return };
    let centers: Vec<f32> = rects.iter().map(|r| r.center().y).collect();
    let at = drop_index(&centers, pointer.y);
    let project = &world.projects[rows[k]];
    let stays = at == k || at == k + 1;
    if released {
        if !stays {
            events.push(Event::MoveProject(project.id.clone(), drop_target(rows, at, world.projects.len())));
        }
        return;
    }
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    let color = theme::rgb(project.color);
    ui.painter().rect_filled(rects[k], CornerRadius::same(theme::RADIUS), color.gamma_multiply(0.25));
    if !stays {
        let y = rects.get(at).map_or_else(|| bottoms[bottoms.len() - 1], |r| r.min.y);
        ui.painter().hline(rects[k].x_range(), y, Stroke::new(2.0, color));
    }
    let view = ui.clip_rect();
    let step = edge_scroll(pointer, view) * EDGE_SPEED * ui.input(|i| i.stable_dt).min(0.1);
    if step != 0.0 {
        ui.scroll_with_delta_animation(vec2(0.0, step), egui::style::ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}

/// Which way a dragged row scrolls the list seen through `view`: 1 towards its start, -1 towards its
/// end, 0 away from both.
fn edge_scroll(pointer: Pos2, view: Rect) -> f32 {
    if pointer.y < view.min.y + EDGE {
        1.0
    } else if pointer.y > view.max.y - EDGE {
        -1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n::{self, Lang};
    use egui::Shape;
    use protocol::SessionInfo;

    /// Projects of these names, the first one open.
    fn world(names: &[&str]) -> World {
        let mut w = World::default();
        for name in names {
            w.new_project((*name).into());
            w.projects.last_mut().expect("just added").id = (*name).into();
        }
        w.space = names.first().map(|n| n.to_string());
        w
    }

    /// A terminal of `project` running `command`.
    fn card(w: &mut World, project: &str, command: Option<&str>, status: TermStatus) {
        let mut c = Card::new(None);
        c.project = Some(project.into());
        c.info = Some(SessionInfo {
            session: c.session(),
            status,
            command: command.map(String::from),
            cwd: None,
            last_exit: None,
            last_duration_secs: None,
            tail: vec![],
            agent_session_id: None,
            agent_transcript: None,
            last_prompt: None,
            waiting_for: None,
            background: false,
            message_to: None,
            agent_prompt_mark: None,
            agent_turn_mark: None,
            agent_prompt_head: None,
            agent_turn_head: None,
        });
        w.add_card(c);
    }

    fn marks_of(w: &World, n: usize) -> Marks {
        marks(w, &w.projects[n], 1000)
    }

    #[test]
    fn the_list_keeps_the_saved_order() {
        let mut w = world(&["web", "api", "db"]);
        card(&mut w, "db", Some("claude"), TermStatus::WaitingInput);
        assert_eq!(listed(&w, RailList::All), [0, 1, 2], "neither the name nor what waits moves a project");
        w.space = Some("db".into());
        assert_eq!(listed(&w, RailList::All), [0, 1, 2]);
        assert!(listed(&World::default(), RailList::All).is_empty());
    }

    #[test]
    fn agents_lists_groups_waiting_or_running_an_agent() {
        let mut w = world(&["waiting", "running", "server", "quit", "shell", "hooks"]);
        card(&mut w, "waiting", Some("node /usr/lib/node_modules/@openai/codex/bin/codex.js"), TermStatus::WaitingInput);
        card(&mut w, "running", Some("claude --resume"), TermStatus::Running);
        card(&mut w, "server", Some("npm run dev"), TermStatus::Running);
        card(&mut w, "quit", Some("claude"), TermStatus::Dead);
        card(&mut w, "shell", None, TermStatus::Idle);
        // An agent under another name, known by its hooks.
        card(&mut w, "hooks", Some("my-agent"), TermStatus::Running);
        w.cards.last_mut().unwrap().info.as_mut().unwrap().agent_session_id = Some("4f1c".into());
        assert_eq!(listed(&w, RailList::Agents), [0, 1, 5]);
    }

    #[test]
    fn modified_needs_a_linked_folder_with_changes() {
        let mut w = world(&["changed", "clean", "unknown", "unlinked"]);
        for p in &mut w.projects[..3] {
            p.cwd = Some("/home/me".into());
        }
        w.change_counts.extend([("changed".to_string(), 3), ("clean".to_string(), 0), ("unlinked".to_string(), 2)]);
        assert_eq!(listed(&w, RailList::Modified), [0]);
    }

    #[test]
    fn a_narrow_window_collapses_without_changing_the_choice() {
        assert!(!shown_collapsed(false, 1000.0) && shown_collapsed(false, 999.0));
        assert!(shown_collapsed(true, 1400.0) && shown_collapsed(true, 900.0));
        let (mut rail, mut w) = (Rail::default(), World::default());
        assert!(rail.collapsed(&w, 900.0));
        rail.toggle(&mut w);
        assert!(!rail.collapsed(&w, 900.0), "expanded by hand");
        assert_eq!((w.rail_collapsed, w.revision), (false, 0), "nothing to save");
        assert!(!rail.collapsed(&w, 1200.0) && rail.collapsed(&w, 900.0), "narrow again: collapsed again");
        rail.collapsed(&w, 1200.0);
        rail.toggle(&mut w);
        assert!(w.rail_collapsed && w.revision > 0, "a choice, saved");
    }

    #[test]
    fn collapsed_keeps_the_open_group_and_the_waiting_ones() {
        let mut w = world(&["web", "api", "db", "docs"]);
        card(&mut w, "db", Some("claude"), TermStatus::WaitingInput);
        card(&mut w, "docs", Some("claude"), TermStatus::Running);
        assert_eq!(collapsed_groups(&w), [0, 2]);
        w.space = Some("db".into());
        assert_eq!(collapsed_groups(&w), [2]);
        // A command that finished, not looked at yet (a failure is in the queue's count).
        card(&mut w, "api", None, TermStatus::Idle);
        w.cards.last_mut().unwrap().attention = true;
        assert_eq!(collapsed_groups(&w), [1, 2]);
    }

    #[test]
    fn a_finished_command_not_looked_at_rings_its_group() {
        let mut w = world(&["open", "other"]);
        for project in ["open", "other"] {
            card(&mut w, project, None, TermStatus::Idle);
        }
        assert_eq!(marks_of(&w, 1), Marks::default());
        w.cards[0].attention = true;
        w.cards[1].attention = true;
        assert!(marks_of(&w, 1).calling);
        assert!(!marks_of(&w, 0).calling && rings(&w.cards[0]), "the open one says it on its terminal's row");
        // A question is told by the waiting disc alone.
        w.cards[1].info.as_mut().unwrap().status = TermStatus::WaitingInput;
        assert_eq!(marks_of(&w, 1), Marks { waiting: true, ..Marks::default() });
    }

    #[test]
    fn the_bell_leaves_out_what_the_queue_lists() {
        let mut w = world(&["open", "other"]);
        card(&mut w, "other", None, TermStatus::Idle);
        w.cards[0].attention = true;
        for (status, bell) in [(TermStatus::Idle, true), (TermStatus::Running, true), (TermStatus::Exited(1), false), (TermStatus::Dead, false), (TermStatus::WaitingInput, false)] {
            w.cards[0].info.as_mut().unwrap().status = status;
            assert_eq!(marks_of(&w, 1).calling, bell, "{status:?}");
            let listed = !crate::features::queue::logic::build(&w, &mut Default::default(), 0).is_empty();
            assert_ne!(listed, bell, "{status:?}: told once, in the queue or by the bell");
        }
    }

    #[test]
    fn the_queue_shortcut_expands_a_collapsed_rail_and_shows_the_list() {
        let (mut rail, mut w) = (Rail::default(), World::default());
        rail.collapsed(&w, 1400.0);
        rail.toggle_queue(&mut w);
        assert!(w.queue_hidden && w.revision > 0, "a choice, saved");
        rail.toggle_queue(&mut w);
        assert!(!w.queue_hidden);
        for hidden in [false, true] {
            (w.rail_collapsed, w.queue_hidden) = (true, hidden);
            rail.collapsed(&w, 1400.0);
            rail.toggle_queue(&mut w);
            assert!(!w.rail_collapsed && !w.queue_hidden, "hidden before: {hidden}");
        }
        // In a narrow window: expanded for now, the saved choice of the rail untouched.
        rail.collapsed(&w, 900.0);
        rail.toggle_queue(&mut w);
        assert!(!rail.collapsed(&w, 900.0) && !w.rail_collapsed && !w.queue_hidden);
        rail.toggle_queue(&mut w);
        assert!(w.queue_hidden && !rail.collapsed(&w, 900.0), "then it hides the list");
    }

    #[test]
    fn files_being_written_mark_the_other_groups() {
        let mut w = world(&["open", "other"]);
        w.file_activity.extend([("open".to_string(), 990), ("other".to_string(), 990)]);
        assert_eq!([marks_of(&w, 0).writing, marks_of(&w, 1).writing], [false, true]);
        w.file_activity.insert("other".into(), 1000 - WRITING_SECS);
        assert!(!marks_of(&w, 1).writing, "over");
    }

    #[test]
    fn a_row_says_what_its_marks_show() {
        i18n::set(Lang::Fr);
        assert_eq!(row_name("api", Marks::default()), "Ouvrir le projet api");
        assert_eq!(row_name("api", Marks { writing: true, calling: true, ..Marks::default() }), "Ouvrir le projet api, fichiers en cours d'écriture, demande l'attention");
        i18n::set(Lang::En);
        assert_eq!(row_name("api", Marks { calling: true, ..Marks::default() }), "Open project api, needs attention");
        assert_eq!(row_name("api", Marks { waiting: true, running: true, ..Marks::default() }), "Open project api, waiting for input", "one disc: waiting first");
        assert_eq!(row_hint("api", Marks { running: true, ..Marks::default() }, 1, true), "api · active\nOpen it · Ctrl+Shift+2 · Drag: move · Right-click: menu");
        assert!(!row_hint("api", Marks::default(), 9, true).contains("Ctrl"), "no shortcut past the ninth");
    }

    #[test]
    fn a_row_dropped_in_a_partial_list_goes_next_to_its_neighbors() {
        // Projects 1, 4 and 6 of 8 are listed.
        let drop = |at| drop_target(&[1, 4, 6], at, 8);
        assert_eq!([drop(0), drop(1), drop(2), drop(3)], [1, 4, 6, 7]);
        assert_eq!(drop_target(&[0, 1, 2], 3, 3), 3, "at the end of the whole list");
        assert_eq!(drop_target(&[], 0, 2), 2);
    }

    #[test]
    fn a_drag_near_an_end_of_the_list_scrolls_it() {
        let view = Rect::from_min_max(pos2(0.0, 100.0), pos2(288.0, 800.0));
        let way = |y| edge_scroll(pos2(50.0, y), view);
        assert_eq!([way(90.0), way(110.0), way(400.0), way(790.0), way(850.0)], [1.0, 1.0, 0.0, -1.0, -1.0]);
    }

    /// With every mark on: the name stops before them, and the texts stay in the row.
    #[test]
    fn a_long_name_is_cut_before_the_marks() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        let mut w = world(&["an-endless-project-name-that-would-run-over-everything-else"]);
        w.projects[0].color = [1, 2, 3];
        let all = Marks { waiting: true, running: true, calling: true, writing: true };
        let mut row = Rect::NOTHING;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(WIDTH - 2.0 * SIDE);
            row = project_row(ui, &w.projects[0], 0, true, all).rect;
        });
        out.textures_delta.clear();
        let texts: Vec<Rect> = out.shapes.iter().filter(|s| matches!(s.shape, Shape::Text(_))).map(|s| s.shape.visual_bounding_rect()).collect();
        let [digit, name] = texts[..] else { panic!("a digit and a name: {texts:?}") };
        // Right of the project's square: the disc, the bell, the pencil.
        let marks = out.shapes.iter().filter(|s| matches!(s.shape, Shape::Circle(_) | Shape::LineSegment { .. } | Shape::Path(_) | Shape::CubicBezier(_))).map(|s| s.shape.visual_bounding_rect());
        let marks = marks.reduce(|a, b| a.union(b)).expect("marks");
        assert!(row.contains_rect(name) && row.contains_rect(digit), "{row:?} {name:?} {digit:?}");
        assert!(name.max.x < marks.min.x && marks.max.x < digit.min.x, "{name:?} {marks:?} {digit:?}");
    }

    /// The texts painted by a terminal's row, as (text, rect), in a rail of `width`.
    fn row_texts(c: &Card, width: f32) -> Vec<(String, Rect)> {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(width);
            card_row(ui, c, "writer", &mut vec![]);
        });
        out.textures_delta.clear();
        out.shapes.iter().filter_map(|s| if let Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), s.shape.visual_bounding_rect())) } else { None }).collect()
    }

    /// A coding agent's calm states have their word in the rail, not only in its accessible name:
    /// findable at a glance, apart from an idle shell. It gives way to the title when narrow.
    #[test]
    fn an_agents_calm_state_is_named_on_its_rail_row() {
        i18n::set(Lang::En);
        let mut w = world(&["api"]);
        card(&mut w, "api", Some("claude"), TermStatus::WaitingInput);
        let info = w.cards[0].info.as_mut().unwrap();
        (info.waiting_for, info.agent_turn_mark, info.agent_session_id) = (Some(protocol::WaitingFor::Message), Some("t1".into()), Some("s".into()));
        let c = &mut w.cards[0];
        let texts = |c: &Card, width| row_texts(c, width).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
        assert_eq!(texts(c, WIDTH - 2.0 * SIDE), ["writer"], "a wait: the queue lists it, its mark is amber");
        c.see();
        let shown = row_texts(c, WIDTH - 2.0 * SIDE);
        assert_eq!(shown.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["agent ready", "writer"]);
        assert!(shown[1].1.max.x < shown[0].1.min.x, "the word on the right of the title: {shown:?}");
        assert_eq!(texts(c, 120.0), ["writer"], "too narrow: the title keeps its room");
        let info = c.info.as_mut().unwrap();
        (info.status, info.waiting_for, info.background) = (TermStatus::Running, None, true);
        assert_eq!(texts(c, WIDTH - 2.0 * SIDE), ["in background", "writer"]);
        let info = c.info.as_mut().unwrap();
        (info.background, info.command) = (false, Some("cargo build".into()));
        assert_eq!(texts(c, WIDTH - 2.0 * SIDE), ["writer"], "a plain command at work: its mark says it");
    }
}
