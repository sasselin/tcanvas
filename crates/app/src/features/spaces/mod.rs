//! Spaces: each project is a separate canvas, and one of them is always open. Closing it goes
//! back to the last one visited. The group chips of the top bar can be dragged to reorder them,
//! or sorted by name from their right-click menu (the order is saved).

use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::{Align, Atoms, Button, Color32, CursorIcon, Layout, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, Vec2};

use crate::features::canvas::{FIT_MARGIN, FIT_MAX_ZOOM};
use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::{Camera, Project, ProjectId, World};

/// Files modified more recently than this: the group is "writing".
const WRITING_SECS: u64 = 30;
/// Fallback view until the canvas has been measured (first frame).
const FALLBACK_VIEWPORT: Vec2 = Vec2::new(1280.0, 800.0);

#[derive(Default)]
pub struct Spaces {
    viewport: Option<Rect>,
    /// The space whose chip was last scrolled into view.
    revealed: Option<ProjectId>,
    /// Spaces left so far, the last one at the end (each one once).
    visited: Vec<ProjectId>,
    /// Group chips out of view at the last frame (they fill the menu after them).
    hidden: usize,
}

/// Everything the open space shows.
pub fn space_bounds(world: &World) -> Option<Rect> {
    let p = world.open_group()?;
    Some(world.members(&p.id).map(|c| c.rect).fold(p.rect, |a, b| a.union(b)))
}

/// The space to open when `closed` (still in the list) goes: the last visited one that exists,
/// otherwise its right neighbor in the top bar, otherwise the left one.
pub fn after_closing(projects: &[Project], visited: &[ProjectId], closed: &str) -> Option<ProjectId> {
    let exists = |id: &&ProjectId| *id != closed && projects.iter().any(|p| &p.id == *id);
    if let Some(id) = visited.iter().rev().find(exists) {
        return Some(id.clone());
    }
    let at = projects.iter().position(|p| p.id == closed)?;
    projects.get(at + 1).or_else(|| projects.get(at.checked_sub(1)?)).map(|p| p.id.clone())
}

/// Insertion index for a chip dropped at `pointer_x`, given the chips' horizontal centers
/// (left to right): the number of chips whose center is left of the pointer.
pub fn drop_index(centers_x: &[f32], pointer_x: f32) -> usize {
    centers_x.iter().filter(|&&c| c < pointer_x).count()
}

/// Moves the project `id` so that it lands at insertion index `to` (an index in the list
/// before the move, as given by `drop_index`). Returns `false` if nothing changed.
pub fn move_project(projects: &mut Vec<Project>, id: &str, to: usize) -> bool {
    let Some(from) = projects.iter().position(|p| p.id == id) else {
        return false;
    };
    let to = if to > from { to - 1 } else { to }.min(projects.len() - 1);
    if to == from {
        return false;
    }
    let p = projects.remove(from);
    projects.insert(to, p);
    true
}

/// Sort key: by name ignoring case, then as written (stable for equal names).
fn name_key(p: &Project) -> (String, &str) {
    (p.name.to_lowercase(), p.name.as_str())
}

pub fn is_sorted_by_name(projects: &[Project]) -> bool {
    projects.windows(2).all(|w| name_key(&w[0]) <= name_key(&w[1]))
}

/// Sorts the projects by name. Returns `false` if they already were.
pub fn sort_by_name(projects: &mut [Project]) -> bool {
    if is_sorted_by_name(projects) {
        return false;
    }
    projects.sort_by(|a, b| name_key(a).cmp(&name_key(b)));
    true
}

/// Switches to `target`, framed on all its content (centered, ready, in a single click). The
/// focused terminal loses the keyboard if it is not in the new space. Returns `false` if
/// `target` does not exist.
pub fn enter(world: &mut World, target: &str, vp: Rect) -> bool {
    if world.project(target).is_none() {
        return false;
    }
    world.space = Some(target.to_string());
    if let Some(r) = space_bounds(world) {
        world.camera = Camera::fitting(r, vp, FIT_MARGIN, FIT_MAX_ZOOM);
    }
    let focused_hidden = world.focused.as_deref().and_then(|id| world.card(id)).is_some_and(|c| !world.shows_card(c));
    if focused_hidden {
        world.focused = None;
    }
    world.touch();
    true
}

