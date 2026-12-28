//! The header's branch button, and its menu: every worktree of the open project's repository with
//! its branch, its folder, what state it is in and the terminals working there; then the way to a
//! new one, and to the cleanup window. A click on a worktree shows its changes. The button is there
//! for every folder in git, even with a single worktree and nothing to clean up.

use egui::{Align, Button, Color32, CornerRadius, FontId, Id, Layout, Rect, RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use protocol::{Worktree, WorktreeList};

use super::{MERGED, Worktrees, age, cleanup, folder_name, view_of, worktree_of};
use crate::features::projects::header::{self, ReposFit, ReposWanted};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::repo::{self, RepoKey};
use crate::shell::theme;
use crate::shell::widgets::{self, CONTROL_H, ICON, MENU_ICON, MENU_PAD};
use crate::shell::world::{World, unix_now};

/// Around what the button shows, and between its parts.
const PAD: f32 = 8.0;
const GAP: f32 = 6.0;
/// The dot that says another worktree calls for the user.
const DOT: f32 = 6.0;
/// Widest branch name in the button.
const BRANCH_MAX: f32 = 260.0;
/// Width of the menu: as in the mockups, more for long branch names, up to a limit.
const MENU_W: f32 = 300.0;
const MENU_MAX_W: f32 = 440.0;
/// First line of a worktree's row: its branch.
const LINE_H: f32 = 28.0;
/// Where the texts of a row start, after its icon.
const TEXT_X: f32 = MENU_PAD + MENU_ICON + 7.0;
/// What the window keeps around the list of worktrees: the header, the menu's other rows, a margin.
const AROUND_LIST: f32 = 200.0;

/// The worktree the project lives in: the one holding its folder, else the main checkout.
fn home<'a>(list: &'a WorktreeList, cwd: Option<&str>) -> Option<&'a Worktree> {
    let own = cwd.and_then(|cwd| worktree_of(cwd, &list.worktrees));
    own.or_else(|| list.worktrees.iter().find(|w| w.main && !w.bare)).or_else(|| list.worktrees.iter().find(|w| !w.bare))
}

fn branch_name(wt: &Worktree) -> &str {
    wt.branch.as_deref().unwrap_or(t().detached_head)
}

/// What the button says: the branch of the project's folder `cwd`, and how many other worktrees
/// there are.
pub fn summary(list: &WorktreeList, cwd: Option<&str>) -> (String, usize) {
    let others = list.worktrees.iter().filter(|w| !w.bare).count().saturating_sub(1);
    (home(list, cwd).map_or(t().detached_head, branch_name).to_string(), others)
}

/// Commits of its own, in a folder that is there: its branch can be reviewed.
fn reviewable(wt: &Worktree) -> bool {
    wt.ahead.is_some_and(|a| a > 0) && !wt.prunable
}

/// What goes on outside the project's own worktree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Elsewhere {
    pub to_review: usize,
    pub to_clean_up: usize,
    pub changed: usize,
}

impl Elsewhere {
    pub fn of(list: &WorktreeList, world: &World) -> Self {
        let home = home(list, world.folder_of(&list.key)).map(|w| &w.path);
        let count = |keep: fn(&Worktree) -> bool| list.worktrees.iter().filter(|w| !w.bare && Some(&w.path) != home && keep(w)).count();
        Self { to_review: if world.review_unsupported { 0 } else { count(reviewable) }, to_clean_up: cleanup::offered(list, world), changed: count(|w| w.dirty == Some(true)) }
    }

    /// Something to do there: the button shows its dot. Uncommitted changes alone are work going
    /// on: they are only said on hover.
    fn calls(self) -> bool {
        self.to_review > 0 || self.to_clean_up > 0
    }

    fn words(self) -> Vec<String> {
        [(self.to_review, t().worktrees_to_review), (self.to_clean_up, t().worktrees_to_clean_up), (self.changed, t().worktrees_changed)]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, text)| text(n))
            .collect()
    }
}

