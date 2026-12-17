//! Answering a coding agent from its row of the "Your turn" list: the field under the row, and one
//! draft per terminal.
//!
//! What is typed here goes to an agent that can run commands, so:
//! - a reply is offered only where the agent reports that its turn is over and a message is expected
//!   (`protocol::WaitingFor::Message`), and always sent with `only_if_ready`: checked again in the
//!   terminal before the paste and before the Enter;
//! - it belongs to a terminal (its card's id), never to a place in the list;
//! - it is for the agent the field was opened for (`SessionInfo::message_to`), not for another one
//!   in the same terminal: the field closes when it changes, and the agent's side checks it too;
//! - the field borrows the keyboard when it opens. While it is open, only a click on a terminal, or
//!   going to one, gives a terminal the keyboard: what another field borrowed comes back here.
//!   Whatever closes it leaves the keyboard to no terminal: what is typed on after that goes nowhere.
//!   Only then does Escape give it back to the terminal that had it (`App::gives_keyboard_back`).
//!
//! Drafts live as long as the app and their terminal do; nothing is saved to disk.

use std::collections::HashMap;

use egui::{Button, CornerRadius, Event as Input, FontId, Frame, Id, ImeEvent, Key, KeyboardShortcut, Margin, Modifiers, RichText, ScrollArea, Shape, Stroke, StrokeKind, TextEdit, Ui, vec2};
use protocol::{TermStatus, WaitingFor};

use super::project_name;
use crate::shell::event::{Event, SendOutcome, SendRefusal};
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets::{escape_pressed, strong, visible_text};
use crate::shell::world::{Card, CardId, QueueKey, QueueKind, World};

/// Longest reply, in bytes. The agent has no limit of its own: past this, it is a file to point the
/// coding agent at, not a message.
pub const MAX_BYTES: usize = 64 * 1024;

/// The last prompt over the field takes this many lines at most, and the field this many points.
const PROMPT_ROWS: usize = 3;
const FIELD_MAX_H: f32 = 132.0;
const FIELD_H: f32 = 34.0;
const FIELD_FONT: f32 = 14.0;
const SEND_H: f32 = 30.0;
const GAP: f32 = 8.0;

/// Whether the coding agent of `card` says it ended its turn and expects a message. Not for a
/// permission or a choice, nor when unknown (no hooks), nor with an older tcanvas-agent, which names
/// no agent and would not check that the reply goes to the right one.
pub fn expects_message(card: &Card) -> bool {
    agent_of(card).is_some()
}

/// Which coding agent expects a message there.
fn agent_of(card: &Card) -> Option<&str> {
    let info = card.info.as_ref().filter(|i| i.waiting_for == Some(WaitingFor::Message))?;
    info.message_to.as_deref().filter(|_| card.status() == Some(TermStatus::WaitingInput))
}

/// What became of the last reply that did not go through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// Nothing was typed in the terminal.
    NotSent(SendRefusal),
    /// No answer: it may have arrived.
    Unsure(SendRefusal),
}

/// A reply typed in its terminal without its Enter: it still waits in the input line there.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Typed {
    why: SendRefusal,
    /// The agent's last prompt then (`SessionInfo::agent_prompt_mark`): another one means that the
    /// input line was submitted since.
    prompt: Option<String>,
}

#[derive(Default)]
struct Draft {
    text: String,
    /// Handed to the agent, not answered yet: the text is locked.
    sending: bool,
    note: Option<Note>,
    typed: Option<Typed>,
}

struct Open {
    card: CardId,
    /// The agent there when it opened.
    agent: String,
    /// Its row in the list, where the field is drawn.
    row: QueueKey,
    /// Given the keyboard back: it takes it at the end of the frame.
    retake: bool,
    /// Just opened: it takes the keyboard, and no key pressed before.
    fresh: bool,
    /// Scroll the list to it.
    reveal: bool,
    /// An input method is composing: its Enter chooses a word.
    composing: bool,
    /// Typed right after an Enter that sent nothing: for the next frame.
    later: Vec<Input>,
    /// The Send button, once drawn: the user is still in the reply on it.
    button: Option<Id>,
}

