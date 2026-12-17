//! The status bar, under the canvas and the drawer: the drawer's tabs and the text filter on the
//! left; the status chips, "Fit" and what is wrong with the app itself on the right, then the gear of
//! the settings at the right end. The shell lays it out (`App::status_ui`): the gear's spot is taken
//! first (`take_right`), so it is never out of reach; each slice says how wide its part is, `fit`
//! shares the rest of the room, each slice draws its part. The filter and the chips come from
//! `filters`, the problems from `agent_link` and `persistence`, the gear from `settings`, the rest
//! from here.

use egui::{Align, Frame, Id, Layout, Panel, Popup, Rect, RichText, Sense, Ui, UiBuilder, pos2, vec2};

use super::{Drawer, Tab, open_tab};
use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::icons::Icon;
use crate::shell::theme;
use crate::shell::widgets::{self, BAR_H, BarButton, Mark, Notice, NoticeKind};
use crate::shell::world::World;

pub const HEIGHT: f32 = 44.0;
/// Left and right ends of the bar.
pub const SIDE: f32 = 10.0;
/// Between two parts.
pub const GAP: f32 = 4.0;
/// Least room between the left and the right of the bar.
const MIDDLE: f32 = 12.0;
/// The status chips scroll when they do not fit, but never in less than this.
const CHIPS_MIN: f32 = 60.0;
const PROBLEMS_MENU_W: f32 = 380.0;

/// A part with all its text, and as short as it gets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Widths {
    pub full: f32,
    pub short: f32,
}

impl Widths {
    pub fn get(self, full: bool) -> f32 {
        if full { self.full } else { self.short }
    }
}

/// How wide each part would be (0: nothing to show).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wanted {
    pub tabs: Widths,
    /// "Enlarge" and "Close".
    pub controls: Widths,
    pub filter: Widths,
    pub clear: Widths,
    pub chips: f32,
    pub fit: Widths,
    pub problems: Widths,
}

/// Which parts show all their text, and the room of the chips.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub tabs: bool,
    pub controls: bool,
    pub filter: bool,
    pub clear: bool,
    pub fit: bool,
    /// "Fit" shows at all: the last to go before the bar scrolls, the shortcut does the same.
    pub fit_shown: bool,
    pub problems: bool,
    /// Less than they want: they scroll.
    pub chips: f32,
    /// No room even so: the whole bar scrolls.
    pub scroll: bool,
}

impl Fit {
    const FULL: Fit = Fit { tabs: true, controls: true, filter: true, clear: true, fit: true, fit_shown: true, problems: true, chips: f32::INFINITY, scroll: false };

    /// Everything but the chips.
    fn taken(&self, w: &Wanted) -> f32 {
        [w.tabs.get(self.tabs), w.controls.get(self.controls), w.filter.get(self.filter), w.clear.get(self.clear), self.fit_width(w), w.problems.get(self.problems)]
            .into_iter()
            .filter(|part| *part > 0.0)
            .map(|part| part + GAP)
            .sum::<f32>()
            + MIDDLE
    }

    /// The width of "Fit" (0: hidden).
    pub fn fit_width(&self, w: &Wanted) -> f32 {
        if self.fit_shown { w.fit.get(self.fit) } else { 0.0 }
    }

    /// The width of the whole bar, when it scrolls (0: it does not).
    pub fn needed(&self, w: &Wanted) -> f32 {
        if self.scroll { self.taken(w) + self.chips } else { 0.0 }
    }
}

/// Shares `room` between the parts. In order, until it all fits: the clear button, the filter's
/// field, "Enlarge" and "Close", the problems (gathered behind one button), the tabs and "Fit" get
/// shorter, then "Fit" goes; then the chips scroll.
pub fn fit(room: f32, w: &Wanted) -> Fit {
    let mut f = Fit::FULL;
    let shorten: [fn(&mut Fit); 7] = [|f| f.clear = false, |f| f.filter = false, |f| f.controls = false, |f| f.problems = false, |f| f.tabs = false, |f| f.fit = false, |f| f.fit_shown = false];
    for give in shorten {
        if f.taken(w) + w.chips <= room {
            break;
        }
        give(&mut f);
    }
    let left = room - f.taken(w);
    f.scroll = left < CHIPS_MIN.min(w.chips);
    f.chips = if f.scroll { w.chips } else { left.min(w.chips) };
    f
}

/// What the bar showed at the last frame, kept while the pointer is over the status chips: nothing
/// on their right comes, goes or changes width, so they stay where they are.
#[derive(Clone, Debug)]
pub struct Held {
    pub fit: Fit,
    pub problems: Vec<Notice>,
}

