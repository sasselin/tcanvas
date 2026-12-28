//! Wires: links between groups (projects). Every group reachable from the open one, directly or
//! through other groups, is in the header: the first ones as chips, the others in the menu of a
//! "+N". A chip opens that group, its right-click menu removes a direct link (in the "+N" menu, a
//! cross does). The button after them links another group, picked in a searchable list.

use egui::{Color32, CornerRadius, FontId, Id, Modal, Pos2, Rect, RichText, ScrollArea, Sense, TextEdit, Ui, Vec2, pos2, vec2};

use crate::shell::event::Event;
use crate::shell::fuzzy;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets::{self, CONTROL_H, ICON, MENU_ICON, MENU_PAD, list_keys, named, project_atom, project_mark};
use crate::shell::world::{Project, ProjectId, Wire, World};

/// Most linked groups shown as chips in the header.
pub const MAX_CHIPS: usize = 2;
/// Widest name in a chip.
const NAME_MAX: f32 = 130.0;
const PAD: f32 = 8.0;
/// Between the parts of the row.
const GAP: f32 = 2.0;
const CHIP_H: f32 = 30.0;
/// The square of a chip's color, and where its name starts.
const MARK: f32 = 8.0;
const NAME_X: f32 = PAD + MARK + 7.0;
/// Widths of "+N" and of the link button.
const MORE_W: f32 = 36.0;
const ADD_W: f32 = 28.0;
/// Menu of the "+N".
const MENU_W: f32 = 300.0;

/// How many of the linked groups show as chips: the first ones, at most two, fewer when their
/// `widths` do not fit in `room` with the "+N" that stands for the others.
pub fn split_links(widths: &[f32], room: f32) -> usize {
    let fits = |n: usize| row_width(widths, n) <= room;
    (0..=widths.len().min(MAX_CHIPS)).rev().find(|&n| fits(n)).unwrap_or(0)
}

