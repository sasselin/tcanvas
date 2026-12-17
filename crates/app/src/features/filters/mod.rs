//! Search and status filters (within the open space), in the status bar.
//! Non-matching cards are dimmed, never hidden: you keep your bearings.
//! Enabling a filter frames the view on the matches; removing it restores the previous view.
//! A status no terminal has shows no chip, unless it is filtered on. Statuses keep changing: while
//! the pointer is over the chips, none appears, goes or changes width.

use std::collections::BTreeSet;

use egui::{Id, Key, Margin, Rect, TextEdit, Ui, UiBuilder, pos2, vec2};
use protocol::TermStatus;

use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::widgets::{self, BAR_H, BarButton, Mark};
use crate::shell::world::{Camera, Card, ProjectId, World};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum StatusKind {
    WaitingInput,
    Failed,
    Running,
    Idle,
    Dead,
}

impl StatusKind {
    pub const ALL: [StatusKind; 5] = [StatusKind::WaitingInput, StatusKind::Failed, StatusKind::Running, StatusKind::Idle, StatusKind::Dead];

    pub fn of(s: Option<TermStatus>) -> Option<Self> {
        Some(match s? {
            TermStatus::Idle => StatusKind::Idle,
            TermStatus::Running => StatusKind::Running,
            TermStatus::WaitingInput => StatusKind::WaitingInput,
            TermStatus::Exited(_) => StatusKind::Failed,
            TermStatus::Dead => StatusKind::Dead,
        })
    }

    fn sample(self) -> TermStatus {
        match self {
            StatusKind::WaitingInput => TermStatus::WaitingInput,
            StatusKind::Failed => TermStatus::Exited(1),
            StatusKind::Running => TermStatus::Running,
            StatusKind::Idle => TermStatus::Idle,
            StatusKind::Dead => TermStatus::Dead,
        }
    }
}

/// How long the bar holds still under a pointer that no longer moves.
const HOLD_SECS: f32 = 2.0;
const SEARCH_ID: &str = "filters-search";
/// Width of the search field, and when the bar is short of room.
const FIELD_W: f32 = 200.0;
const FIELD_SHORT_W: f32 = 130.0;
/// Between two chips.
const CHIP_GAP: f32 = 2.0;

#[derive(Default)]
pub struct Filters {
    pub text: String,
    pub statuses: BTreeSet<StatusKind>,
    /// View (and space) before the filter was enabled, restored when it is removed.
    saved: Option<(Option<ProjectId>, Camera)>,
    /// The search field is open: it has the keyboard, or it holds text. Otherwise, a magnifier.
    searching: bool,
    chips: Chips,
}

/// The status chips as last drawn.
#[derive(Clone, Copy, Debug)]
struct Chips {
    area: Rect,
    shown: [bool; 5],
    widths: [f32; 5],
}

impl Default for Chips {
    fn default() -> Self {
        Self { area: Rect::NOTHING, shown: [false; 5], widths: [0.0; 5] }
    }
}

impl Chips {
    /// The width of those shown.
    fn width(&self) -> f32 {
        let shown = (0..5).filter(|&k| self.shown[k]).map(|k| self.widths[k] + CHIP_GAP).sum::<f32>();
        (shown - CHIP_GAP).max(0.0)
    }
}

/// Which chips show (order of `StatusKind::ALL`): the statuses some terminal has and those filtered
/// on. `frozen`: the ones shown before, which neither go nor are joined by others while the pointer
/// is over them.
pub fn shown_chips(counts: [usize; 5], active: &BTreeSet<StatusKind>, frozen: Option<[bool; 5]>) -> [bool; 5] {
    std::array::from_fn(|k| active.contains(&StatusKind::ALL[k]) || frozen.map_or(counts[k] > 0, |shown| shown[k]))
}

fn chip_text(kind: StatusKind, n: usize) -> String {
    let word = if kind == StatusKind::WaitingInput { t().chip_waiting } else { t().status(kind.sample()) };
    format!("{n} {word}")
}

fn chip(kind: StatusKind, text: &str, on: bool) -> BarButton<'_> {
    BarButton { mark: Some(Mark::Status(kind.sample())), text, strong: false, on, dim: false }
}

fn clear_button(text: &str) -> BarButton<'_> {
    BarButton { mark: Some(Mark::Icon(Icon::Close)), text, strong: false, on: false, dim: true }
}

fn fit_button(full: bool) -> BarButton<'static> {
    BarButton { mark: Some(Mark::Icon(Icon::Fit)), text: if full { t().fit_all } else { "" }, strong: false, on: false, dim: true }
}

