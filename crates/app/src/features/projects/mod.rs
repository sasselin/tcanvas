//! Projects (groups): a card explicitly belongs to a group (`Card::project`), and the open group
//! is the only one shown, its terminals as tiles. A group can be linked to a folder.

use std::collections::BTreeMap;

use egui::{Align2, CornerRadius, FontId, Id, Key, Painter, Rect, Sense, TextEdit, Ui, Vec2, pos2, vec2};

mod add_repo;
mod folder_picker;
pub mod header;

use crate::shell::event::{Event, Notice};
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::repo;
use crate::shell::theme;
use crate::shell::widgets::{self, confirm};
use crate::shell::world::{CardId, CommandTemplate, PROJECT_COLORS, Project, ProjectId, QuickMessage, World};
use add_repo::{Act, AddRepo};
use folder_picker::{Choice, FolderPicker};
use protocol::AgentCmd;

/// A row of a group's named list, edited in a dialog: a command template or a quick message.
trait Row: Clone + Default + PartialEq {
    fn name(&self) -> &str;
    fn name_mut(&mut self) -> &mut String;
    /// The command or the text.
    fn body(&self) -> &str;
    fn body_mut(&mut self) -> &mut String;
    /// The "press Enter after" flag, for rows that have one.
    fn enter_mut(&mut self) -> Option<&mut bool> {
        None
    }
    /// The "starts the group's tasks" flag, for rows that have one (at most one row has it on).
    fn task_mut(&mut self) -> Option<&mut bool> {
        None
    }
    fn renamed(&self, name: String) -> Self;
}

impl Row for CommandTemplate {
    fn name(&self) -> &str {
        &self.name
    }
    fn name_mut(&mut self) -> &mut String {
        &mut self.name
    }
    fn body(&self) -> &str {
        &self.command
    }
    fn body_mut(&mut self) -> &mut String {
        &mut self.command
    }
    fn task_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.task)
    }
    fn renamed(&self, name: String) -> Self {
        Self { name, ..self.clone() }
    }
}

impl Row for QuickMessage {
    fn name(&self) -> &str {
        &self.name
    }
    fn name_mut(&mut self) -> &mut String {
        &mut self.name
    }
    fn body(&self) -> &str {
        &self.text
    }
    fn body_mut(&mut self) -> &mut String {
        &mut self.text
    }
    fn enter_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.enter)
    }
    fn renamed(&self, name: String) -> Self {
        Self { name, ..self.clone() }
    }
}

/// A group's rows being edited, in a dialog.
struct RowEditor<R> {
    project: ProjectId,
    rows: Vec<R>,
    /// The group's rows when the editor opened: anything else is unsaved.
    saved: Vec<R>,
    /// Escape with unsaved changes: asking whether to discard them.
    confirm_discard: bool,
}

impl<R: Row> RowEditor<R> {
    /// On the group's rows, or one empty row to fill when it has none.
    fn open(project: &ProjectId, saved: &[R]) -> Self {
        let mut rows = saved.to_vec();
        if rows.is_empty() {
            rows.push(R::default());
        }
        Self { project: project.clone(), rows, saved: saved.to_vec(), confirm_discard: false }
    }
}

/// What an editor dialog says, per kind of row.
struct EditorTexts {
    id: &'static str,
    title: fn(&str) -> String,
    help: &'static str,
    body: &'static str,
    name_hint: &'static str,
    body_hint: &'static str,
    /// The body is code (monospace, no wrapping).
    code: bool,
    add: &'static str,
    discard_question: &'static str,
}

fn template_texts() -> EditorTexts {
    let t = t();
    EditorTexts {
        id: "command-templates",
        title: t.templates_title,
        help: t.templates_help,
        body: t.template_command,
        name_hint: t.template_name_hint,
        body_hint: t.template_command_hint,
        code: true,
        add: t.add_template,
        discard_question: t.discard_template_changes,
    }
}

fn message_texts() -> EditorTexts {
    let t = t();
    EditorTexts {
        id: "quick-messages",
        title: t.messages_title,
        help: t.messages_help,
        body: t.message_text,
        name_hint: t.message_name_hint,
        body_hint: t.message_text_hint,
        code: false,
        add: t.add_message_row,
        discard_question: t.discard_message_changes,
    }
}

/// Longest template name shown whole in the menu.
const MENU_NAME_CHARS: usize = 32;

/// Rows as saved from the editor: rows without a body are dropped, a row without a name is named
/// after the first line of its body, and a name already taken gets a number (` (2)`). The body
/// itself is kept as typed.
fn clean_rows<R: Row>(rows: &[R]) -> Vec<R> {
    let mut out: Vec<R> = Vec::new();
    let mut task_taken = false;
    for r in rows.iter().filter(|r| !r.body().trim().is_empty()) {
        let base: String = match r.name().trim() {
            "" => r.body().trim().lines().next().unwrap_or_default().chars().take(40).collect(),
            name => name.to_string(),
        };
        let taken = |n: &str| out.iter().any(|t| t.name() == n);
        let name = (1..).map(|k| if k == 1 { base.clone() } else { format!("{base} ({k})") }).find(|n| !taken(n)).expect("a free name");
        let mut row = r.renamed(name);
        // One row at most starts the tasks: the first one ticked.
        if let Some(task) = row.task_mut() {
            *task = *task && !task_taken;
            task_taken |= *task;
        }
        out.push(row);
    }
    out
}

