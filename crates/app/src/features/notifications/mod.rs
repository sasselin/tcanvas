//! Notifications: when a terminal waits for an answer, fails, finishes a long
//! command or stops, and when an update is out. Badge on the card, in-app toast, system toast.
//! Other slices can also show a plain in-app toast about a group (`Event::GroupNotice`).

mod os;

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};

use egui::{Align2, Id, Rect, RichText, Sense, vec2};
use protocol::{AgentEvent, SessionInfo, TermStatus, WaitingFor};

use crate::shell::event::{Event, Notice, alert};
use crate::shell::fonts;
use crate::shell::i18n::{self, t};
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::{Card, CardId, ProjectId, World};

/// A successful command is only reported if it lasted at least this long.
pub const LONG_COMMAND_SECS: u64 = 30;
const TOAST_SECS: f64 = 15.0;
/// A copy confirmation doesn't need to linger.
const COPIED_SECS: f64 = 2.0;
const MAX_TOASTS: usize = 5;

/// What was last observed of a session, to tell a new wait from the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub status: TermStatus,
    /// The coding agent's last turn end (`SessionInfo::agent_turn_mark`).
    pub turn: Option<String>,
    pub waiting_for: Option<WaitingFor>,
}

impl Seen {
    pub fn of(info: &SessionInfo) -> Self {
        Self { status: info.status, turn: info.agent_turn_mark.clone(), waiting_for: info.waiting_for }
    }
}

/// Status transition → possible notification. `prev == None`: first observation
/// (startup, reconnection), nothing is reported. A wait is new when the status becomes
/// `WaitingInput`, and also, waiting all along, when another turn ended (the turn mark moved: a wait
/// seen before must not hide it) or when a question came after a wait for a message.
pub fn decide(prev: Option<&Seen>, info: &SessionInfo) -> Option<Notice> {
    let prev = prev?;
    if info.status == TermStatus::WaitingInput && prev.status == TermStatus::WaitingInput {
        let new_turn = info.agent_turn_mark.is_some() && prev.turn != info.agent_turn_mark;
        let asked = prev.waiting_for == Some(WaitingFor::Message) && info.waiting_for != Some(WaitingFor::Message);
        return (new_turn || asked).then_some(Notice::WaitingInput);
    }
    if prev.status == info.status {
        return None;
    }
    match info.status {
        TermStatus::Idle if matches!(prev.status, TermStatus::Running | TermStatus::WaitingInput) => match (info.last_exit, info.last_duration_secs) {
            (Some(0), Some(secs)) if secs >= LONG_COMMAND_SECS => Some(Notice::Finished { secs }),
            _ => None,
        },
        status => alert(status),
    }
}

pub fn message(notice: &Notice, card: &Card) -> (String, String) {
    let title = card.title();
    match notice {
        Notice::WaitingInput => {
            let line = card.info.as_ref().and_then(|i| i.tail.last().cloned()).unwrap_or_default();
            (t().notice_waiting.into(), format!("{title}: {line}"))
        }
        Notice::Failed(code) => ((t().notice_failed)(*code), title),
        Notice::Finished { secs } => ((t().notice_finished)(&human_duration(*secs)), title),
        Notice::Stopped => (t().notice_stopped.into(), title),
        Notice::Moved(group) => ((t().notice_moved)(group), (t().notice_moved_body)(&title)),
        Notice::Copied => (t().notice_copied.into(), t().notice_copied_body.into()),
        Notice::NotSent(why) => (t().notice_not_sent.into(), (t().text_not_sent)(&title, &t().send_refusal(why))),
        Notice::NotSubmitted(why) => (t().notice_not_submitted.into(), (t().text_not_submitted)(&title, &t().send_refusal(why))),
    }
}

pub fn human_duration(secs: u64) -> String {
    match secs {
        0..=59 => (t().duration_secs)(secs),
        60..=3599 => (t().duration_mins)(secs / 60, secs % 60),
        _ => (t().duration_hours)(secs / 3600, (secs % 3600) / 60),
    }
}