/// The worktree whose changes or review the tab shows, if it is open.
fn in_panel<'a>(list: &'a WorktreeList, world: &World) -> Option<&'a Worktree> {
    let cwd = world.folder_of(&list.key);
    let path = world.reviewed_worktrees.get(&list.key).or(world.viewed_worktrees.get(&list.key)).map(String::as_str);
    world.changes_open.then(|| path.map_or_else(|| home(list, cwd), |path| worktree_of(path, &list.worktrees))).flatten()
}

/// Widths of the button's parts: the branch, "and 2 more" (0: no other worktree), and all the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ButtonWidths {
    pub branch: f32,
    pub others: f32,
    pub fixed: f32,
}

fn font() -> FontId {
    FontId::proportional(14.0)
}

fn strong() -> FontId {
    FontId::new(14.0, fonts::strong())
}

fn small() -> FontId {
    FontId::proportional(12.0)
}

/// Side of the mark of a repository an agent works in.
const MARK: f32 = 9.0;
/// Widest name and branch in the button of one of several repositories.
const REPO_NAME_MAX: f32 = 160.0;
const REPO_BRANCH_MAX: f32 = 140.0;

/// The button of one of several repositories.
struct RepoButton {
    name: String,
    branch: String,
    count: String,
    changes: usize,
    /// Why its folder cannot be read.
    problem: Option<String>,
    elsewhere: Elsewhere,
    /// An agent works in it.
    working: bool,
    /// Of the name, the branch and the count (0: not there), each with the gap before it.
    widths: [f32; 3],
}

impl RepoButton {
    fn width(&self, branch: bool) -> f32 {
        let [name, branch_w, count] = self.widths;
        2.0 * (PAD + ICON) + GAP + name + if branch { branch_w } else { 0.0 } + count + if self.elsewhere.calls() { DOT + GAP } else { 0.0 } + if self.working { MARK + GAP } else { 0.0 }
    }
}

impl Worktrees {
    /// What the branch button needs, to share the header's room. `None`: no button (outside git, or
    /// several repositories: `repo_widths`).
    pub fn button_widths(&self, ui: &Ui, world: &World) -> Option<ButtonWidths> {
        let p = world.open_group()?;
        let list = self.list(&p.id).filter(|_| world.repos(&p.id).is_empty())?;
        let (branch, others) = summary(list, world.folder_of(&list.key));
        let dot = if Elsewhere::of(list, world).calls() { DOT + GAP } else { 0.0 };
        Some(ButtonWidths {
            branch: GAP + widgets::text_width(ui, &branch, &font()).ceil().min(BRANCH_MAX),
            others: if others > 0 { GAP + widgets::text_width(ui, &(t().other_worktrees)(others), &font()).ceil() } else { 0.0 },
            fixed: 2.0 * (PAD + ICON) + GAP + dot,
        })
    }

    /// The branch button and its menu, in the widths left by the header.
    pub fn menu_ui(&mut self, ui: &mut Ui, world: &World, widths: ButtonWidths, events: &mut Vec<Event>) {
        let Some(list) = world.open_group().and_then(|p| self.list(&p.id)) else { return };
        let key = &list.key;
        let (branch, others) = summary(list, world.folder_of(key));
        let elsewhere = Elsewhere::of(list, world);
        let more = (others > 0).then(|| (t().other_worktrees)(others));
        let name = std::iter::once((t().branch_button_a11y)(&branch, more.as_deref().unwrap_or_default().trim())).chain(elsewhere.words()).collect::<Vec<_>>().join(", ");
        let size = vec2(widths.branch + widths.others + widths.fixed, CONTROL_H);
        let button = widgets::area_button(ui, Id::unique(("branch-button", key)), size, &name);
        let (mut x, y) = (button.rect.min.x + PAD, button.rect.center().y);
        widgets::icon_at(ui, x, y, ICON, Icon::Branch, theme::TEXT);
        x += ICON;
        if widths.branch > GAP {
            let shown = widgets::elide_to_width(&branch, widths.branch - GAP, widgets::elide_middle, |s| widgets::text_width(ui, s, &font()));
            widgets::text_at(ui, x + GAP, y, widgets::line(ui, &shown, font(), theme::TEXT, widths.branch));
            x += widths.branch;
        }
        if let Some(more) = more.filter(|_| widths.others > 0.0) {
            widgets::text_at(ui, x + GAP, y, widgets::line(ui, &more, font(), theme::TEXT_DIM, widths.others));
            x += widths.others;
        }
        if elsewhere.calls() {
            ui.painter().circle_filled(pos2(x + GAP + DOT / 2.0, y), DOT / 2.0, theme::FOCUS);
        }
        widgets::icon_at(ui, button.rect.max.x - PAD - ICON, y, ICON, Icon::Down, theme::TEXT);
        let hint = std::iter::once(branch).chain((!elsewhere.words().is_empty()).then(|| elsewhere.words().join(" · "))).chain([t().branch_button_hint.to_string()]).collect::<Vec<_>>().join("\n");
        let button = button.on_hover_text(hint);

        let key = key.clone();
        self.worktrees_menu(ui, world, &key, &button, events);
    }