/// Templates as saved from the editor (see `clean_rows`).
pub fn clean_templates(rows: &[CommandTemplate]) -> Vec<CommandTemplate> {
    clean_rows(rows)
}

/// Quick messages as saved from the editor (see `clean_rows`); each keeps its Enter flag.
pub fn clean_messages(rows: &[QuickMessage]) -> Vec<QuickMessage> {
    clean_rows(rows)
}

/// An editor dialog: one name and one body per row (and the Enter flag of a message).
/// `Some(true)`: save, `Some(false)`: close without saving, `None`: still open.
fn rows_dialog<R: Row>(ctx: &egui::Context, editor: &mut RowEditor<R>, group: &str, texts: &EditorTexts) -> Option<bool> {
    let mut result = None;
    egui::Modal::new(Id::unique(texts.id)).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.label(egui::RichText::new((texts.title)(group)).family(fonts::strong()).size(16.0));
        ui.add_space(2.0);
        ui.label(egui::RichText::new(texts.help).color(theme::TEXT_DIM));
        ui.add_space(6.0);
        let mut remove = None;
        let mut task_row = None;
        egui::ScrollArea::vertical().max_height((ctx.content_rect().height() * 0.6).max(160.0)).show(ui, |ui| {
            for (k, row) in editor.rows.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(t().template_name);
                    ui.add(TextEdit::singleline(row.name_mut()).hint_text(texts.name_hint).desired_width(180.0).id(Id::unique((texts.id, "name", k))));
                    if ui.button(t().remove_template).clicked() {
                        remove = Some(k);
                    }
                });
                ui.label(texts.body);
                let mut body = TextEdit::multiline(row.body_mut()).hint_text(texts.body_hint).desired_rows(2).desired_width(f32::INFINITY);
                if texts.code {
                    body = body.code_editor();
                }
                ui.add(body.id(Id::unique((texts.id, "body", k))));
                if let Some(enter) = row.enter_mut() {
                    ui.checkbox(enter, t().message_enter);
                }
                if let Some(task) = row.task_mut()
                    && ui.checkbox(task, t().template_starts_tasks).on_hover_text(t().template_starts_tasks_hint).changed()
                    && *task
                {
                    task_row = Some(k);
                }
                // A task command whose placeholders cannot be expanded safely is refused at Start:
                // said here, where it is written.
                if row.task_mut().is_some_and(|t| *t) {
                    for (what, spot) in protocol::task_command::expand_task_command(row.body()).refused {
                        ui.label(egui::RichText::new((t().start_placeholder_refused)(&what, (t().task_spot)(spot))).small().color(theme::FAILED));
                    }
                }
                ui.separator();
            }
        });
        // One template starts the tasks: ticking one unticks the others.
        if let Some(k) = task_row {
            for (i, row) in editor.rows.iter_mut().enumerate() {
                if let Some(task) = row.task_mut() {
                    *task = i == k;
                }
            }
        }
        if let Some(k) = remove {
            editor.rows.remove(k);
        }
        if widgets::icon_button(ui, Icon::Plus, texts.add, true).clicked() {
            editor.rows.push(R::default());
        }
        ui.add_space(8.0);
        if editor.confirm_discard {
            ui.label(egui::RichText::new(texts.discard_question).family(fonts::strong()));
            ui.horizontal(|ui| {
                if ui.button(t().discard).clicked() {
                    result = Some(false);
                }
                if ui.button(t().keep_editing).clicked() {
                    editor.confirm_discard = false;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui.button(t().save).clicked() {
                    result = Some(true);
                }
                // Like Escape: unsaved changes are never thrown away without asking.
                if ui.button(t().cancel).clicked() {
                    if clean_rows(&editor.rows) != editor.saved {
                        editor.confirm_discard = true;
                    } else {
                        result = Some(false);
                    }
                }
            });
        }
    });
    // A click outside never closes it (a long prompt would be lost); Escape closes it, after
    // asking when there are unsaved changes (a second Escape keeps editing).
    if result.is_none() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        if editor.confirm_discard {
            editor.confirm_discard = false;
        } else if clean_rows(&editor.rows) != editor.saved {
            editor.confirm_discard = true;
        } else {
            result = Some(false);
        }
    }
    result
}

/// A template's name in the menu: cut at `MENU_NAME_CHARS`, with an ellipsis.
pub fn menu_name(name: &str) -> String {
    if name.chars().count() <= MENU_NAME_CHARS {
        return name.to_string();
    }
    format!("{}…", name.chars().take(MENU_NAME_CHARS - 1).collect::<String>())
}

/// Rename in progress, directly in the header.
struct Editing {
    id: ProjectId,
    text: String,
    /// First frame: give focus and select everything.
    fresh: bool,
}