#[derive(Default)]
pub struct StatusBar {
    last: Option<Held>,
}

pub fn panel() -> Panel {
    Panel::bottom("status-bar").resizable(false).exact_size(HEIGHT).frame(Frame::new().fill(theme::SURFACE))
}

/// The rectangle of a part, `width` wide, at `x` (moved past it) in the bar.
pub fn place(bar: Rect, x: &mut f32, width: f32) -> Rect {
    let rect = Rect::from_min_size(pos2(*x, bar.center().y - BAR_H / 2.0), vec2(width, BAR_H));
    *x += width + if width > 0.0 { GAP } else { 0.0 };
    rect
}

/// The spot of a part `width` wide at the right end of `bar`, kept out of what `fit` shares: the rest
/// of the bar, then that spot.
pub fn take_right(bar: Rect, width: f32) -> (Rect, Rect) {
    let spot = Rect::from_min_size(pos2(bar.max.x - width, bar.center().y - BAR_H / 2.0), vec2(width, BAR_H));
    let rest = Rect::from_min_max(bar.min, pos2((spot.min.x - GAP).max(bar.min.x), bar.max.y));
    (rest, spot)
}

/// Where the parts on the right go.
pub struct Spots {
    pub clear: Rect,
    pub chips: Rect,
    pub fit: Rect,
    /// Where the problems start.
    pub problems: f32,
}

/// From the right end of `bar`: the problems, "Fit", the chips, then the clear button. The last one,
/// which comes and goes with a click on a chip, never moves them.
pub fn right_spots(bar: Rect, w: &Wanted, f: &Fit) -> Spots {
    let mut right = bar.max.x;
    let mut take = |width: f32| {
        let rect = Rect::from_min_size(pos2(right - width, bar.center().y - BAR_H / 2.0), vec2(width, BAR_H));
        right -= width + if width > 0.0 { GAP } else { 0.0 };
        rect
    };
    let problems = take(w.problems.get(f.problems)).min.x;
    Spots { fit: take(f.fit_width(w)), chips: take(f.chips.min(w.chips)), clear: take(w.clear.get(f.clear)), problems }
}

/// Draws the bar in `area`, or in a row `needed` wide that scrolls with the wheel when `area` is too
/// narrow for it.
pub fn scrolling<R>(ui: &mut Ui, area: Rect, needed: f32, draw: impl FnOnce(&mut Ui, Rect) -> R) -> R {
    if needed <= area.width() {
        return draw(ui, area);
    }
    let mut part = ui.new_child(UiBuilder::new().id_salt("status-bar-row").max_rect(area));
    let mut out = None;
    widgets::scrolling_row(&mut part, "status-bar-row", |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(needed, area.height()), Sense::hover());
        out = Some(draw(ui, rect));
    });
    out.expect("a row draws its content")
}

/// A tab's button: its count, and what it says on hover.
pub struct TabLabel {
    pub tab: Tab,
    pub count: usize,
    pub hint: String,
}

impl TabLabel {
    fn name(&self) -> String {
        match self.tab {
            Tab::Changes => (t().changes_button)(self.count),
            Tab::Tasks => (t().tasks_button)(self.count),
        }
    }

    /// The text of its button: its name, or its count alone.
    fn text(&self, full: bool) -> String {
        if full { self.name() } else { self.count.to_string() }
    }
}

impl Drawer {
    /// Without any project: no tabs.
    pub fn tabs_widths(&self, ui: &Ui, world: &World, tabs: &[TabLabel; 2]) -> Widths {
        if world.open_group().is_none() {
            return Widths::default();
        }
        let width = |full| tabs.iter().map(|l| tab_button(l.tab, &l.text(full), false).width(ui)).sum::<f32>() + GAP;
        Widths { full: width(true), short: width(false) }
    }

    pub fn controls_widths(&self, ui: &Ui, world: &World) -> Widths {
        if open_tab(world).is_none() {
            return Widths::default();
        }
        let width = |full| self.controls(full).iter().map(|(b, _)| b.width(ui)).sum::<f32>() + GAP;
        Widths { full: width(true), short: width(false) }
    }

    /// "Enlarge" (or back) and "Close", with their names.
    fn controls(&self, full: bool) -> [(BarButton<'static>, &'static str); 2] {
        let (size, name, icon) = if self.enlarged { (t().drawer_shrink, t().drawer_shrink_a11y, Icon::Down) } else { (t().drawer_enlarge, t().drawer_enlarge_a11y, Icon::Up) };
        [(size, name, icon), (t().drawer_close, t().drawer_close_a11y, Icon::Close)].map(|(text, name, icon)| {
            let button =
                if full { BarButton { mark: None, text, strong: false, on: false, dim: true } } else { BarButton { mark: Some(Mark::Icon(icon)), text: "", strong: false, on: false, dim: true } };
            (button, name)
        })
    }