    /// What the buttons of the open project's repositories need, when it has several.
    pub fn repo_widths(&self, ui: &Ui, world: &World) -> Option<ReposWanted> {
        let id = &world.open_group()?.id;
        let repos = world.repos(id);
        if repos.is_empty() {
            return None;
        }
        let buttons = repos.iter().map(|key| self.repo_button(ui, world, key)).map(|b| [b.width(true), b.width(false)]).collect();
        let kept = world.shown_repos.get(id).and_then(|k| repos.iter().position(|r| r == k));
        Some(ReposWanted { buttons, kept, more: 2.0 * PAD + widgets::text_width(ui, &(t().more_repos)(repos.len()), &font()).ceil() + GAP + ICON })
    }

    fn repo_button(&self, ui: &Ui, world: &World, key: &str) -> RepoButton {
        let list = self.list(key);
        let branch = widgets::visible_text(&list.map(|l| summary(l, world.folder_of(key)).0).unwrap_or_default());
        let elsewhere = list.map(|l| Elsewhere::of(l, world)).unwrap_or_default();
        let name = world.repo_name(key);
        let problem = world.folder_problems.get(key).map(|p| t().problem(p));
        let changes = world.change_counts.get(key).copied().unwrap_or_default();
        // Its folder cannot be read (deleted, say): never "all committed".
        let count = if problem.is_some() {
            "!".to_string()
        } else if changes > 0 {
            format!("±{changes}")
        } else {
            String::new()
        };
        let part = |text: &str, font: &FontId, max: f32| if text.is_empty() { 0.0 } else { GAP + widgets::text_width(ui, text, font).ceil().min(max) };
        let widths = [part(&name, &strong(), REPO_NAME_MAX), part(&branch, &font(), REPO_BRANCH_MAX), part(&count, &small(), f32::INFINITY)];
        RepoButton { name, branch, count, changes, problem, elsewhere, working: world.repo_work.contains_key(key), widths }
    }

