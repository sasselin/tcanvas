//! "Your turn": one ordered list of what needs the user now, across every group and space (agents
//! and terminals asking, tasks in review, alerts not looked at, then ready tasks; order in
//! `logic`), at the top of the rail, with the coding agents at work under it. Its count says how
//! many rows wait for the user (ready tasks only wait to be started: they are listed, folded in one
//! line, not counted). Ctrl+Shift+Q shows or hides the list, Ctrl+Shift+J goes to its next row. The
//! rows are published in the world, where the "Go to" palette reads its first entries.
//!
//! The list never takes the keyboard: a terminal keeps it until a row is chosen, or a reply is
//! written (`reply`: the field under the row of a coding agent that expects a message). A long command
//! that finished is not in it (nothing waits): the bell of its terminal and of its project tells
//! it, in the list of projects below.

pub mod logic;
pub mod reply;

use std::sync::Arc;
use std::time::Duration;

use egui::{Align, Button, Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Id, Layout, Margin, Pos2, Rect, Response, RichText, ScrollArea, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};
use protocol::TermStatus;

use crate::features::shortcuts::keymap::{Shortcut, combo_of};
use crate::features::spaces::rail::{self, ROW_PAD as PAD, SIDE};
use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets::{self, badge, elide_middle, named, priority_mark, strong};
use crate::shell::world::{Card, QueueEntry, QueueKey, QueueKind, World, unix_now};
use logic::{Since, build, inputs, working};
use reply::{Replies, expects_message};

/// Share of the rail's height the queue takes at most: past it, its list scrolls by itself and the
/// projects stay in reach.
const MAX_SHARE: f32 = 0.4;
const HEADER_H: f32 = 34.0;
/// Heights of a row: a question has a little more room around it than the others.
const WAITING_ROW_H: f32 = 30.0;
const ROW_H: f32 = 28.0;
const READY_LINE_H: f32 = 26.0;
/// Under the last row.
const BOTTOM: f32 = 10.0;
/// Where the text of a row starts, after its mark.
const TEXT_X: f32 = 28.0;
const MARK: f32 = 9.0;
/// Share of a row's text its project keeps when both do not fit.
const PROJECT_SHARE: f32 = 0.5;

/// Longest title in a row, in characters (agents may write long ones).
const TITLE_CHARS: usize = 70;
/// Longest line of a terminal shown on hover, in characters.
const DETAIL_CHARS: usize = 120;

/// What choosing a row does: a card row goes to its card (its space opened first, its alert
/// acknowledged once looked at); a task row shows the task in its group's Tasks tab.
pub fn go_to(entry: &QueueEntry) -> Option<Event> {
    match (&entry.key, &entry.task, &entry.card) {
        (QueueKey::Task { .. }, Some(task), _) => Some(Event::ShowTask { project: task.project.clone(), task: task.id.clone() }),
        (_, _, Some(card)) => Some(Event::GoToCard(card.clone())),
        _ => None,
    }
}

/// A review row's "Review" action: its task's worktree, in the Changes tab (`None` for other
/// rows, or a task without a worktree).
pub fn review_of(world: &World, entry: &QueueEntry) -> Option<Event> {
    let task = entry.task.as_ref().filter(|_| entry.kind == QueueKind::Review)?;
    let found = world.task_lists.get(&task.project)?.tasks.iter().find(|t| t.id == task.id)?;
    let path = found.review_worktree()?;
    Some(Event::ReviewWorktree { project: task.project.clone(), path: path.to_string() })
}

/// The row's one line: the card's title (and the task it works on), or the task's reference,
/// priority mark and title; long titles elided.
pub fn label(world: &World, entry: &QueueEntry) -> String {
    text_of(world, entry, TITLE_CHARS)
}

/// The same, whole.
fn full_label(world: &World, entry: &QueueEntry) -> String {
    text_of(world, entry, usize::MAX)
}

