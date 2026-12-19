//! Terminal cards: PTY, rendering, keyboard/mouse; each drawn in its tile (`features::tiles`).

mod arrange;
mod clipboard;
mod input;
mod paste_image;
mod pty;
mod render;
mod tabs;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use alacritty_terminal::event::Event as TermEvent;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::Rgb;
use egui::{Align2, Color32, CornerRadius, FontId, Id, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use protocol::{AgentCmd, AgentEvent, Problem, SESSION_PREFIX, TermStatus};

use crate::features::settings::Placement;
use crate::features::shortcuts::keymap::{Combo, Input, Shortcut, combo_of};
use crate::features::tiles::tree::TEXT_DEFAULT;
use crate::features::tiles::{Place, Side, Spot, TextChange};
use crate::shell::event::{Event, Notice, SendOutcome, SendRefusal};
use crate::shell::i18n::t;
use crate::shell::icons::{self, Icon};
use crate::shell::theme;
use crate::shell::widgets::{self, confirm, icon_button, text_prompt};
use crate::shell::world::{Card, CardId, CardWorktree, ProjectId, World};
pub use clipboard::{ClipboardSource, Fixed as FixedClipboard, FixedImage as FixedImageClipboard};
use input::{ClipAction, MouseButton};
use pty::{GridSize, TermRuntime};
pub use pty::{Launch, Start, attach_command};

/// Dimensions of a card, in points.
pub const TITLE_H: f32 = 28.0;
pub const PAD: f32 = 6.0;
/// Background of the branch badge in the title bar.
const BADGE_BG: Color32 = theme::SURFACE_HI;
pub const BASE_FONT: f32 = 14.0;
const MIN_COLS: u16 = 20;
const MIN_ROWS: u16 = 4;

/// How long the agent gets to answer a `SendText` (it pastes, waits a moment, presses Enter: a
/// fraction of a second). Past that, the text is reported as maybe not sent, and the keys held
/// for the card go.
const SEND_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// The agent never pastes a text this long after it got it (answered as expired): shorter than
/// `SEND_ANSWER_TIMEOUT`, so a text the app gave up on can never arrive later.
const SEND_LIMIT: Duration = Duration::from_secs(8);

/// How long a pane no longer scrolled up gets to show, through the app's tmux client, that its
/// program asked for bracketed paste.
const UNSCROLL_LIMIT: Duration = Duration::from_secs(1);

/// How far a text the agent answered for got.
enum Sent {
    /// Not pasted.
    Not(SendRefusal),
    /// Pasted, but the Enter could not be pressed.
    Pasted(SendRefusal),
}

/// The app's reading of a problem the agent reports for a text.
fn refusal_of(problem: &Problem) -> SendRefusal {
    match problem {
        Problem::SessionNotFound { .. } => SendRefusal::NoSession,
        Problem::PaneDead { .. } => SendRefusal::Ended,
        Problem::PaneBusy { mode, .. } => SendRefusal::Busy(mode.clone()),
        Problem::Expired => SendRefusal::Expired,
        Problem::NotReady => SendRefusal::NotReady,
        Problem::SeveralLines { known } => SendRefusal::SeveralLines { known: *known },
        Problem::SendFailed { detail } => SendRefusal::Failed(detail.clone()),
        other => SendRefusal::Failed(t().problem(other)),
    }
}

/// Whether the agent can deliver text (`AgentCmd::SendText`), from its last hello.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentSupport {
    /// Not connected (yet, or any more).
    Down,
    TooOld,
    Ready,
}

/// Text handed to the agent, waiting for its answer.
#[derive(Clone)]
struct InFlight {
    card: CardId,
    text: String,
    only_if_ready: bool,
    agent: Option<String>,
    since: Instant,
    /// An earlier try of the same text was answered as sent, too late.
    arrived: bool,
    /// Since when it waits to be handed over again: its pane was scrolled up
    /// (`Problem::ScrolledUp`).
    asked_again: Option<Instant>,
}

/// Where a new card's command stands.
enum CommandRun {
    /// To be staged on the Linux side before the first attach.
    Pending(Start),
    /// Being staged (background process); the flag, set when the card goes meanwhile, makes the
    /// staging job delete what it staged.
    Staging(Start, Receiver<Result<(), String>>, Arc<AtomicBool>),
    /// Given to the first attach; kept until its shell has taken it (`true`) or it never will
    /// (`false`), as `pty::confirm_command` tells (`None`: cannot tell).
    Launched(Start, Receiver<Option<bool>>),
}

/// After a staging job: when its card went meanwhile, delete what it staged.
fn finish_staging(cancelled: &AtomicBool, discard: impl FnOnce()) {
    if cancelled.load(Ordering::SeqCst) {
        discard();
    }
}

fn discard_in_background(session: String) {
    std::thread::spawn(move || {
        pty::discard_command(&session);
    });
}

/// Launch real terminals, or nothing (UI tests without a PTY).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Launcher {
    Tmux,
    Disabled,
}

pub fn base_cell(ctx: &egui::Context) -> Vec2 {
    scaled_cell(ctx, 1.0)
}

/// Size of a terminal cell at a text scale (1: the normal size).
pub fn scaled_cell(ctx: &egui::Context, scale: f32) -> Vec2 {
    let font = FontId::monospace(quantize(BASE_FONT * scale));
    ctx.fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font)))
}

/// Number of columns and rows that fit in a card (points).
pub fn grid_for(rect: Rect, cell: Vec2) -> GridSize {
    let cols = ((rect.width() - 2.0 * PAD) / cell.x).floor().max(MIN_COLS as f32) as u16;
    let rows = ((rect.height() - TITLE_H - 2.0 * PAD) / cell.y).floor().max(MIN_ROWS as f32) as u16;
    GridSize { cols, rows }
}

pub struct TerminalCards {
    ctx: egui::Context,
    launcher: Launcher,
    runtimes: HashMap<CardId, TermRuntime>,
    spawn_errors: HashMap<CardId, String>,
    /// Command a new card runs, until its session is seen: it goes with the first attach only
    /// (which creates the session) and is never saved, so neither a reattach, a respawn nor an
    /// app restart can run it again.
    commands: HashMap<CardId, CommandRun>,
    /// Command of a card whose session never started (it did not run): offered for copying.
    lost_commands: HashMap<CardId, String>,
    /// Text sent by the app that a card did not take, and why: offered for copying.
    unsent: HashMap<CardId, (String, SendRefusal)>,
    agent: AgentSupport,
    /// Text handed to the agent, by request id.
    in_flight: HashMap<u64, InFlight>,
    /// Those whose answer did not come in time: a late one still says what became of them.
    late: HashMap<u64, InFlight>,
    next_send: u64,
    /// The user's keys for a card while text sent to it is in flight: written once it is done, so
    /// they never land between the paste and its Enter.
    held: HashMap<CardId, Vec<u8>>,
    /// The last outcome of text sent to each card.
    outcomes: HashMap<CardId, SendOutcome>,
    /// Cards whose terminal has shown something since it was attached: their shell is up.
    shown: HashSet<CardId>,
    tx: Sender<(CardId, TermEvent)>,
    rx: Receiver<(CardId, TermEvent)>,
    /// Keyboard captured for the focused card, with the frame's modifiers.
    keys: Vec<(egui::Event, Modifiers)>,
    mods: Modifiers,
    rename: Option<(CardId, String)>,
    /// Close requested, awaiting confirmation.
    confirm_close: Option<CardId>,
    /// Sessions killed on purpose: no notification, no re-adoption.
    killed: HashSet<String>,
    /// Clipboard read for Ctrl+Shift+V and right-click.
    clipboard: Box<dyn ClipboardSource>,
    /// Without a real terminal (tests): what would have been sent to each card.
    written: Vec<(CardId, Vec<u8>)>,
    /// Where pasted images are saved (their path is pasted into the terminal).
    paste_dir: std::path::PathBuf,
    /// A terminal dragged to another tile, a new one waiting for its place.
    arrange: arrange::Arrange,
    /// Ctrl+wheel not yet worth a text size step (a touchpad's points), and the terminal it was over.
    zoom_acc: (Option<CardId>, f32),
    /// The last click on a title bar: whose, when. egui's double click counts any two clicks.
    last_title_click: Option<(CardId, f64)>,
}