    /// The tabs' buttons, then "Enlarge" and "Close" while one is open.
    #[allow(clippy::too_many_arguments)]
    pub fn bar_ui(&mut self, ui: &Ui, world: &World, bar: Rect, x: &mut f32, tabs: &[TabLabel; 2], fit: &Fit, events: &mut Vec<Event>) {
        if world.open_group().is_none() {
            return;
        }
        let open = open_tab(world);
        for label in tabs {
            let text = label.text(fit.tabs);
            let button = tab_button(label.tab, &text, open == Some(label.tab));
            let rect = place(bar, x, button.width(ui));
            if button.show(ui, Id::unique(("drawer-tab", label.tab as u8)), rect, &label.name()).on_hover_text(&label.hint).clicked() {
                events.push(if label.tab == Tab::Changes { Event::ToggleChanges } else { Event::ToggleTasks });
            }
        }
        let Some(open) = open else { return };
        for (k, (button, name)) in self.controls(fit.controls).into_iter().enumerate() {
            let rect = place(bar, x, button.width(ui));
            if !button.show(ui, Id::unique(("drawer-control", k)), rect, name).on_hover_text(name).clicked() {
                continue;
            }
            match (k, open) {
                (0, _) => self.enlarged = !self.enlarged,
                (_, Tab::Changes) => events.push(Event::ToggleChanges),
                (_, Tab::Tasks) => events.push(Event::ToggleTasks),
            }
        }
    }

    /// What to show, from the room and what is wanted now, or as at the last frame while the pointer
    /// is over the chips (`hold`) and it still fits.
    pub fn settle(&mut self, room: f32, hold: bool, problems: Vec<Notice>, wanted: impl Fn(&[Notice]) -> Wanted) -> Held {
        let kept = self.bar.last.take().filter(|h| {
            let w = wanted(&h.problems);
            hold && !h.fit.scroll && h.fit.taken(&w) + h.fit.chips.min(w.chips) <= room
        });
        let now = kept.unwrap_or_else(|| Held { fit: fit(room, &wanted(&problems)), problems });
        self.bar.last = Some(now.clone());
        now
    }
}

fn tab_button(tab: Tab, text: &str, on: bool) -> BarButton<'_> {
    let icon = if tab == Tab::Changes { Icon::Changes } else { Icon::Tasks };
    BarButton { mark: Some(Mark::Icon(icon)), text, strong: true, on, dim: true }
}

fn problem_button(text: &str) -> BarButton<'_> {
    BarButton { mark: Some(Mark::Warning), text, strong: false, on: false, dim: false }
}

fn action_button(label: &str) -> BarButton<'_> {
    BarButton { mark: None, text: label, strong: true, on: true, dim: false }
}

/// The problems one after the other with their buttons, or behind one button with their count.
pub fn problems_widths(ui: &Ui, problems: &[Notice]) -> Widths {
    if problems.is_empty() {
        return Widths::default();
    }
    let one = |n: &Notice| problem_button(&n.text).width(ui) + GAP + n.action.as_ref().map_or(0.0, |a| action_button(a.label).width(ui) + GAP);
    Widths { full: problems.iter().map(one).sum::<f32>() - GAP, short: problem_button(&problems.len().to_string()).width(ui) }
}