#[derive(Default)]
pub struct Replies {
    open: Option<Open>,
    drafts: HashMap<CardId, Draft>,
}

/// The keyboard input of one frame, sorted by `route`.
#[derive(Default, Debug)]
struct Routed {
    /// For the field (and everything that is not the keyboard).
    kept: Vec<Input>,
    /// Enter: send what the field holds after `kept`.
    submit: bool,
    /// Typed after that Enter.
    later: Vec<Input>,
}

fn is_typing(ev: &Input) -> bool {
    matches!(ev, Input::Text(_) | Input::Paste(_) | Input::PasteImage(_) | Input::Copy | Input::Cut | Input::Ime(_) | Input::Key { .. })
}

/// Sorts what is typed in the field. Enter sends, once: not its repeats while held down, nor the
/// Enter that ends a composition. Shift+Enter is left to the field, which adds a line; Enter with
/// another modifier does nothing. Line breaks of a pasted text are text. `locked`: a reply is being
/// sent, its text does not change any more.
fn route(events: Vec<Input>, composing: &mut bool, locked: bool) -> Routed {
    let mut out = Routed::default();
    let mut committed = false;
    for ev in events {
        if out.submit && is_typing(&ev) {
            out.later.push(ev);
            continue;
        }
        match &ev {
            Input::Ime(ImeEvent::Preedit { text, .. }) => *composing = !text.is_empty(),
            Input::Ime(ImeEvent::Commit(_)) => (*composing, committed) = (false, true),
            _ => {}
        }
        match ev {
            ev if locked && is_typing(&ev) => {}
            Input::Key { key: Key::Enter, modifiers, pressed, repeat, .. } if modifiers != Modifiers::SHIFT => {
                out.submit = pressed && !repeat && modifiers.is_none() && !*composing && !committed;
            }
            Input::Paste(text) => out.kept.push(Input::Paste(clean(&text))),
            ev => out.kept.push(ev),
        }
    }
    out
}

/// A reply without what a terminal could take for a key: no control character but line breaks (LF)
/// and tabs.
fn clean(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// The name of the coding agent a command line runs, for the field's hint.
fn agent_name(command: Option<&str>) -> &'static str {
    const NAMES: [(&str, &str); 5] = [("claude", "Claude"), ("codex", "Codex"), ("gemini", "Gemini"), ("copilot", "Copilot"), ("qwen", "Qwen")];
    let words = command.unwrap_or_default().split_whitespace().take(3).filter_map(|w| w.rsplit('/').next()).map(|w| w.split('.').next().unwrap_or(w));
    words.filter_map(|w| NAMES.iter().find(|(program, _)| *program == w)).map(|(_, name)| *name).next().unwrap_or(t().reply_agent)
}

fn field_id(card: &str) -> Id {
    Id::unique(("queue-reply", card))
}

/// The row a reply to `card` is written in.
fn row_of<'a>(world: &'a World, card: &str) -> Option<&'a QueueKey> {
    world.card(card).filter(|c| expects_message(c))?;
    world.queue.iter().find(|r| r.card.as_deref() == Some(card) && matches!(r.kind, QueueKind::Waiting | QueueKind::Review)).map(|r| &r.key)
}

