//! Wires: links between groups (projects). Every group reachable from the open one, directly or
//! through other groups, shows as a chip in one row under its label; a chip opens that group,
//! its right-click menu removes a direct link. The button at the end of the row links another
//! group, picked in a searchable list.

use egui::emath::GuiRounding as _;
use egui::{Align2, Color32, FontId, Id, Modal, Pos2, Rect, RichText, ScrollArea, Sense, TextEdit, Ui, Vec2, pos2, vec2};

use crate::shell::event::Event;
use crate::shell::fuzzy;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme::{self, HEADER_H, LINKED_ROW_GAP, LINKED_ROW_H, PINNED_MARGIN};
use crate::shell::widgets::{ICON, chip_frame, list_keys, named, project_atom, project_mark};
use crate::shell::world::{Project, ProjectId, Wire, World};

const CHIP_GAP: f32 = 8.0;
const CHIP_PAD: f32 = 8.0;
/// Where the name starts in a chip: after the link icon and the project's mark.
const NAME_X: f32 = CHIP_PAD + ICON + 22.0;

/// Screen rects of the linked-group chips from `origin`, left to right, wrapping to a new line
/// when a chip would pass `max_x`.
pub fn row_rects(origin: Pos2, sizes: &[Vec2], max_x: f32) -> Vec<Rect> {
    let mut at = origin;
    sizes
        .iter()
        .map(|&size| {
            if at.x > origin.x && at.x + size.x > max_x {
                at = pos2(origin.x, at.y + LINKED_ROW_H + CHIP_GAP);
            }
            let r = Rect::from_min_size(at, size);
            at.x = r.max.x + CHIP_GAP;
            r
        })
        .collect()
}

/// Groups that can be linked to `id`: all of them, by name, except itself and those already
/// linked directly (one linked through others can get its own link).
pub fn linkable<'a>(world: &'a World, id: &str) -> Vec<&'a Project> {
    let mut out: Vec<&Project> = world.projects.iter().filter(|p| p.id != id && !world.wires.iter().any(|w| w.same_as(id, &p.id))).collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// The list opened by the link button of a group.
struct LinkList {
    project: ProjectId,
    /// Under the button.
    at: Pos2,
    query: String,
    selected: usize,
}

#[derive(Default)]
pub struct Wires {
    list: Option<LinkList>,
}

impl Wires {
    pub fn has_dialog(&self) -> bool {
        self.list.is_some()
    }

    /// Closes the link list without linking anything.
    pub fn close_list(&mut self) {
        self.list = None;
    }

