//! The Changes tab of a group whose folder holds several repositories: they are listed together, each
//! under its name and branch, or one alone (its files, then its commits). The diff on the right is of
//! the one chosen: by a click, or by "Follow", which goes where something was modified last.

use egui::{CornerRadius, FontId, Stroke, StrokeKind, Ui, vec2};

use super::list::{FILES_SHOWN, listed, note, title_row};
use super::{Changes, LIST_PAD, Target, newest_at, shown_key};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::repo::{self, RepoKey};
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::{World, unix_now};

/// Height of a repository's line, and the room of its icon.
const REPO_H: f32 = 30.0;
const ICON_W: f32 = widgets::ICON + 7.0;
/// Up to this many, every repository has its button above the list; beyond, those with changes.
const ALL_BUTTONS: usize = 4;

impl Changes {
    /// The repositories the tab of a group is about: those shown, then its own folder when files
    /// were modified in it outside them. For most groups, the folder alone.
    pub(super) fn repos_of(&self, world: &World, project: &str) -> Vec<RepoKey> {
        let mut keys = world.repos(project);
        // In git, its folder is one of those repositories.
        if keys.is_empty() || self.sets.get(project).is_some_and(|s| !s.git && !s.files.is_empty()) {
            keys.push(project.to_string());
        }
        keys
    }

    /// Those listed now: all of them, or the chosen one alone.
    pub(super) fn listed_repos(&self, world: &World, project: &str) -> Vec<RepoKey> {
        let all = self.repos_of(world, project);
        match self.chosen.get(project) {
            Some(one) if self.narrowed.contains(project) && all.contains(one) => vec![one.clone()],
            _ => all,
        }
    }

    /// The repository whose diff or review the tab shows.
    pub(super) fn panel_repo(&self, world: &World) -> Option<RepoKey> {
        let project = &self.panel_project(world)?.id;
        let all = self.repos_of(world, project);
        self.chosen.get(project).filter(|k| all.contains(k)).or(all.first()).cloned()
    }

    /// Shows this repository alone.
    pub(super) fn narrow(&mut self, of: &str) {
        let project = repo::project_of(of).to_string();
        self.chosen.insert(project.clone(), of.to_string());
        self.narrowed.insert(project);
    }

    /// Picks this repository: shown alone, and where new terminals open.
    pub(super) fn pick(&mut self, of: &str) {
        self.narrow(of);
        // The group's own folder, outside its repositories, is where they open anyway.
        let project = repo::project_of(of).to_string();
        if repo::path_of(of).is_some() {
            self.picked.insert(project, of.to_string());
        } else {
            self.picked.remove(&project);
        }
    }

    /// The repository a worktree is of, among those of a group (`project`: its id, or already the
    /// repository's key).
    pub(super) fn repo_of_worktree(&self, world: &World, project: &str, path: &str) -> RepoKey {
        if repo::path_of(project).is_some() {
            return project.to_string();
        }
        let lists = |key: &RepoKey| self.lists.get(key).is_some_and(|l| l.worktrees.iter().any(|w| super::review::same_path(&w.path, path)));
        world.repos(project).into_iter().find(lists).unwrap_or_else(|| world.repo_holding(project, path))
    }

    /// The group's count and last modification, all its repositories together.
    pub(super) fn recount(&self, project: &str, world: &mut World) {
        let repos = world.repos(project);
        if repos.is_empty() && !self.sets.contains_key(project) {
            // Nothing known of its folder.
            world.change_counts.remove(project);
            return;
        }
        let of = |key: &str| self.sets.get(key).map_or(&[][..], |s| s.files.as_slice());
        // Its own folder too, unless it is one of those repositories.
        let own = self.sets.get(project).filter(|s| !s.git || repos.is_empty()).map_or(&[][..], |s| s.files.as_slice());
        let files = || repos.iter().map(|k| of(k)).chain([own]).flatten();
        let (count, last) = (files().count(), files().map(|f| f.mtime).max());
        world.change_counts.insert(project.to_string(), count);
        if let Some(last) = last {
            world.file_activity.insert(project.to_string(), last);
        }
    }

