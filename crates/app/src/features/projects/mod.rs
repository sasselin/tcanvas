//! Projects (groups): a card explicitly belongs to a group (`Card::project`), and the open group
//! is the whole canvas. A group can be linked to a folder.

use egui::text::CCursor;
use egui::text_selection::CCursorRange;
use egui::{Align2, Color32, CornerRadius, FontId, Id, Key, Painter, Rect, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, pos2, vec2};

mod folder_picker;

use crate::shell::event::{Event, Notice};
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme::{self, HEADER_H, PINNED_MARGIN};
use crate::shell::widgets::{self, ICON, chip_frame, confirm, project_mark};
use crate::shell::world::{CardId, CommandTemplate, PROJECT_COLORS, Project, ProjectId, QuickMessage, World};
use folder_picker::{Choice, FolderPicker};

/// Width of the close button at the end of the label.
const CLOSE_W: f32 = 24.0;
/// Width of the arrow next to "+ Terminal" (its menu of command templates).
const MORE_W: f32 = 22.0;
/// Where the name starts in the group's label: after the project's mark.
const NAME_X: f32 = 25.0;
/// Padding inside the chips of the group's bar.
const CHIP_PAD: f32 = 8.0;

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

/// Rename in progress, directly in the group's label.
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

/// Where to place a card joining a group: right of its members, or in the center if it is empty.
pub fn arrival_spot(world: &World, project: &str, card: &str) -> Option<Rect> {
    let p = world.project(project)?;
    let size = world.card(card)?.rect.size();
    let members = world.members(project).filter(|c| c.id != card).map(|c| c.rect).reduce(|a, b| a.union(b));
    let near = match members {
        Some(r) => pos2(r.max.x + 40.0 + size.x / 2.0, r.min.y + size.y / 2.0),
        None => p.rect.center(),
    };
    Some(world.free_spot(project, near, size))
}

/// Linked-folder label (drawn after a folder icon), shortened from the left to keep the end of the
/// path.
pub fn folder_label(cwd: Option<&str>) -> String {
    match cwd {
        None => t().link_a_folder.into(),
        Some(c) if c.chars().count() > 40 => format!("…{}", c.chars().skip(c.chars().count() - 39).collect::<String>()),
        Some(c) => c.to_string(),
    }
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

/// Without any project: the way to create one, in the middle of the canvas.
fn no_project_ui(ui: &Ui, vp: Rect, events: &mut Vec<Event>) {
    let rect = Rect::from_center_size(vp.center(), vec2(260.0, 44.0));
    let resp = ui.interact(rect, Id::unique("create-project"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t().create_project));
    let painter = ui.painter_at(vp);
    big_button(&painter, rect, t().create_project, resp.hovered());
    painter.text(rect.center_bottom() + vec2(0.0, 16.0), Align2::CENTER_TOP, t().empty_canvas, FontId::proportional(14.0), theme::TEXT_DIM);
    if resp.clicked() {
        events.push(Event::NewProject);
    }
}

/// The one obvious action of an empty canvas: a plus and its text, centered in `rect`.
fn big_button(painter: &Painter, rect: Rect, text: &str, hot: bool) {
    const ICON: f32 = 16.0;
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), if hot { theme::FOCUS.lerp_to_gamma(theme::TEXT, 0.25) } else { theme::FOCUS });
    let galley = painter.layout_no_wrap(text.to_string(), FontId::new(16.0, fonts::strong()), theme::ON_ACCENT);
    let left = rect.center().x - (ICON + 8.0 + galley.size().x) / 2.0;
    icons::paint(painter, Rect::from_center_size(pos2(left + ICON / 2.0, rect.center().y), Vec2::splat(ICON)), Icon::Plus, theme::ON_ACCENT);
    painter.galley(pos2(left + ICON + 8.0, rect.center().y - galley.size().y / 2.0), galley, theme::ON_ACCENT);
}

/// Width of a chip of the group's bar: an icon, then `text_w` points of text.
fn bar_chip_width(text_w: f32) -> f32 {
    CHIP_PAD + ICON + 5.0 + text_w + CHIP_PAD
}

/// A chip of the group's bar: an icon, then its text.
fn bar_chip(painter: &Painter, rect: Rect, icon: Icon, text: &str, font: FontId, color: Color32, hot: bool) {
    chip_frame(painter, rect, hot);
    let at = rect.left_center() + vec2(CHIP_PAD, 0.0);
    icons::paint(painter, Rect::from_center_size(at + vec2(ICON / 2.0, 0.0), Vec2::splat(ICON)), icon, theme::TEXT_DIM);
    painter.text(at + vec2(ICON + 5.0, 0.0), Align2::LEFT_CENTER, text, font, color);
}