fn text_of(world: &World, entry: &QueueEntry, max: usize) -> String {
    let task = entry.task.as_ref().map(|t| {
        let mark = priority_mark(t.priority);
        let title = elide_middle(&t.title, max);
        if mark.is_empty() || entry.kind != QueueKind::Ready { format!("#{} {title}", t.reference) } else { format!("#{} {mark} {title}", t.reference) }
    });
    match (&entry.key, task) {
        (QueueKey::Task { .. }, Some(task)) => task,
        (_, task) => {
            let title = entry.card.as_deref().and_then(|id| world.card(id)).map_or_else(|| "?".to_string(), |c| elide_middle(&world.told_apart(c), max));
            match task {
                Some(task) => format!("{title} · {task}"),
                None => title,
            }
        }
    }
}

/// Why a row is there, in words.
pub fn kind_title(kind: QueueKind) -> &'static str {
    match kind {
        QueueKind::Waiting => t().queue_waiting,
        QueueKind::Review => t().queue_review,
        QueueKind::Alert => t().queue_alert,
        QueueKind::Ready => t().queue_ready,
    }
}

/// The count shown: the rows of someone waiting for the user.
pub fn waiting_count(world: &World) -> usize {
    world.queue.iter().filter(|r| r.kind.needs_user()).count()
}

/// The project a row names.
fn project_name<'a>(world: &'a World, project: Option<&str>) -> &'a str {
    project.and_then(|id| world.project(id)).map_or(t().queue_no_group, |p| p.name.as_str())
}

/// How a row's text shares `room` between its title and its project, given their whole widths: the
/// title is cut first, down to what leaves the project its share.
fn share(title: f32, project: f32, room: f32) -> (f32, f32) {
    let room = room.max(0.0);
    let project = project.min((room - title).max(room * PROJECT_SHARE));
    (title.min(room - project), project)
}

/// What a row says at its right end, before its age: nothing for a question, which its amber disc
/// tells.
fn verdict(entry: &QueueEntry) -> Option<(&'static str, Color32)> {
    let status = entry.status.map(|s| (t().status(s), theme::status_color(Some(s))));
    match entry.kind {
        QueueKind::Waiting | QueueKind::Ready => None,
        QueueKind::Alert => status,
        QueueKind::Review => Some((t().queue_review_word, theme::FOCUS)),
    }
}

/// Where the mark of a row goes. Half a point down: its edges fall between pixels.
fn mark_center(rect: Rect) -> Pos2 {
    pos2(rect.min.x + PAD + 1.0 + MARK / 2.0, rect.center().y + 0.5)
}

/// The mark of a row: its terminal's status, or a blue ring for a review (unless its terminal
/// failed or stopped unseen).
fn paint_mark(ui: &Ui, entry: &QueueEntry, rect: Rect) {
    let center = mark_center(rect);
    if entry.kind == QueueKind::Review && !entry.card_alert {
        ui.painter().circle_stroke(center, MARK / 2.0 - 1.0, Stroke::new(2.0, theme::FOCUS));
    } else {
        widgets::status_mark(ui.painter(), center, MARK, entry.status);
    }
}

/// The accessibility name of a row: what it is about, its project, why it is there and since when.
fn row_name(world: &World, entry: &QueueEntry, age: &str) -> String {
    let mut words = vec![label(world, entry), project_name(world, entry.project.as_deref()).to_string()];
    match entry.kind {
        QueueKind::Waiting | QueueKind::Alert => words.extend(entry.status.map(|s| t().status(s).to_string())),
        QueueKind::Review => words.push(t().queue_review.to_lowercase()),
        QueueKind::Ready => return words.join(", "),
    }
    if entry.kind == QueueKind::Review && entry.card_alert {
        words.push(t().queue_alert_on_review.to_string());
    }
    words.push(age.to_string());
    words.join(", ")
}

/// What a row says on hover: its whole text, why it is there, what its terminal shows, then what a
/// click does.
fn row_hint(world: &World, entry: &QueueEntry, age: &str) -> String {
    let mut lines = vec![format!("{} · {}", full_label(world, entry), project_name(world, entry.project.as_deref())), format!("{} · {age}", kind_title(entry.kind))];
    if entry.kind == QueueKind::Review && entry.card_alert {
        let status = entry.status.map(|s| t().status(s)).unwrap_or_default();
        lines.push(format!("{status} · {}", t().queue_alert_on_review));
    }
    lines.extend(entry.detail.as_ref().map(|d| elide_middle(d, DETAIL_CHARS)));
    lines.push(if matches!(entry.key, QueueKey::Card(_)) { t().go_to_terminal } else { t().queue_show_task }.to_string());
    lines.join("\n")
}