impl Replies {
    /// The terminal the field is open for.
    pub fn open_card(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.card.as_str())
    }

    pub fn is_open_in(&self, row: &QueueKey) -> bool {
        self.open.as_ref().is_some_and(|o| &o.row == row)
    }

    /// The text written for a terminal and not sent yet.
    pub fn draft(&self, card: &str) -> Option<&str> {
        self.drafts.get(card).map(|d| d.text.as_str()).filter(|text| !text.is_empty())
    }

    /// The field has the keyboard (or is about to take it).
    pub fn typing(&self, ctx: &egui::Context) -> bool {
        let focused = ctx.memory(|m| m.focused());
        self.open.as_ref().is_some_and(|o| o.fresh || focused.is_some() && [Some(field_id(&o.card)), o.button].contains(&focused))
    }

    /// At the end of a frame: the keyboard given back to the field is there for the next keys.
    pub fn take_keyboard(&mut self, ctx: &egui::Context) {
        if let Some(open) = &mut self.open
            && std::mem::take(&mut open.retake)
        {
            ctx.memory_mut(|m| m.request_focus(field_id(&open.card)));
        }
    }

    /// Opens the field for a terminal, if its agent expects a message: the keyboard leaves the
    /// terminal that has it, and the view goes to this one, in its project, without giving it the
    /// keyboard.
    pub fn start(&mut self, world: &World, card: &str, events: &mut Vec<Event>) {
        let (Some(row), Some(card)) = (row_of(world, card), world.card(card)) else { return };
        let Some(agent) = agent_of(card) else { return };
        self.open = Some(Open { card: card.id.clone(), agent: agent.into(), row: row.clone(), retake: false, fresh: true, reveal: true, composing: false, later: Vec::new(), button: None });
        events.push(Event::BorrowKeyboard);
        if !world.shows_card(card) {
            events.extend(card.project.clone().map(Event::EnterSpace));
        }
        events.push(Event::FitRect(card.rect));
    }

    /// Closes the field. Its draft is kept, and no terminal gets the keyboard.
    pub fn close(&mut self) {
        self.open = None;
    }

    /// Every frame, once the rows are up to date: the field goes with its row (or stays with its
    /// terminal, in another row) and with its agent, drafts go with their terminal.
    pub fn poll(&mut self, world: &World) {
        if let Some(open) = &mut self.open {
            let same = world.card(&open.card).and_then(agent_of) == Some(open.agent.as_str());
            match row_of(world, &open.card).filter(|_| same && !world.queue_hidden) {
                Some(row) if *row != open.row => open.row = row.clone(),
                Some(_) => {}
                None => self.open = None,
            }
        }
        self.drafts.retain(|id, d| {
            let Some(card) = world.card(id) else { return false };
            if let (Some(typed), Some(info)) = (&d.typed, &card.info)
                && typed.prompt != info.agent_prompt_mark
            {
                d.typed = None;
            }
            d.sending || !d.text.is_empty() || d.note.is_some() || d.typed.is_some()
        });
    }

    pub fn handle(&mut self, ev: &Event, world: &World) {
        match ev {
            // Going to a terminal: the keyboard is for it, once there.
            Event::FlyTo(_) => self.close(),
            Event::ReturnKeyboard if world.focused.is_none() => {
                if let Some(open) = &mut self.open {
                    open.retake = true;
                }
            }
            Event::TextSendOutcome { card, text, outcome, only_if_ready: true } => self.settle(world, card, text, outcome),
            _ => {}
        }
    }

    fn settle(&mut self, world: &World, card: &str, text: &str, outcome: &SendOutcome) {
        // On its way; or given up and answered at last: then only a text that did arrive corrects what
        // was said of a later try of it.
        let arrived = *outcome == SendOutcome::Sent;
        let corrects = |d: &Draft| match d.note {
            Some(Note::Unsure(_)) => true,
            Some(Note::NotSent(_)) => arrived && clean(&d.text) == text,
            None => false,
        };
        let Some(draft) = self.drafts.get_mut(card).filter(|d| d.sending || corrects(d)) else { return };
        // Written over since: what is there now was never sent.
        let other = !draft.sending && clean(&draft.text) != text;
        (draft.sending, draft.note) = (false, None);
        if let Some(open) = self.open.as_mut().filter(|o| o.card == card) {
            open.reveal = true;
        }
        match outcome {
            SendOutcome::Sent if other => {}
            SendOutcome::Sent => {
                self.drafts.remove(card);
                if self.open_card() == Some(card) {
                    self.close();
                }
            }
            SendOutcome::Empty => {}
            SendOutcome::Refused(why @ (SendRefusal::NoAnswer | SendRefusal::AgentStopped)) => draft.note = Some(Note::Unsure(why.clone())),
            SendOutcome::Refused(why) => draft.note = Some(Note::NotSent(why.clone())),
            SendOutcome::PastedNotSubmitted(why) => {
                if !other {
                    draft.text.clear();
                }
                let prompt = world.card(card).and_then(|c| c.info.as_ref()).and_then(|i| i.agent_prompt_mark.clone());
                draft.typed = Some(Typed { why: why.clone(), prompt });
            }
        }
    }

    /// The open field, under its row: the agent's last prompt, the text, what became of the last try
    /// and the Send button. Draws the box around the row too, from `top`, behind it (`behind`).
    pub fn ui(&mut self, ui: &mut Ui, world: &World, top: f32, behind: egui::layers::ShapeIdx, events: &mut Vec<Event>) {
        let Some(open) = &mut self.open else { return };
        let Some(card) = world.card(&open.card) else { return };
        let draft = self.drafts.entry(card.id.clone()).or_default();
        let field_id = field_id(&card.id);

        let fresh = std::mem::take(&mut open.fresh);
        let typing = ui.memory(|m| m.has_focus(field_id));
        let mut routed = Routed::default();
        if fresh {
            // The Enter or the Space that pressed "reply" is not for the field.
            ui.input_mut(|i| i.events.retain(|e| !is_typing(e)));
        } else if typing {
            let mut typed = std::mem::take(&mut open.later);
            typed.extend(ui.input_mut(|i| std::mem::take(&mut i.events)));
            routed = route(typed, &mut open.composing, draft.sending);
            ui.input_mut(|i| i.events = std::mem::take(&mut routed.kept));
        } else {
            open.later.clear();
            // Whatever an input method was composing ended with the keyboard.
            open.composing &= ui.input(|i| i.key_pressed(Key::Escape));
        }

        let mut send = false;
        let mut closed = false;
        let left = ui.max_rect().x_range();
        Frame::new().inner_margin(Margin { left: 11, right: 11, top: 1, bottom: 11 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, GAP);
            ui.set_width(ui.available_width());
            let prompt = card.info.as_ref().and_then(|i| i.last_prompt.as_deref()).map(visible_text).filter(|p| !p.is_empty());
            if let Some(prompt) = &prompt {
                prompt_ui(ui, prompt);
            }

            let stroke = if typing { ui.visuals().selection.stroke } else { Stroke::new(1.0, theme::LINE) };
            let corners = CornerRadius::same(theme::RADIUS);
            let field = Frame::new().fill(theme::BG).corner_radius(corners).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let font = FontId::proportional(FIELD_FONT);
                let pad = ((FIELD_H - ui.fonts_mut(|f| f.row_height(&font))) / 2.0).max(0.0).floor() as i8;
                ScrollArea::vertical().id_salt(("queue-reply-text", &card.id)).min_scrolled_height(0.0).max_height(FIELD_MAX_H).show(ui, |ui| {
                    let edit = TextEdit::multiline(&mut draft.text)
                        .id(field_id)
                        .hint_text(RichText::new((t().reply_placeholder)(agent_name(card.info.as_ref().and_then(|i| i.command.as_deref())))).color(theme::TEXT_DIM))
                        .font(font)
                        .text_color(if draft.sending { theme::TEXT_DIM } else { theme::TEXT })
                        .frame(Frame::new().inner_margin(Margin::symmetric(10, pad)))
                        .desired_width(f32::INFINITY)
                        .desired_rows(1)
                        .min_size(vec2(0.0, FIELD_H))
                        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
                    ui.add(edit)
                })
            });
            ui.painter().rect_stroke(field.response.rect, corners, stroke, StrokeKind::Inside);
            let field = field.inner.inner;
            let name = (t().reply_field_a11y)(&world.told_apart(card), project_name(world, card.project.as_deref()));
            ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(name));
            if field.gained_focus() {
                events.push(Event::BorrowKeyboard);
            }
            let escape = escape_pressed(ui);
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                if open.composing || !escape {
                    // It cancels the composition, not the reply; or it was held down since before.
                    open.composing = false;
                    ui.memory_mut(|m| m.request_focus(field_id));
                } else {
                    closed = true;
                }
            }
            if field.changed() && matches!(draft.note, Some(Note::NotSent(_))) {
                draft.note = None;
            }

            let too_long = draft.text.len() > MAX_BYTES;
            for line in notes(draft, too_long) {
                ui.label(RichText::new(line).size(13.0).color(theme::WARNING));
            }

            let ready = !draft.sending && !too_long && !draft.text.trim().is_empty();
            let text = match (&draft.note, draft.sending) {
                (_, true) => t().reply_sending,
                (Some(Note::Unsure(_)), _) => t().reply_send_again,
                _ => t().reply_send,
            };
            let button = ui.scope(|ui| {
                ui.spacing_mut().button_padding = vec2(12.0, 0.0);
                ui.add(Button::new(strong(text, 14.0).color(theme::ON_ACCENT)).fill(theme::WAITING).stroke(Stroke::NONE).min_size(vec2(0.0, SEND_H)))
            });
            let button = button.inner.on_hover_text(t().reply_send_hint);
            open.button = Some(button.id);
            closed |= button.lost_focus() && escape;
            if button.clicked() {
                // The keyboard stays in the field, as with Enter.
                ui.memory_mut(|m| m.request_focus(field_id));
            }
            let submit = button.clicked() || routed.submit;
            send = submit && ready;
            if submit && !send {
                open.later = routed.later;
                ui.ctx().request_repaint();
            }
        });

        let area = egui::Rect::from_x_y_ranges(left, top..=ui.min_rect().max.y);
        let corners = CornerRadius::same(theme::RADIUS);
        ui.painter().set(behind, Shape::Vec(vec![Shape::rect_filled(area, corners, theme::SURFACE_HI), Shape::rect_stroke(area, corners, Stroke::new(1.0, theme::WAITING), StrokeKind::Inside)]));
        if std::mem::take(&mut open.reveal) {
            ui.scroll_to_rect(area, None);
        }

        if fresh {
            // Once drawn: the click on "reply" was outside of the field, which makes it let go.
            ui.memory_mut(|m| m.request_focus(field_id));
            ui.ctx().request_repaint();
        }
        if send {
            (draft.sending, draft.note) = (true, None);
            events.push(Event::SendText { card: card.id.clone(), text: clean(&draft.text), enter: true, only_if_ready: true, agent: Some(open.agent.clone()) });
        }
        if closed {
            self.close();
        }
    }
}