    /// The buttons of the open project's repositories, each with its branch menu, then "+N" for those
    /// left out. The one the Changes tab shows always has its button.
    pub fn repos_ui(&mut self, ui: &mut Ui, world: &World, fit: ReposFit, events: &mut Vec<Event>) {
        let Some(p) = world.open_group() else { return };
        let repos = world.repos(&p.id);
        let kept = world.shown_repos.get(&p.id).and_then(|k| repos.iter().position(|r| r == k));
        let picked = header::repos_shown(repos.len(), kept, fit.shown);
        let shown: Vec<&RepoKey> = picked.iter().map(|&i| &repos[i]).collect();
        let left: Vec<&RepoKey> = repos.iter().enumerate().filter(|(i, _)| !picked.contains(i)).map(|(_, r)| r).collect();
        for key in shown {
            let b = self.repo_button(ui, world, key);
            let words = b.elsewhere.words();
            let label = match &b.problem {
                Some(problem) => (t().repo_problem_a11y)(&b.name, problem),
                None => (t().repo_a11y)(&b.name, &b.branch, b.changes),
            };
            let label = std::iter::once(label).chain(b.working.then(|| t().repo_working.to_string())).chain(words.clone()).collect::<Vec<_>>().join(", ");
            // The one picked is where terminals open: said by its fill and outline, and to assistive tools.
            let picked = world.active_repo(&p.id) == Some(key);
            let label = if picked { format!("{label}, {}", t().repo_picked) } else { label };
            let button = widgets::area_button(ui, Id::unique(("branch-button", key)), vec2(b.width(fit.branches), CONTROL_H), &label);
            if button.clicked() && !picked {
                events.push(Event::PickRepo(key.clone()));
            }
            let rect = button.rect;
            if picked && !button.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::SURFACE_HI);
            }
            if !button.has_focus() {
                ui.painter().rect_stroke(rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.0, if picked { theme::FOCUS } else { theme::LINE }), StrokeKind::Inside);
            }
            let (mut x, y) = (rect.min.x + PAD, rect.center().y);
            widgets::icon_at(ui, x, y, ICON, Icon::Branch, if picked { theme::FOCUS } else { theme::TEXT_DIM });
            x += ICON;
            if b.working {
                widgets::status_mark(ui.painter(), pos2(x + GAP + MARK / 2.0, y), MARK, Some(protocol::TermStatus::Running));
                x += GAP + MARK;
            }
            let parts = [
                (&b.name, strong(), theme::TEXT, true),
                (&b.branch, font(), theme::TEXT_DIM, fit.branches),
                (&b.count, small(), if b.problem.is_some() { theme::FAILED } else { theme::TEXT_DIM }, true),
            ];
            for ((text, font, color, on), width) in parts.into_iter().zip(b.widths) {
                if on && width > 0.0 {
                    let text = widgets::elide_to_width(text, width - GAP, widgets::elide_middle, |s| widgets::text_width(ui, s, &font));
                    widgets::text_at(ui, x + GAP, y, widgets::line(ui, &text, font, color, width));
                    x += width;
                }
            }
            if b.elsewhere.calls() {
                ui.painter().circle_filled(pos2(x + GAP + DOT / 2.0, y), DOT / 2.0, theme::FOCUS);
            }
            widgets::icon_at(ui, rect.max.x - PAD - ICON, y, ICON, Icon::Down, theme::TEXT);
            let hint = [widgets::visible_text(world.folder_of(key).unwrap_or_default()), b.branch]
                .into_iter()
                .chain(words)
                .chain([t().pick_repo_button_hint.to_string(), t().branch_button_hint.to_string()])
                .collect::<Vec<_>>()
                .join("\n");
            let button = button.on_hover_text(hint);
            self.worktrees_menu(ui, world, key, &button, events);
        }
        if left.is_empty() {
            return;
        }
        let text = (t().more_repos)(left.len());
        let width = 2.0 * PAD + widgets::text_width(ui, &text, &font()).ceil() + GAP + ICON;
        let more = widgets::area_button(ui, Id::unique(("more-repos", &p.id)), vec2(width, CONTROL_H), &text);
        ui.painter().rect_stroke(more.rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
        widgets::text_at(ui, more.rect.min.x + PAD, more.rect.center().y, widgets::line(ui, &text, font(), theme::TEXT, width));
        widgets::icon_at(ui, more.rect.max.x - PAD - ICON, more.rect.center().y, ICON, Icon::Down, theme::TEXT);
        widgets::menu(&more, MENU_W, false, |ui| {
            widgets::menu_title(ui, t().other_repos, 5.0, 6.0);
            let room = (ui.ctx().content_rect().height() - AROUND_LIST).max(LINE_H * 3.0);
            ScrollArea::vertical().id_salt("more-repos").max_height(room).show(ui, |ui| {
                for key in &left {
                    let b = self.repo_button(ui, world, key);
                    let text = [b.name.as_str(), &b.branch, &b.count].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ");
                    // No room for its button: the picked one is said here.
                    let picked = world.active_repo(&p.id) == Some(*key);
                    let row = ui.push_id(key, |ui| widgets::menu_row(ui, Some(if picked { Icon::Check } else { Icon::Branch }), &widgets::elide_middle(&text, 40))).inner;
                    let row = if picked { widgets::named(row, &format!("{text}, {}", t().repo_picked)) } else { row };
                    if row.on_hover_text(t().pick_repo_hint).clicked() {
                        events.extend([Event::ViewWorktree(key.to_string(), None), Event::PickRepo(key.to_string())]);
                        ui.close();
                    }
                }
            });
        });
    }

    /// The menu of a branch button: the worktrees of the repository `key`, a new one, their cleanup.
    fn worktrees_menu(&mut self, ui: &mut Ui, world: &World, key: &str, button: &egui::Response, events: &mut Vec<Event>) {
        let Some(list) = self.list(key) else { return };
        let elsewhere = Elsewhere::of(list, world);
        let (mut open_create, mut open_cleanup) = (false, false);
        // Measured only for an open menu.
        let width = if egui::Popup::is_any_open(ui.ctx()) || button.clicked() { menu_width(ui, list) } else { MENU_W };
        widgets::menu(button, width, false, |ui| {
            widgets::menu_title(ui, t().worktrees_menu, 5.0, 6.0).on_hover_text(list.repo.as_deref().unwrap_or_default());
            let shown = in_panel(list, world).map(|w| &w.path);
            let room = (ui.ctx().content_rect().height() - AROUND_LIST).max(LINE_H * 3.0);
            ui.scope(|ui| {
                // A floating scroll bar would take the clicks at the right end of the rows.
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                ScrollArea::vertical().id_salt("worktrees").max_height(room).min_scrolled_height(room).show(ui, |ui| {
                    for wt in list.worktrees.iter().filter(|w| !w.bare) {
                        worktree_row(ui, world, list, wt, shown == Some(&wt.path), events);
                    }
                });
            });
            widgets::menu_rule(ui);
            if repo::path_of(key).is_some() && widgets::menu_row(ui, Some(Icon::Plus), t().new_terminal_here).clicked() {
                events.push(Event::NewCardIn { repo: key.to_string(), command: None });
                ui.close();
            }
            let project = repo::project_of(key);
            if world.active_repo(project).is_some_and(|k| k == key) && widgets::menu_row(ui, Some(Icon::Folder), t().unpick_repo).on_hover_text(t().unpick_repo_hint).clicked() {
                events.push(Event::PickRepo(project.to_string()));
                ui.close();
            }
            open_create = widgets::menu_row(ui, Some(Icon::Plus), t().new_worktree_menu).on_hover_text(t().new_worktree_hint).clicked();
            open_cleanup = widgets::menu_row(ui, Some(Icon::Close), &(t().cleanup_button)(elsewhere.to_clean_up)).on_hover_text(t().cleanup_button_hint).clicked();
            if open_create || open_cleanup {
                ui.close();
            }
        });
        if open_cleanup {
            self.open_cleanup(key, world);
        }
        if open_create {
            self.open_create(world, key);
        }
    }
}