#[derive(Default)]
pub struct Queue {
    since: Since,
    /// What the rows were last built from (`logic::inputs`).
    built_from: Option<u64>,
    /// The ready tasks are listed one by one, not only counted.
    ready_unfolded: bool,
    /// The row the last "next" went to, and its place then.
    last_jump: Option<(QueueKey, usize)>,
    /// The reply being written, and the drafts.
    pub replies: Replies,
}

impl Queue {
    /// Every frame: the rows, built again when what they come from changed, published for the
    /// other slices.
    pub fn poll(&mut self, world: &mut World) {
        let now = inputs(world);
        if self.built_from != Some(now) {
            self.built_from = Some(now);
            let rows = build(world, &mut self.since, unix_now());
            if rows != world.queue {
                world.queue = rows;
            }
        }
        self.replies.poll(world);
    }

    pub fn handle(&mut self, ev: &Event, world: &World) {
        self.replies.handle(ev, world);
    }

    /// Ctrl+Shift+J: the first row; again, while still on the row it went to, the one after it
    /// (round the list). When that row has left meanwhile (answered), the one now at its place:
    /// never back to an older row left unanswered on purpose. From a reply being written, the row
    /// after it: the field closes, its draft is kept, and the keyboard goes where "next" goes.
    pub fn next(&mut self, world: &World) -> Option<Event> {
        let rows = &world.queue;
        if rows.is_empty() {
            return None;
        }
        let replying = world.replying_to.as_ref().filter(|_| world.reply_typing).and_then(|card| rows.iter().position(|r| r.card.as_ref() == Some(card)));
        self.replies.close();
        if let Some(at) = replying {
            let row = &rows[(at + 1) % rows.len()];
            self.last_jump = Some((row.key.clone(), (at + 1) % rows.len()));
            return go_to(row);
        }
        let on = |key: &QueueKey| match key {
            QueueKey::Card(id) => world.focused.as_ref() == Some(id),
            QueueKey::Task { .. } => true,
        };
        let at = match &self.last_jump {
            Some((key, at)) => match rows.iter().position(|r| &r.key == key) {
                Some(i) if on(key) => (i + 1) % rows.len(),
                Some(i) => i,
                None if *at < rows.len() => *at,
                None => 0,
            },
            None => 0,
        };
        let row = &rows[at];
        self.last_jump = Some((row.key.clone(), at));
        go_to(row)
    }

    /// Makes the row of `card` wait since `secs` seconds more (screenshot scenes: their terminals
    /// have just started).
    pub fn backdate(&mut self, card: &str, secs: u64) {
        self.since.backdate(card, secs);
        self.built_from = None;
    }