    /// "Follow", in a group with several repositories: the one modified last is shown, unless one is
    /// shown alone or a review is being read.
    pub(super) fn choose_newest(&mut self, project: &str, world: &World) {
        if world.repos(project).is_empty() || self.narrowed.contains(project) || self.chosen.get(project).is_some_and(|k| self.reviewing(k)) {
            return;
        }
        let newest = |of: &RepoKey| self.sets.get(&shown_key(world, of)).and_then(newest_at);
        // On a tie, the one shown stays.
        let shown = self.chosen.get(project);
        let last = self.repos_of(world, project).into_iter().filter_map(|of| newest(&of).map(|(at, target)| (at, Some(&of) == shown, of, target))).max_by_key(|(at, on, ..)| (*at, *on));
        if let Some((_, _, of, target)) = last {
            self.selected.insert(shown_key(world, &of), target);
            self.chosen.insert(project.to_string(), of);
        }
    }

    /// What a repository is called in the tab: the group's own folder is what is outside them.
    pub(super) fn repo_label(&self, world: &World, project: &str, of: &str) -> String {
        if of == project { t().outside_repos.to_string() } else { world.repo_name(of) }
    }

    /// Lists every repository together, none picked: by their working changes only, so no review stays
    /// open.
    pub(super) fn list_all(&mut self, project: &str, world: &World) {
        for key in self.repos_of(world, project) {
            self.reviewing.remove(&key);
        }
        self.narrowed.remove(project);
        self.picked.remove(project);
        if self.follow {
            self.choose_newest(project, world);
        }
    }