    /// The row under the open group's pinned bar: its linked groups, then the link button.
    pub fn ui(&mut self, ui: &mut Ui, world: &World, vp: Rect, events: &mut Vec<Event>) {
        let Some(open) = world.open_group() else { return };
        let linked = world.linked_groups(&open.id);
        let origin = vp.min + vec2(PINNED_MARGIN, PINNED_MARGIN + HEADER_H + LINKED_ROW_GAP);
        let font = FontId::proportional(13.0);
        // A chip: the link icon, the project's color, its name. The button: the link and plus icons.
        let name_w = |name: &str| ui.ctx().fonts_mut(|f| f.layout_no_wrap(name.to_string(), font.clone(), theme::TEXT).size().x);
        let sizes: Vec<Vec2> = linked.iter().map(|p| vec2(NAME_X + name_w(&p.name) + CHIP_PAD, LINKED_ROW_H)).chain([vec2(2.0 * (CHIP_PAD + ICON) + 4.0, LINKED_ROW_H)]).collect();
        // Rounded to the UI grid, like egui's own widgets.
        let rects: Vec<Rect> = row_rects(origin, &sizes, vp.max.x - CHIP_GAP).into_iter().map(|r| r.round_ui()).collect();
        // Above the cards (canvas layer), like the pinned bar, below menus and the palette. It
        // starts at the row: over the bar, it would take its clicks.
        egui::Area::new(Id::unique(("linked-row", &open.id))).order(egui::Order::Middle).fixed_pos(origin).show(ui.ctx(), |ui| {
            ui.set_clip_rect(vp);
            let chip = |ui: &mut Ui, n: usize, id: Id, project: Option<&Project>, label: &str, hint: &str| {
                let resp = ui.interact(rects[n], id, Sense::click()).on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                let painter = ui.painter_at(vp);
                chip_frame(&painter, rects[n], resp.hovered());
                let at = |x: f32| rects[n].left_center() + vec2(x, 0.0);
                let icon = |x: f32, icon: Icon| icons::paint(&painter, Rect::from_center_size(at(x + ICON / 2.0), Vec2::splat(ICON)), icon, theme::TEXT_DIM);
                icon(CHIP_PAD, Icon::Link);
                match project {
                    Some(p) => {
                        project_mark(&painter, at(NAME_X - 11.0), theme::rgb(p.color));
                        painter.text(at(NAME_X), Align2::LEFT_CENTER, &p.name, font.clone(), theme::TEXT);
                    }
                    None => icon(CHIP_PAD + ICON + 4.0, Icon::Plus),
                }
                // The area must cover the chips for the pointer to reach them.
                ui.expand_to_include_rect(rects[n]);
                resp
            };
            for (n, other) in linked.iter().enumerate() {
                let resp = chip(ui, n, Id::unique(("wire-chip", &open.id, &other.id)), Some(other), &(t().linked_project_a11y)(&other.name), &(t().linked_group_hint)(&other.name));
                if resp.clicked() {
                    events.push(Event::EnterSpace(other.id.clone()));
                }
                resp.context_menu(|ui| match world.linked_through(&open.id, &other.id) {
                    Some(via) => {
                        ui.label(RichText::new((t().linked_through)(&via.name)).color(theme::TEXT_DIM));
                    }
                    None => {
                        if ui.button(t().remove_link).clicked() {
                            events.push(Event::RemoveWire(open.id.clone(), other.id.clone()));
                            ui.close();
                        }
                    }
                });
            }
            let n = linked.len();
            if chip(ui, n, Id::unique(("link-button", &open.id)), None, t().link_project, t().link_project_hint).clicked() {
                self.list = Some(LinkList { project: open.id.clone(), at: rects[n].left_bottom() + vec2(0.0, 4.0), query: String::new(), selected: 0 });
            }
        });
    }