#[derive(Default)]
pub struct Projects {
    /// Linked-folder picker, open for a group.
    picker: Option<FolderPicker>,
    /// "Add a repository", while it is open.
    add_repo: Option<AddRepo>,
    /// The repositories asked for and not answered, by request: their project and name.
    adding: BTreeMap<u64, (ProjectId, String)>,
    next_add: u64,
    /// The agent is too old to create or clone one.
    cannot_add: bool,
    editing: Option<Editing>,
    /// Group close requested, awaiting confirmation.
    confirm_close: Option<ProjectId>,
    /// Command templates being edited.
    templates: Option<RowEditor<CommandTemplate>>,
    /// Quick messages being edited.
    messages: Option<RowEditor<QuickMessage>>,
}

/// Member terminals of the group.
pub fn cards_in(world: &World, id: &str) -> Vec<CardId> {
    world.members(id).map(|c| c.id.clone()).collect()
}

/// Confirmation text: each terminal, and what is running in it.
pub fn close_message(world: &World, id: &str) -> (String, String) {
    let name = world.project(id).map(|p| p.name.as_str()).unwrap_or("?");
    let cards = cards_in(world, id);
    let title = (t().close_group_title)(name);
    if cards.is_empty() {
        return (title, t().close_empty_group.into());
    }
    let mut body = match cards.len() {
        1 => t().close_one_terminal.to_string(),
        n => (t().close_n_terminals)(n),
    };
    for card in cards.iter().filter_map(|c| world.card(c)) {
        let running = card.info.as_ref().and_then(|i| i.command.as_deref()).map(t().running_command).unwrap_or_default();
        body.push_str(&format!("  •  {}{running}\n", card.title()));
    }
    body.push_str(t().close_group_footer);
    (title, body)
}

/// Value suggested in the "Linked folder" box: the current folder, otherwise that of a terminal
/// of the group (the focused one first) — the common case: "I'm already in the repo, link it".
pub fn suggested_folder(world: &World, id: &str) -> String {
    if let Some(cwd) = world.project(id).and_then(|p| p.cwd.clone()) {
        return cwd;
    }
    let focused = world.focused.as_deref().and_then(|f| world.card(f)).filter(|c| c.project.as_deref() == Some(id));
    focused.into_iter().chain(world.members(id)).find_map(|c| c.current_cwd().map(str::to_string)).unwrap_or_default()
}

/// Picker shortcuts: folders of the group's terminals, then linked folders of other groups.
pub fn shortcuts(world: &World, id: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let members = world.members(id).filter_map(|c| c.current_cwd().map(str::to_string));
    let others = world.projects.iter().filter(|p| p.id != id).filter_map(|p| p.cwd.clone());
    for path in members.chain(others) {
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out.truncate(8);
    out
}

/// Without any project: the way to create one, in the middle of the room.
fn no_project_ui(ui: &Ui, vp: Rect, events: &mut Vec<Event>) {
    let rect = Rect::from_center_size(vp.center(), vec2(260.0, 44.0));
    let resp = ui.interact(rect, Id::unique("create-project"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t().create_project));
    let painter = ui.painter_at(vp);
    big_button(&painter, rect, t().create_project, resp.hovered());
    painter.text(rect.center_bottom() + vec2(0.0, 16.0), Align2::CENTER_TOP, t().no_project_hint, FontId::proportional(14.0), theme::TEXT_DIM);
    if resp.clicked() {
        events.push(Event::NewProject);
    }
}

/// The one obvious action of an empty room: a plus and its text, centered in `rect`.
fn big_button(painter: &Painter, rect: Rect, text: &str, hot: bool) {
    const ICON: f32 = 16.0;
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), if hot { theme::FOCUS.lerp_to_gamma(theme::TEXT, 0.25) } else { theme::FOCUS });
    let galley = painter.layout_no_wrap(text.to_string(), FontId::new(16.0, fonts::strong()), theme::ON_ACCENT);
    let left = rect.center().x - (ICON + 8.0 + galley.size().x) / 2.0;
    icons::paint(painter, Rect::from_center_size(pos2(left + ICON / 2.0, rect.center().y), Vec2::splat(ICON)), Icon::Plus, theme::ON_ACCENT);
    painter.galley(pos2(left + ICON + 8.0, rect.center().y - galley.size().y / 2.0), galley, theme::ON_ACCENT);
}

/// Moves a terminal to another group, into its tiles.
fn assign(world: &mut World, card: &str, project: &str, out: &mut Vec<Event>) {
    let Some(c) = world.card(card).filter(|c| c.project.as_deref() != Some(project)) else { return };
    let was_visible = world.shows_card(c);
    let Some(name) = world.project(project).map(|p| p.name.clone()) else { return };
    world.move_card(card, project);
    if was_visible {
        // The terminal leaves the open space: no more typing in it, and say where it went (click
        // on the toast: go there).
        if world.focused.as_deref() == Some(card) {
            world.focused = None;
        }
        out.push(Event::Notify(card.to_string(), Notice::Moved(name)));
    }
    world.touch();
}