    /// The queue's part of the rail (`rail_height` high): its header, then its rows and the agents
    /// at work unless hidden.
    pub fn rail_ui(&mut self, ui: &mut Ui, world: &World, rail_height: f32, events: &mut Vec<Event>) {
        Frame::new().inner_margin(Margin { left: SIDE as i8, right: SIDE as i8, top: 0, bottom: BOTTOM as i8 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            self.header_ui(ui, world, events);
            if world.queue_hidden {
                return;
            }
            let agents: Vec<&Card> = working(world).collect();
            if world.queue.is_empty() && agents.is_empty() {
                return;
            }
            // The ages move on.
            ui.ctx().request_repaint_after(Duration::from_secs(20));
            let room = rail_height * MAX_SHARE - HEADER_H - BOTTOM;
            ScrollArea::vertical().id_salt("rail-queue").auto_shrink([false, true]).min_scrolled_height(0.0).max_height(room.max(ROW_H)).show(ui, |ui| {
                let now = unix_now();
                for entry in world.queue.iter().filter(|e| e.kind.needs_user()) {
                    // Around the row and its reply, drawn once their height is known.
                    let (behind, top) = (ui.painter().add(Shape::Noop), ui.cursor().min.y);
                    entry_row(ui, world, entry, now, &mut self.replies, events);
                    if self.replies.is_open_in(&entry.key) {
                        self.replies.ui(ui, world, top, behind, events);
                    }
                }
                self.ready_ui(ui, world, now, events);
                for card in agents {
                    working_row(ui, world, card, events);
                }
            });
        });
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line, CornerRadius::ZERO, theme::LINE);
    }

    /// The title with the count (or that nothing waits), then "Next" and "Hide" or "Show".
    fn header_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), HEADER_H), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_height(HEADER_H);
            ui.add_space(PAD);
            ui.label(strong(t().queue_title, 15.0).color(theme::TEXT));
            ui.add_space(PAD);
            let n = waiting_count(world);
            if n > 0 {
                badge(ui, n, theme::WAITING);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (text, name) = if world.queue_hidden { (t().queue_show, t().queue_show_a11y) } else { (t().queue_hide, t().queue_hide_a11y) };
                let toggle = header_button(ui, text, name, Shortcut::Queue, theme::TEXT_DIM);
                if toggle.clicked() {
                    toggle.surrender_focus();
                    events.push(Event::ToggleQueue);
                }
                ui.add_space(PAD);
                if !world.queue.is_empty() {
                    let next = header_button(ui, t().queue_next, t().key_queue_next, Shortcut::QueueNext, theme::TEXT);
                    if next.clicked() {
                        next.surrender_focus();
                        events.extend(self.next(world));
                    }
                }
                if n == 0 {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(t().queue_empty).size(13.0).color(theme::TEXT_DIM)).truncate());
                    });
                }
            });
        });
    }

    /// The ready tasks: one line with their number, which unfolds them.
    fn ready_ui(&mut self, ui: &mut Ui, world: &World, now: u64, events: &mut Vec<Event>) {
        let ready: Vec<&QueueEntry> = world.queue.iter().filter(|e| e.kind == QueueKind::Ready).collect();
        if ready.is_empty() {
            return;
        }
        let text = (t().queue_ready_tasks)(ready.len());
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), READY_LINE_H));
        let resp = ui.interact(rect, Id::unique("queue-ready"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.ready_unfolded, &text));
        if ui.is_rect_visible(rect) {
            rail::row_background(ui, &resp, rect, false);
            let icon = Rect::from_center_size(pos2(rect.max.x - PAD - widgets::ICON / 2.0, rect.center().y), Vec2::splat(widgets::ICON));
            icons::paint(ui.painter(), icon, if self.ready_unfolded { Icon::Fold } else { Icon::Down }, theme::TEXT_DIM);
            let line = rail::line(ui, &text, FontId::proportional(13.0), theme::TEXT_DIM, icon.min.x - PAD - rect.min.x - TEXT_X);
            rail::text_at(ui, rect.min.x + TEXT_X, rect.center().y, line);
        }
        if resp.on_hover_text(if self.ready_unfolded { t().queue_fold_ready } else { t().queue_unfold_ready }).clicked() {
            self.ready_unfolded = !self.ready_unfolded;
        }
        if self.ready_unfolded {
            for entry in ready {
                entry_row(ui, world, entry, now, &mut self.replies, events);
            }
        }
    }

    /// The collapsed rail's square: the count (nothing at zero); a click goes to the next row. No
    /// room for a reply there: its field closes.
    pub fn square_ui(&mut self, ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
        self.replies.close();
        let n = waiting_count(world);
        if n == 0 {
            return;
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(rail::SQUARE), Sense::click());
        let resp = named(resp, &(t().queue_square_a11y)(n));
        let corners = CornerRadius::same(theme::RADIUS);
        ui.painter().rect_filled(rect, corners, if resp.hovered() { theme::WAITING.gamma_multiply(0.85) } else { theme::WAITING });
        if resp.has_focus() {
            ui.painter().rect_stroke(rect, corners, Stroke::new(2.0, theme::TEXT), egui::StrokeKind::Inside);
        }
        let number = rail::line(ui, &n.to_string(), FontId::new(16.0, fonts::strong()), theme::ON_ACCENT, rail::SQUARE);
        ui.painter().galley(rect.center() - number.size() / 2.0 - vec2(0.0, 1.0), number, theme::ON_ACCENT);
        let resp = resp.on_hover_text(format!("{} · {}", t().key_queue_next, combo_of(Shortcut::QueueNext).format()));
        if resp.clicked() {
            resp.surrender_focus();
            events.extend(self.next(world));
        }
    }
}