/// Activity marks shown next to a group name (never on the open group).
#[derive(Clone, Copy, Default)]
struct Marks {
    writing: bool,
    calling: bool,
}

/// What a group's chip shows: its color, its name, then its marks (a pencil: files just modified,
/// a bell: a terminal asking for attention).
fn chip_content(p: &Project, marks: Marks) -> Atoms<'static> {
    let mut atoms = Atoms::new((widgets::project_atom(p.color), RichText::new(&p.name).color(theme::TEXT)));
    if marks.writing {
        atoms.push_right(icons::atom(Icon::Edit, widgets::ICON, Some(theme::TEXT_DIM)));
    }
    if marks.calling {
        atoms.push_right(icons::atom(Icon::Bell, widgets::ICON, Some(theme::WARNING)));
    }
    atoms
}

/// The accessibility name of a group's chip: what it opens, then what its marks say.
fn chip_name(name: &str, marks: Marks) -> String {
    let marks = [marks.writing.then_some(t().project_writing), marks.calling.then_some(t().project_calling)];
    std::iter::once((t().open_project_a11y)(name)).chain(marks.into_iter().flatten().map(String::from)).collect::<Vec<_>>().join(", ")
}

/// While a chip is dragged: highlights it and shows where it would land; on release, moves it.
fn drag_ui(ui: &Ui, world: &World, chips: &[Rect], n: usize, released: bool, events: &mut Vec<Event>) {
    let pointer = ui.ctx().pointer_latest_pos();
    let centers: Vec<f32> = chips.iter().map(|r| r.center().x).collect();
    let at = pointer.map(|p| drop_index(&centers, p.x));
    let id = &world.projects[n].id;
    if released {
        if let Some(at) = at {
            events.push(Event::MoveProject(id.clone(), at));
        }
        return;
    }
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    let painter = ui.painter();
    painter.rect_filled(chips[n], 4.0, theme::rgb(world.projects[n].color).gamma_multiply(0.25));
    if let Some(at) = at.filter(|&at| at != n && at != n + 1) {
        let x = match chips.get(at) {
            Some(r) => r.min.x - ui.spacing().item_spacing.x / 2.0,
            None => chips[chips.len() - 1].max.x + ui.spacing().item_spacing.x / 2.0,
        };
        painter.vline(x, chips[n].y_range(), Stroke::new(2.0, theme::rgb(world.projects[n].color)));
    }
}

impl Spaces {
    fn viewport(&self) -> Rect {
        self.viewport.filter(|r| r.is_positive()).unwrap_or(Rect::from_min_size(Pos2::ZERO, FALLBACK_VIEWPORT))
    }

    /// Switches to `target` and remembers the space left.
    fn go(&mut self, world: &mut World, target: &str) {
        let left = world.space.clone();
        if enter(world, target, self.viewport()) {
            self.visited.retain(|id| left.as_ref() != Some(id));
            self.visited.extend(left);
        }
    }

    /// Every frame, once the canvas is measured: as soon as there is a project, one is open (a
    /// layout saved without any, a first terminal, sessions found without a card).
    pub fn keep_open(&mut self, world: &mut World, vp: Rect) {
        if world.open_group().is_none()
            && let Some(first) = world.projects.first().map(|p| p.id.clone())
        {
            enter(world, &first, vp);
        }
    }