    /// The searchable list of groups to link: same keys as the "Go to" palette.
    pub fn dialogs(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        let Some(list) = self.list.as_mut().filter(|l| world.space.as_ref() == Some(&l.project)) else {
            self.list = None;
            return;
        };
        let groups = linkable(world, &list.project);
        let names: Vec<&str> = groups.iter().map(|p| p.name.as_str()).collect();
        let results: Vec<&Project> = if list.query.trim().is_empty() { groups } else { fuzzy::matches(&list.query, &names).into_iter().map(|(i, _)| groups[i]).collect() };
        let (enter, moved) = list_keys(ctx, &mut list.selected, results.len());
        let mut chosen = enter.then(|| results.get(list.selected).map(|p| p.id.clone())).flatten();
        let area = egui::Area::new(Id::unique("link-area")).fixed_pos(list.at).constrain(true).order(egui::Order::Foreground);
        let modal = Modal::new(Id::unique("link")).area(area).backdrop_color(Color32::TRANSPARENT).show(ctx, |ui| {
            ui.set_width(300.0);
            let edit = ui.add(TextEdit::singleline(&mut list.query).id(Id::unique("link-query")).hint_text(t().link_project).desired_width(f32::INFINITY));
            edit.request_focus();
            let typed = edit.changed();
            if typed {
                list.selected = 0;
            }
            ui.separator();
            if results.is_empty() {
                ui.label(RichText::new(t().no_results).color(theme::TEXT_DIM));
            }
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (k, p) in results.iter().enumerate() {
                    let row = named(ui.selectable_label(k == list.selected, (project_atom(p.color), p.name.as_str())), &(t().link_to_a11y)(&p.name));
                    if k == list.selected && (moved || typed) {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        chosen = Some(p.id.clone());
                    }
                }
            });
        });
        if let Some(other) = chosen {
            events.push(Event::AddWire(list.project.clone(), other));
            self.list = None;
        } else if modal.should_close() {
            self.list = None;
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, _out: &mut Vec<Event>) {
        match ev {
            Event::AddWire(a, b) => {
                if a != b && world.project(a).is_some() && world.project(b).is_some() && !world.wires.iter().any(|w| w.same_as(a, b)) {
                    world.wires.push(Wire { from: a.clone(), to: b.clone() });
                    world.touch();
                }
            }
            Event::RemoveWire(a, b) => {
                world.wires.retain(|w| !w.same_as(a, b));
                world.touch();
            }
            Event::RemoveProject(id) if world.wires.iter().any(|w| w.touches(id)) => {
                world.wires.retain(|w| !w.touches(id));
                world.touch();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::Project;

    fn r(x: f32, y: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), Vec2::new(100.0, 50.0))
    }

    fn two_projects() -> World {
        let mut w = World::default();
        for (id, x) in [("api", 0.0), ("web", 900.0)] {
            w.projects.push(Project {
                id: id.into(),
                name: id.into(),
                color: [1, 2, 3],
                rect: r(x, 0.0),
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
            });
        }
        w
    }

    #[test]
    fn only_groups_not_linked_directly_can_be_linked() {
        let mut w = two_projects();
        for (id, name) in [("db", "Db"), ("blog", "blog")] {
            let id2 = w.new_project(name.into());
            w.projects.iter_mut().find(|p| p.id == id2).unwrap().id = id.into();
        }
        w.wires = vec![Wire { from: "web".into(), to: "api".into() }, Wire { from: "web".into(), to: "db".into() }];
        let ids = |id: &str| linkable(&w, id).into_iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("api"), ["blog", "db"], "by name; db is only linked through web");
        assert_eq!(ids("web"), ["blog"]);
    }

    #[test]
    fn wires_link_existing_groups_once_and_undirected() {
        let mut w = two_projects();
        let mut wires = Wires::default();
        let s = |a: &str| a.to_string();
        wires.handle(&Event::AddWire(s("api"), s("web")), &mut w, &mut vec![]);
        wires.handle(&Event::AddWire(s("web"), s("api")), &mut w, &mut vec![]);
        wires.handle(&Event::AddWire(s("api"), s("api")), &mut w, &mut vec![]);
        wires.handle(&Event::AddWire(s("api"), s("absent")), &mut w, &mut vec![]);
        assert_eq!(w.wires, vec![Wire { from: s("api"), to: s("web") }]);
        assert_eq!(w.wires[0].other("web"), "api");
        wires.handle(&Event::RemoveWire(s("web"), s("api")), &mut w, &mut vec![]);
        assert!(w.wires.is_empty());
    }

    #[test]
    fn removing_a_group_drops_its_wires() {
        let mut w = two_projects();
        w.projects.push(Project {
            id: "db".into(),
            name: "db".into(),
            color: [0; 3],
            rect: r(0.0, 900.0),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        });
        let mut wires = Wires::default();
        wires.handle(&Event::AddWire("api".into(), "web".into()), &mut w, &mut vec![]);
        wires.handle(&Event::AddWire("web".into(), "db".into()), &mut w, &mut vec![]);
        wires.handle(&Event::RemoveProject("api".into()), &mut w, &mut vec![]);
        assert_eq!(w.wires, vec![Wire { from: "web".into(), to: "db".into() }]);
    }

    #[test]
    fn linked_chips_line_up_and_wrap_without_overlapping() {
        let size = Vec2::new(80.0, LINKED_ROW_H);
        let row = row_rects(pos2(100.0, 50.0), &[size, size], 1000.0);
        assert_eq!(row[0].min, pos2(100.0, 50.0));
        assert_eq!(row[1].min, pos2(100.0 + 80.0 + CHIP_GAP, 50.0), "same line, left to right");
        let wrapped = row_rects(pos2(100.0, 50.0), &[size, size, size], 300.0);
        assert_eq!(wrapped[1].min.y, 50.0);
        assert_eq!(wrapped[2].min, pos2(100.0, 50.0 + LINKED_ROW_H + CHIP_GAP), "next line from the left");
        assert!(!wrapped[0].intersects(wrapped[1]) && !wrapped[1].intersects(wrapped[2]));
        // A chip wider than the space still goes on the first line.
        let wide = row_rects(pos2(0.0, 0.0), &[Vec2::new(500.0, LINKED_ROW_H)], 300.0);
        assert_eq!(wide[0].min, Pos2::ZERO);
    }
}