/// Number of terminals of the open space in each status (order of `StatusKind::ALL`).
pub fn counts(world: &World) -> [usize; 5] {
    let mut n = [0; 5];
    for c in world.cards.iter().filter(|c| world.shows_card(c)) {
        if let Some(k) = StatusKind::of(c.status()) {
            n[StatusKind::ALL.iter().position(|x| *x == k).expect("known status")] += 1;
        }
    }
    n
}

impl Filters {
    /// Click on a chip: keep only that status (click again: remove it). With Ctrl: add it to
    /// or remove it from the statuses already chosen.
    pub fn click_status(&mut self, kind: StatusKind, additive: bool) {
        if additive || self.statuses.contains(&kind) {
            toggle(&mut self.statuses, kind);
        } else {
            self.statuses = BTreeSet::from([kind]);
        }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.statuses.clear();
    }

    /// After a filter change: remember the view on activation, frame the matches
    /// (`fit`), and restore the previous view once nothing is filtered anymore.
    pub fn after_change(&mut self, was_active: bool, fit: bool, world: &World, events: &mut Vec<Event>) {
        let active = self.is_active();
        if active && !was_active {
            self.saved = Some((world.space.clone(), world.camera));
        }
        if active {
            let matching = world.cards.iter().filter(|c| world.shows_card(c) && self.matches(world, c)).map(|c| c.rect).reduce(|a, b| a.union(b));
            if let Some(r) = matching.filter(|_| fit) {
                events.push(Event::FitRect(r));
            }
        } else if let Some((space, cam)) = self.saved.take()
            && space == world.space
        {
            events.push(Event::FlyCamera(cam));
        }
    }

    pub fn is_active(&self) -> bool {
        !self.text.trim().is_empty() || !self.statuses.is_empty()
    }

    /// Whether `card` is drawn dimmed. The focused card never is: you are working in it.
    pub fn dims(&self, world: &World, card: &Card) -> bool {
        self.is_active() && world.focused.as_ref() != Some(&card.id) && !self.matches(world, card)
    }

    pub fn matches(&self, world: &World, card: &Card) -> bool {
        let project = world.project_of(card);
        if !self.statuses.is_empty() && !StatusKind::of(card.status()).is_some_and(|s| self.statuses.contains(&s)) {
            return false;
        }
        let query = self.text.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let haystack = [Some(card.title()), card.current_cwd().map(str::to_string), card.info.as_ref().and_then(|i| i.command.clone()), project.map(|p| p.name.clone())]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        query.split_whitespace().all(|word| haystack.contains(word))
    }

    /// Area to frame for "Show all": the space's matching cards, otherwise the whole space.
    pub fn fit_target(&self, world: &World) -> Option<Rect> {
        let matching = world.cards.iter().filter(|c| world.shows_card(c) && self.matches(world, c)).map(|c| c.rect).reduce(|a, b| a.union(b));
        match matching {
            Some(r) if self.is_active() => Some(r),
            _ => crate::features::spaces::space_bounds(world),
        }
    }

    /// Opens the search field, with the keyboard.
    pub fn open_search(&mut self, ctx: &egui::Context, events: &mut Vec<Event>) {
        self.searching = true;
        events.push(Event::BorrowKeyboard);
        ctx.memory_mut(|m| m.request_focus(Id::unique(SEARCH_ID)));
    }

    /// Whether the search field has the keyboard.
    pub fn typing(&self) -> bool {
        self.searching
    }