impl TerminalCards {
    pub fn new(ctx: egui::Context, launcher: Launcher) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            ctx,
            launcher,
            runtimes: HashMap::new(),
            spawn_errors: HashMap::new(),
            commands: HashMap::new(),
            lost_commands: HashMap::new(),
            unsent: HashMap::new(),
            agent: AgentSupport::Down,
            in_flight: HashMap::new(),
            late: HashMap::new(),
            next_send: 0,
            held: HashMap::new(),
            outcomes: HashMap::new(),
            shown: HashSet::new(),
            tx,
            rx,
            keys: Vec::new(),
            mods: Modifiers::NONE,
            rename: None,
            confirm_close: None,
            killed: HashSet::new(),
            clipboard: match launcher {
                Launcher::Tmux => Box::new(clipboard::System),
                Launcher::Disabled => Box::new(clipboard::Fixed(None)),
            },
            written: Vec::new(),
            paste_dir: paste_image::default_dir(),
            arrange: arrange::Arrange::default(),
            zoom_acc: (None, 0.0),
            last_title_click: None,
        }
    }

    /// Replaces the clipboard (tests).
    pub fn set_clipboard(&mut self, clipboard: Box<dyn ClipboardSource>) {
        self.clipboard = clipboard;
    }

    /// Replaces the folder for pasted images (tests).
    pub fn set_paste_dir(&mut self, dir: std::path::PathBuf) {
        self.paste_dir = dir;
    }

    /// Paste bytes for the clipboard: its text, or else the path of its image saved as a PNG.
    fn clipboard_paste(&mut self, bracketed: bool) -> Vec<u8> {
        if let Some(text) = self.clipboard.text() {
            return input::paste_bytes(&text, bracketed);
        }
        self.clipboard.image().map(|img| self.image_paste(&img, bracketed)).unwrap_or_default()
    }

    /// Saves an image and returns the paste of its path (nothing if it cannot be saved).
    fn image_paste(&self, image: &egui::ColorImage, bracketed: bool) -> Vec<u8> {
        paste_image::save(image, &self.paste_dir).map(|path| input::paste_bytes(&path, bracketed)).unwrap_or_default()
    }

    /// Shows fixed terminal output in a card, without a PTY (screenshots, UI tests).
    pub fn show_canned(&mut self, world: &World, id: &str, bytes: &[u8]) {
        let Some(card) = world.card(id) else { return };
        let cell = scaled_cell(&self.ctx, world.tiles_of(id).map_or(1.0, |t| text_scale(t, id, world.settings.larger_text_in_full_screen)));
        let rt = TermRuntime::canned(&card.id, grid_for(world.tile_rect(id).unwrap_or(world.tiles_room()), cell), cell_px(cell), bytes, self.tx.clone(), self.ctx.clone());
        self.runtimes.insert(card.id.clone(), rt);
    }

    /// Bytes sent to a card without a real terminal (tests, `Launcher::Disabled`).
    /// Columns and rows of the card's terminal, once it has one.
    pub fn grid_of(&self, id: &str) -> Option<(u16, u16)> {
        self.runtimes.get(id).map(|rt| (rt.size().cols, rt.size().rows))
    }

    pub fn written(&self, id: &str) -> Vec<u8> {
        self.written.iter().filter(|(c, _)| c == id).flat_map(|(_, b)| b.clone()).collect()
    }

    /// Sends bytes to a card's terminal (or records them, without a real terminal).
    fn send_to(&mut self, id: &str, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(rt) = self.runtimes.get(id) {
            rt.scroll_to_bottom();
            rt.write(bytes);
        } else if self.launcher == Launcher::Disabled {
            self.written.push((id.to_string(), bytes));
        }
    }

    /// Terminal mode of a card (default mode without a real terminal).
    fn mode_of(&self, id: &str) -> TermMode {
        self.runtimes.get(id).map(|rt| *rt.term.lock().mode()).unwrap_or_default()
    }

    /// Pastes the system clipboard into the card.
    fn paste_clipboard(&mut self, id: &str) {
        let bracketed = self.mode_of(id).contains(TermMode::BRACKETED_PASTE);
        let bytes = self.clipboard_paste(bracketed);
        self.type_into(id, bytes);
    }

    /// The user's input to a card. While text sent by the app to it is in flight, held until it
    /// is done (the user's keys never land between that paste and its Enter, and the Enter never
    /// submits what the user was typing). Ctrl+C is never held: it goes at once, with what was
    /// held before it.
    fn type_into(&mut self, id: &str, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if !self.in_flight.values().any(|f| f.card == id) {
            return self.send_to(id, bytes);
        }
        let held = self.held.entry(id.to_string()).or_default();
        held.extend(bytes);
        if held.contains(&0x03) {
            let held = self.held.remove(id).unwrap_or_default();
            self.send_to(id, held);
        }
    }

    /// Writes the keys held for a card once nothing sent to it is in flight any more.
    fn release_held(&mut self, id: &str) {
        if !self.in_flight.values().any(|f| f.card == id)
            && let Some(bytes) = self.held.remove(id)
        {
            self.send_to(id, bytes);
        }
    }

    /// Why a card cannot take text now (`None`: its session is up and shows its shell).
    fn refusal(&self, card: &Card) -> Option<SendRefusal> {
        // Up: the agent saw its session, and its terminal has shown something (the shell's
        // prompt) since it was attached: text pasted into a shell still reading its rc files
        // would go plain, line by line. Once shown, a blank screen (`clear`) does not count.
        let shown = self.launcher == Launcher::Disabled || self.shown.contains(&card.id);
        // A dead pane (its program exited, the pane kept by `remain-on-exit`): the agent says so.
        if card.status() == Some(protocol::TermStatus::Dead) {
            Some(SendRefusal::Ended)
        } else if self.spawn_errors.contains_key(&card.id) {
            Some(SendRefusal::NotStarted)
        } else if self.commands.contains_key(&card.id) || card.info.is_none() || !shown {
            // A start command not taken yet: text sent now would land in front of it.
            Some(SendRefusal::Starting)
        } else {
            None
        }
    }

    /// `Event::SendText`: handed to the agent, which has tmux paste it into this card's session
    /// only (then Enter). A card that cannot take it keeps the text, with why, for the user to
    /// copy. `None`: in flight, the outcome comes with the agent's answer.
    /// `only_if_ready`: refused here already unless the agent reports that a message is expected;
    /// an older one never does, and would send the text without checking.
    /// `agent`: the one it is for; refused if another one is there.
    #[allow(clippy::too_many_arguments)]
    fn send_text(&mut self, world: &World, id: &str, text: &str, enter: bool, only_if_ready: bool, agent: Option<&str>, out: &mut Vec<Event>) -> Option<SendOutcome> {
        let Some(card) = world.card(id) else { return Some(SendOutcome::Refused(SendRefusal::NoCard)) };
        let refused = self.refusal(card).or(match self.agent {
            AgentSupport::Ready => None,
            AgentSupport::Down => Some(SendRefusal::NoAgent),
            AgentSupport::TooOld => Some(SendRefusal::AgentTooOld),
        });
        let expects_message = card.info.as_ref().is_some_and(|i| i.waiting_for == Some(protocol::WaitingFor::Message) && i.message_to.as_deref() == agent);
        let refused = refused.or((only_if_ready && !expects_message).then_some(SendRefusal::NotReady));
        if let Some(why) = refused {
            return Some(self.refuse(id, text.to_string(), why, out));
        }
        let Some(message) = input::message_text(text, enter) else { return Some(SendOutcome::Empty) };
        let request = self.next_send;
        self.next_send += 1;
        self.outcomes.remove(id);
        self.in_flight
            .insert(request, InFlight { card: id.to_string(), text: text.to_string(), only_if_ready, agent: agent.map(String::from), since: Instant::now(), arrived: false, asked_again: None });
        let limit_ms = Some(SEND_LIMIT.as_millis() as u64);
        let bracketed = self.runtimes.contains_key(id).then(|| self.bracketed_paste(id));
        out.push(Event::ToAgent(AgentCmd::SendText { id: request, session: card.session(), text: message, enter, limit_ms, only_if_ready, agent: agent.map(String::from), bracketed }));
        self.ctx.request_repaint_after(Duration::from_secs(1));
        None
    }

    /// Keeps the text on the card, says why with a notice naming it; the outcome for the sender.
    fn refuse(&mut self, id: &str, text: String, why: SendRefusal, out: &mut Vec<Event>) -> SendOutcome {
        self.unsent.insert(id.to_string(), (text, why.clone()));
        out.push(Event::Notify(id.to_string(), Notice::NotSent(why.clone())));
        SendOutcome::Refused(why)
    }

    /// The end of a text in flight: its outcome, then the keys held for its card.
    fn settle_send(&mut self, request: u64, mut result: Result<(), Sent>, out: &mut Vec<Event>) {
        let f = match self.in_flight.remove(&request) {
            Some(f) => f,
            None => {
                let Some(f) = self.late.remove(&request) else { return };
                // Sent again meanwhile: the new try has its own answer. But if it is the same text for
                // the same agent, it has arrived, whatever becomes of the new try.
                let again = self.in_flight.values_mut().filter(|g| g.card == f.card && g.only_if_ready == f.only_if_ready);
                let mut waits = false;
                for g in again {
                    waits = true;
                    g.arrived |= result.is_ok() && g.text == f.text && g.agent == f.agent;
                }
                if waits {
                    return;
                }
                f
            }
        };
        if f.arrived && matches!(result, Err(Sent::Not(_))) {
            result = Ok(());
        }
        let text = f.text.clone();
        let outcome = match result {
            Ok(()) => {
                // A refusal kept from before is stale now.
                self.unsent.remove(&f.card);
                SendOutcome::Sent
            }
            // The text is in the input line: told, but not offered again (a retry would type it
            // twice).
            Err(Sent::Pasted(why)) => {
                self.unsent.remove(&f.card);
                out.push(Event::Notify(f.card.clone(), Notice::NotSubmitted(why.clone())));
                SendOutcome::PastedNotSubmitted(why)
            }
            Err(Sent::Not(why)) => self.refuse(&f.card, f.text, why, out),
        };
        self.outcomes.insert(f.card.clone(), outcome.clone());
        out.push(Event::TextSendOutcome { card: f.card.clone(), text, outcome, only_if_ready: f.only_if_ready });
        self.release_held(&f.card);
    }

    /// Cards whose terminal shows something for the first time since it was attached.
    fn note_shown(&mut self) {
        let fresh: Vec<CardId> = self.runtimes.iter().filter(|(id, rt)| !self.shown.contains(*id) && !rt.screen_text().trim().is_empty()).map(|(id, _)| id.clone()).collect();
        self.shown.extend(fresh);
    }

    /// Gives up on the texts whose answer is overdue. Call once what the agent said is handled.
    pub fn expire_sends(&mut self, out: &mut Vec<Event>) {
        self.ask_again(out);
        self.settle_all(None, out);
    }

    /// Texts whose pane was scrolled up: handed over again once its program is seen to take several
    /// lines as one text, refused if it is not.
    fn ask_again(&mut self, out: &mut Vec<Event>) {
        let waiting: Vec<(u64, CardId, Instant)> = self.in_flight.iter().filter_map(|(r, f)| Some((*r, f.card.clone(), f.asked_again?))).collect();
        for (request, card, since) in waiting {
            if self.bracketed_paste(&card) {
                let Some(mut f) = self.in_flight.remove(&request) else { continue };
                f.asked_again = None;
                // Within the time the first request had: the answer is waited for since then.
                let left = SEND_LIMIT.saturating_sub(f.since.elapsed());
                let session = format!("{SESSION_PREFIX}{card}");
                let text = input::message_text(&f.text, true).unwrap_or_default();
                let id = self.next_send;
                self.next_send += 1;
                let (limit_ms, agent, only_if_ready) = (Some(left.as_millis() as u64), f.agent.clone(), f.only_if_ready);
                self.in_flight.insert(id, f);
                out.push(Event::ToAgent(AgentCmd::SendText { id, session, text, enter: true, limit_ms, only_if_ready, agent, bracketed: Some(true) }));
            } else if since.elapsed() >= UNSCROLL_LIMIT {
                self.settle_send(request, Err(Sent::Not(SendRefusal::SeveralLines { known: true })), out);
            } else {
                self.ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
    }

    /// Settles the texts in flight: all of them as `gone` (the agent went), or else those past
    /// their time, as maybe not sent.
    fn settle_all(&mut self, gone: Option<SendRefusal>, out: &mut Vec<Event>) {
        let now = Instant::now();
        let mut due: Vec<u64> = self.in_flight.iter().filter(|(_, f)| gone.is_some() || now.duration_since(f.since) >= SEND_ANSWER_TIMEOUT).map(|(id, _)| *id).collect();
        due.sort_unstable();
        for request in due {
            let late = self.in_flight.get(&request).filter(|_| gone.is_none()).cloned();
            self.settle_send(request, Err(Sent::Not(gone.clone().unwrap_or(SendRefusal::NoAnswer))), out);
            self.late.extend(late.map(|f| (request, f)));
        }
        if gone.is_some() {
            self.late.clear();
        }
        if !self.in_flight.is_empty() {
            self.ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// Makes the texts in flight overdue (tests).
    pub fn overdue_sends(&mut self) {
        self.in_flight.values_mut().for_each(|f| f.since -= SEND_ANSWER_TIMEOUT);
    }

    /// Text was handed to the agent, which has not answered yet.
    pub fn sending(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Text sent by the app that this card did not take, and why.
    pub fn unsent_text(&self, id: &str) -> Option<(&str, &SendRefusal)> {
        self.unsent.get(id).map(|(text, why)| (text.as_str(), why))
    }

    /// The last outcome of text sent to this card (none while in flight).
    pub fn last_outcome(&self, id: &str) -> Option<&SendOutcome> {
        self.outcomes.get(id)
    }

    /// Whether the card's terminal application asked for bracketed paste (tests).
    pub fn bracketed_paste(&self, id: &str) -> bool {
        self.runtimes.contains_key(id) && self.mode_of(id).contains(TermMode::BRACKETED_PASTE)
    }

    pub fn has_dialog(&self) -> bool {
        self.rename.is_some() || self.confirm_close.is_some() || self.arrange.busy()
    }

    /// A tile is dragged or a new terminal waits for its place: Escape is theirs (`App::route_input`).
    pub fn arranging(&self) -> bool {
        self.arrange.busy()
    }

    /// Escape: the drag or the new terminal waiting for its place is given up.
    pub fn cancel_arrange(&mut self) {
        self.arrange.cancel();
    }

    /// A new terminal waits for the user to choose where it goes (`Place::Ask`).
    pub fn asking_place(&self) -> bool {
        self.arrange.pending.is_some()
    }

    /// Where the dragged terminal would land, as shown last frame (tests).
    pub fn drop_preview(&self) -> Option<Rect> {
        self.arrange.preview
    }

    /// A terminal is being dragged to another tile.
    pub fn dragging_tile(&self) -> Option<&str> {
        self.arrange.drag.as_ref().map(|d| d.card.as_str())
    }

    /// Removes everything keyboard-related from `events` and sends it to the focused terminal.
    /// App shortcuts must have been removed beforehand. Modifiers
    /// are tracked in event order (text events carry none).
    pub fn capture_keyboard(&mut self, events: &mut Vec<egui::Event>) {
        events.retain(|ev| {
            match ev {
                egui::Event::ModifiersChanged(m) => self.mods = *m,
                egui::Event::Key { modifiers, .. } => self.mods = *modifiers,
                _ => {}
            }
            let take = matches!(ev, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::PasteImage(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Key { .. });
            if take {
                self.keys.push((ev.clone(), self.mods));
            }
            !take
        });
    }

    /// Visible text of a card (tests).
    pub fn screen_text(&self, id: &str) -> Option<String> {
        self.runtimes.get(id).map(|rt| rt.screen_text())
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.runtimes.contains_key(id)
    }

    /// Command a card will run when its terminal starts (tests: nothing starts without a launcher).
    pub fn pending_command(&self, id: &str) -> Option<&str> {
        self.pending_start(id)?.command.as_deref()
    }

    /// Setup a card will run before its command when its terminal starts.
    pub fn pending_setup(&self, id: &str) -> Option<&str> {
        self.pending_start(id)?.setup.as_deref()
    }

    /// The task a card's command will read when its terminal starts.
    pub fn pending_task(&self, id: &str) -> Option<&crate::shell::event::TaskEnv> {
        self.pending_start(id)?.task.as_ref()
    }

    fn pending_start(&self, id: &str) -> Option<&Start> {
        match self.commands.get(id)? {
            CommandRun::Pending(start) | CommandRun::Staging(start, ..) => Some(start),
            CommandRun::Launched(..) => None,
        }
    }

    /// The card goes: a command not yet taken by its shell is deleted on the Linux side (a staging
    /// still running deletes what it stages). Returns whether a staged file may exist.
    fn forget_command(&mut self, id: &str, session: &str) -> bool {
        let staged = match self.commands.remove(id) {
            None | Some(CommandRun::Pending(_)) => false,
            Some(CommandRun::Staging(_, _, cancelled)) => {
                cancelled.store(true, Ordering::SeqCst);
                true
            }
            Some(CommandRun::Launched(..)) => true,
        };
        if staged && self.launcher == Launcher::Tmux {
            discard_in_background(session.to_string());
        }
        staged
    }

    /// The app quits: commands staged but never attached would never run, delete them now (those
    /// already attached are settled by their confirmation process, which outlives the app).
    pub fn discard_unattached(&mut self, world: &World) {
        let staging: Vec<CardId> = self.commands.iter().filter(|(_, run)| matches!(run, CommandRun::Staging(..))).map(|(id, _)| id.clone()).collect();
        for id in staging {
            if let Some(CommandRun::Staging(_, _, cancelled)) = self.commands.remove(&id) {
                cancelled.store(true, Ordering::SeqCst);
                if let Some(card) = world.card(&id).filter(|_| self.launcher == Launcher::Tmux) {
                    pty::discard_command(&card.session());
                }
            }
        }
    }

    /// The card goes: the texts kept for it (not run, not sent, not yet written) go too.
    fn forget_texts(&mut self, id: &str, out: &mut Vec<Event>) {
        self.lost_commands.remove(id);
        self.unsent.remove(id);
        self.held.remove(id);
        self.outcomes.remove(id);
        self.shown.remove(id);
        self.late.retain(|_, f| f.card != id);
        // Its sender is told now; the agent's late answer is ignored.
        let gone: Vec<u64> = self.in_flight.iter().filter(|(_, f)| f.card == id).map(|(r, _)| *r).collect();
        for f in gone.iter().filter_map(|request| self.in_flight.remove(request)).collect::<Vec<_>>() {
            let only_if_ready = f.only_if_ready;
            out.push(Event::TextSendOutcome { card: id.to_string(), text: f.text, outcome: SendOutcome::Refused(SendRefusal::NoCard), only_if_ready });
        }
    }

    /// A card's command went to tmux, and its session has not shown up yet.
    pub fn awaiting_session(&self, id: &str) -> bool {
        matches!(self.commands.get(id), Some(CommandRun::Launched(..)))
    }

    /// Command of a card that did not run because its session never started.
    pub fn lost_command(&self, id: &str) -> Option<&str> {
        self.lost_commands.get(id).map(String::as_str)
    }

    /// Settles launched commands: taken by their shell, or reported as not run (with their text).
    fn confirm_launches(&mut self) {
        let lost = &mut self.lost_commands;
        self.commands.retain(|id, run| {
            let CommandRun::Launched(start, rx) = run else { return true };
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => true,
                Ok(Some(false)) => {
                    lost.insert(id.clone(), start.text());
                    false
                }
                _ => false,
            }
        });
    }

    /// PTY events: replies to the terminal, clipboard, process exit.
    pub fn poll(&mut self, world: &mut World, events: &mut Vec<Event>) {
        self.confirm_launches();
        self.expire_sends(events);
        self.note_shown();
        while let Ok((id, ev)) = self.rx.try_recv() {
            let Some(rt) = self.runtimes.get(&id) else { continue };
            match ev {
                TermEvent::PtyWrite(text) => rt.write(text.into_bytes()),
                TermEvent::ClipboardStore(_, text) => {
                    self.ctx.copy_text(text);
                    events.push(Event::Notify(id.clone(), Notice::Copied));
                }
                TermEvent::ColorRequest(index, format) => {
                    let c = match index {
                        0..=255 => render::indexed(index as u8),
                        257 => theme::CARD_BG,
                        _ => theme::TEXT,
                    };
                    rt.write(format(Rgb { r: c.r(), g: c.g(), b: c.b() }).into_bytes());
                }
                TermEvent::TextAreaSizeRequest(format) => rt.write(format(rt.window_size()).into_bytes()),
                TermEvent::ChildExit(_) | TermEvent::Exit => {
                    self.runtimes.remove(&id);
                    self.shown.remove(&id);
                    if let Some(card) = world.card_mut(&id) {
                        card.pty_dead = true;
                        if !self.killed.contains(&card.session()) {
                            events.push(Event::PtyExited(id));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Sends the captured keyboard input to the focused card. True when the user typed something
    /// there (a key pressed, text, a paste), sent or not.
    fn write_keys(&mut self, focused: Option<&str>) -> bool {
        let keys = std::mem::take(&mut self.keys);
        let Some(id) = focused else { return false };
        let typed = keys.iter().any(|(ev, _)| !matches!(ev, egui::Event::Key { pressed: false, .. }));
        if !self.runtimes.contains_key(id) && self.launcher != Launcher::Disabled {
            return typed;
        }
        let mode = self.mode_of(id);
        let app_cursor = mode.contains(TermMode::APP_CURSOR);
        let mut out = Vec::new();
        for (ev, mods) in keys {
            match ev {
                egui::Event::Text(t) => out.extend(input::text_bytes(&t, mods)),
                egui::Event::Paste(t) => out.extend(input::paste_bytes(&t, mode.contains(TermMode::BRACKETED_PASTE))),
                egui::Event::PasteImage(img) => out.extend(self.image_paste(&img, mode.contains(TermMode::BRACKETED_PASTE))),
                egui::Event::Copy => out.push(0x03),
                egui::Event::Cut => out.push(0x18),
                egui::Event::Key { key, pressed: true, modifiers, .. } => match input::clip_action(key, modifiers) {
                    Some(ClipAction::Paste) => out.extend(self.clipboard_paste(mode.contains(TermMode::BRACKETED_PASTE))),
                    Some(ClipAction::Copy) => {}
                    None => out.extend(input::key_bytes(key, modifiers, app_cursor).unwrap_or_default()),
                },
                _ => {}
            }
        }
        self.type_into(id, out);
        typed
    }

    fn ensure_runtimes(&mut self, world: &World, cell: Vec2) {
        if self.launcher == Launcher::Disabled {
            return;
        }
        for card in world.cards.iter().filter(|c| !c.pty_dead) {
            if self.runtimes.contains_key(&card.id) || self.spawn_errors.contains_key(&card.id) {
                continue;
            }
            // The size of its tile, at its text size.
            let scale = world.tiles_of(&card.id).map_or(1.0, |t| text_scale(t, &card.id, world.settings.larger_text_in_full_screen));
            let size = grid_for(world.tile_rect(&card.id).unwrap_or(world.tiles_room()), if scale == 1.0 { cell } else { scaled_cell(&self.ctx, scale) });
            // A card with a command attaches once it is staged on the Linux side.
            let staged = match self.commands.remove(&card.id) {
                None => None,
                Some(CommandRun::Pending(text)) => {
                    let (tx, rx) = mpsc::channel();
                    let cancelled = Arc::new(AtomicBool::new(false));
                    let (session, staged, ctx, flag) = (card.session(), text.clone(), self.ctx.clone(), cancelled.clone());
                    std::thread::spawn(move || {
                        let result = pty::stage_command(&session, &staged).map_err(|e| e.to_string());
                        finish_staging(&flag, || {
                            pty::discard_command(&session);
                        });
                        let _ = tx.send(result);
                        ctx.request_repaint();
                    });
                    self.commands.insert(card.id.clone(), CommandRun::Staging(text, rx, cancelled));
                    continue;
                }
                Some(CommandRun::Staging(text, rx, cancelled)) => match rx.try_recv() {
                    Ok(Ok(())) => Some(text),
                    Err(mpsc::TryRecvError::Empty) => {
                        self.commands.insert(card.id.clone(), CommandRun::Staging(text, rx, cancelled));
                        continue;
                    }
                    failed => {
                        let e = match failed {
                            Ok(Err(e)) => e,
                            _ => "?".into(),
                        };
                        self.spawn_errors.insert(card.id.clone(), (t().command_not_staged)(&e));
                        self.lost_commands.insert(card.id.clone(), text.text());
                        discard_in_background(card.session());
                        continue;
                    }
                },
                // Already attached once with it: a respawn attaches plainly.
                Some(CommandRun::Launched(..)) => None,
            };
            let launch = attach_command(&card.session(), card.cwd.as_deref(), staged.as_ref().map(|_| size));
            match TermRuntime::spawn(&card.id, &launch, size, cell_px(cell), self.tx.clone(), self.ctx.clone()) {
                Ok(rt) => {
                    // Handed to tmux: from now on, attaching never passes it again. Kept until
                    // the session shows up, to tell the user if it never does.
                    if let Some(text) = staged {
                        let (tx, rx) = mpsc::channel();
                        let (session, ctx) = (card.session(), self.ctx.clone());
                        std::thread::spawn(move || {
                            let _ = tx.send(pty::confirm_command(&session));
                            ctx.request_repaint();
                        });
                        self.commands.insert(card.id.clone(), CommandRun::Launched(text, rx));
                    }
                    self.runtimes.insert(card.id.clone(), rt);
                }
                Err(e) => {
                    self.spawn_errors.insert(card.id.clone(), (t().spawn_failed)(&launch.program, &e.to_string()));
                    if let Some(text) = staged {
                        self.lost_commands.insert(card.id.clone(), text.text());
                        discard_in_background(card.session());
                    }
                }
            }
        }
    }

    /// Draws the open project's tiles: each terminal on screen fills its tile, and its terminal grid
    /// follows the tile's size (tmux resizes with it). `screens`: the open project's, laid out once
    /// for the frame (`tiles::frame`).
    /// While the activity view takes the room of the tiles: no terminal is drawn nor arranged; they
    /// keep running, and what is typed still goes to the one with the keyboard (none, as a rule).
    pub fn hidden(&mut self, ui: &Ui, world: &mut World) {
        let cell = base_cell(ui.ctx());
        world.cell = cell;
        self.ensure_runtimes(world, cell);
        let focused = world.focused.clone();
        if self.write_keys(focused.as_deref())
            && let Some(id) = &focused
        {
            world.engage(id);
        }
        for c in &mut world.cards {
            c.screen = None;
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, world: &mut World, screens: &[crate::features::tiles::OnScreen], dimmed: &dyn Fn(&World, &Card) -> bool, events: &mut Vec<Event>) {
        let cell = base_cell(ui.ctx());
        world.cell = cell;
        self.ensure_runtimes(world, cell);
        let focused = world.focused.clone();
        if self.write_keys(focused.as_deref())
            && let Some(id) = &focused
        {
            // Typed in: the user is there.
            world.engage(id);
        }

        for c in &mut world.cards {
            c.screen = None;
        }
        for tile in screens {
            let Some(i) = world.cards.iter().position(|c| c.id == tile.card) else { continue };
            world.cards[i].screen = Some(tile.rect);
            let dim = dimmed(world, &world.cards[i]);
            let scale = world.open_group().map_or(1.0, |p| text_scale(&p.tiles, &tile.card, world.settings.larger_text_in_full_screen));
            self.card_ui(ui, world, i, tile, scale, dim, events);
        }
        self.arrange.ui(ui, world, events);
    }

    #[allow(clippy::too_many_arguments)]
    fn card_ui(&mut self, ui: &mut Ui, world: &mut World, i: usize, tile: &crate::features::tiles::OnScreen, scale: f32, dim: bool, events: &mut Vec<Event>) {
        let (screen, tabs) = (tile.rect, &tile.tabs);
        let id = world.cards[i].id.clone();
        let font = FontId::monospace(quantize(BASE_FONT * scale));
        let cell_screen = ui.ctx().fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font)));
        let grid = grid_for(screen, cell_screen);
        if let Some(rt) = self.runtimes.get_mut(&id) {
            rt.resize(grid, cell_px(cell_screen));
        }

        let focused = world.focused.as_deref() == Some(id.as_str());
        let title_rect = Rect::from_min_size(screen.min, vec2(screen.width(), TITLE_H));
        let body = Rect::from_min_max(pos2(screen.min.x, title_rect.max.y), screen.max);

        let eid = Id::unique(("card", &id));
        // Dragged, the title bar moves the terminal to another tile (`arrange`); a double click on it
        // goes full screen and back.
        let title_r = ui.interact(title_rect, eid.with("title"), Sense::click_and_drag());
        // Close button, above the title bar (registered after: it wins the click).
        let close_rect = Rect::from_min_size(pos2(title_rect.max.x - title_rect.height(), title_rect.min.y), Vec2::splat(title_rect.height()));
        let close_r = ui.interact(close_rect, eid.with("close"), Sense::click()).on_hover_text(t().close_terminal_hint);
        let a11y = (t().close_terminal_a11y)(&world.cards[i].title());
        close_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        if close_r.clicked() {
            events.push(Event::RequestClose(id.clone()));
        }
        // Full screen button, left of it: back to the layout while full screen.
        let (full, text_size) = world.tiles_of(&id).map_or((false, TEXT_DEFAULT), |t| (t.full_screen.as_deref() == Some(id.as_str()), t.text_size(&id)));
        let full_rect = close_rect.translate(vec2(-close_rect.width(), 0.0));
        let full_combo = combo_of(Shortcut::FullScreen).format();
        let (full_a11y, full_hint) = if full {
            ((t().back_to_layout_a11y)(&world.told_apart(&world.cards[i])), format!("{}  ({full_combo})", t().back_to_layout))
        } else {
            ((t().full_screen_a11y)(&world.told_apart(&world.cards[i])), format!("{}  ({full_combo})", t().full_screen_menu))
        };
        let full_r = ui.interact(full_rect, eid.with("full-screen"), Sense::click()).on_hover_text(full_hint);
        full_r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &full_a11y));
        if full_r.clicked() {
            events.push(Event::ToggleFullScreen(id.clone()));
        }
        let body_r = ui.interact(body, eid.with("body"), Sense::click_and_drag());

        // --- Interactions -------------------------------------------------------------
        if title_r.clicked() {
            events.push(Event::FocusCard(id.clone()));
            // A double click only when both clicks were on this title bar.
            let now = ui.input(|i| i.time);
            let delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
            let previous = self.last_title_click.replace((id.clone(), now));
            if title_r.double_clicked() && previous.is_some_and(|(card, at)| card == id && now - at <= delay) {
                events.push(Event::ToggleFullScreen(id.clone()));
                self.last_title_click = None;
            }
        }
        // Ctrl+wheel over the terminal: its text size, step by step.
        if title_r.hovered() || body_r.hovered() {
            for change in self.zoom_steps(ui, &id) {
                events.push(Event::TextSize(id.clone(), change));
            }
        }
        title_r.context_menu(|ui| self.context_menu(ui, world, i, events));

        let alt = ui.input(|inp| inp.modifiers.alt);
        // Right-click = paste, as in Windows Terminal (Alt+right-click: tmux menu).
        let paste_click = body_r.secondary_clicked() && !alt;
        if body_r.clicked() || body_r.drag_started() || paste_click {
            if focused {
                // A click in it: the user is there.
                world.engage(&id);
            } else {
                events.push(Event::FocusCard(id.clone()));
            }
        }
        if paste_click {
            self.paste_clipboard(&id);
        }

        // --- Drawing ------------------------------------------------------------------
        let painter = ui.painter_at(screen.expand(4.0));
        let radius = CornerRadius::same(theme::RADIUS_CARD);
        painter.rect_filled(screen, radius, theme::CARD_BG);
        let top_radius = CornerRadius { sw: 0, se: 0, ..radius };
        painter.rect_filled(title_rect, top_radius, theme::TITLE_BG);

        let card = &world.cards[i];
        let status = card.status();
        let title_painter = painter.with_clip_rect(title_rect);
        let dot = pos2(title_rect.min.x + 14.0, title_rect.center().y);
        let hot = close_r.hovered();
        if hot {
            let r = CornerRadius { sw: 0, se: 0, nw: 0, ..top_radius };
            title_painter.rect_filled(close_rect, r, theme::FAILED);
        }
        let icon = Rect::from_center_size(close_rect.center(), Vec2::splat(16.0));
        icons::paint(&title_painter, icon, Icon::Close, if hot { theme::ON_ACCENT } else { theme::TEXT_DIM });
        if full_r.hovered() {
            title_painter.rect_filled(full_rect.shrink(3.0), CornerRadius::same(theme::RADIUS), theme::SURFACE_HI);
        }
        let icon = Rect::from_center_size(full_rect.center(), Vec2::splat(14.0));
        icons::paint(&title_painter, icon, if full { Icon::Restore } else { Icon::Fit }, if full_r.hovered() { theme::TEXT } else { theme::TEXT_DIM });
        let mut right = full_rect.min.x - 4.0;
        // Its text size when it is not the normal one, against the buttons: its room is kept before
        // the tabs are laid out, so that it shows however long the names are (they give way).
        let chip = (text_size != TEXT_DEFAULT).then(|| title_painter.layout_no_wrap(format!("{text_size} %"), FontId::proportional(11.0), theme::TEXT)).and_then(|galley| {
            let width = galley.size().x + 2.0 * SIZE_CHIP_PAD;
            size_chip(title_rect.min.x + tabs::LEFT, right, width).map(|x| (galley, width, x))
        });
        // What its coding agent used, left of the text size chip: its room is kept before the tabs'
        // too, but only while they keep room for a name (`usage_chip`).
        let usage_right = chip.as_ref().map_or(right, |(_, _, x)| x - 6.0);
        // The branch badge comes first: the chip leaves it its room (its label, icon, padding, gap).
        let badge_room = world
            .card_worktrees
            .get(&id)
            .map_or(0.0, |w| title_painter.layout_no_wrap(badge_label(w), FontId::proportional(11.0), theme::TEXT).size().x + BADGE_ICON + 2.0 * BADGE_PAD + SIZE_CHIP_GAP);
        let usage = world.card_usage.get(&id).and_then(|u| {
            let font = FontId::proportional(11.0);
            let full = title_painter.layout_no_wrap(u.chip.clone(), font.clone(), theme::TEXT_DIM);
            let short = title_painter.layout_no_wrap(u.chip_short.clone(), font, theme::TEXT_DIM);
            let (x, whole) = usage_chip(title_rect.min.x + tabs::LEFT + badge_room, usage_right, full.size().x + 2.0 * SIZE_CHIP_PAD, short.size().x + 2.0 * SIZE_CHIP_PAD)?;
            Some((if whole { full } else { short }, x, u))
        });
        let tabs_right = match (&usage, &chip) {
            (Some((_, x, _)), _) => x - SIZE_CHIP_GAP,
            (None, Some((_, _, x))) => x - SIZE_CHIP_GAP,
            (None, None) => right,
        };
        // The tabs of the tile, left to right, before anything else on the bar.
        let strip = tabs::tabs_ui(ui, world, &id, tabs, title_rect, tabs_right, events);
        for (card, resp) in &strip.menus {
            if let Some(at) = world.cards.iter().position(|c| &c.id == card) {
                resp.context_menu(|ui| self.context_menu(ui, world, at, events));
            }
        }
        // A drag with the main button moves a terminal: its title bar's (not one pressed on a button
        // or on "+N") or a tab's. Never while a new terminal waits for its place.
        let origin = ui.input(|i| i.pointer.press_origin());
        let on_button = origin.is_some_and(|o| close_rect.contains(o) || full_rect.contains(o) || strip.more.is_some_and(|m| m.contains(o)));
        let dragged = strip.drag.or_else(|| (title_r.drag_started_by(PointerButton::Primary) && !on_button).then(|| id.clone()));
        if let Some(card) = dragged
            && self.arrange.pending.is_none()
            && let Some(project) = world.cards[i].project.clone()
        {
            let origin = origin.unwrap_or(title_rect.center());
            self.arrange.drag = Some(arrange::TileDrag { card, project, origin });
        }
        let label_rect = Rect::from_min_max(pos2(title_rect.min.x, dot.y), pos2(strip.end, dot.y));
        if let Some((galley, width, x)) = chip {
            let size = galley.size();
            let rect = Rect::from_min_size(pos2(x, dot.y - size.y / 2.0 - 2.0), vec2(width, size.y + 4.0));
            title_painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0).min(255.0) as u8), BADGE_BG);
            title_painter.galley(pos2(x + SIZE_CHIP_PAD, dot.y - size.y / 2.0), galley, theme::TEXT);
            let a11y = (t().text_size_a11y)(text_size);
            let r = ui.interact(rect, eid.with("text-size"), Sense::hover()).on_hover_text(format!("{a11y}  ({})", Combo::ctrl(Input::Wheel).format()));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &a11y));
            right = x - 8.0;
        }
        if let Some((galley, x, u)) = usage {
            let size = galley.size();
            let rect = Rect::from_min_size(pos2(x, dot.y - size.y / 2.0 - 2.0), vec2(size.x + 2.0 * SIZE_CHIP_PAD, size.y + 4.0));
            title_painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0).min(255.0) as u8), BADGE_BG);
            title_painter.galley(pos2(x + SIZE_CHIP_PAD, dot.y - size.y / 2.0), galley, theme::TEXT_DIM);
            // Hover only: the title bar underneath keeps clicks and drags.
            let r = ui.interact(rect, eid.with("usage"), Sense::hover()).on_hover_text(&u.hint);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &u.a11y));
            right = x - 8.0;
        }
        let card = &world.cards[i];
        let prompt = header_prompt(card);
        let cwd = card.current_cwd().map(|cwd| title_painter.layout_no_wrap(cwd.to_string(), FontId::proportional(11.0), theme::TEXT_DIM));
        // Branch badge: the git worktree the card's folder is in.
        let worktree = world.card_worktrees.get(&id);
        let badge_pad = BADGE_PAD;
        // Its branch icon, with the gap after it.
        let badge_icon = BADGE_ICON;
        let badge = worktree.map(|w| (badge_label(w), w)).map(|(label, w)| (title_painter.layout_no_wrap(label.clone(), FontId::proportional(11.0), theme::TEXT), label, w));
        // The task the card was started for: `#ref title`, its title elided first.
        let task = world.card_tasks.get(&id).cloned();
        let task_font = FontId::proportional(11.0);
        let task_widths = task.as_ref().map(|task| {
            let reference = title_painter.layout_no_wrap(format!("#{}", task.reference), task_font.clone(), theme::TEXT).size().x;
            let full = title_painter.layout_no_wrap(task_label(task), task_font.clone(), theme::TEXT).size().x.min(TASK_CHIP_MAX);
            (full + 2.0 * badge_pad, reference + 2.0 * badge_pad)
        });
        let layout = header_layout(label_rect.max.x, right, cwd.as_ref().map(|g| g.size().x), badge.as_ref().map(|(g, ..)| g.size().x + badge_icon + 2.0 * badge_pad), task_widths, prompt.is_some());
        if let Some(task) = &task
            && let Some((x0, x1)) = layout.task
        {
            // Too narrow for the reference and some of the title: the bare reference, whole.
            let room = x1 - x0 - 2.0 * badge_pad;
            let reference = format!("#{}", task.reference);
            let reference_w = title_painter.layout_no_wrap(reference.clone(), task_font.clone(), theme::TEXT).size().x;
            let full_w = task_widths.map_or(0.0, |(full, _)| full - 2.0 * badge_pad);
            let text = if room + 0.5 < full_w && room < reference_w + 40.0 { reference } else { task_label(task) };
            let mut job = egui::text::LayoutJob::single_section(text, egui::TextFormat::simple(task_font.clone(), theme::TEXT));
            job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(reference_w));
            let galley = title_painter.layout_job(job);
            let size = galley.size();
            let rect = Rect::from_min_max(pos2(x0, dot.y - size.y / 2.0 - 2.0), pos2(x1, dot.y + size.y / 2.0 + 2.0));
            title_painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0).min(255.0) as u8), TASK_BG);
            title_painter.galley(pos2(x0 + badge_pad, dot.y - size.y / 2.0), galley, theme::TEXT);
            // Hover only: the title bar underneath keeps clicks and drags.
            let full = task_label(task);
            let r = ui.interact(rect, eid.with("task"), Sense::hover()).on_hover_text(&full);
            let a11y = (t().task_chip_a11y)(&task.reference, &task.title);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &a11y));
        }
        if let Some(cwd) = cwd.filter(|_| layout.cwd)
            && let Some(width) = cwd_room(label_rect.max.x, right, cwd.size().x)
        {
            // Elided (whole on hover) rather than over the title, the status or the tabs.
            let cwd = if width < cwd.size().x {
                let text = cwd.text().to_string();
                let mut job = egui::text::LayoutJob::single_section(text.clone(), egui::TextFormat::simple(FontId::proportional(11.0), theme::TEXT_DIM));
                job.wrap = egui::text::TextWrapping::truncate_at_width(width);
                let galley = title_painter.layout_job(job);
                let rect = Rect::from_min_size(pos2(right - galley.size().x, dot.y - galley.size().y / 2.0), galley.size());
                ui.interact(rect, eid.with("cwd"), Sense::hover()).on_hover_text(text);
                galley
            } else {
                cwd
            };
            title_painter.galley(pos2(right - cwd.size().x, dot.y - cwd.size().y / 2.0), cwd, theme::TEXT_DIM);
        }
        if let Some((galley, label, w)) = badge
            && let Some(x) = layout.badge
        {
            let size = galley.size();
            let rect = Rect::from_min_size(pos2(x, dot.y - size.y / 2.0 - 2.0), vec2(size.x + badge_icon + 2.0 * badge_pad, size.y + 4.0));
            title_painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0).min(255.0) as u8), BADGE_BG);
            let icon = Rect::from_center_size(pos2(x + badge_pad + 5.5, dot.y), Vec2::splat(11.0));
            icons::paint(&title_painter, icon, Icon::Branch, theme::TEXT_DIM);
            title_painter.galley(pos2(x + badge_pad + badge_icon, dot.y - size.y / 2.0), galley, theme::TEXT);
            // Hover only, like the prompt: the title bar underneath keeps clicks and drags.
            let full = format!("{}\n{}", w.branch.as_deref().unwrap_or(t().detached_head), w.path);
            let r = ui.interact(rect, eid.with("badge"), Sense::hover()).on_hover_text(full);
            let a11y = (t().branch_badge_a11y)(&label);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &a11y));
        }
        // The coding agent's last prompt, elided between the title and the folder.
        if let Some(prompt) = prompt
            && let Some((x0, x1)) = layout.prompt
        {
            let mut job = egui::text::LayoutJob::single_section((t().last_prompt)(prompt), egui::TextFormat::simple(FontId::proportional(12.0), theme::TEXT_DIM));
            job.wrap = egui::text::TextWrapping::truncate_at_width(x1 - x0);
            let galley = title_painter.layout_job(job);
            let rect = Rect::from_min_size(pos2(x0, dot.y - galley.size().y / 2.0), galley.size());
            title_painter.galley(rect.min, galley, theme::TEXT_DIM);
            // Hover only: clicks and drags still go to the title bar underneath.
            let r = ui.interact(rect, eid.with("prompt"), Sense::hover()).on_hover_text(prompt);
            let a11y = (t().last_prompt_a11y)(prompt);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &a11y));
        }

        let body_inner = body.shrink(PAD);
        if card.pty_dead || self.spawn_errors.contains_key(&id) {
            self.dead_overlay(ui, body, &id, events);
        } else if let Some(rt) = self.runtimes.get(&id) {
            let metrics = render::GridMetrics { origin: body_inner.min, cell: cell_screen, font, clip: body_inner };
            render::paint_grid(&painter, &rt.term.lock(), &metrics, focused);
            // The wheel scrolls the hovered terminal, even without keyboard focus; a click goes to the
            // focused terminal, or to the one it targets (the first drag already selects).
            self.forward_mouse(ui, &id, &body_r, body_inner.min, cell_screen, focused);
        } else {
            paint_placeholder(&painter, card, body);
        }
        let title = world.cards[i].title();
        self.kept_text_banners(ui, body, &id, &title);

        // Border: focus, or a status calling for attention (pulsing).
        let card = &world.cards[i];
        if card.attention {
            let t = ui.input(|inp| inp.time) as f32;
            let alpha = 0.55 + 0.45 * (t * 4.0).sin().abs();
            painter.rect_stroke(screen, radius, Stroke::new(3.0, theme::status_color(status).gamma_multiply(alpha)), StrokeKind::Inside);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        } else if focused {
            painter.rect_stroke(screen, radius, Stroke::new(1.5, theme::FOCUS), StrokeKind::Inside);
        } else {
            painter.rect_stroke(screen, radius, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
        }
        // Waiting shows whatever the border says: the focus ring stays around it.
        if status == Some(TermStatus::WaitingInput) {
            painter.rect_stroke(screen.shrink(if focused { 1.5 } else { 0.0 }), radius, Stroke::new(1.5, theme::WAITING), StrokeKind::Inside);
        }
        if dim {
            painter.rect_filled(screen, radius, theme::BG.gamma_multiply(0.8));
        }
    }

    fn context_menu(&mut self, ui: &mut Ui, world: &World, i: usize, events: &mut Vec<Event>) {
        let card = &world.cards[i];
        let id = &card.id;
        let tiles = world.tiles_of(id);
        let mut item = |ui: &mut Ui, text: &str, hint: Option<String>, on: bool, ev: Event| {
            let button = egui::Button::selectable(on, text);
            let button = match hint {
                Some(hint) => button.shortcut_text(hint),
                None => button,
            };
            // Named by its text alone, without its shortcut.
            if widgets::named(ui.add(button), text).clicked() {
                events.push(ev);
                ui.close();
            }
        };
        item(ui, t().split_right, None, false, Event::SplitCard { card: id.clone(), side: Side::Right });
        item(ui, t().split_down, None, false, Event::SplitCard { card: id.clone(), side: Side::Bottom });
        // Checked while full screen: a click goes back to the layout.
        let full = tiles.is_some_and(|t| t.full_screen.as_deref() == Some(id.as_str()));
        item(ui, t().full_screen_menu, Some(combo_of(Shortcut::FullScreen).format()), full, Event::ToggleFullScreen(id.clone()));
        ui.separator();
        item(ui, t().larger_text, Some(Combo::ctrl(Input::Wheel).format()), false, Event::TextSize(id.clone(), TextChange::Larger));
        item(ui, t().smaller_text, None, false, Event::TextSize(id.clone(), TextChange::Smaller));
        item(ui, t().normal_text, None, false, Event::TextSize(id.clone(), TextChange::Normal));
        ui.separator();
        if ui.button(t().rename_menu).clicked() {
            self.rename = Some((card.id.clone(), card.name.clone().unwrap_or_default()));
            ui.close();
        }
        ui.menu_button(t().send_message_menu, |ui| quick_messages_menu(ui, world, card, events));
        ui.menu_button(t().move_to, |ui| {
            for p in &world.projects {
                let here = card.project.as_ref() == Some(&p.id);
                let text = egui::RichText::new(&p.name).color(theme::rgb(p.color));
                if ui.add_enabled(!here, egui::Button::new(text)).clicked() {
                    events.push(Event::AssignCard { card: card.id.clone(), project: p.id.clone() });
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.button(t().close_terminal_menu).clicked() {
            events.push(Event::RequestClose(card.id.clone()));
            ui.close();
        }
    }

    fn dead_overlay(&mut self, ui: &mut Ui, body: Rect, id: &CardId, events: &mut Vec<Event>) {
        let painter = ui.painter_at(body);
        let msg = self.spawn_errors.get(id).cloned().unwrap_or_else(|| t().session_ended.into());
        painter.text(body.center() - vec2(0.0, 24.0), Align2::CENTER_CENTER, msg, FontId::proportional(14.0), theme::TEXT_DIM);
        let size = vec2(110.0, 26.0);
        let left = Rect::from_center_size(body.center() + vec2(-60.0, 12.0), size);
        let right = Rect::from_center_size(body.center() + vec2(60.0, 12.0), size);
        if ui.put(left, egui::Button::new(t().respawn)).clicked() {
            events.push(Event::RespawnCard(id.clone()));
        }
        if ui.put(right, egui::Button::new(t().remove)).clicked() {
            events.push(Event::RemoveCard(id.clone()));
        }
    }

    /// Text the card did not take (its command never ran, text sent to it was refused): strips at
    /// the bottom of the card say so and keep the text at hand (a long prompt), until dismissed.
    fn kept_text_banners(&mut self, ui: &mut Ui, body: Rect, id: &CardId, title: &str) {
        let mut bottom = body.max.y;
        if let Some(text) = self.lost_commands.get(id).cloned() {
            if kept_text_banner(
                ui,
                Rect::from_min_max(pos2(body.min.x, bottom - BANNER_H), pos2(body.max.x, bottom)).intersect(body),
                t().command_not_run,
                t().copy_command,
                &text,
                t().dismiss_command_a11y,
            ) {
                self.lost_commands.remove(id);
            }
            bottom -= BANNER_H;
        }
        if let Some((text, why)) = self.unsent.get(id).cloned() {
            let message = (t().text_not_sent)(title, &t().send_refusal(&why));
            if kept_text_banner(ui, Rect::from_min_max(pos2(body.min.x, bottom - BANNER_H), pos2(body.max.x, bottom)).intersect(body), &message, t().copy_text, &text, t().dismiss_text_a11y) {
                self.unsent.remove(id);
            }
        }
    }

    /// The text size steps the frame's Ctrl+wheel asks for: one per notch of a mouse wheel, one per
    /// `ZOOM_POINTS` of a touchpad. Wheel up: larger.
    fn zoom_steps(&mut self, ui: &Ui, id: &str) -> Vec<TextChange> {
        // What was left over another terminal does not count here.
        if self.zoom_acc.0.as_deref() != Some(id) {
            self.zoom_acc = (Some(id.to_string()), 0.0);
        }
        let mut steps = Vec::new();
        for ev in ui.input(|i| i.events.clone()) {
            let egui::Event::MouseWheel { unit, delta, modifiers, .. } = ev else { continue };
            if !modifiers.ctrl {
                continue;
            }
            let amount = delta.y + delta.x;
            let acc = &mut self.zoom_acc.1;
            *acc += match unit {
                MouseWheelUnit::Line | MouseWheelUnit::Page => amount,
                MouseWheelUnit::Point => amount / ZOOM_POINTS,
            };
            let n = acc.trunc() as i32;
            *acc -= n as f32;
            let change = if n > 0 { TextChange::Larger } else { TextChange::Smaller };
            steps.extend(std::iter::repeat_n(change, n.unsigned_abs() as usize));
        }
        steps
    }

    /// Mouse → terminal (xterm reports if the application requests them, otherwise scrolling).
    fn forward_mouse(&mut self, ui: &Ui, id: &str, body: &egui::Response, origin: Pos2, cell: Vec2, focused: bool) {
        let Some(rt) = self.runtimes.get_mut(id) else { return };
        let mode = *rt.term.lock().mode();
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE);
        let sgr = mode.contains(TermMode::SGR_MOUSE);
        let size = rt.size();
        let cell_at = |p: Pos2| {
            let v = (p - origin) / cell;
            ((v.x.max(0.0) as usize).min(size.cols as usize - 1), (v.y.max(0.0) as usize).min(size.rows as usize - 1))
        };
        let mut out = Vec::new();
        for ev in ui.input(|i| i.events.clone()) {
            match ev {
                egui::Event::PointerButton { pos, button, pressed, modifiers, .. } if mouse_mode => {
                    let b = match button {
                        PointerButton::Primary => MouseButton::Left,
                        PointerButton::Middle => MouseButton::Middle,
                        PointerButton::Secondary => MouseButton::Right,
                        _ => continue,
                    };
                    // Plain right-click = paste (Alt + right-click goes to tmux: its menu). The
                    // release always follows the forwarded press.
                    let ours = b == MouseButton::Right && !modifiers.alt;
                    if pressed && ours {
                        continue;
                    }
                    let aimed = focused || body.hovered();
                    if pressed && aimed && body.rect.contains(pos) {
                        let (col, line) = cell_at(pos);
                        out.extend(input::mouse_report(b, modifiers, col, line, true, false, sgr));
                        rt.mouse_down = Some((b, col, line));
                    } else if !pressed && rt.mouse_down.is_some_and(|(d, ..)| d == b) {
                        let (col, line) = cell_at(pos);
                        out.extend(input::mouse_report(b, modifiers, col, line, false, false, sgr));
                        rt.mouse_down = None;
                    }
                }
                egui::Event::PointerMoved(pos) if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) => {
                    if let Some((b, c0, l0)) = rt.mouse_down {
                        let (col, line) = cell_at(pos);
                        if (col, line) != (c0, l0) {
                            out.extend(input::mouse_report(b, Modifiers::NONE, col, line, true, true, sgr));
                            rt.mouse_down = Some((b, col, line));
                        }
                    }
                }
                egui::Event::MouseWheel { unit, delta, modifiers, .. } if body.hovered() && !modifiers.ctrl => {
                    let lines = match unit {
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Point => delta.y / cell.y,
                        MouseWheelUnit::Page => delta.y * size.rows as f32,
                    };
                    rt.wheel_acc += lines;
                    let n = rt.wheel_acc.trunc() as i32;
                    rt.wheel_acc -= n as f32;
                    if n == 0 {
                        continue;
                    }
                    let (col, line) = ui.input(|i| i.pointer.hover_pos()).map(cell_at).unwrap_or((0, 0));
                    for _ in 0..n.unsigned_abs() {
                        if mouse_mode {
                            let b = if n > 0 { MouseButton::WheelUp } else { MouseButton::WheelDown };
                            out.extend(input::mouse_report(b, modifiers, col, line, true, false, sgr));
                        } else if mode.contains(TermMode::ALT_SCREEN) {
                            let key = if n > 0 { Key::ArrowUp } else { Key::ArrowDown };
                            out.extend(input::key_bytes(key, Modifiers::NONE, mode.contains(TermMode::APP_CURSOR)).unwrap_or_default());
                        }
                    }
                    if !mouse_mode && !mode.contains(TermMode::ALT_SCREEN) {
                        rt.scroll_display(n);
                    }
                }
                _ => {}
            }
        }
        rt.write(out);
    }

    pub fn dialogs(&mut self, ctx: &egui::Context, world: &World, events: &mut Vec<Event>) {
        if let Some(id) = self.confirm_close.clone() {
            match world.card(&id) {
                None => self.confirm_close = None,
                Some(card) => {
                    let (title, body) = close_message(card);
                    match confirm(ctx, "close-card", &title, &body, t().close) {
                        Some(true) => {
                            events.push(Event::KillCard(id));
                            self.confirm_close = None;
                        }
                        Some(false) => self.confirm_close = None,
                        None => {}
                    }
                }
            }
        }
        if let Some((id, text)) = &mut self.rename {
            match text_prompt(ctx, "rename-card", t().terminal_name_prompt, text) {
                Some(true) => {
                    let name = Some(text.trim().to_string()).filter(|s| !s.is_empty());
                    events.push(Event::RenameCard(id.clone(), name));
                    self.rename = None;
                }
                Some(false) => self.rename = None,
                None => {}
            }
        }
    }

    /// The project a new terminal asked for in `project` is born in: that one, else the open space,
    /// else the first one (none: a new one is made).
    fn project_for(world: &World, project: Option<&str>) -> Option<ProjectId> {
        project.and_then(|p| world.project(p)).or_else(|| world.open_group()).or(world.projects.first()).map(|p| p.id.clone())
    }

    /// Whether a new terminal in `project` waits for the user to choose its place: only when asked
    /// to, in the open project and next to tiles, and while no other one waits (a second one is
    /// placed by the setting: the first is never dropped).
    fn asks(&self, world: &World, project: &str, place: Place) -> bool {
        place == Place::Ask && self.arrange.pending.is_none() && world.space.as_deref() == Some(project) && world.project(project).is_some_and(|p| !p.tiles.is_empty())
    }

    /// How a `NewCard` is placed: it asks with "Choose each time" only when made by hand for the open
    /// project, the folder left to the project; a terminal opening by itself in a folder (a
    /// worktree's, a recipe's, a merge's) or in another project is placed by the setting.
    fn place_of_new_card(world: &World, project: Option<&str>, cwd: Option<&String>) -> Place {
        let open = Self::project_for(world, project).is_some_and(|p| world.space.as_deref() == Some(p.as_str()));
        if world.settings.placement == Placement::Ask && cwd.is_none() && open { Place::Ask } else { Place::Setting }
    }

    /// Whether `ev` creates a terminal by hand right away (not one that waits for its place): the
    /// app gives it the keyboard, even from a reply (`App::frame`).
    pub fn creates_by_hand(&self, world: &World, ev: &Event) -> bool {
        let creates = |project: Option<&str>, place: Place| Self::project_for(world, project).is_none_or(|p| !self.asks(world, &p, place));
        match ev {
            Event::NewCard { project, cwd, .. } => creates(project.as_deref(), Self::place_of_new_card(world, project.as_deref(), cwd.as_ref())),
            Event::NewCardAt(place) => creates(None, *place),
            Event::NewCardSpot(Some(_)) => self.arrange.pending.is_some(),
            _ => false,
        }
    }

    /// A new terminal (`id`: chosen by the caller, else a new one), in `project` (else the open
    /// space), in `cwd` (else the group's folder), running `start` once. Its tile is placed as
    /// `place` says: by the placement setting (`World::add_card`), at a spot, or, for `Place::Ask`
    /// (`asks`), once the user chose one (`Event::NewCardSpot`). `by_hand`: asked for by the user,
    /// not opening by itself (`create_card`).
    #[allow(clippy::too_many_arguments)]
    fn new_card(&mut self, world: &mut World, id: Option<CardId>, project: Option<&str>, cwd: Option<String>, start: Option<Start>, place: Place, by_hand: bool, out: &mut Vec<Event>) {
        // With no project given, the terminal is born in the open space; without any project, in
        // a new one.
        let project = Self::project_for(world, project).unwrap_or_else(|| world.new_project((t().default_project_name)(1)));
        let p = world.project(&project).expect("known or just created");
        let cwd = cwd.or_else(|| p.cwd.clone());
        // The terminal in view, when one is full screen: the new one goes next to it.
        let full = p.tiles.full_screen.clone().filter(|f| p.tiles.contains(f));
        if self.asks(world, &project, place) {
            // The zones cover the tile in view: the full screen one, else the focused one.
            let target = full.or_else(|| world.focused_in(&project)).or_else(|| p.tiles.cards().pop());
            self.arrange.pending = Some(arrange::Pending { project, cwd, start, target });
            return;
        }
        let spot = match place {
            Place::At(spot) => Some((spot, full.or_else(|| world.focused_in(&project)))),
            Place::Setting | Place::Ask => None,
        };
        self.create_card(world, id, project, cwd, start, spot, by_hand, out);
    }

    /// Creates the terminal and places its tile (`spot`: next to a terminal, else by the setting).
    /// One made by hand (`by_hand`) while its project has a terminal full screen leaves full screen
    /// first, so that the user sees where it went, and gets the keyboard. One opening by itself (a
    /// worktree's, a task's) never changes full screen nor takes the keyboard from the terminal full
    /// screen: it only takes its place in the layout behind it.
    #[allow(clippy::too_many_arguments)]
    fn create_card(
        &mut self,
        world: &mut World,
        id: Option<CardId>,
        project: String,
        cwd: Option<String>,
        start: Option<Start>,
        spot: Option<(Spot, Option<CardId>)>,
        by_hand: bool,
        out: &mut Vec<Event>,
    ) {
        let full = world.project(&project).and_then(|p| p.tiles.full_screen.clone().filter(|f| p.tiles.contains(f)));
        if by_hand
            && full.is_some()
            && let Some(t) = world.tiles_mut(&project)
        {
            t.leave_full_screen();
        }
        let mut card = match id {
            Some(id) => Card::with_id(id, cwd),
            None => Card::new(cwd),
        };
        card.project = Some(project.clone());
        let id = card.id.clone();
        if let Some(start) = start {
            self.commands.insert(id.clone(), CommandRun::Pending(start));
        }
        match spot {
            Some((spot, target)) => world.add_card_at(card, spot, target.as_deref()),
            None => world.add_card(card),
        }
        if let Some(full) = full.filter(|_| !by_hand) {
            // Behind the terminal full screen: a tab it became does not come before it either.
            if let Some(t) = world.tiles_mut(&project) {
                t.set_active(&full);
            }
            return;
        }
        // Go to the new terminal, ready to type in. Not while a reply is being written, next to the
        // screen it answers: this terminal opened by itself (its worktree is ready), or `App::frame`
        // would have closed the reply. Then a tab it became stays behind the one shown (`World`'s
        // `add_card` and `add_card_at`).
        // Nor while the activity view is open, for one that opened by itself: the view stays.
        if world.replying_to.is_none() && (by_hand || !world.activity_open) {
            out.push(Event::GoToCard(id));
        }
    }

    /// A terminal started by an agent (`TaskCard::by_agent`): placed by the setting in its project,
    /// which must exist, and nothing else moves. The tabs shown stay in front (a tab it becomes stays
    /// behind), full screen and the open project stay as they are, no terminal gets or loses the
    /// keyboard, and the activity view stays open. In Grid, the open project's grid is not rebuilt
    /// under the user: the terminal becomes a tab behind the focused tile (else the last one).
    fn create_behind(&mut self, world: &mut World, id: CardId, project: &str, cwd: String, start: Option<Start>) {
        let Some(p) = world.project(project) else { return };
        let full = p.tiles.full_screen.clone().filter(|f| p.tiles.contains(f));
        let shown: Vec<CardId> = p.tiles.cards().into_iter().filter(|c| p.tiles.shows(c)).collect();
        let behind = world.settings.placement == Placement::Grid && world.space.as_deref() == Some(project) && !p.tiles.is_empty();
        let mut card = Card::with_id(id.clone(), Some(cwd));
        card.project = Some(project.to_string());
        if let Some(start) = start {
            self.commands.insert(id, CommandRun::Pending(start));
        }
        if behind {
            let target = world.focused_in(project);
            world.add_card_at(card, Spot::Tab, target.as_deref());
        } else {
            world.add_card(card);
        }
        if let Some(t) = world.tiles_mut(project) {
            for c in full.iter().chain(shown.iter()) {
                t.set_active(c);
            }
        }
    }

    pub fn handle(&mut self, ev: &Event, world: &mut World, out: &mut Vec<Event>) {
        match ev {
            // The activity view opens over the tiles (or leaves them): a drag or a terminal waiting
            // for its place is given up, as with Escape.
            Event::ToggleActivity => self.arrange.cancel(),
            Event::NewCard { project, command, setup, cwd } => {
                let start = Start::new(setup.as_deref(), command.as_deref());
                let place = Self::place_of_new_card(world, project.as_deref(), cwd.as_ref());
                // A folder given: a worktree's, a recipe's, a merge's terminal, opening by itself.
                self.new_card(world, None, project.as_deref(), cwd.clone(), start, place, cwd.is_none(), out);
            }
            Event::NewCardAt(place) => self.new_card(world, None, None, None, None, *place, true, out),
            Event::NewCardSpot(spot) => {
                let Some(pending) = self.arrange.pending.take() else { return };
                if let Some(spot) = spot
                    && world.project(&pending.project).is_some()
                {
                    // The zones covered the terminal in view: the full screen one, if any.
                    let full = world.project(&pending.project).and_then(|p| p.tiles.full_screen.clone());
                    let target = full.or(pending.target).filter(|t| world.card(t).is_some());
                    self.create_card(world, None, pending.project, pending.cwd, pending.start, Some((*spot, target)), true, out);
                }
            }
            // A plain terminal beside the one split, in its project and folder.
            Event::SplitCard { card, side } => {
                let Some(project) = world.card(card).and_then(|c| c.project.clone()) else { return };
                let cwd = world.project(&project).and_then(|p| p.cwd.clone());
                self.create_card(world, None, project, cwd, None, Some((Spot::Beside(*side), Some(card.clone()))), true, out);
            }
            Event::NewTaskCard(card) => {
                // Never a second card for the same id (an event handled twice).
                if world.card(&card.card).is_none() {
                    let start = Start::for_task(card.setup.as_deref(), &card.command, card.task.clone());
                    if card.by_agent {
                        self.create_behind(world, card.card.clone(), &card.project, card.cwd.clone(), start);
                    } else {
                        // Opened by itself: placed by the setting, never by asking.
                        self.new_card(world, Some(card.card.clone()), Some(&card.project), Some(card.cwd.clone()), start, Place::Setting, false, out);
                    }
                }
            }
            // A reply keeps the keyboard until the user leaves its field.
            Event::FocusCard(id) if world.reply_typing => {
                if world.card(id).is_some() {
                    world.keyboard_owner = Some(id.clone());
                }
            }
            // The field of the reply takes it (`queue`).
            Event::ReturnKeyboard if world.replying_to.is_some() => {}
            Event::FocusCard(id) => {
                if let Some(card) = world.card_mut(id) {
                    card.attention = false;
                    world.focused = Some(id.clone());
                    world.keyboard_owner = None;
                    world.note_focus(id);
                    // The keyboard arrives (or a click on its title bar): the user is there.
                    world.engage(id);
                }
            }
            // Shown in its tile here; `spaces` handles the event next and opens its project, before
            // the `FocusCard` pushed here gives it the keyboard.
            Event::GoToCard(id) => {
                if world.card(id).is_some() {
                    world.show_in_tile(id);
                    out.push(Event::FocusCard(id.clone()));
                }
            }
            Event::ShowCard(id) => world.show_in_tile(id),
            Event::Unfocus => (world.focused, world.keyboard_owner) = (None, None),
            Event::BorrowKeyboard => {
                // Borrowed again meanwhile: it still goes back to the first one.
                world.keyboard_owner = world.focused.take().or(world.keyboard_owner.take());
            }
            Event::ReturnKeyboard => {
                let owner = world.keyboard_owner.take().filter(|id| world.focused.is_none() && world.visible_in_tile(id));
                out.extend(owner.map(Event::FocusCard));
            }
            Event::RenameCard(id, name) => {
                if let Some(card) = world.card_mut(id) {
                    card.name = name.clone();
                    world.touch();
                }
            }
            Event::RequestClose(id) => {
                if world.card(id).is_some() {
                    self.confirm_close = Some(id.clone());
                }
            }
            Event::KillCard(id) => {
                if let Some(card) = world.card(id) {
                    let session = card.session();
                    self.killed.insert(session.clone());
                    self.runtimes.remove(id);
                    self.forget_command(id, &session);
                    self.forget_texts(id, out);
                    if self.launcher == Launcher::Tmux {
                        pty::discard_task_file_in_background(session.clone());
                        pty::kill_session_in_background(session);
                    }
                }
                world.remove_card(id);
            }
            Event::RemoveCard(id) => {
                self.runtimes.remove(id);
                self.spawn_errors.remove(id);
                if let Some(card) = world.card(id) {
                    let session = card.session();
                    self.forget_command(id, &session);
                    if self.launcher == Launcher::Tmux {
                        pty::discard_task_file_in_background(session);
                    }
                }
                self.forget_texts(id, out);
                world.remove_card(id);
            }
            Event::SendText { card, text, enter, only_if_ready, agent } => {
                if let Some(outcome) = self.send_text(world, card, text, *enter, *only_if_ready, agent.as_deref(), out) {
                    self.outcomes.insert(card.clone(), outcome.clone());
                    out.push(Event::TextSendOutcome { card: card.clone(), text: text.clone(), outcome, only_if_ready: *only_if_ready });
                }
            }
            Event::Agent(AgentEvent::TextSent { id, problem: Some(Problem::ScrolledUp), .. }) => {
                if let Some(f) = self.in_flight.get_mut(id) {
                    f.asked_again = Some(Instant::now());
                }
            }
            Event::Agent(AgentEvent::TextSent { id, problem, pasted, .. }) => {
                let result = match problem {
                    None => Ok(()),
                    Some(problem) if *pasted => Err(Sent::Pasted(refusal_of(problem))),
                    Some(problem) => Err(Sent::Not(refusal_of(problem))),
                };
                self.settle_send(*id, result, out);
            }
            Event::Agent(AgentEvent::Hello { send_text, .. }) => {
                // A new agent: the previous one will never answer what it was asked.
                self.settle_all(Some(SendRefusal::AgentStopped), out);
                self.agent = if *send_text { AgentSupport::Ready } else { AgentSupport::TooOld };
            }
            Event::AgentLost => {
                self.agent = AgentSupport::Down;
                self.settle_all(Some(SendRefusal::AgentStopped), out);
            }
            Event::RespawnCard(id) => {
                self.spawn_errors.remove(id);
                self.lost_commands.remove(id);
                self.unsent.remove(id);
                self.shown.remove(id);
                if let Some(card) = world.card_mut(id) {
                    card.pty_dead = false;
                }
            }
            Event::Agent(AgentEvent::Session(info)) => {
                if let Some(card) = world.cards.iter_mut().find(|c| c.session() == info.session) {
                    if info.cwd.is_some() && card.cwd != info.cwd {
                        card.cwd = info.cwd.clone();
                        world.revision += 1;
                    }
                    card.set_info(info.clone());
                } else if let Some(id) = info.session.strip_prefix(SESSION_PREFIX).filter(|_| !self.killed.contains(&info.session)) {
                    // tmux session without a card (lost layout, created by hand…): adopt it.
                    let mut card = Card::with_id(id.to_string(), info.cwd.clone());
                    card.info = Some(info.clone());
                    world.add_card(card);
                    world.recover_cards();
                }
            }
            Event::Agent(AgentEvent::Gone { session }) => {
                // Its command is over: a task's prompt file goes with it.
                if self.launcher == Launcher::Tmux {
                    pty::discard_task_file_in_background(session.clone());
                }
                if let Some(card) = world.cards.iter_mut().find(|c| &c.session() == session) {
                    card.info = None;
                }
            }
            _ => {}
        }
    }
}

/// The card menu's quick messages: those of its group, each sent to this card only, then the
/// way to add or edit them.
fn quick_messages_menu(ui: &mut Ui, world: &World, card: &Card, events: &mut Vec<Event>) {
    let Some(group) = card.project.as_deref().and_then(|p| world.project(p)) else {
        return;
    };
    if group.messages.is_empty() {
        ui.label(egui::RichText::new(t().no_messages).color(theme::TEXT_DIM));
    }
    for m in &group.messages {
        let then = if m.enter { format!("\n\n{}", t().then_enter) } else { String::new() };
        let hover = egui::RichText::new(format!("{}\n\n{}{then}", m.name, m.text)).monospace();
        if ui.button(crate::features::projects::menu_name(&m.name)).on_hover_text(hover).clicked() {
            events.push(Event::SendText { card: card.id.clone(), text: m.text.clone(), enter: m.enter, only_if_ready: false, agent: None });
            ui.close();
        }
    }
    ui.separator();
    let edit = if group.messages.is_empty() { t().add_message } else { t().edit_messages };
    if ui.button(edit).clicked() {
        events.push(Event::EditQuickMessages(group.id.clone()));
        ui.close();
    }
}

/// Confirmation text: quote the running command, since that is what would be lost.
pub fn close_message(card: &Card) -> (String, String) {
    let title = (t().close_card_title)(&card.title());
    let running = card.info.as_ref().and_then(|i| i.command.as_deref());
    let body = match running {
        Some(cmd) => (t().close_card_running)(cmd),
        None => t().close_card_body.to_string(),
    };
    (title, body)
}

/// Last prompt the card's coding agent received (empty when no agent reports one).
pub fn header_prompt(card: &Card) -> Option<&str> {
    if card.pty_dead {
        return None;
    }
    card.info.as_ref()?.last_prompt.as_deref().map(str::trim).filter(|p| !p.is_empty())
}

/// What a card's task chip says: its reference, then its title.
pub fn task_label(task: &crate::shell::world::CardTask) -> String {
    format!("#{} {}", task.reference, task.title)
}

/// Widest task chip (its title is elided past it).
const TASK_CHIP_MAX: f32 = 260.0;
/// Background of the task chip in the title bar.
const TASK_BG: Color32 = theme::SURFACE_HI;

/// Longest branch and worktree names shown whole in a card's badge.
const BADGE_BRANCH_CHARS: usize = 24;
const BADGE_WORKTREE_CHARS: usize = 16;

pub use crate::shell::widgets::elide_middle;

/// What a card's branch badge says: its branch (or detached HEAD), then the linked worktree's
/// folder name; nothing more for the main checkout.
pub fn badge_label(w: &CardWorktree) -> String {
    let branch = w.branch.as_deref().map_or_else(|| t().detached_head.to_string(), |b| elide_middle(b, BADGE_BRANCH_CHARS));
    match &w.linked {
        Some(name) => format!("{branch} · {}", elide_middle(name, BADGE_WORKTREE_CHARS)),
        None => branch,
    }
}

/// What the title bar shows right of the title.
#[derive(Debug, PartialEq)]
struct HeaderLayout {
    /// The folder, right-aligned against the close button.
    cwd: bool,
    /// Left edge (screen x) of the branch badge, which sits just left of the folder.
    badge: Option<f32>,
    /// Horizontal span (screen x) of the task chip, right after the title.
    task: Option<(f32, f32)>,
    /// Horizontal span (screen x) of the prompt.
    prompt: Option<(f32, f32)>,
}

/// Lays out the task chip, the folder, the branch badge and the prompt between the end of the
/// title and `right` (the close button).
///
/// The task chip (`task`: its full width, and the least it may shrink to, its reference) comes
/// right after the title and goes last: the folder, then the badge, then the room of the prompt
/// (down to its hover target) give way first; then the chip shrinks (its title elided), and below
/// its reference it goes, the other extras with it. Narrowing never brings anything back. Without
/// a task, see `extras_layout`.
fn header_layout(title_end: f32, right: f32, cwd_width: Option<f32>, badge_width: Option<f32>, task: Option<(f32, f32)>, has_prompt: bool) -> HeaderLayout {
    let Some((full, least)) = task else { return extras_layout(title_end, right, cwd_width, badge_width, has_prompt, true) };
    let gap = 14.0;
    let min_target = 16.0;
    let x0 = title_end + gap;
    // The prompt keeps its hover target against the close button.
    let reserve = if has_prompt { min_target + gap } else { 0.0 };
    let room = right - x0 - reserve;
    if room < least {
        let prompt = has_prompt.then_some((right - min_target, right));
        return HeaderLayout { cwd: false, badge: None, task: None, prompt };
    }
    let end = x0 + full.min(room);
    // The folder no longer runs over what is left of it: the chip is there.
    HeaderLayout { task: Some((x0, end)), ..extras_layout(end, right, cwd_width, badge_width, has_prompt, false) }
}

/// Lays out the folder, the branch badge and the prompt between the end of the title and
/// `right` (the close button). When space is short, the folder goes first, then the badge, and
/// narrowing never brings either back. The prompt keeps at least 120 points next to them,
/// otherwise it takes the whole room, down to a small hover target (an ellipsis) so its full text
/// stays reachable. `cwd_over_title`: without a badge nor a prompt, the folder stays even over a
/// long title (as before badges); otherwise only where it fits.
fn extras_layout(title_end: f32, right: f32, cwd_width: Option<f32>, badge_width: Option<f32>, has_prompt: bool, cwd_over_title: bool) -> HeaderLayout {
    let gap = 14.0;
    // Between the badge and the folder.
    let inner = 8.0;
    let x0 = title_end + gap;
    // Room left of `left` (the leftmost extra): what the prompt (or nothing) needs.
    let need = if has_prompt { 120.0 + gap } else { 0.0 };
    let fits = |left: f32| left - x0 >= need;
    let prompt = |left: f32| has_prompt.then_some((x0, left - gap));
    if let Some(b) = badge_width {
        if let Some(c) = cwd_width {
            let left = right - c - inner - b;
            if fits(left) {
                return HeaderLayout { cwd: true, badge: Some(left), task: None, prompt: prompt(left) };
            }
        }
        if fits(right - b) {
            return HeaderLayout { cwd: false, badge: Some(right - b), task: None, prompt: prompt(right - b) };
        }
    }
    // The folder went before the badge: once the badge is gone, it does not come back.
    let cwd_width = cwd_width.filter(|_| badge_width.is_none());
    if !has_prompt {
        // Without a badge, as before badges: the folder stays, even over a long title.
        let cwd = cwd_width.is_some_and(|c| cwd_over_title || right - c >= x0);
        return HeaderLayout { cwd, badge: None, task: None, prompt: None };
    }
    if let Some(c) = cwd_width
        && fits(right - c)
    {
        return HeaderLayout { cwd: true, badge: None, task: None, prompt: prompt(right - c) };
    }
    let min_target = 16.0;
    let span = if right - x0 >= min_target { (x0, right) } else { (right - min_target, right) };
    HeaderLayout { cwd: false, badge: None, task: None, prompt: Some(span) }
}

/// Narrowest the folder is elided to in the title bar: below, it is not shown.
const CWD_MIN: f32 = 48.0;

/// How wide the folder (`width` wide) may be drawn, right-aligned against `right`, so that it does
/// not run over what ends at `title_end` (the title, its status, the tabs): whole, elided down to
/// `CWD_MIN`, or not at all.
fn cwd_room(title_end: f32, right: f32, width: f32) -> Option<f32> {
    let room = right - title_end - 14.0;
    (room >= CWD_MIN.min(width)).then_some(width.min(room))
}

/// Around the text of the text size chip.
const SIZE_CHIP_PAD: f32 = 6.0;
/// A touchpad's Ctrl+scroll worth one text size step.
const ZOOM_POINTS: f32 = 50.0;

/// Between the tabs and the text size chip.
const SIZE_CHIP_GAP: f32 = 14.0;
/// What the tabs keep at least, next to the text size chip: a mark and a short name.
const SIZE_CHIP_TABS_MIN: f32 = 60.0;

/// Where the text size chip ("110 %", `width` wide) starts: against the buttons at `right`. Its room
/// is taken before the tabs' (starting at `tabs_start`), which elide their names to leave it; only a
/// title bar too narrow for it and the shortest tab hides it. The other extras of the title bar take
/// what is left after the tabs.
fn size_chip(tabs_start: f32, right: f32, width: f32) -> Option<f32> {
    let x = right - width;
    (x - SIZE_CHIP_GAP - SIZE_CHIP_TABS_MIN >= tabs_start).then_some(x)
}

/// The branch badge: its icon with the gap after it, and the room around its label.
const BADGE_ICON: f32 = 14.0;
const BADGE_PAD: f32 = 6.0;

/// What the tabs keep at least next to the usage chip with its model and tokens, then next to its
/// cost alone (beside the room of a branch badge, which comes first): below, it goes, before the
/// tabs' names shrink much.
const USAGE_TABS_FULL: f32 = 220.0;
const USAGE_TABS_SHORT: f32 = 140.0;

/// Where the usage chip starts, against `right` (the buttons, or the text size chip), and whether
/// it says everything (`full` wide) or its cost alone (`short` wide). `None`: too narrow for it and a
/// tab with a readable name.
fn usage_chip(tabs_start: f32, right: f32, full: f32, short: f32) -> Option<(f32, bool)> {
    if right - full - SIZE_CHIP_GAP - USAGE_TABS_FULL >= tabs_start {
        return Some((right - full, true));
    }
    (right - short - SIZE_CHIP_GAP - USAGE_TABS_SHORT >= tabs_start).then_some((right - short, false))
}

/// Height of a strip at the bottom of a card (screen points).
const BANNER_H: f32 = 34.0;

/// A red strip: a message, a button that copies `text`, and one that closes it (named `dismiss`).
/// Returns `true` when dismissed.
fn kept_text_banner(ui: &mut Ui, strip: Rect, message: &str, copy_label: &str, text: &str, dismiss_name: &str) -> bool {
    ui.painter_at(strip).rect_filled(strip, CornerRadius::ZERO, theme::REMOVED_BG);
    let mut dismiss = false;
    // Right to left: the buttons always fit, a long message is cut (whole on hover).
    ui.scope_builder(egui::UiBuilder::new().max_rect(strip.shrink2(vec2(10.0, 4.0))).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        if icon_button(ui, Icon::Close, dismiss_name, false).clicked() {
            dismiss = true;
        }
        if ui.button(copy_label).clicked() {
            ui.ctx().copy_text(text.to_string());
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(message).color(theme::TEXT)).truncate()).on_hover_text(message);
        });
    });
    dismiss
}