/// Width of the row with `n` chips of these `widths`: the link icon (dropped with the last chip,
/// "+N" says enough), the chips, "+N" if others are left, the link button.
pub fn row_width(widths: &[f32], n: usize) -> f32 {
    let icon = if n == 0 && !widths.is_empty() { 0.0 } else { ICON + GAP };
    let more = if n < widths.len() { MORE_W + GAP } else { 0.0 };
    icon + widths[..n].iter().map(|w| w + GAP).sum::<f32>() + more + ADD_W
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

    /// Widths of the chips of the open group's linked groups, to share the header's room.
    pub fn chip_widths(ui: &Ui, world: &World) -> Vec<f32> {
        let linked = world.space.as_deref().map(|id| world.linked_groups(id)).unwrap_or_default();
        linked.iter().map(|p| NAME_X + widgets::text_width(ui, &p.name, &font()).ceil().min(NAME_MAX) + PAD).collect()
    }

    /// The open group's links in the header: `chips` of them, "+N" for the others, the link button.
    pub fn header_ui(&mut self, ui: &mut Ui, world: &World, chips: usize, events: &mut Vec<Event>) {
        let Some(open) = world.open_group() else { return };
        let linked = world.linked_groups(&open.id);
        let widths = Self::chip_widths(ui, world);
        let (shown, others) = linked.split_at(chips.min(linked.len()));
        ui.spacing_mut().item_spacing.x = GAP;
        if !shown.is_empty() || others.is_empty() {
            let (rect, _) = ui.allocate_exact_size(vec2(ICON, CONTROL_H), Sense::hover());
            widgets::icon_at(ui, rect.min.x, rect.center().y, ICON, Icon::Link, theme::TEXT_DIM);
        }
        for (other, width) in shown.iter().zip(widths) {
            let id = Id::unique(("wire-chip", &open.id, &other.id));
            let resp = widgets::area_button(ui, id, vec2(width, CHIP_H), &(t().linked_project_a11y)(&other.name));
            let (x, y) = (resp.rect.min.x, resp.rect.center().y);
            let mark = Rect::from_center_size(pos2(x + PAD + MARK / 2.0, y), Vec2::splat(MARK));
            ui.painter().rect_filled(mark, CornerRadius::same(2), theme::rgb(other.color));
            widgets::text_at(ui, x + NAME_X, y, widgets::line(ui, &other.name, font(), theme::TEXT, width - NAME_X - PAD + 1.0));
            let resp = resp.on_hover_text((t().linked_group_hint)(&other.name));
            if resp.clicked() {
                resp.surrender_focus();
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
        if !others.is_empty() {
            let more = widgets::area_button(ui, Id::unique(("more-links", &open.id)), vec2(MORE_W, CHIP_H), &(t().more_links_a11y)(others.len()));
            let text = widgets::line(ui, &format!("+{}", others.len()), font(), theme::TEXT, MORE_W);
            widgets::text_at(ui, more.rect.center().x - text.size().x / 2.0, more.rect.center().y, text);
            let names = others.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join("\n");
            let more = more.on_hover_text(names);
            widgets::menu(&more, MENU_W, false, |ui| {
                let room = (ui.ctx().content_rect().height() - 120.0).max(2.0 * CONTROL_H);
                ScrollArea::vertical().max_height(room).min_scrolled_height(room).show(ui, |ui| {
                    for other in others {
                        linked_row(ui, world, &open.id, other, events);
                    }
                });
            });
        }
        let link = widgets::area_button(ui, Id::unique(("link-button", &open.id)), vec2(ADD_W, CONTROL_H), t().link_project);
        widgets::icon_at(ui, link.rect.center().x - MENU_ICON / 2.0, link.rect.center().y, MENU_ICON, Icon::Plus, theme::TEXT_DIM);
        let under = link.rect.left_bottom() + vec2(0.0, 4.0);
        let link = link.on_hover_text(t().link_project_hint);
        if link.clicked() {
            link.surrender_focus();
            self.list = Some(LinkList { project: open.id.clone(), at: under, query: String::new(), selected: 0 });
        }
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

fn font() -> FontId {
    FontId::proportional(14.0)
}

/// A linked group in the menu of the "+N": a click opens it. At the end of the row, the cross that
/// removes the link, or the group it goes through.
fn linked_row(ui: &mut Ui, world: &World, open: &str, other: &Project, events: &mut Vec<Event>) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), CONTROL_H));
    let resp = named(ui.interact(rect, Id::unique(("linked-row", &other.id)), Sense::click()), &(t().linked_project_a11y)(&other.name));
    widgets::row_background(ui, &resp, rect, false);
    let y = rect.center().y;
    let mut right = rect.max.x - MENU_PAD;
    match world.linked_through(open, &other.id) {
        Some(via) => {
            let text = widgets::line(ui, &(t().linked_through)(&via.name), FontId::proportional(12.0), theme::TEXT_DIM, rect.width() / 2.0);
            right -= text.size().x;
            widgets::text_at(ui, right, y, text);
        }
        None => {
            let cross = Rect::from_center_size(pos2(rect.max.x - CONTROL_H / 2.0, y), Vec2::splat(CONTROL_H - 8.0));
            let remove = named(ui.interact(cross, Id::unique(("linked-row-remove", &other.id)), Sense::click()), &(t().remove_link_a11y)(&other.name));
            let hot = remove.hovered() || remove.has_focus();
            widgets::icon_at(ui, cross.center().x - ICON / 2.0, y, ICON, Icon::Close, if hot { theme::FAILED } else { theme::TEXT_DIM });
            right = cross.min.x;
            if remove.on_hover_text(t().remove_link).clicked() {
                events.push(Event::RemoveWire(open.to_string(), other.id.clone()));
                ui.close();
            }
        }
    }
    project_mark(ui.painter(), pos2(rect.min.x + MENU_PAD + 5.0, y), theme::rgb(other.color));
    let x = rect.min.x + MENU_PAD + 17.0;
    widgets::text_at(ui, x, y, widgets::line(ui, &other.name, font(), theme::TEXT, right - PAD - x));
    if resp.clicked() {
        events.push(Event::EnterSpace(other.id.clone()));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::Project;

    fn two_projects() -> World {
        let mut w = World::default();
        for id in ["api", "web"] {
            w.projects.push(Project {
                id: id.into(),
                name: id.into(),
                color: [1, 2, 3],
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
        let mut wires = Wires::default();
        wires.handle(&Event::AddWire("api".into(), "web".into()), &mut w, &mut vec![]);
        wires.handle(&Event::AddWire("web".into(), "db".into()), &mut w, &mut vec![]);
        wires.handle(&Event::RemoveProject("api".into()), &mut w, &mut vec![]);
        assert_eq!(w.wires, vec![Wire { from: "web".into(), to: "db".into() }]);
    }

    #[test]
    fn at_most_two_links_then_a_count() {
        let wide = [80.0; 5];
        assert_eq!(split_links(&[], 1000.0), 0);
        assert_eq!(split_links(&wide[..1], 1000.0), 1);
        assert_eq!(split_links(&wide[..2], 1000.0), 2);
        assert_eq!(split_links(&wide, 1000.0), 2, "then +3");
        // The "+N" counts in the room: two chips fit alone, not with it.
        let room = row_width(&wide[..2], 2);
        assert_eq!((split_links(&wide[..2], room), split_links(&wide, room)), (2, 1));
        assert_eq!(split_links(&wide[..2], room - 1.0), 1, "one gives way to +1");
        assert_eq!(split_links(&wide, 20.0), 0, "only the count and the button");
        assert!(row_width(&wide, 0) < row_width(&wide, 1));
    }
}