    /// The pointer is over the chips, about to click one: the bar holds still. Not for a pointer
    /// left there: what the bar has to say would never show.
    pub fn chips_aimed_at(&self, ctx: &egui::Context) -> bool {
        let (over, still) = ctx.input(|i| (i.pointer.hover_pos().is_some_and(|p| self.chips.area.contains(p)), i.pointer.time_since_last_movement()));
        let left = HOLD_SECS - still;
        if over && left > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f32(left));
        }
        over && left > 0.0
    }

    /// Terminals that match, and all those of the open space.
    fn matching(&self, world: &World) -> (usize, usize) {
        let shown = world.cards.iter().filter(|c| world.shows_card(c));
        shown.fold((0, 0), |(m, n), c| (m + usize::from(self.matches(world, c)), n + 1))
    }

    /// Text of the clear button, which says how many terminals match.
    fn clear_text(&self, world: &World, full: bool) -> String {
        let (m, n) = self.matching(world);
        if full { (t().clear_filter_count)(m, n) } else { format!("{m}/{n}") }
    }

    /// Width of the magnifier or of the field, with all its room and without.
    pub fn search_widths(&self) -> (f32, f32) {
        if self.searching || !self.text.is_empty() { (FIELD_W, FIELD_SHORT_W) } else { (widgets::CONTROL_H, widgets::CONTROL_H) }
    }

    /// Nothing while no filter is on.
    pub fn clear_widths(&self, ui: &Ui, world: &World) -> (f32, f32) {
        if !self.is_active() {
            return (0.0, 0.0);
        }
        let width = |full| clear_button(&self.clear_text(world, full)).width(ui);
        (width(true), width(false))
    }

    pub fn fit_widths(&self, ui: &Ui) -> (f32, f32) {
        (fit_button(true).width(ui), fit_button(false).width(ui))
    }

    /// Chooses the chips to show (the same as before when `frozen`); the room they want.
    pub fn chips_width(&mut self, ui: &Ui, world: &World, frozen: bool) -> f32 {
        let n = counts(world);
        let before = self.chips.shown;
        self.chips.shown = shown_chips(n, &self.statuses, frozen.then_some(before));
        for (k, kind) in StatusKind::ALL.into_iter().enumerate() {
            if !frozen || !before[k] {
                self.chips.widths[k] = chip(kind, &chip_text(kind, n[k]), false).width(ui);
            }
        }
        self.chips.width()
    }

    /// The magnifier, or the field it becomes.
    pub fn search_ui(&mut self, ui: &mut Ui, world: &World, rect: Rect, events: &mut Vec<Event>) {
        if !self.searching && self.text.is_empty() {
            let magnifier = BarButton { mark: Some(Mark::Icon(Icon::Search)), text: "", strong: false, on: false, dim: true };
            if magnifier.show(ui, Id::unique("filters-magnifier"), rect, t().filter_button).on_hover_text(t().filter_hint).clicked() {
                self.open_search(ui.ctx(), events);
            }
            return;
        }
        let was_active = self.is_active();
        let field = TextEdit::singleline(&mut self.text).id(Id::unique(SEARCH_ID)).hint_text(t().filter_hint).margin(Margin::symmetric(10, 5)).desired_width(f32::INFINITY).min_size(rect.size());
        let field = ui.put(rect, field);
        widgets::field_border(ui, &field);
        widgets::borrow_keyboard(ui, &field, events);
        // While typing we only dim; Enter frames the matches.
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if entered {
            // Looking at the matches now: the keyboard goes to the terminal clicked, no other.
            events.push(Event::Unfocus);
        }
        self.searching = field.has_focus();
        if field.changed() || entered {
            self.after_change(was_active, entered, world, events);
        }
    }

    /// Removes the filter; there only while one is on.
    pub fn clear_ui(&mut self, ui: &Ui, world: &World, rect: Rect, full: bool, events: &mut Vec<Event>) {
        if !self.is_active() {
            return;
        }
        let name = self.clear_text(world, true);
        if clear_button(&self.clear_text(world, full)).show(ui, Id::unique("filters-clear"), rect, &name).on_hover_text(t().clear_filter_hint).clicked() {
            self.clear();
            self.after_change(true, false, world, events);
        }
    }

    /// The status chips, in `area`: they scroll when it is too narrow for them.
    pub fn chips_ui(&mut self, ui: &mut Ui, world: &World, area: Rect, events: &mut Vec<Event>) {
        self.chips.area = area;
        let width = self.chips.width();
        let mut clicked = None;
        if width <= area.width() + 0.5 {
            clicked = self.chips_row(ui, world, area.min.x, area.center().y);
        } else {
            let mut part = ui.new_child(UiBuilder::new().id_salt("filters-chips").max_rect(area));
            widgets::scrolling_row(&mut part, "filters-chips", |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(width, BAR_H), egui::Sense::hover());
                clicked = self.chips_row(ui, world, rect.min.x, rect.center().y);
            });
        }
        if let Some(kind) = clicked {
            let was_active = self.is_active();
            self.click_status(kind, ui.input(|i| i.modifiers.command));
            self.after_change(was_active, true, world, events);
        }
    }

    fn chips_row(&self, ui: &Ui, world: &World, mut x: f32, y: f32) -> Option<StatusKind> {
        let n = counts(world);
        let mut clicked = None;
        for (k, kind) in StatusKind::ALL.into_iter().enumerate().filter(|(k, _)| self.chips.shown[*k]) {
            let rect = Rect::from_min_size(pos2(x, y - BAR_H / 2.0), vec2(self.chips.widths[k], BAR_H));
            let text = chip_text(kind, n[k]);
            if chip(kind, &text, self.statuses.contains(&kind)).show(ui, Id::unique(("status-chip", k)), rect, &text).on_hover_text(t().status_chip_hint).clicked() {
                clicked = Some(kind);
            }
            x += self.chips.widths[k] + CHIP_GAP;
        }
        clicked
    }

    pub fn fit_ui(&self, ui: &Ui, world: &World, rect: Rect, full: bool, events: &mut Vec<Event>) {
        if fit_button(full).show(ui, Id::unique("filters-fit"), rect, t().fit_all).on_hover_text(t().fit_all_hint).clicked()
            && let Some(r) = self.fit_target(world)
        {
            events.push(Event::FitRect(r));
        }
    }
}