impl Projects {
    pub fn has_dialog(&self) -> bool {
        self.picker.is_some() || self.add_repo.is_some() || self.editing.is_some() || self.confirm_close.is_some() || self.templates.is_some() || self.messages.is_some()
    }

    /// Opens the editor of a group's command templates.
    pub fn edit_templates(&mut self, p: &Project) {
        self.templates = Some(RowEditor::open(&p.id, &p.templates));
    }

    /// Opens the editor of a group's quick messages.
    pub fn edit_messages(&mut self, p: &Project) {
        self.messages = Some(RowEditor::open(&p.id, &p.messages));
    }

    pub fn start_rename(&mut self, p: &Project) {
        self.editing = Some(Editing { id: p.id.clone(), text: p.name.clone(), fresh: true });
    }

    /// What an empty room `vp` offers, in its middle: a first group, or a terminal in the open one.
    pub fn ui(&mut self, ui: &mut Ui, world: &World, vp: Rect, events: &mut Vec<Event>) {
        let Some(p) = world.open_group() else {
            if world.projects.is_empty() {
                no_project_ui(ui, vp, events);
            }
            return;
        };
        if world.members(&p.id).next().is_none() && vp.width() > 220.0 && vp.height() > 80.0 {
            let rect = Rect::from_center_size(vp.center(), vec2(220.0, 44.0));
            let resp = widgets::named(ui.interact(rect, Id::unique(("empty-add", &p.id)), Sense::click()), t().open_a_terminal);
            big_button(&ui.painter_at(vp), rect, t().open_a_terminal, resp.hovered());
            if resp.clicked() {
                events.push(Event::NewCard { project: Some(p.id.clone()), command: None, setup: None, cwd: None });
            }
        }
    }

    /// Opens the group's folder picker, on its folder or that of one of its terminals.
    fn open_picker(&mut self, world: &World, id: &str, events: &mut Vec<Event>) {
        let Some(p) = world.project(id) else { return };
        let title = (t().picker_title)(&p.name);
        let (picker, cmd) = FolderPicker::open(id.to_string(), title, p.cwd.is_some(), &suggested_folder(world, id), shortcuts(world, id));
        self.picker = Some(picker);
        events.push(Event::ToAgent(cmd));
    }

    /// The folder picker, looking for a repository to add: starts beside the project's folder.
    fn open_repo_picker(&mut self, world: &World, id: &str, events: &mut Vec<Event>) {
        let Some(p) = world.project(id) else { return };
        let start = world.new_repo_place(id).or(p.cwd.clone()).unwrap_or_default();
        let (mut picker, cmd) = FolderPicker::open(id.to_string(), (t().add_repo_title)(&p.name), false, &start, shortcuts(world, id));
        picker.adding = true;
        let own = world.roots.get(id).filter(|(_, git)| *git).map(|(root, _)| root.clone());
        picker.present = world.all_repos(p).into_iter().filter(|r| world.shows_repo(p, r)).chain(own).collect();
        self.picker = Some(picker);
        events.push(Event::ToAgent(cmd));
    }