/// What the user must know before sending (again).
fn notes(draft: &Draft, too_long: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(typed) = &draft.typed {
        lines.push((t().reply_typed)(&t().send_refusal(&typed.why)));
    }
    match &draft.note {
        Some(Note::NotSent(why)) => lines.push((t().reply_not_sent)(&t().send_refusal(why))),
        Some(Note::Unsure(why)) => lines.push((t().reply_unsure)(&t().send_refusal(why))),
        None => {}
    }
    if too_long {
        lines.push((t().reply_too_long)(draft.text.len().div_ceil(1024), MAX_BYTES / 1024));
    }
    lines
}

/// The last prompt the agent was given, its first lines; whole on hover.
fn prompt_ui(ui: &mut Ui, prompt: &str) {
    let format = egui::TextFormat { line_height: Some(17.5), ..egui::TextFormat::simple(FontId::proportional(13.0), theme::TEXT_DIM) };
    let mut job = egui::text::LayoutJob::single_section((t().last_prompt_a11y)(prompt), format);
    job.wrap = egui::text::TextWrapping { max_width: ui.available_width(), max_rows: PROMPT_ROWS, ..Default::default() };
    let galley = ui.painter().layout_job(job);
    let cut = galley.elided;
    let resp = ui.add(egui::Label::new(galley));
    if cut {
        resp.on_hover_text(prompt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers, repeat: bool) -> Input {
        Input::Key { key, physical_key: None, pressed: true, repeat, modifiers }
    }

    fn text(t: &str) -> Input {
        Input::Text(t.into())
    }

    fn preedit(t: &str) -> Input {
        Input::Ime(ImeEvent::Preedit { text: t.into(), active_range_chars: None })
    }

    #[test]
    fn only_a_plain_enter_pressed_once_sends() {
        let enter = |modifiers, repeat| route(vec![key(Key::Enter, modifiers, repeat)], &mut false, false);
        assert!(enter(Modifiers::NONE, false).submit);
        assert!(!enter(Modifiers::NONE, true).submit, "held down");
        for modifiers in [Modifiers::CTRL, Modifiers::ALT, Modifiers::COMMAND, Modifiers::SHIFT | Modifiers::ALT] {
            let r = enter(modifiers, false);
            assert!(!r.submit && r.kept.is_empty(), "{modifiers:?}");
        }
        let line = enter(Modifiers::SHIFT, false);
        assert!(!line.submit && line.kept.len() == 1, "the field adds the line");
    }

    #[test]
    fn what_follows_an_enter_is_not_sent_with_it() {
        let moved = Input::PointerMoved(egui::pos2(1.0, 1.0));
        let r = route(vec![text("a"), key(Key::Enter, Modifiers::NONE, false), text("b"), moved.clone(), key(Key::Enter, Modifiers::NONE, false)], &mut false, false);
        assert!(r.submit);
        assert_eq!(r.kept, [text("a"), moved]);
        assert_eq!(r.later, [text("b"), key(Key::Enter, Modifiers::NONE, false)]);
    }

    #[test]
    fn an_enter_belongs_to_the_composition_under_way() {
        let mut composing = false;
        let enter = || key(Key::Enter, Modifiers::NONE, false);
        assert!(!route(vec![preedit("ni"), enter()], &mut composing, false).submit && composing);
        assert!(!route(vec![enter()], &mut composing, false).submit, "on a later frame too");
        assert!(!route(vec![preedit(""), Input::Ime(ImeEvent::Commit("\u{4f60}".into())), enter()], &mut composing, false).submit && !composing);
        assert!(route(vec![enter()], &mut composing, false).submit);
    }

    #[test]
    fn a_reply_being_sent_takes_no_key() {
        let wheel = Input::PointerGone;
        let r = route(vec![text("a"), key(Key::Enter, Modifiers::NONE, false), Input::Paste("b".into()), wheel.clone()], &mut false, true);
        assert!(!r.submit && r.later.is_empty());
        assert_eq!(r.kept, [wheel]);
    }

    #[test]
    fn a_pasted_text_keeps_its_lines_and_nothing_a_terminal_takes_for_a_key() {
        assert_eq!(clean("a\r\nb\rc\n\td\x1b[201~\x03\x7f caf\u{e9}"), "a\nb\nc\n\td[201~ caf\u{e9}");
        assert_eq!(route(vec![Input::Paste("a\r\nb".into())], &mut false, false).kept, [Input::Paste("a\nb".into())]);
    }

    #[test]
    fn the_field_names_the_agent_it_knows() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        for (command, name) in [("claude --resume", "Claude"), ("node /usr/lib/codex/bin/codex.js", "Codex"), ("/home/me/bin/qwen", "Qwen"), ("sh -c x", "the agent")] {
            assert_eq!(agent_name(Some(command)), name);
        }
        assert_eq!(agent_name(None), "the agent");
    }
}