fn toggle<T: Ord>(set: &mut BTreeSet<T>, v: T) {
    if !set.remove(&v) {
        set.insert(v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::Project;
    use egui::{Pos2, Vec2, pos2};
    use protocol::SessionInfo;

    fn world() -> World {
        let mut w = World::default();
        w.projects.push(Project {
            id: "api".into(),
            name: "Backend API".into(),
            color: [0; 3],
            rect: Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.0)),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        });
        let mut a = Card::new(Rect::from_min_size(pos2(10.0, 10.0), Vec2::splat(100.0)), Some("/srv/api".into()));
        a.info = Some(SessionInfo {
            session: a.session(),
            status: TermStatus::WaitingInput,
            command: Some("cargo watch -x run".into()),
            cwd: Some("/srv/api".into()),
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
            message_to: None,
        });
        a.name = Some("server".into());
        a.project = Some("api".into());
        let mut b = Card::new(Rect::from_min_size(pos2(5000.0, 10.0), Vec2::splat(100.0)), Some("/home/me/blog".into()));
        b.project = Some("api".into());
        w.space = Some("api".into());
        w.add_card(a);
        w.add_card(b);
        w
    }

    fn matching(f: &Filters, w: &World) -> Vec<usize> {
        w.cards.iter().enumerate().filter(|(_, c)| f.matches(w, c)).map(|(i, _)| i).collect()
    }

    #[test]
    fn the_focused_card_is_never_dimmed() {
        let mut w = world();
        let mut f = Filters::default();
        assert!(!f.dims(&w, &w.cards[1]), "no filter, nothing dimmed");
        f.statuses.insert(StatusKind::Failed);
        assert!(f.dims(&w, &w.cards[1]));
        w.focused = Some(w.cards[1].id.clone());
        assert!(!f.dims(&w, &w.cards[1]));
        assert!(f.dims(&w, &w.cards[0]), "other cards still follow the filter");
    }

    #[test]
    fn no_filter_matches_everything() {
        let w = world();
        let f = Filters::default();
        assert!(!f.is_active());
        assert_eq!(matching(&f, &w), vec![0, 1]);
    }

    #[test]
    fn text_matches_title_cwd_command_and_project_words() {
        let w = world();
        for (q, expected) in [("server", vec![0]), ("CARGO watch", vec![0]), ("backend", vec![0, 1]), ("blog", vec![1]), ("cargo blog", vec![]), ("  ", vec![0, 1])] {
            let f = Filters { text: q.into(), ..Default::default() };
            assert_eq!(matching(&f, &w), expected, "query {q:?}");
        }
    }

    #[test]
    fn text_and_status_filters_combine() {
        let w = world();
        let mut f = Filters { text: "backend".into(), ..Default::default() };
        assert_eq!(matching(&f, &w), vec![0, 1]);
        f.statuses.insert(StatusKind::Running);
        assert_eq!(matching(&f, &w), Vec::<usize>::new());
        f.statuses.insert(StatusKind::WaitingInput);
        assert_eq!(matching(&f, &w), vec![0]);
    }

    #[test]
    fn unknown_status_never_matches_a_status_filter() {
        let w = world();
        let f = Filters { statuses: [StatusKind::Idle].into(), ..Default::default() };
        assert_eq!(matching(&f, &w), Vec::<usize>::new());
    }

    #[test]
    fn fit_target_prefers_matches() {
        let w = world();
        let f = Filters { text: "blog".into(), ..Default::default() };
        assert_eq!(f.fit_target(&w), Some(w.cards[1].rect));
        let all = Filters::default().fit_target(&w).unwrap();
        assert!(all.contains_rect(w.cards[0].rect) && all.contains_rect(w.cards[1].rect) && all.contains_rect(w.projects[0].rect));
        assert_eq!(Filters::default().fit_target(&World::default()), None);
    }

    #[test]
    fn fit_target_stays_in_the_open_space() {
        let mut w = world();
        let other = w.new_project("other".into());
        w.cards[1].project = Some(other);
        assert_eq!(Filters::default().fit_target(&w), Some(w.projects[0].rect), "the other project's terminal is ignored");
        let f = Filters { text: "blog".into(), ..Default::default() };
        assert_eq!(f.fit_target(&w), Some(w.projects[0].rect), "no visible match: the whole space");
    }

    #[test]
    fn a_click_keeps_only_that_status_and_ctrl_combines() {
        let mut f = Filters::default();
        f.click_status(StatusKind::WaitingInput, false);
        f.click_status(StatusKind::Running, false);
        assert_eq!(f.statuses, BTreeSet::from([StatusKind::Running]), "a click replaces");
        f.click_status(StatusKind::Idle, true);
        assert_eq!(f.statuses, BTreeSet::from([StatusKind::Running, StatusKind::Idle]), "Ctrl+click combines");
        f.click_status(StatusKind::Idle, false);
        f.click_status(StatusKind::Running, false);
        assert!(f.statuses.is_empty(), "clicking again removes");
    }

    #[test]
    fn chips_at_zero_hide_unless_active() {
        let none = BTreeSet::new();
        assert_eq!(shown_chips([1, 0, 2, 0, 0], &none, None), [true, false, true, false, false]);
        assert_eq!(shown_chips([0; 5], &none, None), [false; 5]);
        // Filtering on a status whose last terminal just left it: its chip stays, to turn it off.
        let idle = BTreeSet::from([StatusKind::Idle]);
        assert_eq!(shown_chips([1, 0, 0, 0, 0], &idle, None), [true, false, false, true, false]);
    }

    #[test]
    fn chips_do_not_move_under_the_pointer() {
        let none = BTreeSet::new();
        let before = shown_chips([1, 0, 2, 0, 0], &none, None);
        // A status comes, another one goes: not while the pointer is over them.
        assert_eq!(shown_chips([0, 3, 2, 0, 0], &none, Some(before)), before);
        assert_eq!(shown_chips([0, 3, 2, 0, 0], &none, None), [false, true, true, false, false], "once it left");
    }

    #[test]
    fn counts_only_what_the_open_space_shows() {
        let mut w = world();
        let waiting = StatusKind::ALL.iter().position(|k| *k == StatusKind::WaitingInput).unwrap();
        assert_eq!(counts(&w)[waiting], 1);
        w.projects.push(Project {
            id: "other".into(),
            name: "other".into(),
            color: [0; 3],
            rect: Rect::NOTHING,
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
        });
        w.space = Some("other".into());
        assert_eq!(counts(&w), [0; 5], "the waiting terminal is in another space");
    }

    #[test]
    fn filtering_frames_matches_and_clearing_restores_the_view() {
        let mut w = world();
        let before = Camera { center: pos2(-777.0, 42.0), zoom: 0.33 };
        w.camera = before;
        let mut f = Filters::default();
        let mut ev = vec![];
        f.click_status(StatusKind::WaitingInput, false);
        f.after_change(false, true, &w, &mut ev);
        assert!(matches!(ev.as_slice(), [Event::FitRect(r)] if *r == w.cards[0].rect), "{ev:?}");
        // The view moved during the filter; removing it restores the earlier one.
        w.camera = Camera { center: pos2(1.0, 1.0), zoom: 1.0 };
        let mut ev = vec![];
        f.clear();
        f.after_change(true, false, &w, &mut ev);
        assert!(matches!(ev.as_slice(), [Event::FlyCamera(c)] if *c == before), "{ev:?}");
        // No remembered view anymore: a second clear does nothing.
        let mut ev = vec![];
        f.after_change(false, false, &w, &mut ev);
        assert!(ev.is_empty());
    }

    #[test]
    fn the_saved_view_is_not_restored_in_another_space() {
        let mut w = world();
        let mut f = Filters::default();
        f.click_status(StatusKind::WaitingInput, false);
        f.after_change(false, true, &w, &mut vec![]);
        w.space = Some("other".into());
        f.clear();
        let mut ev = vec![];
        f.after_change(true, false, &w, &mut ev);
        assert!(ev.is_empty(), "the remembered view belonged to the other space");
    }

    #[test]
    fn status_kinds() {
        assert_eq!(StatusKind::of(Some(TermStatus::Exited(2))), Some(StatusKind::Failed));
        assert_eq!(StatusKind::of(None), None);
        for k in StatusKind::ALL {
            assert_eq!(StatusKind::of(Some(k.sample())), Some(k));
        }
    }
}