/// A button of the header: a word, its background on hover only.
fn header_button(ui: &mut Ui, text: &str, name: &str, shortcut: Shortcut, color: Color32) -> Response {
    let button = Button::new(RichText::new(text).size(13.0).color(color)).frame_when_inactive(false).min_size(vec2(0.0, 26.0));
    let resp = ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(PAD, 0.0);
        ui.add(button)
    });
    named(resp.inner, name).on_hover_text(format!("{name} · {}", combo_of(shortcut).format()))
}

/// A click that chooses a row. Not the second one of a double-click: the first one may have moved
/// the rows (an alert leaves once looked at), another one may be under the pointer by then. Reached
/// with Tab and Enter, it lets go of the keyboard: what it goes to takes it.
fn chosen(ui: &Ui, resp: &Response) -> bool {
    use egui::PointerButton::Primary;
    let again = ui.input(|i| i.pointer.button_double_clicked(Primary) || i.pointer.button_triple_clicked(Primary));
    let chosen = resp.clicked() && !again;
    if chosen {
        resp.surrender_focus();
    }
    chosen
}

/// Draws a line of text of a row, as `rail::text_at`, a point lower: these rows are taller.
fn text_at(ui: &Ui, x: f32, rect: Rect, galley: Arc<Galley>) {
    rail::text_at(ui, x, rect.center().y + 1.0, galley);
}

/// Text of a row: its title, then its project, both kept in view.
fn title_and_project(ui: &Ui, rect: Rect, right: f32, (title, project): (&str, &str), font: FontId, color: Color32) {
    let x = rect.min.x + TEXT_X;
    let whole = |text: &str, width: f32| -> Arc<Galley> { rail::line(ui, text, font.clone(), color, width) };
    let project = format!(", {project}");
    let (title_w, project_w) = share(whole(title, f32::INFINITY).size().x, whole(&project, f32::INFINITY).size().x, right - x);
    // A hair more: a text cut at its very width must not lose its last letter.
    let title = whole(title, title_w + 0.5);
    let end = x + title.size().x;
    text_at(ui, x, rect, title);
    text_at(ui, end, rect, whole(&project, project_w + 0.5));
}