/// What a toast is about, and where a click on it leads.
#[derive(Clone, Debug, PartialEq)]
pub enum ToastTarget {
    Card(CardId),
    /// A newer release: opens its notes.
    Update,
    /// Information about no terminal (`Event::Inform`): a click only brings the app
    /// back.
    Info,
    /// Information about a group: opens its space.
    Group(ProjectId),
}

struct Toast {
    target: ToastTarget,
    /// `None` for an update or a group's information.
    notice: Option<Notice>,
    title: String,
    body: String,
    created: Option<f64>,
}

pub struct Notifications {
    prev: HashMap<String, Seen>,
    toasts: Vec<Toast>,
    os: os::OsToaster,
    clicked: Receiver<ToastTarget>,
}

impl Notifications {
    pub fn new(ctx: egui::Context, os_toasts: bool) -> Self {
        let (tx, clicked) = mpsc::channel();
        Self { prev: HashMap::new(), toasts: Vec::new(), os: os::OsToaster::new(ctx, tx, os_toasts), clicked }
    }

    /// Clicks on system toasts: go back to the app, on the right terminal (or the update).
    pub fn poll(&mut self, ctx: &egui::Context, events: &mut Vec<Event>) {
        while let Ok(target) = self.clicked.try_recv() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            events.extend(click_event(&target));
        }
    }

    /// The terminal the user is looking at (window focused, card focused or being answered) needs no
    /// alert: one raised while they were away is acknowledged as soon as they look at it again.
    pub fn acknowledge_watched(&mut self, world: &mut World) {
        if !world.window_focused {
            return;
        }
        let Some(id) = world.focused.clone().or_else(|| world.replying_to.clone().filter(|_| world.reply_typing)) else { return };
        if let Some(card) = world.card_mut(&id) {
            card.attention = false;
        }
        let target = ToastTarget::Card(id);
        self.toasts.retain(|t| t.target != target || matches!(t.notice, Some(Notice::Moved(_) | Notice::Copied | Notice::NotSent(_) | Notice::NotSubmitted(_))));
    }

    pub fn pending(&self) -> usize {
        self.toasts.len()
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            Event::Agent(AgentEvent::Session(info)) => {
                let prev = self.prev.insert(info.session.clone(), Seen::of(info));
                if let (Some(n), Some(card)) = (decide(prev.as_ref(), info), world.card_by_session(&info.session)) {
                    out.push(Event::Notify(card.id.clone(), n));
                }
            }
            Event::Agent(AgentEvent::Gone { session }) => {
                self.prev.remove(session);
            }
            Event::PtyExited(id) => {
                let already = world.card(id).is_some_and(|c| self.prev.get(&c.session()).is_some_and(|p| p.status == TermStatus::Dead));
                if !already {
                    out.push(Event::Notify(id.clone(), Notice::Stopped));
                }
            }
            Event::Notify(id, notice) => self.notify(world, id, notice),
            Event::UpdateAvailable(version) => self.update_available(world, version),
            Event::Inform { title, body } => {
                if !world.window_focused {
                    self.os.show(title, body, &ToastTarget::Info);
                }
                self.push(Toast { target: ToastTarget::Info, notice: None, title: title.clone(), body: body.clone(), created: None });
            }
            // Plain information, seen in the app: no alert, no system toast.
            Event::GroupNotice { project, title, body } => self.push(Toast { target: ToastTarget::Group(project.clone()), notice: None, title: title.clone(), body: body.clone(), created: None }),
            Event::FocusCard(id) | Event::KillCard(id) | Event::RemoveCard(id) => self.toasts.retain(|t| t.target != ToastTarget::Card(id.clone())),
            _ => {}
        }
    }

    fn notify(&mut self, world: &mut World, id: &CardId, notice: &Notice) {
        let window_focused = world.window_focused;
        let watching = window_focused && (world.focused.as_ref() == Some(id) || world.reply_typing && world.replying_to.as_ref() == Some(id));
        let Some(card) = world.card_mut(id) else { return };
        // A wait for a message already looked at (the same turn, back after a moment at work)
        // calls nobody.
        if *notice == Notice::WaitingInput && card.wait_seen() {
            return;
        }
        // A move, a copy, text not sent: shown even to a user watching the card (the text may
        // have been sent from elsewhere), with no alert border and no Windows toast.
        let info_only = matches!(notice, Notice::Moved(_) | Notice::Copied | Notice::NotSent(_) | Notice::NotSubmitted(_));
        if watching && !info_only {
            return;
        }
        card.attention |= !info_only;
        let (title, body) = message(notice, card);
        let target = ToastTarget::Card(id.clone());
        if !window_focused && !info_only {
            self.os.show(&title, &body, &target);
        }
        self.toasts.retain(|t| !(t.target == target && t.notice.as_ref() == Some(notice)));
        self.push(Toast { target, notice: Some(notice.clone()), title, body, created: None });
    }

    fn update_available(&mut self, world: &World, version: &str) {
        let (title, body) = (t().update_notice_title.to_string(), (t().update_notice_body)(version));
        if !world.window_focused {
            self.os.show(&title, &body, &ToastTarget::Update);
        }
        self.toasts.retain(|t| t.target != ToastTarget::Update);
        self.push(Toast { target: ToastTarget::Update, notice: None, title, body, created: None });
    }

    fn push(&mut self, toast: Toast) {
        self.toasts.push(toast);
        if self.toasts.len() > MAX_TOASTS {
            self.toasts.remove(0);
        }
    }

    /// The toasts, at the bottom left of the room `vp` (clear of the rail and the drawer).
    pub fn ui(&mut self, ctx: &egui::Context, world: &World, vp: Rect, events: &mut Vec<Event>) {
        let now = ctx.input(|i| i.time);
        self.toasts.retain(|t| t.created.is_none_or(|c| now - c < if t.notice == Some(Notice::Copied) { COPIED_SECS } else { TOAST_SECS }));
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        let mut dismiss = None;
        egui::Area::new(Id::unique("toasts")).pivot(Align2::LEFT_BOTTOM).fixed_pos(vp.left_bottom() + vec2(12.0, -12.0)).show(ctx, |ui| {
            for (k, t) in self.toasts.iter_mut().enumerate().rev() {
                t.created.get_or_insert(now);
                let color = match &t.target {
                    ToastTarget::Card(id) => theme::status_color(world.card(id).and_then(|c| c.status())),
                    ToastTarget::Update | ToastTarget::Info | ToastTarget::Group(_) => theme::FOCUS,
                };
                let frame = egui::Frame::popup(ui.style()).stroke(egui::Stroke::new(1.5, color));
                let resp = frame
                    .show(ui, |ui| {
                        ui.set_width(300.0);
                        ui.horizontal(|ui| {
                            let mark = match &t.notice {
                                Some(Notice::WaitingInput) => widgets::status_atom(Some(TermStatus::WaitingInput)),
                                Some(Notice::Failed(code)) => widgets::status_atom(Some(TermStatus::Exited(*code))),
                                Some(Notice::Stopped) => widgets::status_atom(Some(TermStatus::Dead)),
                                Some(Notice::Finished { .. }) => icons::atom(Icon::Check, widgets::ICON, Some(color)),
                                _ if t.target == ToastTarget::Update => icons::atom(Icon::Update, widgets::ICON, Some(color)),
                                _ => icons::atom(Icon::Bell, widgets::ICON, Some(color)),
                            };
                            widgets::atom_label(ui, mark, RichText::new(&t.title).family(fonts::strong()).color(color));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if widgets::icon_button(ui, Icon::Close, &(i18n::t().dismiss_notice_a11y)(&t.title), false).clicked() {
                                    dismiss = Some(k);
                                }
                            });
                        });
                        ui.label(RichText::new(&t.body).color(theme::TEXT));
                    })
                    .response
                    .interact(Sense::click());
                if resp.clicked() && dismiss != Some(k) {
                    events.extend(click_event(&t.target));
                }
                ui.add_space(6.0);
            }
        });
        if let Some(k) = dismiss {
            self.toasts.remove(k);
        }
    }
}