    /// Top bar: one chip per project. Only one is active. The chips
    /// take the width left over: they scroll sideways (mouse wheel) when they do not fit, the
    /// active one is scrolled into view when the space changes, and a menu after them lists them all.
    pub fn ui(&mut self, ui: &mut Ui, world: &World, vp: Rect, events: &mut Vec<Event>) {
        self.viewport = Some(vp);
        if world.projects.is_empty() {
            return;
        }
        let now = crate::shell::world::unix_now();
        if world.file_activity.values().any(|&t| now.saturating_sub(t) < WRITING_SECS) {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
        }
        let marks: Vec<Marks> = world
            .projects
            .iter()
            .map(|p| {
                let on = world.space.as_ref() == Some(&p.id);
                Marks {
                    // A pencil flags files just modified in another group's folder.
                    writing: !on && world.file_activity.get(&p.id).is_some_and(|&t| now.saturating_sub(t) < WRITING_SECS),
                    // A bell flags a terminal asking for attention in another space.
                    calling: !on && world.members(&p.id).any(|c| c.attention),
                }
            })
            .collect();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.separator();
            if self.hidden > 0 {
                self.menu_ui(ui, world, &marks, events);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.chips_ui(ui, world, &marks, events));
        });
    }

    /// The group chips, in a horizontal scroll area filling the available width.
    fn chips_ui(&mut self, ui: &mut Ui, world: &World, marks: &[Marks], events: &mut Vec<Event>) {
        let reveal = self.revealed != world.space;
        self.revealed.clone_from(&world.space);
        // The vertical wheel scrolls the chips: no Shift needed.
        ui.style_mut().always_scroll_the_only_direction = true;
        let out = ScrollArea::horizontal().id_salt("space-chips").scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden).scroll_source(ScrollSource::MOUSE_WHEEL).show(ui, |ui| {
            // Group chips: click opens the space, drag (or hold then move) reorders them.
            let mut chips = Vec::with_capacity(world.projects.len());
            let mut dragged = None;
            for (n, p) in world.projects.iter().enumerate() {
                let on = world.space.as_ref() == Some(&p.id);
                let chip = Button::selectable(on, chip_content(p, marks[n])).fill(if on { theme::SURFACE_HI } else { Color32::TRANSPARENT }).sense(Sense::click_and_drag());
                let hint = if n < 9 { (t().open_project_shortcut)(n + 1) } else { t().open_project.into() };
                // Id from the project, not the label: the drag survives the marks changing.
                let resp = widgets::named(ui.push_id(("space-chip", &p.id), |ui| ui.add(chip)).inner, &chip_name(&p.name, marks[n]));
                if on && reveal {
                    resp.scroll_to_me(None);
                }
                if resp.dragged() || resp.drag_stopped() {
                    dragged = Some((n, resp.drag_stopped()));
                }
                let resp = if resp.dragged() { resp } else { resp.on_hover_text(hint) };
                if resp.clicked() {
                    events.push(Event::EnterSpace(p.id.clone()));
                }
                resp.context_menu(|ui| {
                    if ui.add_enabled(!is_sorted_by_name(&world.projects), Button::new(t().sort_projects)).clicked() {
                        events.push(Event::SortProjects);
                        ui.close();
                    }
                });
                chips.push(resp.rect);
            }
            if let Some((n, released)) = dragged {
                drag_ui(ui, world, &chips, n, released, events);
            }
            chips
        });
        let visible = out.inner_rect.expand(0.5);
        let hidden = out.inner.iter().filter(|r| !visible.contains_rect(**r)).count();
        if hidden != self.hidden {
            self.hidden = hidden;
            ui.ctx().request_repaint();
        }
    }

    /// How many chips are out of view: a menu listing every group, the current one checked.
    fn menu_ui(&mut self, ui: &mut Ui, world: &World, marks: &[Marks], events: &mut Vec<Event>) {
        let resp = ui.menu_button((icons::atom(Icon::Down, widgets::ICON, None), self.hidden.to_string()), |ui| {
            for (n, p) in world.projects.iter().enumerate() {
                let on = world.space.as_ref() == Some(&p.id);
                if ui.add(Button::selectable(on, chip_content(p, marks[n]))).clicked() {
                    events.push(Event::EnterSpace(p.id.clone()));
                    ui.close();
                }
            }
        });
        widgets::named(resp.response, &(t().hidden_projects_a11y)(self.hidden)).on_hover_text(t().all_groups_menu_hint);
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::EnterSpace(target) => {
                if world.space.as_ref() == Some(target) {
                    // Requesting the current space again reframes it.
                    if let Some(r) = space_bounds(world) {
                        out.push(Event::FitRect(r));
                    }
                } else {
                    self.go(world, target);
                }
            }
            // Going to a hidden terminal: open its space first (before the camera flight).
            Event::FlyTo(id) => {
                if let Some(target) = world.card(id).filter(|c| !world.shows_card(c)).and_then(|c| c.project.clone()) {
                    self.go(world, &target);
                }
            }
            // A task is shown in its group's space.
            Event::ShowTask { project, .. } => {
                if world.space.as_ref() != Some(project) {
                    self.go(world, project);
                }
            }
            Event::MoveProject(id, to) => {
                if move_project(&mut world.projects, id, *to) {
                    world.touch();
                }
            }
            Event::SortProjects => {
                if sort_by_name(&mut world.projects) {
                    world.touch();
                }
            }
            // The group is still in the list: its neighbors are known (see `App::dispatch`).
            Event::RemoveProject(id) => {
                if world.space.as_ref() == Some(id) {
                    match after_closing(&world.projects, &self.visited, id) {
                        Some(next) => {
                            enter(world, &next, self.viewport());
                        }
                        None => world.space = None,
                    }
                    world.touch();
                }
                self.visited.retain(|v| v != id && world.space.as_ref() != Some(v));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n;
    use crate::shell::world::{Card, Project};
    use egui::pos2;

    fn vp() -> Rect {
        Rect::from_min_size(pos2(0.0, 30.0), Vec2::new(1200.0, 800.0))
    }

    fn world() -> World {
        let mut w = World::default();
        for (id, x) in [("api", 0.0), ("web", 10_000.0)] {
            w.projects.push(Project {
                id: id.into(),
                name: id.into(),
                color: [0; 3],
                rect: Rect::from_min_size(pos2(x, 0.0), Vec2::new(2000.0, 1200.0)),
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
            });
            let mut c = Card::with_id(format!("{id}-1"), Rect::from_min_size(pos2(x + 100.0, 100.0), Vec2::new(500.0, 300.0)), None);
            c.name = Some(id.into());
            c.project = Some(id.into());
            w.add_card(c);
        }
        w
    }

    fn handle(s: &mut Spaces, w: &mut World, ev: Event) -> Vec<Event> {
        let mut out = vec![];
        s.handle(&ev, w, &mut out);
        out
    }

    #[test]
    fn entering_a_project_frames_it_the_first_time() {
        let mut w = world();
        let mut s = Spaces { viewport: Some(vp()), ..Default::default() };
        handle(&mut s, &mut w, Event::EnterSpace("web".into()));
        assert_eq!(w.space.as_deref(), Some("web"));
        let on_screen = w.camera.rect_to_screen(w.projects[1].rect, vp());
        assert!(vp().contains_rect(on_screen.shrink(1.0)), "{on_screen:?}");
    }

    #[test]
    fn a_project_always_opens_framed() {
        let mut w = world();
        let mut s = Spaces { viewport: Some(vp()), ..Default::default() };
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        let framed = w.camera;
        // Wander off in api, go through web, then come back: api is framed again.
        w.camera = Camera { center: pos2(-5000.0, 9000.0), zoom: 2.0 };
        handle(&mut s, &mut w, Event::EnterSpace("web".into()));
        assert!(vp().contains_rect(w.camera.rect_to_screen(w.projects[1].rect, vp()).shrink(1.0)), "web framed on the first click");
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        assert_eq!(w.camera, framed);
    }

    #[test]
    fn a_project_is_open_as_soon_as_there_is_one() {
        let mut s = Spaces::default();
        let mut empty = World::default();
        s.keep_open(&mut empty, vp());
        assert_eq!(empty.space, None);
        let mut w = world();
        s.keep_open(&mut w, vp());
        assert_eq!(w.space.as_deref(), Some("api"), "the first one");
        assert!(vp().contains_rect(w.camera.rect_to_screen(w.projects[0].rect, vp()).shrink(1.0)), "framed");
        handle(&mut s, &mut w, Event::EnterSpace("web".into()));
        let cam = w.camera;
        s.keep_open(&mut w, vp());
        assert_eq!((w.space.as_deref(), w.camera), (Some("web"), cam), "the open one stays");
    }

    #[test]
    fn re_entering_the_current_space_reframes_it() {
        let mut w = world();
        let mut s = Spaces { viewport: Some(vp()), ..Default::default() };
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        let out = handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        assert!(matches!(out.as_slice(), [Event::FitRect(r)] if r.contains_rect(w.projects[0].rect)));
    }

    fn order(w: &World) -> Vec<&str> {
        w.projects.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn a_chip_says_and_shows_the_activity_marks() {
        i18n::set(i18n::Lang::Fr);
        assert_eq!(chip_name("api", Marks::default()), "Ouvrir le projet api");
        assert_eq!(chip_name("api", Marks { writing: true, calling: true }), "Ouvrir le projet api, fichiers en cours d'écriture, demande l'attention");
        i18n::set(i18n::Lang::En);
        assert_eq!(chip_name("api", Marks { writing: false, calling: true }), "Open project api, needs attention");
        let shown = |marks| chip_content(&world().projects[0], marks).iter_kinds().count();
        assert_eq!([shown(Marks::default()), shown(Marks { writing: true, calling: false }), shown(Marks { writing: true, calling: true })], [2, 3, 4]);
    }

    #[test]
    fn drop_index_counts_the_chips_left_of_the_pointer() {
        let centers = [10.0, 50.0, 90.0];
        assert_eq!(drop_index(&centers, 0.0), 0, "before the first");
        assert_eq!(drop_index(&centers, 30.0), 1, "between the first two");
        assert_eq!(drop_index(&centers, 70.0), 2);
        assert_eq!(drop_index(&centers, 200.0), 3, "after the last");
        assert_eq!(drop_index(&[], 5.0), 0);
    }

    #[test]
    fn moving_a_project_reorders_the_chips_and_is_saved() {
        let mut w = world();
        w.projects.push(Project {
            id: "db".into(),
            name: "db".into(),
            color: [0; 3],
            rect: Rect::ZERO,
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        });
        let mut s = Spaces::default();
        let rev = w.revision;
        handle(&mut s, &mut w, Event::MoveProject("api".into(), 3));
        assert_eq!(order(&w), ["web", "db", "api"], "to the right: after the last");
        assert!(w.revision > rev);
        handle(&mut s, &mut w, Event::MoveProject("api".into(), 0));
        assert_eq!(order(&w), ["api", "web", "db"], "to the left: first");
        handle(&mut s, &mut w, Event::MoveProject("db".into(), 1));
        assert_eq!(order(&w), ["api", "db", "web"], "between two");
    }

    #[test]
    fn sorting_orders_the_groups_by_name_ignoring_case() {
        let mut w = World::default();
        for name in ["web", "Api", "db", "api"] {
            w.projects.push(Project {
                id: name.into(),
                name: name.into(),
                color: [0; 3],
                rect: Rect::ZERO,
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
            });
        }
        let mut s = Spaces::default();
        let rev = w.revision;
        handle(&mut s, &mut w, Event::SortProjects);
        assert_eq!(order(&w), ["Api", "api", "db", "web"]);
        assert!(w.revision > rev, "saved");
        let rev = w.revision;
        handle(&mut s, &mut w, Event::SortProjects);
        assert_eq!(w.revision, rev, "already sorted: nothing to save");
    }

    #[test]
    fn dropping_a_project_in_place_or_unknown_changes_nothing() {
        let mut w = world();
        let mut s = Spaces::default();
        let rev = w.revision;
        for (id, to) in [("api", 0), ("api", 1), ("web", 1), ("web", 2), ("absent", 0)] {
            handle(&mut s, &mut w, Event::MoveProject(id.into(), to));
            assert_eq!(order(&w), ["api", "web"], "{id} -> {to}");
        }
        assert_eq!(w.revision, rev, "nothing to save");
    }

    #[test]
    fn unknown_project_changes_nothing() {
        let mut w = world();
        let mut s = Spaces::default();
        let cam = w.camera;
        handle(&mut s, &mut w, Event::EnterSpace("absent".into()));
        assert_eq!((w.space.as_deref(), w.camera), (None, cam));
    }

    #[test]
    fn leaving_a_space_drops_focus_on_its_terminals() {
        let mut w = world();
        let mut s = Spaces::default();
        w.focused = Some("api-1".into());
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        assert_eq!(w.focused.as_deref(), Some("api-1"), "still visible: keeps the keyboard");
        handle(&mut s, &mut w, Event::EnterSpace("web".into()));
        assert_eq!(w.focused, None);
    }

    #[test]
    fn flying_to_a_hidden_terminal_opens_its_space() {
        let mut w = world();
        let mut s = Spaces::default();
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        handle(&mut s, &mut w, Event::FlyTo("web-1".into()));
        assert_eq!(w.space.as_deref(), Some("web"));
        let cam = w.camera;
        handle(&mut s, &mut w, Event::FlyTo("web-1".into()));
        assert_eq!((w.space.as_deref(), w.camera), (Some("web"), cam), "already visible: stay");
    }

    fn close(s: &mut Spaces, w: &mut World, id: &str) {
        handle(s, w, Event::RemoveProject(id.into()));
        w.projects.retain(|p| p.id != id);
    }

    #[test]
    fn showing_a_task_opens_its_group_without_reframing_it_again() {
        let mut w = world();
        let mut s = Spaces::default();
        let show = || Event::ShowTask { project: "web".into(), task: "t".into() };
        handle(&mut s, &mut w, show());
        assert_eq!(w.space.as_deref(), Some("web"));
        assert!(handle(&mut s, &mut w, show()).is_empty(), "already open: the view stays");
        handle(&mut s, &mut w, Event::ShowTask { project: "gone".into(), task: "t".into() });
        assert_eq!(w.space.as_deref(), Some("web"), "unknown group: nothing changes");
    }

    #[test]
    fn closing_the_open_project_returns_to_the_last_visited_one() {
        let mut w = world();
        w.new_project("db".into());
        let db = w.projects[2].id.clone();
        let mut s = Spaces { viewport: Some(vp()), ..Default::default() };
        for id in ["api", "web", &db, "web", "api"] {
            handle(&mut s, &mut w, Event::EnterSpace(id.into()));
        }
        close(&mut s, &mut w, "web");
        assert_eq!(w.space.as_deref(), Some("api"), "closing another one changes nothing");
        close(&mut s, &mut w, "api");
        assert_eq!(w.space.as_deref(), Some(db.as_str()), "web is gone: the one before");
        assert!(vp().contains_rect(w.camera.rect_to_screen(w.projects[0].rect, vp()).shrink(1.0)), "framed");
        close(&mut s, &mut w, &db);
        assert_eq!(w.space, None, "nothing left");
    }

    #[test]
    fn without_history_closing_goes_to_the_neighbor() {
        let mut w = world();
        w.new_project("db".into());
        let db = w.projects[2].id.clone();
        assert_eq!(after_closing(&w.projects, &[], "api").as_deref(), Some("web"), "on the right");
        assert_eq!(after_closing(&w.projects, &[], &db).as_deref(), Some("web"), "last: on the left");
        assert_eq!(after_closing(&w.projects, &["gone".into(), "web".into()], "web").as_deref(), Some(db.as_str()), "neither a closed one nor itself");
        assert_eq!(after_closing(&w.projects[..1], &[], "api"), None);
    }
}
