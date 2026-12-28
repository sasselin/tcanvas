//! Spaces: each project has its own tiles, and one of them is always open. Closing it goes
//! back to the last one visited. They are listed in the rail on the left (`rail`), where they can
//! be dragged to reorder them, or sorted by name from their right-click menu (the order is saved).

pub mod rail;

use crate::shell::event::Event;
use crate::shell::world::{Project, ProjectId, World};

#[derive(Default)]
pub struct Spaces {
    pub rail: rail::Rail,
    /// Spaces left so far, the last one at the end (each one once).
    visited: Vec<ProjectId>,
}

/// The space to open when `closed` (still in the list) goes: the last visited one that exists,
/// otherwise the next one in the list, otherwise the one before.
pub fn after_closing(projects: &[Project], visited: &[ProjectId], closed: &str) -> Option<ProjectId> {
    let exists = |id: &&ProjectId| *id != closed && projects.iter().any(|p| &p.id == *id);
    if let Some(id) = visited.iter().rev().find(exists) {
        return Some(id.clone());
    }
    let at = projects.iter().position(|p| p.id == closed)?;
    projects.get(at + 1).or_else(|| projects.get(at.checked_sub(1)?)).map(|p| p.id.clone())
}

/// Insertion index for a row dropped at height `pointer`, given the rows' vertical centers (top to
/// bottom): the number of rows whose center is above the pointer.
pub fn drop_index(centers: &[f32], pointer: f32) -> usize {
    centers.iter().filter(|&&c| c < pointer).count()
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

/// Switches to `target`, its tiles as they were. The focused terminal loses the keyboard if it is
/// not in the new space. Returns `false` if `target` does not exist.
pub fn enter(world: &mut World, target: &str) -> bool {
    if world.project(target).is_none() {
        return false;
    }
    world.space = Some(target.to_string());
    let focused_hidden = world.focused.as_deref().and_then(|id| world.card(id)).is_some_and(|c| !world.shows_card(c));
    if focused_hidden {
        world.focused = None;
    }
    world.touch();
    true
}

impl Spaces {
    /// Switches to `target` and remembers the space left.
    fn go(&mut self, world: &mut World, target: &str) {
        let left = world.space.clone();
        if enter(world, target) {
            self.visited.retain(|id| left.as_ref() != Some(id));
            self.visited.extend(left);
        }
    }

    /// Every frame: as soon as there is a project, one is open (a layout saved without any, a
    /// first terminal, sessions found without a card).
    pub fn keep_open(&mut self, world: &mut World) {
        if world.open_group().is_none()
            && let Some(first) = world.projects.first().map(|p| p.id.clone())
        {
            enter(world, &first);
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, _out: &mut Vec<Event>) {
        match ev {
            Event::EnterSpace(target) => {
                if world.space.as_ref() != Some(target) {
                    self.go(world, target);
                }
            }
            // Going to a hidden terminal: open its space first (before its tile shows it).
            Event::GoToCard(id) | Event::ShowCard(id) => {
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
            Event::ToggleRail => self.rail.toggle(world),
            Event::ToggleQueue => self.rail.toggle_queue(world),
            // The group is still in the list: its neighbors are known (see `App::dispatch`).
            Event::RemoveProject(id) => {
                if world.space.as_ref() == Some(id) {
                    match after_closing(&world.projects, &self.visited, id) {
                        Some(next) => {
                            enter(world, &next);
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
    use crate::shell::world::{Card, Project};

    fn world() -> World {
        let mut w = World::default();
        for id in ["api", "web"] {
            w.projects.push(Project {
                id: id.into(),
                name: id.into(),
                color: [0; 3],
                tiles: Default::default(),
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
                hidden_repos: Vec::new(),
                trusted_repos: Vec::new(),
                added_repos: Vec::new(),
            });
            let mut c = Card::with_id(format!("{id}-1"), None);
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
    fn a_project_is_open_as_soon_as_there_is_one() {
        let mut s = Spaces::default();
        let mut empty = World::default();
        s.keep_open(&mut empty);
        assert_eq!(empty.space, None);
        let mut w = world();
        s.keep_open(&mut w);
        assert_eq!(w.space.as_deref(), Some("api"), "the first one");
        handle(&mut s, &mut w, Event::EnterSpace("web".into()));
        s.keep_open(&mut w);
        assert_eq!(w.space.as_deref(), Some("web"), "the open one stays");
        assert!(handle(&mut s, &mut w, Event::EnterSpace("web".into())).is_empty(), "again: nothing more");
    }

    fn order(w: &World) -> Vec<&str> {
        w.projects.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn drop_index_counts_the_rows_above_the_pointer() {
        let centers = [10.0, 50.0, 90.0];
        assert_eq!(drop_index(&centers, 0.0), 0, "before the first");
        assert_eq!(drop_index(&centers, 30.0), 1, "between the first two");
        assert_eq!(drop_index(&centers, 70.0), 2);
        assert_eq!(drop_index(&centers, 200.0), 3, "after the last");
        assert_eq!(drop_index(&[], 5.0), 0);
    }

    #[test]
    fn moving_a_project_reorders_the_list_and_is_saved() {
        let mut w = world();
        w.projects.push(Project {
            id: "db".into(),
            name: "db".into(),
            color: [0; 3],
            tiles: Default::default(),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
            hidden_repos: Vec::new(),
            trusted_repos: Vec::new(),
            added_repos: Vec::new(),
        });
        let mut s = Spaces::default();
        let rev = w.revision;
        handle(&mut s, &mut w, Event::MoveProject("api".into(), 3));
        assert_eq!(order(&w), ["web", "db", "api"], "down: after the last");
        assert!(w.revision > rev);
        handle(&mut s, &mut w, Event::MoveProject("api".into(), 0));
        assert_eq!(order(&w), ["api", "web", "db"], "up: first");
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
                tiles: Default::default(),
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
                hidden_repos: Vec::new(),
                trusted_repos: Vec::new(),
                added_repos: Vec::new(),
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
        handle(&mut s, &mut w, Event::EnterSpace("absent".into()));
        assert_eq!(w.space.as_deref(), None);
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
    fn going_to_a_hidden_terminal_opens_its_space() {
        let mut w = world();
        let mut s = Spaces::default();
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        handle(&mut s, &mut w, Event::GoToCard("web-1".into()));
        assert_eq!(w.space.as_deref(), Some("web"));
        handle(&mut s, &mut w, Event::EnterSpace("api".into()));
        handle(&mut s, &mut w, Event::ShowCard("web-1".into()));
        assert_eq!(w.space.as_deref(), Some("web"), "shown without the keyboard: the same");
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
        let mut s = Spaces::default();
        for id in ["api", "web", &db, "web", "api"] {
            handle(&mut s, &mut w, Event::EnterSpace(id.into()));
        }
        close(&mut s, &mut w, "web");
        assert_eq!(w.space.as_deref(), Some("api"), "closing another one changes nothing");
        close(&mut s, &mut w, "api");
        assert_eq!(w.space.as_deref(), Some(db.as_str()), "web is gone: the one before");
        close(&mut s, &mut w, &db);
        assert_eq!(w.space, None, "nothing left");
    }

    #[test]
    fn without_history_closing_goes_to_the_neighbor() {
        let mut w = world();
        w.new_project("db".into());
        let db = w.projects[2].id.clone();
        assert_eq!(after_closing(&w.projects, &[], "api").as_deref(), Some("web"), "the next one");
        assert_eq!(after_closing(&w.projects, &[], &db).as_deref(), Some("web"), "last: the one before");
        assert_eq!(after_closing(&w.projects, &["gone".into(), "web".into()], "web").as_deref(), Some(db.as_str()), "neither a closed one nor itself");
        assert_eq!(after_closing(&w.projects[..1], &[], "api"), None);
    }
}