/// A row of the queue. Its id comes from what it is about: a click goes to the row that was under
/// the pointer when pressed, even if the rows moved since.
fn entry_row(ui: &mut Ui, world: &World, entry: &QueueEntry, now: u64, replies: &mut Replies, events: &mut Vec<Event>) {
    let height = if entry.kind == QueueKind::Waiting { WAITING_ROW_H } else { ROW_H };
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let age = (t().waited)(now.saturating_sub(entry.since));
    let resp = ui.interact(rect, Id::unique(("queue-row", &entry.key)), Sense::click());
    // Texts of a row are only made when something reads them: there may be hundreds of rows.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, row_name(world, entry, &age)));
    if chosen(ui, &resp) {
        events.extend(go_to(entry));
    }
    if !ui.is_rect_visible(rect) && !resp.context_menu_opened() {
        return;
    }
    let review = review_of(world, entry);
    let reply = entry.card.as_deref().and_then(|id| world.card(id)).filter(|c| expects_message(c) && !replies.is_open_in(&entry.key));
    let small = FontId::proportional(13.0);
    // From the right: since when, then what it is. A review's word is the button that opens it.
    let mut right = rect.max.x - PAD - 1.0;
    let y = rect.center().y;
    rail::row_background(ui, &resp, rect, false);
    if entry.kind != QueueKind::Ready {
        let age = rail::line(ui, &age, small.clone(), theme::TEXT_DIM, rect.width());
        right -= age.size().x;
        text_at(ui, right, rect, age);
        right -= PAD;
        paint_mark(ui, entry, rect);
    }
    // A coding agent that expects a message is answered from here.
    if let Some(card) = reply.filter(|_| entry.kind == QueueKind::Waiting) {
        let word = rail::line(ui, t().queue_reply_word, small.clone(), theme::FOCUS, rect.width());
        right -= word.size().x;
        let button = Rect::from_min_max(pos2(right - 5.0, y - 11.0), pos2(right + word.size().x + 5.0, y + 11.0));
        let name = (t().queue_reply_a11y)(&world.told_apart(card), project_name(world, entry.project.as_deref()));
        let resp = word_button(ui, Id::unique(("queue-reply-button", &card.id)), button, true, &name).on_hover_text(t().queue_reply_hint);
        if chosen(ui, &resp) {
            replies.start(world, &card.id, events);
        }
        text_at(ui, right, rect, word);
        right -= PAD;
    }
    if let Some((word, color)) = verdict(entry) {
        let usable = review.is_some() && !world.review_unsupported;
        let word = rail::line(ui, word, small, if review.is_some() && !usable { theme::TEXT_DIM } else { color }, rect.width());
        right -= word.size().x;
        if let Some(review) = &review {
            let button = Rect::from_min_max(pos2(right - 5.0, y - 11.0), pos2(right + word.size().x + 5.0, y + 11.0));
            let title = entry.task.as_ref().map(|t| t.title.as_str()).unwrap_or_default();
            let resp = word_button(ui, Id::unique(("queue-review", &entry.key)), button, usable, &(t().queue_review_a11y)(title));
            let resp = resp.on_hover_text(if usable { t().review_button_hint } else { t().review_agent_too_old });
            if resp.clicked() {
                resp.surrender_focus();
                events.push(review.clone());
            }
        }
        text_at(ui, right, rect, word);
        right -= PAD;
    }
    let (font, color) = if entry.kind == QueueKind::Ready { (FontId::proportional(14.0), theme::TEXT_DIM) } else { (FontId::new(14.0, fonts::strong()), theme::TEXT) };
    title_and_project(ui, rect, right, (&label(world, entry), project_name(world, entry.project.as_deref())), font, color);
    // A task's other ways: its terminal, a reply to its agent, its review.
    let terminal = entry.card.as_ref().filter(|_| matches!(entry.key, QueueKey::Task { .. }));
    if terminal.is_some() || review.is_some() {
        resp.context_menu(|ui| {
            if let Some(card) = terminal
                && ui.button(t().queue_go_to_card).clicked()
            {
                events.push(Event::GoToCard(card.clone()));
                ui.close();
            }
            if let Some(card) = reply
                && ui.button(t().queue_reply_menu).on_hover_text(t().queue_reply_hint).clicked()
            {
                replies.start(world, &card.id, events);
                ui.close();
            }
            if let Some(review) = review {
                let button = ui.add_enabled(!world.review_unsupported, Button::new(t().review_button));
                if button.on_hover_text(t().review_button_hint).on_disabled_hover_text(t().review_agent_too_old).clicked() {
                    events.push(review);
                    ui.close();
                }
            }
        });
    }
    // While its menu is open, the row says nothing more.
    if !resp.context_menu_opened() {
        resp.on_hover_ui(|ui| {
            ui.label(row_hint(world, entry, &age));
        });
    }
}