fn cell_px(cell: Vec2) -> (u16, u16) {
    (cell.x.round().max(1.0) as u16, cell.y.round().max(1.0) as u16)
}

/// Font sizes in quarter points: limits the number of variants in the glyph atlas.
fn quantize(px: f32) -> f32 {
    (px * 4.0).round() / 4.0
}

/// How large a terminal's text is drawn, 1 being the normal size: its text size, times the full
/// screen factor while it is full screen and `larger_in_full_screen` (the setting) says so.
pub fn text_scale(tiles: &crate::features::tiles::Tiles, id: &str, larger_in_full_screen: bool) -> f32 {
    let full = if larger_in_full_screen && tiles.full_screen.as_deref() == Some(id) { tiles.full_screen_factor } else { 1.0 };
    tiles.text_size(id) as f32 / 100.0 * full
}

/// A card without a terminal to draw (none started: tests, screenshots): its title, its status and
/// the last lines the agent reported.
fn paint_placeholder(painter: &egui::Painter, card: &Card, body: Rect) {
    let painter = painter.with_clip_rect(body);
    let status = card.status();
    let big = (body.height() * 0.16).clamp(6.0, 48.0);
    painter.text(body.center() - vec2(0.0, big * 0.6), Align2::CENTER_CENTER, card.title(), FontId::proportional(big), theme::TEXT);
    if let Some(s) = status {
        painter.text(body.center() + vec2(0.0, big * 0.5), Align2::CENTER_CENTER, card.status_word().unwrap_or(t().status(s)), FontId::proportional(big * 0.6), theme::status_color(status));
    }
    if let Some(info) = &card.info {
        let px = 12.0;
        let font = FontId::monospace(px);
        for (k, line) in info.tail.iter().rev().enumerate() {
            let y = body.max.y - 6.0 - (k as f32 + 1.0) * px * 1.3;
            painter.text(pos2(body.min.x + 8.0, y), Align2::LEFT_TOP, line, font.clone(), theme::TEXT_DIM);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: Vec2 = Vec2::new(8.0, 16.0);

    #[test]
    fn a_card_closed_while_its_command_is_staged_deletes_it() {
        let mut cards = TerminalCards::new(egui::Context::default(), Launcher::Disabled);
        // Not staged yet: nothing to delete on the Linux side.
        cards.commands.insert("a".into(), CommandRun::Pending(Start::command("echo a")));
        assert!(!cards.forget_command("a", "tc_a"));
        assert!(cards.commands.is_empty());
        // Staging: the job is told to delete what it staged.
        let cancelled = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::channel();
        cards.commands.insert("b".into(), CommandRun::Staging(Start::command("echo b"), rx, cancelled.clone()));
        assert!(cards.forget_command("b", "tc_b"), "a staged file may exist: discarded");
        assert!(cancelled.load(Ordering::SeqCst));
        assert_eq!(cards.pending_command("b"), None);
        // Attached, not yet taken: discarded too.
        let (_tx, rx) = mpsc::channel();
        cards.commands.insert("c".into(), CommandRun::Launched(Start::command("echo c"), rx));
        assert!(cards.forget_command("c", "tc_c"));
        assert!(!cards.forget_command("none", "tc_none"));
    }

    fn session_info(card: &Card) -> protocol::SessionInfo {
        protocol::SessionInfo {
            session: card.session(),
            status: protocol::TermStatus::Idle,
            command: None,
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
        }
    }

    /// Two cards whose sessions the agent reported, and an agent that delivers text.
    fn ready() -> (TerminalCards, World, CardId, CardId) {
        let mut cards = TerminalCards::new(egui::Context::default(), Launcher::Disabled);
        let mut world = World::default();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut card = Card::new(None);
            card.info = Some(session_info(&card));
            ids.push(card.id.clone());
            world.add_card(card);
        }
        cards.handle(
            &Event::Agent(AgentEvent::Hello {
                dispatch: false,
                version: "1".into(),
                hooks: protocol::Hooks::Installed,
                send_text: true,
                tasks: true,
                task_hooks: None,
                task_links: true,
                worktree_refresh: true,
                review: true,
                merge: true,
                activity: false,
                hooks_outdated: false,
                shell: None,
                usage: false,
            }),
            &mut world,
            &mut vec![],
        );
        (cards, world, ids[0].clone(), ids[1].clone())
    }

    fn send(cards: &mut TerminalCards, world: &mut World, id: &str, text: &str, enter: bool) -> Vec<Event> {
        let mut out = vec![];
        cards.handle(&Event::SendText { card: id.into(), text: text.into(), enter, only_if_ready: false, agent: None }, world, &mut out);
        out
    }

    #[test]
    fn a_message_for_an_agent_goes_only_to_one_that_expects_it() {
        use crate::shell::i18n::{self, Lang};
        use protocol::WaitingFor;
        i18n::set(Lang::Fr);
        let (mut cards, mut world, id, _) = ready();
        let reply = |cards: &mut TerminalCards, world: &mut World| {
            let mut out = vec![];
            cards.handle(&Event::SendText { card: id.clone(), text: "go on".into(), enter: true, only_if_ready: true, agent: None }, world, &mut out);
            out
        };
        // Not known (no coding agent, or an older tcanvas-agent, which would not check), or a
        // question: nothing is even asked of the agent.
        for waiting_for in [None, Some(WaitingFor::Choice)] {
            world.card_mut(&id).unwrap().info.as_mut().unwrap().waiting_for = waiting_for;
            let out = reply(&mut cards, &mut world);
            assert_eq!(outcome_of(&out, &id), (Some(SendOutcome::Refused(SendRefusal::NotReady)), true), "{waiting_for:?}");
            assert!(!out.iter().any(|e| matches!(e, Event::ToAgent(_))), "{out:?}");
            assert_eq!(cards.unsent_text(&id), Some(("go on", &SendRefusal::NotReady)));
        }
        world.card_mut(&id).unwrap().info.as_mut().unwrap().waiting_for = Some(WaitingFor::Message);
        let out = reply(&mut cards, &mut world);
        assert!(matches!(out.as_slice(), [Event::ToAgent(AgentCmd::SendText { only_if_ready: true, enter: true, .. })]), "{out:?}");
        // Asking by the time of the Enter: typed in, not submitted.
        let out = answer_pasted(&mut cards, &mut world, 0, Some(Problem::NotReady), true);
        assert_eq!(outcome_of(&out, &id).0, Some(SendOutcome::PastedNotSubmitted(SendRefusal::NotReady)));
        // Any other text is sent as before, whatever the agent waits for.
        world.card_mut(&id).unwrap().info.as_mut().unwrap().waiting_for = Some(WaitingFor::Choice);
        assert!(matches!(send(&mut cards, &mut world, &id, "x", true).as_slice(), [Event::ToAgent(AgentCmd::SendText { only_if_ready: false, .. })]));
        assert_eq!(t().send_refusal(&SendRefusal::NotReady), "aucun agent de code n'y attend de message.");
        i18n::set(Lang::En);
        assert_eq!(t().problem(&Problem::NotReady), "no coding agent is waiting for a message there.");
    }

    fn answer(cards: &mut TerminalCards, world: &mut World, request: u64, problem: Option<Problem>) -> Vec<Event> {
        answer_pasted(cards, world, request, problem, false)
    }

    fn answer_pasted(cards: &mut TerminalCards, world: &mut World, request: u64, problem: Option<Problem>, pasted: bool) -> Vec<Event> {
        let mut out = vec![];
        cards.handle(&Event::Agent(AgentEvent::TextSent { id: request, session: "tc_x".into(), problem, pasted }), world, &mut out);
        out
    }

    /// The outcome the sender got, and whether a notice names the card.
    fn outcome_of(out: &[Event], id: &str) -> (Option<SendOutcome>, bool) {
        let outcome = out.iter().find_map(|e| match e {
            Event::TextSendOutcome { card, outcome, .. } if card == id => Some(outcome.clone()),
            _ => None,
        });
        (outcome, out.iter().any(|e| matches!(e, Event::Notify(c, Notice::NotSent(_)) if c == id)))
    }

    #[test]
    fn text_goes_to_the_agent_for_that_session_and_is_sent_once_tmux_took_it() {
        let (mut cards, mut world, id, other) = ready();
        let session = world.card(&id).unwrap().session();
        let out = send(&mut cards, &mut world, &id, "echo one\r\necho two\n", true);
        // Its session only; CRLF as LF, the trailing line break gone (the Enter submits once).
        assert!(matches!(out.as_slice(), [Event::ToAgent(AgentCmd::SendText { id: 0, session: s, text, enter: true, .. })] if *s == session && text == "echo one\necho two"), "{out:?}");
        assert_eq!(cards.last_outcome(&id), None, "in flight: no outcome yet");
        cards.unsent.insert(id.clone(), ("old".into(), SendRefusal::NoAgent));
        let out = answer(&mut cards, &mut world, 0, None);
        assert_eq!(outcome_of(&out, &id), (Some(SendOutcome::Sent), false));
        assert_eq!(cards.last_outcome(&id), Some(&SendOutcome::Sent));
        assert_eq!(cards.unsent_text(&id), None, "an older refusal is stale now");
        assert!(answer(&mut cards, &mut world, 0, None).is_empty(), "answered once");
        // Without Enter, the text's own line break stays.
        let out = send(&mut cards, &mut world, &other, "draft\n", false);
        assert!(matches!(out.as_slice(), [Event::ToAgent(AgentCmd::SendText { id: 1, text, enter: false, .. })] if text == "draft\n"), "{out:?}");
        // Nothing left to send: nothing sent.
        assert_eq!(outcome_of(&send(&mut cards, &mut world, &id, "\r\n", true), &id), (Some(SendOutcome::Empty), false));
        assert!(cards.written(&id).is_empty() && cards.written(&other).is_empty(), "never through the terminal's keys");
    }

    #[test]
    fn keys_typed_while_text_is_in_flight_wait_for_its_enter_but_ctrl_c_does_not() {
        let (mut cards, mut world, id, other) = ready();
        send(&mut cards, &mut world, &id, "go on", true);
        cards.type_into(&id, b"ab".to_vec());
        cards.type_into(&other, b"x".to_vec());
        assert!(cards.written(&id).is_empty(), "held: it would land between the paste and its Enter");
        assert_eq!(cards.written(&other), b"x", "other cards are not held");
        cards.type_into(&id, vec![0x03]);
        assert_eq!(cards.written(&id), b"ab\x03", "Ctrl+C goes at once, with what was held before it");
        cards.type_into(&id, b"c".to_vec());
        answer(&mut cards, &mut world, 0, None);
        assert_eq!(cards.written(&id), b"ab\x03c", "the rest once the text is done");
        cards.type_into(&id, b"d".to_vec());
        assert_eq!(cards.written(&id), b"ab\x03cd");
    }

    #[test]
    fn a_card_that_cannot_take_text_refuses_it_and_keeps_it() {
        let (mut cards, mut world, id, _) = ready();
        let refused = |out: &[Event], id: &str, why: SendRefusal| outcome_of(out, id) == (Some(SendOutcome::Refused(why)), true);
        assert_eq!(outcome_of(&send(&mut cards, &mut world, "gone", "x", true), "gone"), (Some(SendOutcome::Refused(SendRefusal::NoCard)), false));
        assert_eq!(cards.unsent_text("gone"), None, "no card to keep it on: only its sender is told");
        // Its start command not taken yet: text sent now would land in front of it.
        cards.commands.insert(id.clone(), CommandRun::Pending(Start::command("claude")));
        assert!(refused(&send(&mut cards, &mut world, &id, "go on", true), &id, SendRefusal::Starting));
        assert_eq!(cards.unsent_text(&id), Some(("go on", &SendRefusal::Starting)));
        let (_tx, rx) = mpsc::channel();
        cards.commands.insert(id.clone(), CommandRun::Launched(Start::command("claude"), rx));
        assert!(refused(&send(&mut cards, &mut world, &id, "go on", true), &id, SendRefusal::Starting), "until its shell took it");
        cards.commands.clear();
        // Its session not seen by the agent yet.
        world.card_mut(&id).unwrap().info = None;
        assert!(refused(&send(&mut cards, &mut world, &id, "x", true), &id, SendRefusal::Starting));
        let info = session_info(world.card(&id).unwrap());
        world.card_mut(&id).unwrap().info = Some(info);
        cards.spawn_errors.insert(id.clone(), "no wsl.exe".into());
        assert!(refused(&send(&mut cards, &mut world, &id, "a", false), &id, SendRefusal::NotStarted));
        world.card_mut(&id).unwrap().pty_dead = true;
        assert!(refused(&send(&mut cards, &mut world, &id, "b\nc", true), &id, SendRefusal::Ended));
        assert_eq!(cards.unsent_text(&id), Some(("b\nc", &SendRefusal::Ended)), "the latest text, as written");
        // Respawned: the strip goes.
        cards.handle(&Event::RespawnCard(id.clone()), &mut world, &mut vec![]);
        assert_eq!(cards.unsent_text(&id), None);
        assert!(cards.in_flight.is_empty(), "nothing was handed to the agent");

        // A real terminal still blank (its shell not shown yet): starting.
        let mut real = TerminalCards::new(egui::Context::default(), Launcher::Tmux);
        real.agent = AgentSupport::Ready;
        assert!(refused(&send(&mut real, &mut world, &id, "x", false), &id, SendRefusal::Starting));
        // A pane the agent reports dead (kept by `remain-on-exit`, its client still attached).
        let info = protocol::SessionInfo { status: protocol::TermStatus::Dead, ..session_info(world.card(&id).unwrap()) };
        world.card_mut(&id).unwrap().info = Some(info);
        assert!(refused(&send(&mut cards, &mut world, &id, "x", true), &id, SendRefusal::Ended));
    }

    #[test]
    fn a_card_once_shown_stays_ready_through_a_blank_screen_until_it_is_attached_again() {
        let (_, mut world, id, _) = ready();
        let canned = |cards: &mut TerminalCards, id: &CardId, bytes: &[u8]| {
            let rt = TermRuntime::canned(id, GridSize { cols: 20, rows: 3 }, (8, 16), bytes, cards.tx.clone(), cards.ctx.clone());
            cards.runtimes.insert(id.clone(), rt);
        };
        let mut cards = TerminalCards::new(egui::Context::default(), Launcher::Tmux);
        cards.agent = AgentSupport::Ready;
        canned(&mut cards, &id, b"");
        cards.poll(&mut world, &mut vec![]);
        assert_eq!(outcome_of(&send(&mut cards, &mut world, &id, "x", true), &id).0, Some(SendOutcome::Refused(SendRefusal::Starting)), "nothing shown yet");
        canned(&mut cards, &id, b"$ ");
        cards.poll(&mut world, &mut vec![]);
        // `clear`: blank again, but its shell is up.
        canned(&mut cards, &id, b"");
        cards.poll(&mut world, &mut vec![]);
        assert!(matches!(send(&mut cards, &mut world, &id, "x", true).as_slice(), [Event::ToAgent(AgentCmd::SendText { .. })]));
        // Respawned: it must show again.
        cards.handle(&Event::RespawnCard(id.clone()), &mut world, &mut vec![]);
        assert_eq!(outcome_of(&send(&mut cards, &mut world, &id, "y", true), &id).0, Some(SendOutcome::Refused(SendRefusal::Starting)));
    }

    #[test]
    fn a_text_pasted_but_not_submitted_is_told_and_not_offered_again() {
        let (mut cards, mut world, id, _) = ready();
        let out = send(&mut cards, &mut world, &id, "go on", true);
        assert!(
            matches!(out.as_slice(), [Event::ToAgent(AgentCmd::SendText { limit_ms: Some(ms), .. })] if *ms < SEND_ANSWER_TIMEOUT.as_millis() as u64),
            "the agent gives up before the app does: {out:?}"
        );
        let busy = Problem::PaneBusy { session: "tc_x".into(), mode: "clock-mode".into() };
        let out = answer_pasted(&mut cards, &mut world, 0, Some(busy), true);
        let why = SendRefusal::Busy("clock-mode".into());
        assert_eq!(outcome_of(&out, &id).0, Some(SendOutcome::PastedNotSubmitted(why.clone())));
        assert!(out.iter().any(|e| matches!(e, Event::Notify(c, Notice::NotSubmitted(w)) if *c == id && *w == why)));
        assert_eq!(cards.unsent_text(&id), None, "already in the input line: no copy offered");
        // Not pasted at all: refused and kept, each with its reason.
        for (k, (problem, why)) in [
            (Problem::PaneDead { session: "tc_x".into() }, SendRefusal::Ended),
            (Problem::PaneBusy { session: "tc_x".into(), mode: "tree-mode".into() }, SendRefusal::Busy("tree-mode".into())),
            (Problem::Expired, SendRefusal::Expired),
            (Problem::NotReady, SendRefusal::NotReady),
        ]
        .into_iter()
        .enumerate()
        {
            send(&mut cards, &mut world, &id, "again", true);
            let out = answer(&mut cards, &mut world, k as u64 + 1, Some(problem));
            assert_eq!(outcome_of(&out, &id), (Some(SendOutcome::Refused(why.clone())), true));
            assert_eq!(cards.unsent_text(&id), Some(("again", &why)));
        }
    }

    #[test]
    fn without_an_agent_that_delivers_text_it_is_refused_and_kept() {
        let (_, mut world, id, _) = ready();
        let mut cards = TerminalCards::new(egui::Context::default(), Launcher::Disabled);
        assert_eq!(outcome_of(&send(&mut cards, &mut world, &id, "x", true), &id).0, Some(SendOutcome::Refused(SendRefusal::NoAgent)));
        cards.handle(
            &Event::Agent(AgentEvent::Hello {
                dispatch: false,
                version: "0.1".into(),
                hooks: protocol::Hooks::Installed,
                send_text: false,
                tasks: false,
                task_hooks: None,
                task_links: true,
                worktree_refresh: true,
                review: true,
                merge: true,
                activity: false,
                hooks_outdated: false,
                shell: None,
                usage: false,
            }),
            &mut world,
            &mut vec![],
        );
        assert_eq!(outcome_of(&send(&mut cards, &mut world, &id, "x", true), &id).0, Some(SendOutcome::Refused(SendRefusal::AgentTooOld)));
        assert_eq!(cards.unsent_text(&id), Some(("x", &SendRefusal::AgentTooOld)));
    }

    #[test]
    fn what_the_agent_could_not_deliver_is_refused_and_kept() {
        let (mut cards, mut world, id, other) = ready();
        send(&mut cards, &mut world, &id, "a", true);
        send(&mut cards, &mut world, &other, "b", true);
        send(&mut cards, &mut world, &id, "c", true);
        let out = answer(&mut cards, &mut world, 0, Some(Problem::SessionNotFound { session: "tc_x".into() }));
        assert_eq!(outcome_of(&out, &id), (Some(SendOutcome::Refused(SendRefusal::NoSession)), true));
        let out = answer(&mut cards, &mut world, 1, Some(Problem::SendFailed { detail: "no space".into() }));
        assert_eq!(outcome_of(&out, &other).0, Some(SendOutcome::Refused(SendRefusal::Failed("no space".into()))));
        assert_eq!(cards.unsent_text(&other), Some(("b", &SendRefusal::Failed("no space".into()))));
        // The agent goes: what it was asked will never be answered.
        cards.type_into(&id, b"k".to_vec());
        let mut out = vec![];
        cards.handle(&Event::AgentLost, &mut world, &mut out);
        assert_eq!(outcome_of(&out, &id).0, Some(SendOutcome::Refused(SendRefusal::AgentStopped)), "it may have arrived");
        assert_eq!(cards.written(&id), b"k", "held keys go");
        assert_eq!(outcome_of(&send(&mut cards, &mut world, &id, "d", true), &id).0, Some(SendOutcome::Refused(SendRefusal::NoAgent)));
    }

    #[test]
    fn an_agent_that_does_not_answer_in_time_releases_the_card() {
        let (mut cards, mut world, id, _) = ready();
        send(&mut cards, &mut world, &id, "a", true);
        cards.type_into(&id, b"k".to_vec());
        let mut out = vec![];
        cards.poll(&mut world, &mut out);
        assert!(out.is_empty() && cards.written(&id).is_empty(), "still in time");
        cards.in_flight.get_mut(&0).unwrap().since -= SEND_ANSWER_TIMEOUT;
        cards.poll(&mut world, &mut out);
        assert_eq!(outcome_of(&out, &id), (Some(SendOutcome::Refused(SendRefusal::NoAnswer)), true));
        assert_eq!(cards.written(&id), b"k");
        assert!(cards.unsent_text(&id).is_some());
        // Late, it still says what became of the text; once.
        assert_eq!(outcome_of(&answer(&mut cards, &mut world, 0, None), &id).0, Some(SendOutcome::Sent));
        assert!(cards.unsent_text(&id).is_none() && answer(&mut cards, &mut world, 0, None).is_empty());
    }

    #[test]
    fn a_card_closed_while_text_is_in_flight_tells_its_sender() {
        let (mut cards, mut world, id, _) = ready();
        send(&mut cards, &mut world, &id, "a", true);
        let mut out = vec![];
        cards.handle(&Event::RemoveCard(id.clone()), &mut world, &mut out);
        assert_eq!(outcome_of(&out, &id).0, Some(SendOutcome::Refused(SendRefusal::NoCard)));
        assert!(answer(&mut cards, &mut world, 0, None).is_empty());
    }

    #[test]
    fn refusals_name_the_card_and_say_why() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        assert_eq!(
            (t().text_not_submitted)("api", &t().send_refusal(&SendRefusal::Busy("clock-mode".into()))),
            "Texte tapé dans « api » mais pas validé : son volet affiche un écran tmux (clock-mode) : fermez-le d'abord."
        );
        assert_eq!((t().text_not_sent)("api", &t().send_refusal(&SendRefusal::Ended)), "Texte non envoyé à « api » : sa session est terminée.");
        assert_eq!(t().send_refusal(&SendRefusal::Failed("no space".into())), "tmux l'a refusé (no space).");
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        assert_eq!((t().text_not_sent)("api", &t().send_refusal(&SendRefusal::NoAgent)), "Text not sent to “api”: the agent (tcanvas-agent), which delivers it, is not connected.");
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
    }

    #[test]
    fn a_staging_job_deletes_what_it_staged_once_its_card_is_gone() {
        let mut discarded = false;
        finish_staging(&AtomicBool::new(false), || discarded = true);
        assert!(!discarded, "card still there: the command waits for its attach");
        finish_staging(&AtomicBool::new(true), || discarded = true);
        assert!(discarded);
    }

    #[test]
    fn grid_never_below_minimum() {
        let g = grid_for(Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0)), CELL);
        assert_eq!(g, GridSize { cols: MIN_COLS, rows: MIN_ROWS });
    }

    #[test]
    fn grid_ignores_partial_cells() {
        let size = vec2(80.0 * CELL.x + 2.0 * PAD, 24.0 * CELL.y + TITLE_H + 2.0 * PAD) + vec2(7.9, 15.9);
        let g = grid_for(Rect::from_min_size(pos2(-500.0, 300.0), size), CELL);
        assert_eq!(g, GridSize { cols: 80, rows: 24 });
    }

    #[test]
    fn close_message_names_the_running_command() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut card = Card::new(None);
        card.name = Some("api".into());
        let (title, body) = close_message(&card);
        assert_eq!(title, "Fermer « api » ?");
        assert!(!body.contains("en cours"));
        card.info = Some(protocol::SessionInfo {
            session: card.session(),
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
        assert!(close_message(&card).1.starts_with("« cargo run » est en cours"));
    }

    #[test]
    fn the_header_prompt_comes_from_the_agent_while_the_terminal_lives() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let mut card = Card::new(None);
        assert_eq!(header_prompt(&card), None);
        let session = card.session();
        let info = |prompt: Option<&str>| protocol::SessionInfo {
            session: session.clone(),
            status: protocol::TermStatus::Running,
            command: Some("claude".into()),
            cwd: None,
            last_exit: None,
            last_duration_secs: None,
            tail: vec![],
            agent_session_id: None,
            agent_transcript: None,
            last_prompt: prompt.map(String::from),
            agent_prompt_mark: None,
            agent_turn_mark: None,
            agent_prompt_head: None,
            agent_turn_head: None,
            waiting_for: None,
            background: false,
            message_to: None,
        };
        card.info = Some(info(Some("  ajoute le total TTC ")));
        assert_eq!(header_prompt(&card), Some("ajoute le total TTC"));
        assert_eq!((t().last_prompt)("ajoute le total TTC"), "« ajoute le total TTC »");
        card.info = Some(info(Some("  ")));
        assert_eq!(header_prompt(&card), None);
        card.info = Some(info(Some("x")));
        card.pty_dead = true;
        assert_eq!(header_prompt(&card), None, "nothing on a dead terminal");
    }

    #[test]
    fn the_prompt_wins_over_the_folder_when_space_is_short() {
        let layout = |cwd, prompt| HeaderLayout { cwd, badge: None, task: None, prompt };
        // No prompt: the folder, as before.
        assert_eq!(header_layout(100.0, 500.0, Some(80.0), None, None, false), layout(true, None));
        // Room for both: the prompt sits between the title and the folder.
        assert_eq!(header_layout(100.0, 500.0, Some(80.0), None, None, true), layout(true, Some((114.0, 406.0))));
        assert_eq!(header_layout(100.0, 500.0, None, None, None, true), layout(false, Some((114.0, 500.0))));
        // Short: the folder goes, the prompt takes its room.
        assert_eq!(header_layout(100.0, 300.0, Some(80.0), None, None, true), layout(false, Some((114.0, 300.0))));
        // No room at all: still a small hover target against the close button.
        assert_eq!(header_layout(290.0, 300.0, Some(80.0), None, None, true), layout(false, Some((284.0, 300.0))));
    }

    #[test]
    fn the_branch_badge_sits_left_of_the_folder_and_gives_way_to_the_prompt() {
        let at = |cwd, badge: Option<f32>, prompt| HeaderLayout { cwd, badge, task: None, prompt };
        // Wide card, no prompt: badge then folder against the close button.
        assert_eq!(header_layout(100.0, 600.0, Some(80.0), Some(60.0), None, false), at(true, Some(452.0), None));
        // With a prompt: prompt | badge | folder.
        assert_eq!(header_layout(100.0, 600.0, Some(80.0), Some(60.0), None, true), at(true, Some(452.0), Some((114.0, 438.0))));
        // Less room: the folder goes first, the badge moves against the close button.
        assert_eq!(header_layout(100.0, 380.0, Some(80.0), Some(60.0), None, true), at(false, Some(320.0), Some((114.0, 306.0))));
        assert_eq!(header_layout(100.0, 220.0, Some(80.0), Some(60.0), None, false), at(false, Some(160.0), None));
        // Narrow card: no badge; the prompt keeps its hover target.
        assert_eq!(header_layout(100.0, 300.0, Some(80.0), Some(60.0), None, true), at(false, None, Some((114.0, 300.0))));
        assert_eq!(header_layout(290.0, 300.0, Some(80.0), Some(60.0), None, true), at(false, None, Some((284.0, 300.0))));
        // Narrow card without a prompt: neither, the folder does not come back once the badge went.
        assert_eq!(header_layout(100.0, 160.0, Some(80.0), Some(60.0), None, false), at(false, None, None));
        // No badge (cwd outside any known worktree): the folder as before badges.
        assert_eq!(header_layout(100.0, 160.0, Some(80.0), None, None, false), at(true, None, None));
        // No folder known: the badge alone.
        assert_eq!(header_layout(100.0, 600.0, None, Some(60.0), None, true), at(false, Some(540.0), Some((114.0, 526.0))));
    }

    #[test]
    fn narrowing_a_card_only_ever_drops_header_extras() {
        // Folder wider than the badge, then a short folder next to a long badge.
        for (cwd, badge) in [(80.0, 60.0), (30.0, 90.0)] {
            for prompt in [false, true] {
                let mut shown = (true, true);
                for right in (110..=700).rev().step_by(5) {
                    let l = header_layout(100.0, right as f32, Some(cwd), Some(badge), None, prompt);
                    let now = (l.cwd, l.badge.is_some());
                    assert!((now.0 <= shown.0) && (now.1 <= shown.1), "came back at right={right} (cwd {cwd}, badge {badge}, prompt {prompt}): {shown:?} -> {now:?}");
                    shown = now;
                }
                assert_eq!(shown, (false, false), "all gone on the narrowest card");
            }
        }
    }

    #[test]
    fn the_task_chip_follows_the_title_and_gives_way_last() {
        let task = Some((150.0, 40.0));
        let l = |right, cwd, badge, prompt| header_layout(100.0, right, cwd, badge, task, prompt);
        // Wide card: chip | prompt | badge | folder.
        assert_eq!(l(900.0, Some(80.0), Some(60.0), true), HeaderLayout { cwd: true, badge: Some(752.0), task: Some((114.0, 264.0)), prompt: Some((278.0, 738.0)) });
        // Without a prompt: the chip, then the badge and the folder against the close button.
        assert_eq!(l(900.0, Some(80.0), Some(60.0), false), HeaderLayout { cwd: true, badge: Some(752.0), task: Some((114.0, 264.0)), prompt: None });
        // Less room: the folder goes, then the badge; the chip keeps its whole width.
        assert_eq!(l(400.0, Some(80.0), Some(60.0), false), HeaderLayout { cwd: false, badge: Some(340.0), task: Some((114.0, 264.0)), prompt: None });
        assert_eq!(l(300.0, Some(80.0), Some(60.0), false), HeaderLayout { cwd: false, badge: None, task: Some((114.0, 264.0)), prompt: None });
        // The folder never runs over the chip (it does over a plain title).
        assert_eq!(l(300.0, Some(80.0), None, false), HeaderLayout { cwd: false, badge: None, task: Some((114.0, 264.0)), prompt: None });
        assert!(header_layout(100.0, 300.0, Some(80.0), None, None, false).cwd);
        // Drawn whole when it fits, elided down to its least width, else not at all.
        assert_eq!(cwd_room(100.0, 300.0, 80.0), Some(80.0));
        assert_eq!(cwd_room(100.0, 200.0, 180.0), Some(86.0));
        assert_eq!(cwd_room(100.0, 150.0, 180.0), None);
        assert_eq!(cwd_room(100.0, 150.0, 30.0), Some(30.0));
        // The prompt shrinks to its hover target before the chip shrinks.
        assert_eq!(l(300.0, None, None, true), HeaderLayout { cwd: false, badge: None, task: Some((114.0, 264.0)), prompt: Some((278.0, 300.0)) });
        assert_eq!(l(250.0, None, None, true), HeaderLayout { cwd: false, badge: None, task: Some((114.0, 220.0)), prompt: Some((234.0, 250.0)) });
        // Narrow: the chip is elided down to its reference, then goes; the prompt keeps its target.
        assert_eq!(l(184.0, Some(80.0), Some(60.0), true), HeaderLayout { cwd: false, badge: None, task: Some((114.0, 154.0)), prompt: Some((168.0, 184.0)) });
        assert_eq!(l(180.0, Some(80.0), Some(60.0), true), HeaderLayout { cwd: false, badge: None, task: None, prompt: Some((164.0, 180.0)) });
        assert_eq!(l(150.0, Some(80.0), Some(60.0), false), HeaderLayout { cwd: false, badge: None, task: None, prompt: None });
    }

    #[test]
    fn narrowing_a_card_with_a_task_only_ever_drops_header_extras() {
        for (cwd, badge) in [(80.0, 60.0), (30.0, 90.0)] {
            for prompt in [false, true] {
                let mut shown = (true, true, f32::INFINITY);
                for right in (110..=900).rev().step_by(3) {
                    let l = header_layout(100.0, right as f32, Some(cwd), Some(badge), Some((150.0, 40.0)), prompt);
                    let chip = l.task.map_or(0.0, |(a, b)| b - a);
                    let now = (l.cwd, l.badge.is_some(), chip);
                    assert!(now.0 <= shown.0 && now.1 <= shown.1 && now.2 <= shown.2, "came back at right={right} (cwd {cwd}, badge {badge}, prompt {prompt}): {shown:?} -> {now:?}");
                    // Nothing overlaps the chip.
                    if let Some((_, end)) = l.task {
                        assert!(l.badge.is_none_or(|b| b >= end) && l.prompt.is_none_or(|(p, _)| p >= end), "right={right}: {l:?}");
                        assert!(!l.cwd || right as f32 - cwd >= end, "right={right}: {l:?}");
                    }
                    shown = now;
                }
                assert_eq!(shown, (false, false, 0.0), "all gone on the narrowest card");
            }
        }
    }

    #[test]
    fn the_task_chip_names_the_reference_then_the_title() {
        let task = crate::shell::world::CardTask { reference: "k3f".into(), title: "Fix the login redirect".into() };
        assert_eq!(task_label(&task), "#k3f Fix the login redirect");
    }

    #[test]
    fn long_names_are_elided_in_the_middle() {
        assert_eq!(elide_middle("main", 24), "main");
        assert_eq!(elide_middle("feat/very-long-branch-name", 12), "feat/v…-name");
        assert_eq!(elide_middle("feat/very-long-branch-name", 12).chars().count(), 12);
        assert_eq!(elide_middle("éééééé", 5), "éé…éé");
        assert_eq!(elide_middle("abcdef", 2), "abcdef", "too short to elide");
    }

    #[test]
    fn the_badge_names_the_branch_and_a_linked_worktree() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let main = CardWorktree { path: "/home/me/shop".into(), branch: Some("main".into()), linked: None };
        assert_eq!(badge_label(&main), "main");
        let linked = CardWorktree { path: "/home/me/shop/.claude/worktrees/invoices".into(), branch: Some("feat/invoices-with-taxes-and-rounding".into()), linked: Some("invoices".into()) };
        assert_eq!(badge_label(&linked), "feat/invoice…nd-rounding · invoices");
        let detached = CardWorktree { linked: Some("a-very-long-worktree-folder".into()), branch: None, ..main };
        assert_eq!(badge_label(&detached), "HEAD détachée · a-very-l…-folder");
    }

    #[test]
    fn the_usage_chip_says_less_then_goes_as_the_title_bar_narrows() {
        // 100 wide with everything, 40 with its cost alone.
        assert_eq!(usage_chip(0.0, 1000.0, 100.0, 40.0), Some((900.0, true)));
        assert_eq!(usage_chip(0.0, 100.0 + SIZE_CHIP_GAP + USAGE_TABS_FULL, 100.0, 40.0), Some((SIZE_CHIP_GAP + USAGE_TABS_FULL, true)));
        assert_eq!(usage_chip(0.0, 99.0 + SIZE_CHIP_GAP + USAGE_TABS_FULL, 100.0, 40.0), Some((59.0 + SIZE_CHIP_GAP + USAGE_TABS_FULL, false)), "the cost alone");
        assert_eq!(usage_chip(0.0, 40.0 + SIZE_CHIP_GAP + USAGE_TABS_SHORT, 100.0, 40.0), Some((SIZE_CHIP_GAP + USAGE_TABS_SHORT, false)));
        assert_eq!(usage_chip(0.0, 39.0 + SIZE_CHIP_GAP + USAGE_TABS_SHORT, 100.0, 40.0), None, "gone: the tabs keep a name");
    }

    #[test]
    fn the_text_size_chip_sits_against_the_buttons_unless_the_bar_is_too_narrow() {
        assert_eq!(size_chip(100.0, 500.0, 40.0), Some(460.0));
        assert_eq!(size_chip(386.0, 500.0, 40.0), Some(460.0), "just enough room for the shortest tab");
        assert_eq!(size_chip(387.0, 500.0, 40.0), None, "too narrow even for it");
    }

    #[test]
    fn font_sizes_are_quantized() {
        assert_eq!(quantize(14.0 * 0.333), 4.75);
        assert_eq!(quantize(14.0), 14.0);
    }
}