fn click_event(target: &ToastTarget) -> Option<Event> {
    match target {
        ToastTarget::Card(id) => Some(Event::GoToCard(id.clone())),
        ToastTarget::Update => Some(Event::ShowReleaseNotes),
        ToastTarget::Info => None,
        ToastTarget::Group(id) => Some(Event::EnterSpace(id.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(status: TermStatus, exit: Option<i32>, secs: Option<u64>) -> SessionInfo {
        SessionInfo {
            session: "tc_a".into(),
            status,
            command: None,
            cwd: None,
            last_exit: exit,
            last_duration_secs: secs,
            tail: vec!["Continue? [y/N]".into()],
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
        }
    }

    fn was(status: TermStatus) -> Seen {
        Seen { status, turn: None, waiting_for: None }
    }

    #[test]
    fn a_new_wait_is_told_even_without_a_status_change_between() {
        use protocol::WaitingFor::{Choice, Message};
        let wait = |turn: &str, waiting_for| SessionInfo { agent_turn_mark: Some(turn.into()), waiting_for: Some(waiting_for), ..info(TermStatus::WaitingInput, None, None) };
        let t1 = Seen::of(&wait("t1", Message));
        assert_eq!(decide(Some(&t1), &wait("t1", Message)), None, "the same wait");
        // Another turn ended with no `Running` seen between (a short turn, a slow poll).
        assert_eq!(decide(Some(&t1), &wait("t2", Message)), Some(Notice::WaitingInput));
        // A question came after a wait for a message (a background agent asks).
        assert_eq!(decide(Some(&t1), &wait("t1", Choice)), Some(Notice::WaitingInput));
        assert_eq!(decide(Some(&t1), &SessionInfo { waiting_for: None, ..wait("t1", Message) }), Some(Notice::WaitingInput), "unknown");
        // A question that becomes a wait for a message is no new call.
        assert_eq!(decide(Some(&Seen::of(&wait("t1", Choice))), &wait("t1", Message)), None);
    }

    #[test]
    fn first_observation_is_silent() {
        assert_eq!(decide(None, &info(TermStatus::WaitingInput, None, None)), None);
    }

    #[test]
    fn transitions() {
        use TermStatus::*;
        assert_eq!(decide(Some(&was(WaitingInput)), &info(WaitingInput, None, None)), None);
        assert_eq!(decide(Some(&was(Running)), &info(WaitingInput, None, None)), Some(Notice::WaitingInput));
        assert_eq!(decide(Some(&was(Running)), &info(Exited(2), Some(2), Some(1))), Some(Notice::Failed(2)));
        assert_eq!(decide(Some(&was(Running)), &info(Exited(130), Some(130), Some(1))), None);
        assert_eq!(decide(Some(&was(Idle)), &info(Dead, None, None)), Some(Notice::Stopped));
        assert_eq!(decide(Some(&was(Running)), &info(Idle, Some(0), Some(45))), Some(Notice::Finished { secs: 45 }));
        assert_eq!(decide(Some(&was(Running)), &info(Idle, Some(0), Some(3))), None);
        assert_eq!(decide(Some(&was(Exited(1))), &info(Idle, Some(0), Some(300))), None);
    }

    #[test]
    fn alerts_by_status() {
        use TermStatus::*;
        assert_eq!([Idle, Running, Exited(130)].map(alert), [None, None, None]);
        assert_eq!([WaitingInput, Exited(2), Dead].map(alert), [Some(Notice::WaitingInput), Some(Notice::Failed(2)), Some(Notice::Stopped)]);
    }

    fn world_with_card() -> (World, CardId) {
        let mut w = World::default();
        let card = Card::new(None);
        let id = card.id.clone();
        w.add_card(card);
        (w, id)
    }

    #[test]
    fn notify_marks_attention_and_dedupes() {
        let (mut w, id) = world_with_card();
        w.window_focused = true;
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::Notify(id.clone(), Notice::WaitingInput), &mut w, &mut vec![]);
        n.handle(&Event::Notify(id.clone(), Notice::WaitingInput), &mut w, &mut vec![]);
        assert!(w.cards[0].attention);
        assert_eq!(n.pending(), 1);
        n.handle(&Event::FocusCard(id), &mut w, &mut vec![]);
        assert_eq!(n.pending(), 0);
    }

    #[test]
    fn nothing_when_user_is_watching_that_terminal() {
        let (mut w, id) = world_with_card();
        w.window_focused = true;
        w.focused = Some(id.clone());
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::Notify(id, Notice::Failed(1)), &mut w, &mut vec![]);
        assert!(!w.cards[0].attention);
        assert_eq!(n.pending(), 0);
    }

    #[test]
    fn an_alert_raised_while_away_clears_once_the_user_looks_at_that_terminal() {
        let (mut w, id) = world_with_card();
        w.focused = Some(id.clone());
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::Notify(id.clone(), Notice::WaitingInput), &mut w, &mut vec![]);
        n.acknowledge_watched(&mut w);
        assert!(w.cards[0].attention, "still away: the alert stays");
        w.window_focused = true;
        n.handle(&Event::Notify(id, Notice::Copied), &mut w, &mut vec![]);
        n.acknowledge_watched(&mut w);
        assert!(!w.cards[0].attention);
        assert_eq!(n.pending(), 1, "only the copy confirmation is left");
    }

    #[test]
    fn a_turn_over_already_looked_at_calls_nobody_until_the_next_one() {
        let (mut w, id) = world_with_card();
        let message = |turn: &str| SessionInfo { waiting_for: Some(protocol::WaitingFor::Message), agent_turn_mark: Some(turn.into()), ..info(TermStatus::WaitingInput, None, None) };
        w.cards[0].set_info(message("t1"));
        w.cards[0].see();
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::Notify(id.clone(), Notice::WaitingInput), &mut w, &mut vec![]);
        assert_eq!((w.cards[0].attention, n.pending()), (false, 0), "back after a moment at work, same turn");
        w.cards[0].set_info(message("t2"));
        n.handle(&Event::Notify(id, Notice::WaitingInput), &mut w, &mut vec![]);
        assert_eq!((w.cards[0].attention, n.pending()), (true, 1), "a new turn is a new wait");
    }

    #[test]
    fn a_turn_seen_then_another_one_with_no_work_seen_between_calls_again() {
        use protocol::WaitingFor::{Choice, Message};
        let (mut w, id) = world_with_card();
        let session = w.cards[0].session();
        let wait = |turn: &str, waiting_for| SessionInfo { session: session.clone(), agent_turn_mark: Some(turn.into()), waiting_for: Some(waiting_for), ..info(TermStatus::WaitingInput, None, None) };
        let mut n = Notifications::new(egui::Context::default(), false);
        let seen = |n: &mut Notifications, w: &mut World, info: SessionInfo| {
            w.cards[0].set_info(info.clone());
            let mut out = vec![];
            n.handle(&Event::Agent(AgentEvent::Session(info)), w, &mut out);
            for ev in &out {
                n.handle(ev, w, &mut vec![]);
            }
            out.iter().any(|ev| matches!(ev, Event::Notify(c, Notice::WaitingInput) if *c == id))
        };
        assert!(!seen(&mut n, &mut w, wait("t0", Message)), "first observation");
        assert!(!seen(&mut n, &mut w, wait("t0", Message)));
        w.cards[0].see();
        assert!(seen(&mut n, &mut w, wait("t1", Message)), "the next turn, no running seen between");
        assert!(w.cards[0].attention);
        w.cards[0].attention = false;
        w.cards[0].see();
        assert!(seen(&mut n, &mut w, wait("t1", Choice)), "a question after a wait seen");
        assert!(w.cards[0].attention);
    }

    #[test]
    fn agent_events_flow_into_notices() {
        let (mut w, id) = world_with_card();
        let session = w.cards[0].session();
        let mut n = Notifications::new(egui::Context::default(), false);
        let mut out = vec![];
        let ev = |status| Event::Agent(AgentEvent::Session(SessionInfo { session: session.clone(), ..info(status, None, None) }));
        n.handle(&ev(TermStatus::Running), &mut w, &mut out);
        n.handle(&ev(TermStatus::WaitingInput), &mut w, &mut out);
        assert!(matches!(out.as_slice(), [Event::Notify(c, Notice::WaitingInput)] if *c == id));
        // The PTY stopping after an already reported Dead status does not notify twice.
        out.clear();
        n.handle(&ev(TermStatus::Dead), &mut w, &mut out);
        n.handle(&Event::PtyExited(id), &mut w, &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn messages_and_durations() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        assert_eq!(human_duration(42), "42 s");
        assert_eq!(human_duration(125), "2 min 05 s");
        assert_eq!(human_duration(7300), "2 h 01 min");
        let (w, _) = world_with_card();
        let mut card = w.cards[0].clone();
        card.info = Some(info(TermStatus::WaitingInput, None, None));
        let (title, body) = message(&Notice::WaitingInput, &card);
        assert!(title.contains("réponse") && body.ends_with("[y/N]"));
    }

    #[test]
    fn a_copy_is_confirmed_without_alarm_even_while_watching() {
        let (mut w, id) = world_with_card();
        w.window_focused = true;
        w.focused = Some(id.clone());
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::Notify(id.clone(), Notice::Copied), &mut w, &mut vec![]);
        n.handle(&Event::Notify(id, Notice::Copied), &mut w, &mut vec![]);
        assert_eq!(n.pending(), 1);
        assert!(!w.cards[0].attention);
    }

    #[test]
    fn text_not_sent_is_told_naming_the_card_even_while_watching() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let (mut w, id) = world_with_card();
        w.cards[0].name = Some("api".into());
        w.window_focused = true;
        w.focused = Some(id.clone());
        let mut n = Notifications::new(egui::Context::default(), false);
        let notice = Notice::NotSent(crate::shell::event::SendRefusal::Ended);
        n.handle(&Event::Notify(id.clone(), notice.clone()), &mut w, &mut vec![]);
        assert_eq!(n.pending(), 1);
        assert!(!w.cards[0].attention, "information, not an alert");
        n.acknowledge_watched(&mut w);
        assert_eq!(n.pending(), 1, "kept while the user looks at the card");
        assert_eq!(message(&notice, &w.cards[0]), ("Texte non envoyé".into(), "Texte non envoyé à « api » : sa session est terminée.".into()));
    }

    #[test]
    fn an_update_gets_one_toast_that_opens_its_notes() {
        let (mut w, _) = world_with_card();
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::UpdateAvailable("0.1.2".into()), &mut w, &mut vec![]);
        n.handle(&Event::UpdateAvailable("0.1.3".into()), &mut w, &mut vec![]);
        assert_eq!(n.pending(), 1);
        assert!(n.toasts[0].body.contains("v0.1.3"));
        assert!(matches!(click_event(&n.toasts[0].target), Some(Event::ShowReleaseNotes)));
    }

    #[test]
    fn information_gets_a_toast_about_no_card() {
        let (mut w, _) = world_with_card();
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::Inform { title: "t".into(), body: "b".into() }, &mut w, &mut vec![]);
        assert_eq!(n.pending(), 1);
        assert_eq!((n.toasts[0].title.as_str(), n.toasts[0].body.as_str()), ("t", "b"));
        assert!(click_event(&n.toasts[0].target).is_none(), "nothing to go to");
    }

    #[test]
    fn a_group_notice_is_a_plain_toast_that_opens_the_group() {
        let (mut w, _) = world_with_card();
        let mut n = Notifications::new(egui::Context::default(), false);
        n.handle(&Event::GroupNotice { project: "p".into(), title: "t".into(), body: "b".into() }, &mut w, &mut vec![]);
        assert_eq!(n.pending(), 1);
        assert_eq!((n.toasts[0].title.as_str(), n.toasts[0].body.as_str()), ("t", "b"));
        assert!(!w.cards[0].attention);
        assert!(matches!(click_event(&n.toasts[0].target), Some(Event::EnterSpace(id)) if id == "p"));
    }
}