/// `↑2 ↓1`, unless the branch is level with the default one.
fn ahead_behind(wt: &Worktree) -> Option<String> {
    match (wt.ahead?, wt.behind?) {
        (0, 0) => None,
        (ahead, behind) => Some(format!("↑{ahead} ↓{behind}")),
    }
}

/// Wide enough for the longest branch and what stands at the end of its line, within limits.
fn menu_width(ui: &Ui, list: &WorktreeList) -> f32 {
    let w = |s: &str| widgets::text_width(ui, s, &font()) + PAD;
    let line = |wt: &Worktree| {
        let end = ahead_behind(wt).map_or(0.0, |s| w(&s)) + if reviewable(wt) { w(t().review_button) + PAD } else { 0.0 } + if wt.dirty == Some(true) { ICON + PAD } else { 0.0 };
        TEXT_X + w(branch_name(wt)) + end + MENU_PAD
    };
    list.worktrees.iter().map(line).fold(MENU_W, f32::max).min(MENU_MAX_W).ceil()
}

/// A worktree, on two lines: its branch, with what there is to review; then its folder, its other
/// states and its terminals, on as many lines as they take.
fn worktree_row(ui: &mut Ui, world: &World, list: &WorktreeList, wt: &Worktree, shown: bool, events: &mut Vec<Event>) {
    let base = list.default_branch.as_deref().unwrap_or_default();
    let folder = if wt.main { t().main_checkout } else { folder_name(wt) };
    let branch = branch_name(wt);
    let width = ui.available_width();
    // The row is under what it holds: a terminal or "Review" takes its own clicks.
    let row = ui.scope_builder(UiBuilder::new().id_salt(("worktree", &wt.path)).sense(Sense::click()), |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let background = ui.painter().add(Shape::Noop);
        let (_, line) = ui.allocate_space(vec2(width, LINE_H));
        let y = line.center().y + 1.0;
        widgets::icon_at(ui, line.min.x + MENU_PAD, y, MENU_ICON, Icon::Branch, theme::TEXT);
        let end = ui.scope_builder(UiBuilder::new().max_rect(line.shrink2(vec2(MENU_PAD, 0.0))).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = PAD;
            let disabled = first_line_end(ui, world, list, wt, base, events);
            (ui.available_rect_before_wrap().max.x, disabled)
        });
        let (end, disabled) = end.inner;
        let x = line.min.x + TEXT_X;
        let font = if shown { FontId::new(14.0, fonts::strong()) } else { font() };
        let text = widgets::elide_to_width(branch, end - x, widgets::elide_middle, |s| widgets::text_width(ui, s, &font));
        let text = widgets::line(ui, &text, font, theme::TEXT, end - x);
        let label = ui.interact(Rect::from_min_size(pos2(x, line.min.y), vec2(text.size().x, LINE_H)), ui.scope_id().with("branch"), Sense::hover());
        label.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, branch));
        widgets::text_at(ui, x, y, text);
        let top = line.max.y - 3.0;
        let details = Rect::from_min_max(pos2(x, top), pos2(line.max.x - MENU_PAD, top + 18.0));
        let folder_end = ui.scope_builder(UiBuilder::new().max_rect(details).layout(Layout::left_to_right(Align::Center).with_main_wrap(true)), |ui| {
            ui.spacing_mut().item_spacing = vec2(PAD, 2.0);
            ui.spacing_mut().interact_size.y = 18.0;
            second_line(ui, world, wt, folder, base, events)
        });
        ui.add_space(5.0);
        // What has its own hint: the end of the first line, and all that follows the folder.
        let hinted = [Rect::from_min_max(pos2(end, line.min.y), line.max), Rect::from_min_max(pos2(folder_end.inner, top), pos2(line.max.x, f32::INFINITY))];
        (background, hinted, disabled)
    });
    let (background, hinted, disabled) = row.inner;
    let resp = row.response;
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, shown, folder));
    let corners = CornerRadius::same(theme::RADIUS);
    if shown || resp.hovered() {
        ui.painter().set(background, Shape::rect_filled(resp.rect, corners, theme::SURFACE_HI));
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect, corners, Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
    }
    let commit = wt.last_commit.map(|time| (t().last_commit)(&age(unix_now(), time)));
    let hint = [Some(branch.to_string()), Some(wt.path.clone()), commit, Some(t().show_worktree_changes.to_string())].into_iter().flatten().collect::<Vec<_>>().join("\n");
    let pointer = ui.ctx().pointer_hover_pos();
    let over_hinted = pointer.is_some_and(|p| hinted.iter().any(|r| r.contains(p)));
    // A disabled "Review" lets the click through to the row: it must do nothing.
    let over_disabled = pointer.is_some_and(|p| disabled.is_some_and(|r| r.contains(p)));
    let resp = if over_hinted { resp } else { resp.on_hover_text(hint) };
    if resp.clicked() && !over_disabled {
        let view = view_of(wt, list, world.folder_of(&list.key));
        events.push(Event::ViewWorktree(list.key.clone(), view));
        ui.close();
    }
}