/// Draws the problems from `x`; returns the button clicked, if any.
pub fn problems_ui(ui: &mut Ui, bar: Rect, mut x: f32, problems: &[Notice], full: bool) -> Option<NoticeKind> {
    if problems.is_empty() {
        return None;
    }
    let mut clicked = None;
    if full {
        for (k, n) in problems.iter().enumerate() {
            let rect = place(bar, &mut x, problem_button(&n.text).width(ui));
            let mut part = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(8.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
            widgets::warning(&mut part, n.text.as_str(), n.color).on_hover_text(&n.hint);
            if let Some(a) = &n.action {
                let button = action_button(a.label);
                let rect = place(bar, &mut x, button.width(ui));
                let mut part = ui.new_child(UiBuilder::new().id_salt(("problem-action", k)).max_rect(rect));
                if !a.enabled {
                    part.disable();
                }
                let resp = button.show(&part, Id::unique(("problem-action", k)), rect, a.label);
                if resp.on_hover_text(&n.hint).clicked() && a.enabled {
                    clicked = Some(a.kind);
                }
            }
        }
        return clicked;
    }
    let count = problems.len().to_string();
    let button = problem_button(&count);
    let rect = place(bar, &mut x, button.width(ui));
    let resp = button.show(ui, Id::unique("problems"), rect, &(t().problems_a11y)(problems.len()));
    let resp = resp.on_hover_text(problems.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("\n"));
    // Text, not the rows of a menu.
    Popup::menu(&resp).layout(Layout::top_down(Align::Min)).width(PROBLEMS_MENU_W.min(ui.ctx().content_rect().width() - 32.0)).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(
        |ui| {
            for (k, n) in problems.iter().enumerate() {
                if k > 0 {
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    widgets::warning(ui, n.text.as_str(), n.color);
                    if let Some(a) = &n.action
                        && ui.add_enabled(a.enabled, egui::Button::new(a.label).fill(theme::SURFACE_HI)).clicked()
                    {
                        clicked = Some(a.kind);
                    }
                });
                ui.add(egui::Label::new(RichText::new(&n.hint).small().color(theme::TEXT_DIM)).wrap());
            }
        },
    );
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted() -> Wanted {
        let w = |full, short| Widths { full, short };
        Wanted { tabs: w(240.0, 110.0), controls: w(150.0, 68.0), filter: w(200.0, 130.0), clear: w(160.0, 70.0), chips: 300.0, fit: w(90.0, 32.0), problems: w(400.0, 50.0) }
    }

    /// What the parts and the chips take.
    fn width(f: &Fit, w: &Wanted) -> f32 {
        f.taken(w) + f.chips
    }

    #[test]
    fn everything_fits_in_a_wide_bar() {
        let f = fit(1600.0, &wanted());
        assert_eq!(f, Fit { chips: 300.0, ..Fit::FULL });
    }

    #[test]
    fn the_parts_get_shorter_one_after_the_other_then_the_chips_scroll() {
        let w = wanted();
        let short = |f: &Fit| [f.clear, f.filter, f.controls, f.problems, f.tabs, f.fit, f.fit_shown].iter().filter(|full| !**full).count();
        let mut last = 0;
        // "Fit" (32 short) goes last: 36 points less than without it.
        for room in (524..1600).rev() {
            let f = fit(room as f32, &w);
            assert!(width(&f, &w) <= room as f32 && !f.scroll, "{room}: {f:?}");
            assert!(short(&f) >= last, "{room}: less room, more text: {f:?}");
            last = short(&f);
            assert!(f.chips == w.chips || last == 7, "{room}: everything else is short or gone before the chips scroll");
        }
        assert_eq!(last, 7);
        assert!(fit(514.0, &w).scroll, "no room left at all");
    }

    #[test]
    fn the_settings_spot_is_taken_at_the_right_end_first() {
        let bar = Rect::from_min_max(pos2(10.0, 0.0), pos2(810.0, 44.0));
        let (rest, spot) = take_right(bar, 32.0);
        assert_eq!((spot.max.x, spot.width(), spot.height(), spot.center().y), (810.0, 32.0, BAR_H, 22.0));
        assert_eq!((rest.min.x, rest.max.x), (10.0, 810.0 - 32.0 - GAP));
        let (rest, spot) = take_right(Rect::from_min_max(pos2(10.0, 0.0), pos2(30.0, 44.0)), 32.0);
        assert!(rest.width() == 0.0 && spot.max.x == 30.0, "a bar narrower than it still shows it");
    }

    #[test]
    fn an_absent_part_takes_no_room() {
        let w = Wanted { chips: 100.0, ..Default::default() };
        assert_eq!(Fit::FULL.taken(&w), MIDDLE);
        assert_eq!(fit(112.0, &w), Fit { chips: 100.0, ..Fit::FULL });
    }

    #[test]
    fn nothing_moves_on_the_right_while_the_pointer_is_over_the_chips() {
        let notice = Notice { text: "tmux".into(), hint: String::new(), color: theme::FAILED, action: None };
        let of =
            |problems: &[Notice]| Wanted { problems: Widths { full: 100.0 * problems.len() as f32, short: 50.0 * problems.len().min(1) as f32 }, ..Wanted { problems: Widths::default(), ..wanted() } };
        let mut d = Drawer::default();
        let before = d.settle(1600.0, false, vec![], of);
        let held = d.settle(1600.0, true, vec![notice.clone()], of);
        assert!(held.problems.is_empty() && held.fit == before.fit, "a problem waits for the pointer to leave");
        assert_eq!(d.settle(1600.0, false, vec![notice.clone()], of).problems, vec![notice.clone()]);
        assert_eq!(d.settle(1600.0, true, vec![], of).problems, vec![notice], "and one that is over too");
        assert!(width(&d.settle(700.0, true, vec![], of).fit, &of(&[])) <= 700.0, "a narrower window comes first");
    }
}