/// Moves a terminal to another group, next to its members.
fn assign(world: &mut World, card: &str, project: &str, out: &mut Vec<Event>) {
    let Some(c) = world.card(card).filter(|c| c.project.as_deref() != Some(project)) else { return };
    let was_visible = world.shows_card(c);
    let (Some(spot), Some(name)) = (arrival_spot(world, project, card), world.project(project).map(|p| p.name.clone())) else { return };
    let c = world.card_mut(card).expect("card exists");
    c.project = Some(project.to_string());
    c.rect = spot;
    out.push(Event::SettleCard(card.to_string()));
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

/// The new name typed, unless it is empty.
fn rename_event(editing: Editing) -> Option<Event> {
    let name = editing.text.trim().to_string();
    (!name.is_empty()).then_some(Event::RenameProject(editing.id, name))
}

impl Projects {
    pub fn has_dialog(&self) -> bool {
        self.picker.is_some() || self.editing.is_some() || self.confirm_close.is_some() || self.templates.is_some() || self.messages.is_some()
    }

    /// Opens the editor of a group's command templates.
    pub fn edit_templates(&mut self, p: &Project) {
        self.templates = Some(RowEditor::open(&p.id, &p.templates));
    }

    /// Opens the editor of a group's quick messages.
    pub fn edit_messages(&mut self, p: &Project) {
        self.messages = Some(RowEditor::open(&p.id, &p.messages));
    }

    /// Menu of the arrow next to "+ Terminal": a plain shell, each template, then the editor, and
    /// a terminal in a new worktree when the group's folder is in a git repository (`git`).
    fn new_terminal_menu(&mut self, ui: &mut Ui, p: &Project, git: bool, events: &mut Vec<Event>) {
        if ui.button(t().plain_shell).clicked() {
            events.push(Event::NewCard { at: None, project: Some(p.id.clone()), command: None, setup: None, cwd: None });
            ui.close();
        }
        ui.separator();
        if p.templates.is_empty() {
            ui.label(egui::RichText::new(t().no_templates).color(theme::TEXT_DIM));
        }
        for tpl in &p.templates {
            let hover = egui::RichText::new(format!("{}\n\n{}", tpl.name, tpl.command)).monospace();
            if ui.button(menu_name(&tpl.name)).on_hover_text(hover).clicked() {
                events.push(Event::NewCard { at: None, project: Some(p.id.clone()), command: Some(tpl.command.clone()), setup: None, cwd: None });
                ui.close();
            }
        }
        ui.separator();
        if git && widgets::icon_button(ui, Icon::Branch, t().new_worktree_menu, true).on_hover_text(t().new_worktree_hint).clicked() {
            events.push(Event::NewWorktree(p.id.clone()));
            ui.close();
        }
        if ui.button(t().edit_templates).clicked() {
            self.edit_templates(p);
            ui.close();
        }
    }

    pub fn start_rename(&mut self, p: &Project) {
        self.editing = Some(Editing { id: p.id.clone(), text: p.name.clone(), fresh: true });
    }

    /// The open group is the whole canvas: no frame, its label is a bar pinned at the top left,
    /// above the cards. Without any group, a button to create one.
    pub fn ui(&mut self, ui: &mut Ui, world: &World, vp: Rect, events: &mut Vec<Event>) {
        // Another group was opened while a name was typed: its field is gone, which counts as a
        // click elsewhere (`fresh`: the group to rename opens at the end of this frame).
        if let Some(e) = self.editing.take_if(|e| !e.fresh && world.space.as_ref() != Some(&e.id)) {
            events.extend(rename_event(e));
        }
        let Some(p) = world.open_group() else {
            if world.projects.is_empty() {
                no_project_ui(ui, vp, events);
            }
            return;
        };
        let id = Id::unique(("pinned-group", &p.id));
        // Above the cards (canvas layer), below menus and the palette.
        egui::Area::new(id).order(egui::Order::Middle).fixed_pos(vp.min).show(ui.ctx(), |ui| {
            ui.set_clip_rect(vp);
            let bar = self.label(ui, world, p, vp, events);
            // The area must cover the bar for the pointer to reach it (no widget added).
            ui.expand_to_include_rect(bar);
        });
    }

    /// The group's bar (name, close button, folder, new terminal, changes), and the empty-group button in
    /// the middle of the canvas `vp`. Returns the screen area covered by the bar.
    fn label(&mut self, ui: &mut Ui, world: &World, p: &Project, vp: Rect, events: &mut Vec<Event>) -> Rect {
        let painter = ui.painter_at(vp);
        let header_min = vp.min + Vec2::splat(PINNED_MARGIN);
        let id = p.id.clone();

        // The number recalls the Ctrl+Shift+<n> shortcut.
        let number = world.projects.iter().take(9).position(|q| q.id == id).map(|i| (i + 1).to_string());
        let folder = folder_label(p.cwd.as_deref());
        let font = FontId::new(14.0, fonts::strong());
        let measure = |text: &str, font: &FontId| ui.ctx().fonts_mut(|f| f.layout_no_wrap(text.to_string(), font.clone(), theme::TEXT).size().x);
        let folder_font = FontId::proportional(12.0);
        // The project's mark, its name, then its number.
        let name_w = measure(&p.name, &font);
        let number_w = number.as_ref().map_or(0.0, |n| measure(n, &folder_font) + 8.0);
        let width = NAME_X + name_w + number_w + 10.0 + CLOSE_W;
        let header = Rect::from_min_size(header_min, vec2(width, HEADER_H));
        let folder_rect = Rect::from_min_size(pos2(header.max.x + 6.0, header.min.y), vec2(bar_chip_width(measure(&folder, &folder_font)), HEADER_H));
        let add_label = t().new_terminal_button;
        let add_rect = Rect::from_min_size(pos2(folder_rect.max.x + 6.0, header.min.y), vec2(bar_chip_width(measure(add_label, &folder_font)), HEADER_H));
        let eid = Id::unique(("project", &id));

        if self.editing.as_ref().is_some_and(|e| e.id == id) {
            let header = Rect::from_min_size(header.min, vec2(width.max(240.0), HEADER_H));
            painter.rect_filled(header, CornerRadius::same(theme::RADIUS), theme::BG);
            painter.rect_stroke(header, CornerRadius::same(theme::RADIUS), Stroke::new(1.5, theme::FOCUS), StrokeKind::Outside);
            self.edit_name(ui, header, font, events);
            return header;
        }

        chip_frame(&painter, header, false);
        project_mark(&painter, header.left_center() + vec2(14.0, 0.0), theme::rgb(p.color));
        painter.text(header.left_center() + vec2(NAME_X, 0.0), Align2::LEFT_CENTER, &p.name, font, theme::TEXT);
        if let Some(number) = number {
            painter.text(header.left_center() + vec2(NAME_X + name_w + 8.0, 0.0), Align2::LEFT_CENTER, number, folder_font.clone(), theme::TEXT_DIM);
        }

        // Linked folder, right of the label: click = change folder.
        let folder_r = ui.interact(folder_rect, eid.with("folder"), Sense::click()).on_hover_text(match &p.cwd {
            Some(_) => t().folder_linked_hint,
            None => t().folder_unlinked_hint,
        });
        let a11y = (t().group_folder_a11y)(&p.name);
        folder_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        let folder_color = if p.cwd.is_some() { theme::TEXT } else { theme::TEXT_DIM };
        bar_chip(&painter, folder_rect, Icon::Folder, &folder, folder_font.clone(), folder_color, folder_r.hovered());
        if folder_r.clicked() {
            self.open_picker(world, &id, events);
        }

        // New terminal in this group (in its linked folder), placed next to the others.
        let add_r = ui.interact(add_rect, eid.with("add"), Sense::click()).on_hover_text(t().group_new_terminal_hint);
        let a11y = (t().group_new_terminal_a11y)(&p.name);
        add_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        bar_chip(&painter, add_rect, Icon::Plus, add_label, folder_font.clone(), theme::TEXT, add_r.hovered());
        if add_r.clicked() {
            events.push(Event::NewCard { at: None, project: Some(id.clone()), command: None, setup: None, cwd: None });
        }
        // Its arrow: the same, or a terminal started from one of the group's command templates.
        let more_rect = Rect::from_min_size(pos2(add_rect.max.x + 2.0, header.min.y), vec2(MORE_W, HEADER_H));
        let more_r = ui.interact(more_rect, eid.with("more"), Sense::click()).on_hover_text(t().new_terminal_menu_hint);
        let a11y = (t().new_terminal_menu_a11y)(&p.name);
        more_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        chip_frame(&painter, more_rect, more_r.hovered());
        icons::paint(&painter, Rect::from_center_size(more_rect.center(), Vec2::splat(ICON)), Icon::Down, theme::TEXT);
        let git = world.git_groups.contains(&id);
        egui::Popup::menu(&more_r).show(|ui| self.new_terminal_menu(ui, p, git, events));

        let mut bar = header.union(folder_rect).union(add_rect).union(more_rect);
        // Linked-folder changes: number of uncommitted files; click = diff panel.
        if p.cwd.is_some() {
            let n = world.change_counts.get(&id).copied().unwrap_or(0);
            let delta_label = n.to_string();
            let delta_rect = Rect::from_min_size(pos2(more_rect.max.x + 6.0, header.min.y), vec2(bar_chip_width(measure(&delta_label, &folder_font)), HEADER_H));
            let delta_r = ui.interact(delta_rect, eid.with("changes"), Sense::click()).on_hover_text(t().group_changes_hint);
            let a11y = (t().group_changes_a11y)(&p.name);
            delta_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
            bar_chip(&painter, delta_rect, Icon::Changes, &delta_label, folder_font.clone(), if n > 0 { theme::TEXT } else { theme::TEXT_DIM }, delta_r.hovered());
            if delta_r.clicked() {
                events.push(Event::ShowChanges);
            }
            bar = bar.union(delta_rect);
        }

        // Empty group: the obvious action, in the middle of the canvas.
        if world.members(&id).next().is_none() && vp.width() > 220.0 && vp.height() > 80.0 {
            let empty_rect = Rect::from_center_size(vp.center(), vec2(220.0, 44.0));
            let empty_r = ui.interact(empty_rect, eid.with("empty-add"), Sense::click());
            empty_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t().open_a_terminal));
            big_button(&painter, empty_rect, t().open_a_terminal, empty_r.hovered());
            if empty_r.clicked() {
                events.push(Event::NewCard { at: None, project: Some(id.clone()), command: None, setup: None, cwd: None });
            }
        }

        let head = ui.interact(header, eid.with("head"), Sense::click()).on_hover_text(t().group_header_hint);
        // Close button at the end of the label, registered after: it wins the click.
        let close_rect = Rect::from_min_size(pos2(header.max.x - CLOSE_W, header.min.y), vec2(CLOSE_W, HEADER_H));
        let close = ui.interact(close_rect, eid.with("close"), Sense::click()).on_hover_text(t().close_group_hint);
        let a11y = (t().close_group_a11y)(&p.name);
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        let hot = close.hovered();
        if hot {
            painter.rect_filled(close_rect.shrink(3.0), CornerRadius::same(4), theme::FAILED);
        }
        icons::paint(&painter, Rect::from_center_size(close_rect.center(), Vec2::splat(ICON)), Icon::Close, if hot { theme::ON_ACCENT } else { theme::TEXT_DIM });
        if close.clicked() {
            events.push(Event::RequestCloseProject(id.clone()));
        }
        if head.double_clicked() {
            self.start_rename(p);
        }
        head.context_menu(|ui| self.menu(ui, world, p, events));
        bar
    }

    /// Input field over the label. Enter or click elsewhere: confirm; Escape: cancel.
    fn edit_name(&mut self, ui: &mut Ui, header: Rect, font: FontId, events: &mut Vec<Event>) {
        let Some(editing) = &mut self.editing else { return };
        let text_id = Id::unique(("project-name", &editing.id));
        let edit = TextEdit::singleline(&mut editing.text).id(text_id).frame(egui::Frame::NONE).font(font).text_color(theme::TEXT).desired_width(header.width() - 20.0);
        let mut output = ui.scope_builder(egui::UiBuilder::new().max_rect(header.shrink2(vec2(10.0, 3.0))), |ui| edit.show(ui)).inner;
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

    /// Opens the group's folder picker, on its folder or that of one of its terminals.
    fn open_picker(&mut self, world: &World, id: &str, events: &mut Vec<Event>) {
        let Some(p) = world.project(id) else { return };
        let title = (t().picker_title)(&p.name);
        let (picker, cmd) = FolderPicker::open(id.to_string(), title, p.cwd.is_some(), &suggested_folder(world, id), shortcuts(world, id));
        self.picker = Some(picker);
        events.push(Event::ToAgent(cmd));
    }

    /// The group menu, of the open group (on its label) or of any one (in the rail).
    pub fn menu(&mut self, ui: &mut Ui, world: &World, p: &Project, events: &mut Vec<Event>) {
        if ui.button(t().new_terminal_here).clicked() {
            events.push(Event::NewCard { at: Some(p.rect.center()), project: Some(p.id.clone()), command: None, setup: None, cwd: None });
            ui.close();
        }
        // Its folder is in a git repository: a new worktree is offered.
        if world.git_groups.contains(&p.id) && widgets::icon_button(ui, Icon::Branch, t().new_worktree_menu, true).on_hover_text(t().new_worktree_hint).clicked() {
            events.push(Event::NewWorktree(p.id.clone()));
            ui.close();
        }
        if ui.button(t().rename_group).clicked() {
            // The name is typed in the group's label: it must be on screen.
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
            Event::SettleCard(id) => {
                world.settle(id);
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
            rect: Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(1000.0)),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        });
        let mut a = Card::new(Rect::from_min_size(pos2(100.0, 100.0), Vec2::splat(50.0)), None);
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
        });
        let (ia, outside) = (a.id.clone(), Card::new(Rect::from_min_size(pos2(5000.0, 0.0), Vec2::splat(50.0)), None));
        w.add_card(a);
        w.add_card(outside);
        assert_eq!(cards_in(&w, "p"), vec![ia]);
        let (title, body) = close_message(&w, "p");
        assert_eq!(title, "Fermer le groupe « API » ?");
        assert!(body.contains("server  —  « cargo run » en cours"), "{body}");
        assert!(cards_in(&w, "absent").is_empty());
    }

    fn two_groups() -> (World, CardId) {
        let mut w = World::default();
        for (id, x) in [("api", 0.0), ("web", 5000.0)] {
            w.projects.push(Project {
                id: id.into(),
                name: id.to_uppercase(),
                color: [0; 3],
                rect: Rect::from_min_size(pos2(x, 0.0), Vec2::splat(1000.0)),
                cwd: None,
                templates: Vec::new(),
                messages: Vec::new(),
                worktree_location: None,
                task_settings: Default::default(),
                merge_strategy: None,
            });
        }
        let mut c = Card::new(Rect::from_min_size(pos2(100.0, 100.0), Vec2::new(300.0, 200.0)), None);
        c.project = Some("api".into());
        let id = c.id.clone();
        w.add_card(c);
        let mut other = Card::new(Rect::from_min_size(pos2(5100.0, 100.0), Vec2::new(300.0, 200.0)), None);
        other.project = Some("web".into());
        w.add_card(other);
        w.refit_projects();
        (w, id)
    }

    fn assign(w: &mut World, card: &str, project: &str) -> Vec<Event> {
        let mut out = vec![];
        Projects::default().handle(&Event::AssignCard { card: card.into(), project: project.into() }, w, &mut out);
        w.refit_projects();
        out
    }

    #[test]
    fn a_moved_terminal_lands_next_to_its_new_neighbors_and_says_so() {
        let (mut w, id) = two_groups();
        w.space = Some("api".into());
        let out = assign(&mut w, &id, "web");
        assert!(matches!(out.as_slice(), [Event::SettleCard(s), Event::Notify(c, Notice::Moved(g))] if *s == id && *c == id && g == "WEB"), "{out:?}");
        let rect = w.card(&id).unwrap().rect;
        assert!(rect.min.x >= 5400.0, "placed right of WEB's members: {rect:?}");
        assert!(w.projects[1].rect.contains_rect(rect));
        assert_eq!(w.projects[0].rect.size(), crate::shell::world::EMPTY_PROJECT, "API, empty, keeps a minimum size");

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
    fn folder_suggestion_and_label() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut w, id) = two_groups();
        assert_eq!(suggested_folder(&w, "api"), "");
        w.card_mut(&id).unwrap().cwd = Some("/home/me/api".into());
        assert_eq!(suggested_folder(&w, "api"), "/home/me/api", "folder of a terminal in the group");
        assert_eq!(suggested_folder(&w, "web"), "", "not that of another group");
        w.projects[0].cwd = Some("~/api".into());
        assert_eq!(suggested_folder(&w, "api"), "~/api");
        assert_eq!(folder_label(None), "Lier un dossier");
        assert_eq!(folder_label(Some("~/api")), "~/api");
        let long = folder_label(Some(&format!("/home/{}/fin", "x".repeat(60))));
        assert!(long.starts_with('…') && long.ends_with("/fin") && long.chars().count() == 40, "{long}");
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