    /// The buttons that list all the repositories, or one alone.
    pub(super) fn repo_filter_ui(&mut self, ui: &mut Ui, world: &World, project: &str, of: &str) {
        let (all, narrowed) = (self.repos_of(world, project), self.narrowed.contains(project));
        let changed = |k: &RepoKey| self.sets.get(&shown_key(world, k)).is_some_and(|s| !s.files.is_empty());
        let buttons: Vec<(RepoKey, String)> =
            all.iter().filter(|k| all.len() <= ALL_BUTTONS || (narrowed && *k == of) || changed(k)).map(|k| (k.clone(), self.repo_label(world, project, k))).collect();
        let mut picked = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
            ui.horizontal_wrapped(|ui| {
                if widgets::segment(ui, !narrowed, true, t().all_repos).on_hover_text(t().all_repos_hint).clicked() {
                    picked = Some(None);
                }
                for (key, name) in &buttons {
                    let on = narrowed && key == of;
                    if widgets::segment_width(ui, &widgets::elide_middle(name, 28)) > ui.available_size_before_wrap().x {
                        ui.end_row();
                    }
                    let resp = ui.push_id(key, |ui| widgets::segment(ui, on, true, &widgets::elide_middle(name, 28))).inner;
                    if resp.on_hover_text(format!("{}\n{}", widgets::visible_text(world.folder_of(key).unwrap_or_default()), t().repo_alone_hint)).clicked() {
                        picked = Some(Some(key.clone()));
                    }
                }
            });
        });
        ui.add_space(4.0);
        match picked {
            Some(Some(key)) => self.pick(&key),
            Some(None) => self.list_all(project, world),
            None => {}
        }
    }

    /// Every repository of the group, with its uncommitted files.
    pub(super) fn groups_ui(&mut self, ui: &mut Ui, world: &World, project: &str, events: &mut Vec<Event>) {
        let now = unix_now();
        for of in self.repos_of(world, project) {
            let key = shown_key(world, &of);
            let label = self.repo_label(world, project, &of);
            let Some(set) = self.sets.get(&key).cloned() else {
                title_row(ui, &label, None, None);
                note(ui, t().waiting_for_agent);
                continue;
            };
            let branch = widgets::visible_text(set.branch.as_deref().or(set.detached.then_some(t().detached_head)).unwrap_or_default());
            if group_row(ui, &of, &label, &branch, &set, &widgets::visible_text(set.root.as_deref().unwrap_or_default())) {
                self.pick(&of);
            }
            if let Some(problem) = &set.error {
                note(ui, &t().problem(problem));
            }
            let chosen = self.selected(&key).filter(|_| self.panel_repo(world).as_ref() == Some(&of)).and_then(|path| set.files.iter().position(|f| f.path == path));
            let all = self.all_files.contains(&key);
            ui.push_id(&of, |ui| {
                for i in listed(set.files.len(), chosen, all) {
                    let f = &set.files[i];
                    if self.file_row(ui, f, &(t().repo_file)(&label, &f.path), 0.0, now, chosen == Some(i)) {
                        self.follow = false;
                        self.chosen.insert(project.to_string(), of.clone());
                        self.reviewing.remove(&of);
                        self.select(&key, Target::File(f.path.clone()), events);
                    }
                }
                if set.files.len() > FILES_SHOWN && super::list::more_row(ui, &key, set.files.len(), all) && !self.all_files.remove(&key) {
                    self.all_files.insert(key.clone());
                }
                if set.truncated {
                    note(ui, t().list_truncated);
                }
            });
            ui.add_space(6.0);
        }
        if let Some(n) = self.sets.get(project).map(|s| s.repos_omitted).filter(|n| *n > 0) {
            note(ui, &(t().repos_omitted)(n));
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
}

/// A repository's line: its name, its branch, its lines added and removed (or that all is
/// committed). Returns whether it was clicked.
fn group_row(ui: &mut Ui, of: &str, name: &str, branch: &str, set: &protocol::ChangeSet, folder: &str) -> bool {
    let id = ui.scope_id().with(("repo", of));
    let resp = widgets::area_button(ui, id, vec2(ui.available_width(), REPO_H), &(t().repo_a11y)(name, branch, set.files.len()));
    let (rect, y) = (resp.rect, resp.rect.center().y);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
    }
    let (strong, small) = (FontId::new(14.0, fonts::strong()), FontId::proportional(12.0));
    widgets::icon_at(ui, rect.min.x + LIST_PAD, y, widgets::ICON, if set.git { Icon::Branch } else { Icon::Folder }, theme::TEXT_DIM);
    let mut right = rect.max.x - LIST_PAD;
    let (added, removed) = set.files.iter().fold((0, 0), |(a, r), f| (a + u64::from(f.added.unwrap_or(0)), r + u64::from(f.removed.unwrap_or(0))));
    let ends = match (set.git, set.files.is_empty()) {
        (true, true) => vec![(t().repo_clean.to_string(), theme::TEXT_DIM)],
        (true, false) => vec![(format!("−{removed}"), theme::REMOVED), (format!("+{added}"), theme::ADDED)],
        _ => vec![],
    };
    for (text, color) in ends {
        let galley = widgets::line(ui, &text, small.clone(), color, f32::INFINITY);
        right -= galley.size().x;
        widgets::text_at(ui, right, y, galley);
        right -= 8.0;
    }
    let x = rect.min.x + LIST_PAD + ICON_W;
    let name = widgets::line(ui, name, strong, theme::TEXT, right - x);
    let after = x + name.size().x + 8.0;
    widgets::text_at(ui, x, y, name);
    if right - after > 24.0 && !branch.is_empty() {
        let shown = widgets::elide_to_width(branch, right - after, widgets::elide_middle, |s| widgets::text_width(ui, s, &small));
        widgets::text_at(ui, after, y, widgets::line(ui, &shown, small, theme::TEXT_DIM, right - after));
    }
    resp.on_hover_text(format!("{folder}\n{branch}\n{}", t().repo_alone_hint)).clicked()
}