/// From the right: the review, the commits ahead and behind, the uncommitted changes. Returns where
/// the review is while it is disabled.
fn first_line_end(ui: &mut Ui, world: &World, list: &WorktreeList, wt: &Worktree, base: &str, events: &mut Vec<Event>) -> Option<Rect> {
    let mut disabled = None;
    if reviewable(wt) {
        let button = ui.add_enabled(!world.review_unsupported, Button::new(RichText::new(t().review_button).color(theme::FOCUS)).small());
        disabled = world.review_unsupported.then_some(button.rect);
        if button.on_hover_text(t().review_button_hint).on_disabled_hover_text(t().review_agent_too_old).clicked() {
            events.push(Event::ReviewWorktree { project: list.key.clone(), path: wt.path.clone() });
            ui.close();
        }
    }
    if let Some(text) = ahead_behind(wt) {
        ui.label(RichText::new(text).color(theme::TEXT_DIM)).on_hover_text((t().ahead_behind_hint)(base));
    }
    if wt.dirty == Some(true) {
        widgets::mark(ui, icons::atom(Icon::Edit, ICON, Some(theme::TEXT_DIM)), t().worktree_dirty_hint);
    }
    disabled
}

/// The folder, whether it is merged, locked or missing, then its terminals. Returns where the folder
/// ends.
fn second_line(ui: &mut Ui, world: &World, wt: &Worktree, folder: &str, base: &str, events: &mut Vec<Event>) -> f32 {
    let small = |text: &str, color: Color32| RichText::new(text).size(12.0).color(color);
    // What no longer fits goes to the next line whole, never folded in the little room left.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    // The row has this name already: not said twice to assistive tools.
    let text = widgets::line(ui, folder, FontId::proportional(12.0), theme::TEXT_DIM, ui.available_width());
    let (rect, _) = ui.allocate_exact_size(vec2(text.size().x, 18.0), Sense::hover());
    widgets::text_at(ui, rect.min.x, rect.center().y + 1.0, text);
    if wt.merged == Some(true) {
        widgets::icon_label(ui, Icon::Check, small(t().merged, MERGED), MERGED).on_hover_text((t().merged_hint)(base));
    }
    if wt.locked {
        let label = ui.label(small(t().locked, theme::TEXT_DIM));
        if let Some(reason) = &wt.lock_reason {
            label.on_hover_text(reason);
        }
    }
    if wt.prunable {
        ui.label(small(t().prunable, theme::WARNING)).on_hover_text(t().prunable_hint);
    }
    let mut any = false;
    for card in world.cards.iter().filter(|c| world.card_worktrees.get(&c.id).is_some_and(|w| w.path == wt.path)) {
        any = true;
        let title = world.told_apart(card);
        let said = card.status_word().unwrap_or(t().no_status);
        let shown = widgets::elide_middle(&title, 24);
        // The button has a scope of its own (its id), which does not go to the next line by itself.
        let padding = 2.0 * ui.spacing().button_padding.x + ui.spacing().icon_spacing;
        let needed = widgets::text_width(ui, &shown, &FontId::proportional(12.0)) + ICON + padding;
        if needed > ui.available_size_before_wrap().x {
            ui.end_row();
        }
        let shown = small(&shown, theme::TEXT);
        let button = ui.push_id(&card.id, |ui| widgets::named(ui.add(Button::new((widgets::status_atom(card.status()), shown)).small()), &title)).inner;
        if button.on_hover_text(format!("{title} · {said}\n{}", t().go_to_terminal)).clicked() {
            events.push(Event::GoToCard(card.id.clone()));
            ui.close();
        }
    }
    if !any {
        ui.label(small(t().no_terminal_here, theme::TEXT_DIM));
    }
    rect.max.x
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::shell::i18n::{self, Lang};
    use crate::shell::world::Project;

    fn wt(path: &str, branch: Option<&str>) -> Worktree {
        Worktree {
            path: path.into(),
            head: None,
            branch: branch.map(String::from),
            detached: branch.is_none(),
            main: path == "/home/me/shop",
            bare: false,
            locked: false,
            lock_reason: None,
            prunable: false,
            dirty: Some(false),
            ahead: Some(0),
            behind: Some(0),
            merged: None,
            last_commit: None,
            branch_deletable: false,
            reflog_commits: false,
            new_branch: false,
            status_mark: None,
        }
    }

    fn list(worktrees: Vec<Worktree>) -> WorktreeList {
        WorktreeList { key: "p".into(), repo: Some("/home/me/shop".into()), default_branch: Some("main".into()), worktrees, merged_branches: vec![] }
    }

    fn world(cwd: &str) -> World {
        let mut w = World::default();
        let id = w.new_project("shop".into());
        let p: &mut Project = w.projects.iter_mut().find(|p| p.id == id).unwrap();
        (p.id, p.cwd) = ("p".into(), Some(cwd.into()));
        w.space = Some("p".into());
        w
    }

    #[test]
    fn the_menu_says_the_branch_and_how_many_others() {
        let mut bare = wt("/srv/shop.git", None);
        bare.bare = true;
        let l = list(vec![wt("/home/me/shop", Some("main")), wt("/home/me/shop-taxes", Some("taxes")), wt("/home/me/shop/.claude/worktrees/pdf", Some("feat/pdf")), bare]);
        assert_eq!(summary(&l, Some("/home/me/shop/src")), ("main".into(), 2), "a bare entry has no files");
        assert_eq!(summary(&l, Some("/home/me/shop-taxes")), ("taxes".into(), 2), "the branch of the project's own folder");
        assert_eq!(summary(&l, Some("~/elsewhere")), ("main".into(), 2), "unknown: the main checkout");
        assert_eq!(summary(&list(vec![wt("/home/me/shop", Some("main"))]), None), ("main".into(), 0));
    }

    #[test]
    fn a_detached_head_is_named() {
        for (lang, name) in [(Lang::Fr, "HEAD détachée"), (Lang::En, "detached HEAD")] {
            i18n::set(lang);
            assert_eq!(summary(&list(vec![wt("/home/me/shop", None)]), Some("/home/me/shop")), (name.into(), 0));
        }
    }

    #[test]
    fn the_button_calls_for_a_review_or_a_cleanup_elsewhere() {
        let mut w = world("/home/me/shop");
        let mut l = list(vec![Worktree { dirty: Some(true), ahead: Some(4), ..wt("/home/me/shop", Some("main")) }, wt("/home/me/shop-a", Some("a"))]);
        assert_eq!(Elsewhere::of(&l, &w), Elsewhere::default(), "the project's own worktree is not elsewhere");
        l.worktrees[1].dirty = Some(true);
        let changed = Elsewhere::of(&l, &w);
        assert!(changed == Elsewhere { changed: 1, ..Elsewhere::default() } && !changed.calls(), "work going on");
        l.worktrees[1].ahead = Some(2);
        assert!(Elsewhere::of(&l, &w).calls());
        w.review_unsupported = true;
        assert!(!Elsewhere::of(&l, &w).calls(), "the agent cannot review");
        l.worktrees[1] = Worktree { merged: Some(true), ..wt("/home/me/shop-a", Some("a")) };
        assert_eq!(Elsewhere::of(&l, &w).to_clean_up, 1);
        // Nothing but the main checkout, and a merged branch.
        l.worktrees.truncate(1);
        l.merged_branches = vec![protocol::MergedBranch { name: "fix/typo".into(), last_commit: None }];
        assert_eq!(Elsewhere::of(&l, &w), Elsewhere { to_clean_up: 1, ..Elsewhere::default() });
        l.merged_branches.clear();
        l.worktrees.push(Worktree { prunable: true, dirty: None, ahead: Some(3), ..wt("/home/me/shop-gone", Some("gone")) });
        assert_eq!(Elsewhere::of(&l, &w), Elsewhere { to_clean_up: 1, ..Elsewhere::default() }, "a missing folder is cleaned up, never reviewed");
    }

    #[test]
    fn the_worktree_in_the_panel_is_the_one_viewed_or_reviewed() {
        let mut w = world("/home/me/shop/src");
        let l = list(vec![wt("/home/me/shop", Some("main")), wt("/home/me/shop-a", Some("a")), wt("/home/me/shop-b", Some("b"))]);
        let shown = |w: &World| in_panel(&l, w).map(|w| w.path.clone());
        assert_eq!(shown(&w), None, "panel closed");
        w.changes_open = true;
        assert_eq!(shown(&w).as_deref(), Some("/home/me/shop"), "the project's folder");
        w.viewed_worktrees.insert("p".into(), "/home/me/shop-a".into());
        assert_eq!(shown(&w).as_deref(), Some("/home/me/shop-a"));
        w.reviewed_worktrees.insert("p".into(), "/home/me/shop-b/".into());
        assert_eq!(shown(&w).as_deref(), Some("/home/me/shop-b"), "the review wins");
    }
}