    /// The group menu, of the open group (on its name) or of any one (in the rail).
    pub fn menu(&mut self, ui: &mut Ui, world: &World, p: &Project, events: &mut Vec<Event>) {
        if ui.button(t().new_terminal_here).clicked() {
            events.push(Event::NewCard { project: Some(p.id.clone()), command: None, setup: None, cwd: None });
            ui.close();
        }
        // Its folder is in a git repository: a new worktree is offered.
        if world.git_groups.contains(&p.id) && world.repos(&p.id).is_empty() && widgets::icon_button(ui, Icon::Branch, t().new_worktree_menu, true).on_hover_text(t().new_worktree_hint).clicked() {
            events.push(Event::NewWorktree(p.id.clone()));
            ui.close();
        }
        if ui.button(t().rename_group).clicked() {
            // The name is typed in the header, which shows the open group.
            if world.space.as_ref() != Some(&p.id) {
                events.push(Event::EnterSpace(p.id.clone()));
            }
            self.start_rename(p);
            ui.close();
        }
        if ui.button(t().linked_folder_menu).clicked() {
            self.open_picker(world, &p.id, events);
            ui.close();
        }
        if p.cwd.is_some() && ui.button(t().add_repo_menu).on_hover_text(t().add_repo_menu_hint).clicked() {
            self.add_repo = Some(AddRepo::new(p.id.clone()));
            ui.close();
        }
        let all = world.all_repos(p);
        if !all.is_empty() {
            // It stays open: several are often shown or hidden in a row.
            let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            egui::containers::menu::SubMenuButton::new(t().repos_menu).config(config).ui(ui, |ui| {
                ui.label(egui::RichText::new(t().repos_menu_hint).color(theme::TEXT_DIM));
                egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.6).show(ui, |ui| {
                    for path in &all {
                        let mut shown = world.shows_repo(p, path);
                        let held = world.held_repos.get(&p.id).is_some_and(|h| h.contains(path));
                        let folder = widgets::visible_text(path);
                        let hint = if held { format!("{folder}\n{}", t().repo_held_hint) } else { folder };
                        if ui.checkbox(&mut shown, widgets::visible_text(repo::folder_name(path))).on_hover_text(hint).changed() {
                            events.push(Event::ShowRepo { project: p.id.clone(), path: path.clone(), shown });
                        }
                        if p.added_repos.contains(path) && ui.small_button(t().remove_repo).on_hover_text(t().remove_repo_hint).clicked() {
                            events.push(Event::RemoveRepo { project: p.id.clone(), path: path.clone() });
                        }
                        if held && !shown {
                            ui.label(egui::RichText::new(t().repo_held).small().color(theme::WARNING));
                        }
                    }
                });
            });
        }
        if p.cwd.is_some() && ui.button(t().unlink_folder).clicked() {
            events.push(Event::SetProjectCwd(p.id.clone(), None));
            ui.close();
        }
        ui.menu_button(t().color, |ui| {
            for c in PROJECT_COLORS {
                let (rect, resp) = ui.allocate_exact_size(vec2(60.0, 18.0), Sense::click());
                ui.painter().rect_filled(rect, CornerRadius::same(4), theme::rgb(c));
                if resp.clicked() {
                    events.push(Event::SetProjectColor(p.id.clone(), c));
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.button(t().close_group_menu).clicked() {
            events.push(Event::RequestCloseProject(p.id.clone()));
            ui.close();
        }
    }

    pub fn dialogs(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        if let Some(id) = self.confirm_close.clone() {
            if world.project(&id).is_none() {
                self.confirm_close = None;
            } else {
                let (title, body) = close_message(world, &id);
                match confirm(ctx, "close-project", &title, &body, t().close_all) {
                    Some(true) => {
                        events.extend(cards_in(world, &id).into_iter().map(Event::KillCard));
                        events.push(Event::RemoveProject(id));
                        self.confirm_close = None;
                    }
                    Some(false) => self.confirm_close = None,
                    None => {}
                }
            }
            return;
        }
        if let Some(editor) = &mut self.templates {
            match world.project(&editor.project).map(|p| rows_dialog(ctx, editor, &p.name, &template_texts())) {
                Some(None) => {}
                Some(Some(true)) => {
                    events.push(Event::SetProjectTemplates(editor.project.clone(), clean_rows(&editor.rows)));
                    self.templates = None;
                }
                // Closed, or its group is gone.
                _ => self.templates = None,
            }
            return;
        }
        if let Some(editor) = &mut self.messages {
            match world.project(&editor.project).map(|p| rows_dialog(ctx, editor, &p.name, &message_texts())) {
                Some(None) => {}
                Some(Some(true)) => {
                    events.push(Event::SetProjectMessages(editor.project.clone(), clean_rows(&editor.rows)));
                    self.messages = None;
                }
                _ => self.messages = None,
            }
            return;
        }
        if let Some(dialog) = &mut self.add_repo {
            let Some(p) = world.project(&dialog.project).filter(|p| p.cwd.is_some()) else {
                self.add_repo = None;
                return;
            };
            match dialog.ui(ctx, &p.name, world.new_repo_place(&p.id).as_deref(), world.folder_problems.get(&p.id), self.cannot_add) {
                Some(Act::Cancel) => self.add_repo = None,
                Some(Act::Browse) => {
                    let id = p.id.clone();
                    self.add_repo = None;
                    self.open_repo_picker(world, &id, events);
                }
                Some(Act::Add { folder, repo }) => {
                    self.next_add += 1;
                    let id = self.next_add;
                    (dialog.pending, dialog.problem) = (Some(id), None);
                    self.adding.insert(id, (p.id.clone(), repo.name().to_string()));
                    events.push(Event::ToAgent(AgentCmd::AddRepo { id, folder, repo }));
                }
                None => {}
            }
            return;
        }
        let Some(picker) = &mut self.picker else { return };
        if world.project(&picker.project).is_none() {
            self.picker = None;
            return;
        }
        match picker.ui(ctx) {
            Some(Choice::Navigate(path)) => events.push(Event::ToAgent(picker.navigate(&path))),
            Some(Choice::Link(path)) => {
                events.push(Event::SetProjectCwd(picker.project.clone(), Some(path)));
                self.picker = None;
            }
            Some(Choice::Add(path)) => {
                events.push(Event::AddRepo { project: picker.project.clone(), path });
                self.picker = None;
            }
            Some(Choice::AddInstead) => {
                self.add_repo = Some(AddRepo::new(picker.project.clone()));
                self.picker = None;
            }
            Some(Choice::Unlink) => {
                events.push(Event::SetProjectCwd(picker.project.clone(), None));
                self.picker = None;
            }
            Some(Choice::Cancel) => self.picker = None,
            None => {}
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::NewProject => {
                let id = world.new_project((t().default_project_name)(world.projects.len() + 1));
                if let Some(p) = world.project(&id) {
                    self.start_rename(p);
                }
                out.push(Event::EnterSpace(id));
            }
            Event::RenameProject(id, name) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id)
                    && !name.is_empty()
                {
                    p.name = name.clone();
                }
                world.touch();
            }
            Event::SetProjectCwd(id, cwd) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id) {
                    p.cwd = cwd.clone();
                }
                world.touch();
            }
            Event::AddRepo { project, path } => {
                let inside = world.found_repos.get(project).is_some_and(|f| f.contains(path));
                let held = world.held_repos.get(project).is_some_and(|h| h.contains(path));
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == project) {
                    p.hidden_repos.retain(|r| r != path);
                    for (list, on) in [(&mut p.added_repos, !inside), (&mut p.trusted_repos, inside && held)] {
                        if on && !list.contains(path) {
                            list.push(path.clone());
                        }
                    }
                    world.touch();
                }
            }
            Event::RemoveRepo { project, path } => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == project) {
                    p.added_repos.retain(|r| r != path);
                    p.hidden_repos.retain(|r| r != path);
                    world.touch();
                }
            }
            Event::Agent(protocol::AgentEvent::RepoAdded { id, path, problem }) => {
                let Some((project, name)) = self.adding.remove(id) else { return };
                let asked_here = self.add_repo.as_ref().is_some_and(|d| d.pending == Some(*id));
                match (path, problem) {
                    (Some(path), _) => {
                        if asked_here {
                            self.add_repo = None;
                        }
                        // Right in its folder: the agent finds it by itself (it is only shown again, if one
                        // of that name was hidden).
                        let inside = world.roots.get(&project).is_some_and(|(root, git)| !git && path.rsplit_once('/').is_some_and(|(parent, _)| parent == root));
                        out.push(match inside {
                            true => Event::ShowRepo { project: project.clone(), path: path.clone(), shown: true },
                            false => Event::AddRepo { project: project.clone(), path: path.clone() },
                        });
                        out.push(Event::GroupNotice { project, title: (t().repo_added)(&name), body: widgets::visible_text(path) });
                    }
                    (None, problem) => {
                        let problem = problem.clone().unwrap_or(protocol::Problem::NewRepoRefused);
                        match self.add_repo.as_mut().filter(|_| asked_here) {
                            Some(dialog) => dialog.refused(problem),
                            None => out.push(Event::GroupNotice { project, title: (t().repo_not_added)(&name), body: t().problem(&problem) }),
                        }
                    }
                }
            }
            Event::Agent(protocol::AgentEvent::Hello { add_repo, .. }) => self.cannot_add = !add_repo,
            // What was asked will never be answered; a clone may still end by itself.
            Event::AgentLost => {
                let open = self.add_repo.as_mut().and_then(|d| d.lost().then(|| d.project.clone()));
                for (project, name) in std::mem::take(&mut self.adding).into_values() {
                    // The open dialog says it itself.
                    if open.as_ref() != Some(&project) {
                        out.push(Event::GroupNotice { project, title: (t().repo_not_added)(&name), body: t().add_repo_lost.into() });
                    }
                }
            }
            Event::ShowRepo { project, path, shown } => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == project) {
                    p.hidden_repos.retain(|r| r != path);
                    p.trusted_repos.retain(|r| r != path);
                    if !shown {
                        p.hidden_repos.push(path.clone());
                    } else if world.held_repos.get(project).is_some_and(|held| held.contains(path)) {
                        p.trusted_repos.push(path.clone());
                    }
                }
                world.touch();
            }
            Event::SetProjectTemplates(id, templates) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id) {
                    p.templates = templates.clone();
                }
                world.touch();
            }
            Event::UseTaskTemplate(id, n) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id).filter(|p| *n < p.templates.len()) {
                    for (k, tpl) in p.templates.iter_mut().enumerate() {
                        tpl.task = k == *n;
                    }
                    world.touch();
                }
            }
            Event::AddTaskTemplate(id, template) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id) {
                    let mut rows: Vec<CommandTemplate> = p.templates.iter().map(|t| CommandTemplate { task: false, ..t.clone() }).collect();
                    rows.push(CommandTemplate { task: true, ..template.clone() });
                    p.templates = clean_rows(&rows);
                    world.touch();
                }
            }
            Event::SetProjectTaskSettings(id, settings) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id)
                    && p.task_settings != *settings
                {
                    p.task_settings = settings.clone();
                    world.touch();
                }
            }
            Event::SetProjectWorktreeLocation(id, location) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id)
                    && p.worktree_location != *location
                {
                    p.worktree_location = location.clone();
                    world.touch();
                }
            }
            Event::SetProjectMergeStrategy(id, strategy) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id)
                    && p.merge_strategy != Some(*strategy)
                {
                    p.merge_strategy = Some(*strategy);
                    world.touch();
                }
            }
            Event::SetProjectMessages(id, messages) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id) {
                    p.messages = messages.clone();
                }
                world.touch();
            }
            Event::EditQuickMessages(id) => {
                if let Some(p) = world.project(id) {
                    self.edit_messages(p);
                }
            }
            Event::SetProjectColor(id, color) => {
                if let Some(p) = world.projects.iter_mut().find(|p| &p.id == id) {
                    p.color = *color;
                }
                world.touch();
            }
            Event::Agent(protocol::AgentEvent::DirListing(listing)) => {
                if let Some(p) = &mut self.picker {
                    p.on_listing(listing);
                }
            }
            Event::RequestCloseProject(id) => {
                if world.project(id).is_some() {
                    self.confirm_close = Some(id.clone());
                }
            }
            Event::RemoveProject(id) => {
                world.projects.retain(|p| &p.id != id);
                // Its terminals are closed first; one left behind must stay reachable.
                for card in world.cards.iter_mut().filter(|c| c.project.as_ref() == Some(id)) {
                    card.project = None;
                }
                world.recover_cards();
                world.touch();
            }
            // Group vanished in the meantime: do nothing.
            Event::AssignCard { card, project } if world.project(project).is_some() => {
                assign(world, card, project, out);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::Card;

    #[test]
    fn group_members_and_close_message() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut w = World::default();
        w.projects.push(Project {
            id: "p".into(),
            name: "API".into(),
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
        let mut a = Card::new(None);
        a.name = Some("server".into());
        a.project = Some("p".into());
        a.info = Some(protocol::SessionInfo {
            session: a.session(),
            status: protocol::TermStatus::Running,
            command: Some("cargo run".into()),
            cwd: None,
            last_exit: None,
            last_duration_secs: None,
            tail: vec![],
            agent_session_id: None,
            agent_transcript: None,
            last_prompt: None,
            agent_prompt_mark: None,
            agent_turn_mark: None,
            agent_prompt_head: None,
            agent_turn_head: None,
            waiting_for: None,
            background: false,
            message_to: None,
        });
        let (ia, outside) = (a.id.clone(), Card::new(None));
        w.add_card(a);
        w.add_card(outside);
        assert_eq!(cards_in(&w, "p"), vec![ia]);
        let (title, body) = close_message(&w, "p");
        assert_eq!(title, "Fermer le projet « API » ?");
        assert!(body.contains("server  —  « cargo run » en cours"), "{body}");
        assert!(cards_in(&w, "absent").is_empty());
    }

    fn two_groups() -> (World, CardId) {
        let mut w = World::default();
        for id in ["api", "web"] {
            w.projects.push(Project {
                id: id.into(),
                name: id.to_uppercase(),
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
        let mut c = Card::new(None);
        c.project = Some("api".into());
        let id = c.id.clone();
        w.add_card(c);
        let mut other = Card::new(None);
        other.project = Some("web".into());
        w.add_card(other);
        (w, id)
    }

    fn assign(w: &mut World, card: &str, project: &str) -> Vec<Event> {
        let mut out = vec![];
        Projects::default().handle(&Event::AssignCard { card: card.into(), project: project.into() }, w, &mut out);
        out
    }

    #[test]
    fn a_moved_terminal_lands_in_the_tiles_of_its_new_group_and_says_so() {
        let (mut w, id) = two_groups();
        w.space = Some("api".into());
        let out = assign(&mut w, &id, "web");
        assert!(matches!(out.as_slice(), [Event::Notify(c, Notice::Moved(g))] if *c == id && g == "WEB"), "{out:?}");
        assert_eq!(w.projects[1].tiles.cards().last(), Some(&id), "a tile of WEB");
        assert!(w.projects[0].tiles.is_empty(), "API, empty, has no tile left");

        assert!(assign(&mut w, &id, "web").is_empty(), "already there");
        assert!(assign(&mut w, &id, "gone").is_empty(), "unknown group: nothing changes");
        let out = assign(&mut w, &id, "api");
        assert!(!out.iter().any(|e| matches!(e, Event::Notify(..))), "was hidden: nothing to announce");
        assert_eq!(w.card(&id).unwrap().project.as_deref(), Some("api"));
    }

    #[test]
    fn removing_a_group_never_leaves_a_terminal_out_of_reach() {
        let (mut w, id) = two_groups();
        Projects::default().handle(&Event::RemoveProject("api".into()), &mut w, &mut vec![]);
        assert_eq!(w.card(&id).unwrap().project.as_deref(), Some(crate::shell::world::RECOVERED_PROJECT));
        w.remove_card(&id);
        Projects::default().handle(&Event::RemoveProject(crate::shell::world::RECOVERED_PROJECT.into()), &mut w, &mut vec![]);
        assert_eq!(w.projects.len(), 1, "closed first: no group comes back");
    }

    #[test]
    fn folder_suggestion() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut w, id) = two_groups();
        assert_eq!(suggested_folder(&w, "api"), "");
        w.card_mut(&id).unwrap().cwd = Some("/home/me/api".into());
        assert_eq!(suggested_folder(&w, "api"), "/home/me/api", "folder of a terminal in the group");
        assert_eq!(suggested_folder(&w, "web"), "", "not that of another group");
        w.projects[0].cwd = Some("~/api".into());
        assert_eq!(suggested_folder(&w, "api"), "~/api");
    }

    #[test]
    fn saved_templates_drop_empty_rows_and_name_the_unnamed() {
        let row = |name: &str, command: &str| CommandTemplate { name: name.into(), command: command.into(), task: false };
        let rows = [row("Review", "claude \"review\"\n"), row("  ", "  npm test -- --watch\nsecond line"), row("empty", "  \n"), row("", "")];
        assert_eq!(clean_templates(&rows), vec![row("Review", "claude \"review\"\n"), row("npm test -- --watch", "  npm test -- --watch\nsecond line")]);
        // Names stay apart in the menu.
        let same = [row("Review", "a"), row(" Review ", "b"), row("Review (2)", "c"), row("", "Review")];
        let names: Vec<String> = clean_templates(&same).into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["Review", "Review (2)", "Review (2) (2)", "Review (3)"]);
        assert_eq!(menu_name("Logs"), "Logs");
        let long = menu_name(&"x".repeat(80));
        assert!(long.ends_with('…') && long.chars().count() == MENU_NAME_CHARS, "{long}");
        let (mut w, _) = two_groups();
        Projects::default().handle(&Event::SetProjectTemplates("api".into(), vec![row("a", "b")]), &mut w, &mut vec![]);
        assert_eq!(w.project("api").unwrap().templates, vec![row("a", "b")]);
        assert!(w.project("web").unwrap().templates.is_empty());
    }

    #[test]
    fn one_template_at_most_starts_the_tasks_and_the_settings_are_kept() {
        let row = |name: &str, task| CommandTemplate { name: name.into(), command: format!("{name} {{task}}"), task };
        let saved = clean_templates(&[row("empty", true).renamed(String::new()), row("claude", true), row("codex", true), row("logs", false)]);
        let flags: Vec<(String, bool)> = saved.iter().map(|t| (t.name.clone(), t.task)).collect();
        assert_eq!(flags, vec![("empty {task}".to_string(), true), ("claude".into(), false), ("codex".into(), false), ("logs".into(), false)], "the first one ticked");
        let (mut w, _) = two_groups();
        let settings = crate::shell::world::TaskSettings { prompt: Some("Do {task_title}".into()), branch_prefix: Some("me/".into()), skip_confirm: true };
        Projects::default().handle(&Event::SetProjectTaskSettings("api".into(), settings.clone()), &mut w, &mut vec![]);
        assert_eq!(w.project("api").unwrap().task_settings, settings);
        assert!(w.project("web").unwrap().task_settings.is_default());
    }

    #[test]
    fn saved_messages_keep_their_text_and_enter_flag() {
        let row = |name: &str, text: &str, enter: bool| QuickMessage { name: name.into(), text: text.into(), enter };
        let rows = [row("Go", "go on\n", true), row(" ", "  commit it\nplease", false), row("blank", " \n", true), row("Go", "again", true)];
        assert_eq!(clean_messages(&rows), vec![row("Go", "go on\n", true), row("commit it", "  commit it\nplease", false), row("Go (2)", "again", true)]);
        assert!(QuickMessage::default().enter, "a new message presses Enter by default");
        let (mut w, _) = two_groups();
        let mut p = Projects::default();
        p.handle(&Event::SetProjectMessages("api".into(), vec![row("a", "b", false)]), &mut w, &mut vec![]);
        assert_eq!(w.project("api").unwrap().messages, vec![row("a", "b", false)]);
        assert!(w.project("web").unwrap().messages.is_empty());
        assert!(w.project("api").unwrap().templates.is_empty(), "templates untouched");
        // Opening the editor from a card's menu.
        p.handle(&Event::EditQuickMessages("gone".into()), &mut w, &mut vec![]);
        assert!(!p.has_dialog());
        p.handle(&Event::EditQuickMessages("api".into()), &mut w, &mut vec![]);
        assert!(p.has_dialog());
        assert_eq!(p.messages.as_ref().map(|e| e.rows.clone()), Some(vec![row("a", "b", false)]));
    }

    #[test]
    fn new_project_lifecycle() {
        let mut w = World::default();
        let mut p = Projects::default();
        let mut out = vec![];
        p.handle(&Event::NewProject, &mut w, &mut out);
        assert_eq!(w.projects.len(), 1);
        assert!(matches!(out.as_slice(), [Event::EnterSpace(id)] if *id == w.projects[0].id), "opened");
        assert!(p.has_dialog(), "offers to name the project right away");
        let id = w.projects[0].id.clone();
        p.handle(&Event::RenameProject(id.clone(), "API".into()), &mut w, &mut vec![]);
        p.handle(&Event::SetProjectCwd(id.clone(), Some("~/api".into())), &mut w, &mut vec![]);
        assert_eq!((w.projects[0].name.as_str(), w.projects[0].cwd.as_deref()), ("API", Some("~/api")));
        p.handle(&Event::RemoveProject(id), &mut w, &mut vec![]);
        assert!(w.projects.is_empty());
    }
}