/// What makes a word of a row a button, named `name` (`usable`: it can be clicked).
fn word_button(ui: &mut Ui, id: Id, rect: Rect, usable: bool, name: &str) -> Response {
    let resp = ui.interact(rect, id, if usable { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, usable, name));
    if usable && (resp.hovered() || resp.has_focus()) {
        ui.painter().rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::LINE);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

/// A coding agent at work, dimmed: a click goes to it.
fn working_row(ui: &mut Ui, world: &World, card: &Card, events: &mut Vec<Event>) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW_H));
    let (title, project) = (world.told_apart(card), project_name(world, card.project.as_deref()));
    // Its turn over, its background work running: said so, still green.
    let word = if card.in_background() { t().status_background } else { t().queue_working };
    let name = format!("{title}, {project}, {word}");
    let resp = named(ui.interact(rect, Id::unique(("queue-working", &card.id)), Sense::click()), &name);
    if ui.is_rect_visible(rect) {
        rail::row_background(ui, &resp, rect, false);
        widgets::status_mark(ui.painter(), mark_center(rect), MARK, Some(TermStatus::Running));
        let word = rail::line(ui, word, FontId::proportional(13.0), theme::RUNNING, rect.width());
        let right = rect.max.x - PAD - word.size().x;
        text_at(ui, right, rect, word);
        title_and_project(ui, rect, right - PAD, (&title, project), FontId::proportional(14.0), theme::TEXT_DIM);
    }
    let resp = resp.on_hover_text(format!("{title} · {project}\n{}", t().go_to_terminal));
    if chosen(ui, &resp) {
        events.push(Event::GoToCard(card.id.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::{Card, QueueTask};

    use protocol::Priority;

    fn world() -> World {
        let mut w = World::default();
        for id in ["a", "b"] {
            let mut c = Card::with_id(id.into(), None);
            c.name = Some(format!("card {id}"));
            w.cards.push(c);
        }
        w
    }

    fn card_row(id: &str) -> QueueEntry {
        QueueEntry { key: QueueKey::Card(id.into()), kind: QueueKind::Waiting, project: None, card: Some(id.into()), task: None, status: None, card_alert: false, detail: None, since: 0 }
    }

    fn task(priority: Priority) -> QueueTask {
        QueueTask { project: "p".into(), id: "t1".into(), reference: "k3f".into(), title: "Invoice PDF".into(), priority }
    }

    fn task_row(kind: QueueKind, card: Option<&str>) -> QueueEntry {
        QueueEntry {
            key: QueueKey::Task { list: "/srv".into(), task: "t1".into() },
            kind,
            project: Some("p".into()),
            card: card.map(String::from),
            task: Some(task(Priority::Urgent)),
            status: None,
            card_alert: false,
            detail: None,
            since: 0,
        }
    }

    #[test]
    fn a_task_in_review_offers_to_review_its_worktree() {
        let mut w = world();
        let mut t: protocol::Task = serde_json::from_value(serde_json::json!({
            "id": "t1", "reference": "k3f", "title": "Invoice PDF", "status": "review", "created": 0, "updated": 0,
            "worktree": "/home/me/shop/.claude/worktrees/invoice"
        }))
        .unwrap();
        w.task_lists.insert("p".into(), protocol::TaskList { tasks: vec![t.clone()], ..protocol::TaskList::empty("/home/me/shop") });
        let review = review_of(&w, &task_row(QueueKind::Review, None));
        assert!(matches!(review, Some(Event::ReviewWorktree { project, path }) if project == "p" && path == "/home/me/shop/.claude/worktrees/invoice"));
        assert!(review_of(&w, &task_row(QueueKind::Ready, None)).is_none(), "only review rows");
        assert!(review_of(&w, &card_row("a")).is_none());
        t.worktree = None;
        w.task_lists.insert("p".into(), protocol::TaskList { tasks: vec![t], ..protocol::TaskList::empty("/home/me/shop") });
        assert!(review_of(&w, &task_row(QueueKind::Review, None)).is_none(), "no worktree, nothing to review");
    }

    #[test]
    fn rows_lead_to_their_card_or_their_task() {
        assert!(matches!(go_to(&card_row("a")), Some(Event::GoToCard(c)) if c == "a"));
        assert!(matches!(go_to(&task_row(QueueKind::Review, Some("a"))), Some(Event::ShowTask { project, task }) if project == "p" && task == "t1"));
        let w = world();
        assert_eq!(label(&w, &task_row(QueueKind::Ready, None)), "#k3f !!! Invoice PDF");
        assert_eq!(label(&w, &task_row(QueueKind::Review, Some("a"))), "#k3f Invoice PDF", "the mark only for ready tasks");
        let mut waiting = card_row("b");
        waiting.task = Some(task(Priority::None));
        assert_eq!(label(&w, &waiting), "card b · #k3f Invoice PDF");
    }

    #[test]
    fn two_terminals_of_one_group_are_told_apart() {
        let mut w = world();
        for c in &mut w.cards {
            (c.name, c.project) = (Some("claude".into()), Some("p".into()));
        }
        assert_eq!([label(&w, &card_row("a")), label(&w, &card_row("b"))], ["claude (1)", "claude (2)"]);
        // The same title in another project: the project tells them apart.
        w.cards[1].project = Some("q".into());
        assert_eq!([label(&w, &card_row("a")), label(&w, &card_row("b"))], ["claude", "claude"]);
    }

    #[test]
    fn a_row_says_its_project_why_it_is_there_and_since_when() {
        use crate::shell::i18n::{self, Lang};
        i18n::set(Lang::En);
        let mut w = world();
        w.new_project("shop".into());
        w.projects[0].id = "p".into();
        let mut asks = QueueEntry { status: Some(TermStatus::WaitingInput), project: Some("p".into()), detail: Some("Continue? [y/N]".into()), ..card_row("a") };
        assert_eq!(row_name(&w, &asks, "2 h"), "card a, shop, waiting for input, 2 h");
        assert_eq!(row_hint(&w, &asks, "2 h"), "card a · shop\nWaiting for your answer · 2 h\nContinue? [y/N]\nGo to this terminal");
        w.cards[0].name = Some("n".repeat(200));
        assert!(row_hint(&w, &asks, "2 h").starts_with(&format!("{} · shop", "n".repeat(200))), "whole on hover");
        asks.project = None;
        assert!(row_name(&w, &asks, "2 h").contains("no project"));
        let mut review = task_row(QueueKind::Review, Some("a"));
        assert_eq!(row_name(&w, &review, "1 h"), "#k3f Invoice PDF, shop, to review, 1 h");
        (review.card_alert, review.status) = (true, Some(TermStatus::Exited(1)));
        assert_eq!(row_name(&w, &review, "1 h"), "#k3f Invoice PDF, shop, to review, its card needs a look, 1 h");
        assert_eq!(row_name(&w, &task_row(QueueKind::Ready, None), "1 h"), "#k3f !!! Invoice PDF, shop", "a ready task does not wait for anyone");
        let ages = |lang| {
            i18n::set(lang);
            [5, 60, 7_300, 200_000].map(|s| (t().waited)(s))
        };
        assert_eq!(ages(Lang::En), ["now", "1 min", "2 h", "2 d"]);
        assert_eq!(ages(Lang::Fr), ["à l'instant", "1 min", "2 h", "2 j"]);
    }

    #[test]
    fn a_long_title_never_pushes_its_project_out() {
        assert_eq!(share(60.0, 40.0, 200.0), (60.0, 40.0), "both fit");
        assert_eq!(share(500.0, 40.0, 200.0), (160.0, 40.0), "the title is cut first");
        assert_eq!(share(500.0, 500.0, 200.0), (100.0, 100.0));
        assert_eq!(share(50.0, 500.0, 200.0), (50.0, 150.0), "a short title leaves its room");
        assert_eq!(share(50.0, 50.0, -3.0), (0.0, 0.0));
    }

    #[test]
    fn next_goes_to_the_first_row_then_on_while_the_user_is_there() {
        let mut w = world();
        let mut q = Queue::default();
        assert!(q.next(&w).is_none(), "nothing to go to");
        w.queue = vec![card_row("a"), card_row("b")];
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "a"));
        // Not there yet (the keyboard has not reached it): the first again.
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "a"));
        w.focused = Some("a".into());
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "b"));
        w.focused = Some("b".into());
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "a"), "round the list");
        // Answered: gone, the next is the one now at its place.
        w.queue.remove(0);
        w.focused = Some("a".into());
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "b"));
        // An older row left unanswered on purpose is not gone back to: a, then b answered, then c.
        let mut q = Queue::default();
        w.cards.push(Card::with_id("c".into(), None));
        w.queue = vec![card_row("a"), card_row("b"), card_row("c")];
        w.focused = None;
        q.next(&w);
        w.focused = Some("a".into());
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "b"));
        w.focused = Some("b".into());
        w.queue.remove(1);
        assert!(matches!(q.next(&w), Some(Event::GoToCard(c)) if c == "c"), "on from b's place, not back to a");
    }

    #[test]
    fn ready_tasks_are_listed_not_counted_and_long_titles_are_elided() {
        let mut w = world();
        w.queue = vec![card_row("a"), task_row(QueueKind::Review, None), task_row(QueueKind::Ready, None), task_row(QueueKind::Ready, None)];
        assert_eq!(waiting_count(&w), 2);
        let mut long = task_row(QueueKind::Review, None);
        long.task.as_mut().unwrap().title = "word ".repeat(40);
        assert!(label(&w, &long).chars().count() < 80);
        w.cards[0].name = Some("n".repeat(200));
        assert!(label(&w, &card_row("a")).chars().count() <= TITLE_CHARS);
    }
}
