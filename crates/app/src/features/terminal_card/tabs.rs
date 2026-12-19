//! The tabs of a tile, in its title bar, left to right in their order: each its status mark and
//! name (and status word while there is room), the shown one underlined. What does not fit gives
//! way (`strip`): the words of the hidden tabs, then the shown one's, then the names shrink evenly,
//! then the last hidden tabs go behind a "+N" button that lists them. A click on a hidden tab shows
//! it; dragged, a tab moves its terminal like its title bar (`arrange`); a right click opens its
//! terminal's menu (on "+N": the shown one's, as on the rest of the title bar).

use egui::{Align2, CornerRadius, FontId, Id, Rect, Sense, Ui, pos2, vec2};
use protocol::TermStatus;

use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets::{self, status_mark};
use crate::shell::world::{CardId, World};

/// From the start of a tab to its name (its mark before it).
const MARK: f32 = 20.0;
/// Between a name and its status word.
const WORD_GAP: f32 = 8.0;
/// Between two tabs.
const TAB_GAP: f32 = 12.0;
/// After the last text (the underline goes a little past it).
const END: f32 = 6.0;
/// Shortest name before tabs go behind "+N".
const NAME_MIN: f32 = 40.0;
/// The "+N" button.
const MORE_W: f32 = 34.0;
/// Between the left end of the title bar and the first tab.
pub const LEFT: f32 = 6.0;

/// How wide a tab's texts are with all the room they want (`word`: 0 without a status).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabWant {
    pub name: f32,
    pub word: f32,
}

/// Where a tab is drawn, from the start of the strip, and what it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabFit {
    pub x: f32,
    pub name: f32,
    pub word: bool,
}

impl TabFit {
    fn width(&self, want: &TabWant) -> f32 {
        MARK + self.name + if self.word { WORD_GAP + want.word } else { 0.0 }
    }
}

/// The tabs that fit in `room` (`None`: behind "+N"), and where "+N" is when some are behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub tabs: Vec<Option<TabFit>>,
    pub more: Option<f32>,
    /// Where the strip ends.
    pub end: f32,
}

/// Lays the tabs out in `room` (`active`: the shown one, never behind "+N").
pub fn strip(room: f32, active: usize, wants: &[TabWant]) -> Strip {
    let n = wants.len();
    let mut shown: Vec<bool> = vec![true; n];
    let mut words: Vec<bool> = wants.iter().map(|w| w.word > 0.0).collect();
    let fixed = |shown: &[bool], words: &[bool]| {
        let count = shown.iter().filter(|s| **s).count();
        let hidden = n - count;
        let texts: f32 = (0..n).filter(|i| shown[*i]).map(|i| MARK + if words[i] { WORD_GAP + wants[i].word } else { 0.0 }).sum();
        texts + TAB_GAP * count.saturating_sub(1) as f32 + END + if hidden > 0 { TAB_GAP + MORE_W } else { 0.0 }
    };
    let names_of = |shown: &[bool]| -> f32 { (0..n).filter(|i| shown[*i]).map(|i| wants[i].name).sum() };
    let over = |shown: &[bool], words: &[bool]| fixed(shown, words) + names_of(shown) - room;
    // The words, the hidden tabs' from the last, then the shown one's.
    let order: Vec<usize> = (0..n).rev().filter(|i| *i != active).chain(std::iter::once(active)).collect();
    for &i in &order {
        if over(&shown, &words) <= 0.0 {
            break;
        }
        words[i] = false;
    }
    // Then the names shrink; then the last hidden tabs go behind "+N".
    let mut names = fill(&(0..n).map(|i| if shown[i] { wants[i].name } else { 0.0 }).collect::<Vec<_>>(), room - fixed(&shown, &words), NAME_MIN);
    for &i in order.iter().filter(|i| **i != active) {
        let total: f32 = names.iter().sum();
        if fixed(&shown, &words) + total <= room + 0.01 {
            break;
        }
        shown[i] = false;
        names = fill(&(0..n).map(|i| if shown[i] { wants[i].name } else { 0.0 }).collect::<Vec<_>>(), room - fixed(&shown, &words), NAME_MIN);
    }
    // Alone and still too wide: the name is cut to what is left.
    if shown.iter().filter(|s| **s).count() == 1 {
        names[active] = names[active].min((room - fixed(&shown, &words)).max(0.0));
    }
    let mut x = 0.0;
    let mut tabs = Vec::with_capacity(n);
    for i in 0..n {
        if !shown[i] {
            tabs.push(None);
            continue;
        }
        let fit = TabFit { x, name: names[i], word: words[i] };
        x += fit.width(&wants[i]) + TAB_GAP;
        tabs.push(Some(fit));
    }
    let more = (n > 0 && shown.iter().any(|s| !s)).then_some(x);
    let end = match more {
        Some(at) => at + MORE_W,
        None => (x - TAB_GAP + END).max(0.0),
    };
    Strip { tabs, more, end }
}

/// The widths shrunk evenly, the widest first, so that they add up to `total` (never below `min`,
/// nor above what each wants).
fn fill(widths: &[f32], total: f32, min: f32) -> Vec<f32> {
    if widths.iter().sum::<f32>() <= total {
        return widths.to_vec();
    }
    let mut sorted: Vec<f32> = widths.iter().copied().filter(|w| *w > 0.0).collect();
    sorted.sort_by(f32::total_cmp);
    let mut left = total;
    let mut cap = 0.0;
    for (k, w) in sorted.iter().enumerate() {
        let rest = (sorted.len() - k) as f32;
        if w * rest > left {
            cap = left / rest;
            break;
        }
        left -= w;
    }
    widths.iter().map(|w| if *w <= 0.0 { 0.0 } else { w.min(cap.max(min)) }).collect()
}

/// What the tabs of a title bar asked for this frame.
#[derive(Default)]
pub struct TabsOut {
    /// Where the strip ends on screen.
    pub end: f32,
    /// A tab dragged: its terminal moves.
    pub drag: Option<CardId>,
    /// Where "+N" is, when shown.
    pub more: Option<Rect>,
    /// What a right click on a hidden tab or on "+N" opens the menu of: the tab's terminal, the
    /// shown one for "+N".
    pub menus: Vec<(CardId, egui::Response)>,
}

fn name_font() -> FontId {
    FontId::new(14.0, fonts::strong())
}

fn word_font(s: TermStatus) -> (FontId, egui::Color32) {
    // In its color when it calls for something, dim otherwise.
    match s {
        TermStatus::WaitingInput => (FontId::new(13.0, fonts::strong()), theme::WAITING),
        TermStatus::Exited(_) | TermStatus::Dead => (FontId::new(13.0, fonts::strong()), theme::FAILED),
        TermStatus::Idle | TermStatus::Running => (FontId::proportional(13.0), theme::TEXT_DIM),
    }
}

/// Draws the tabs of the terminal `id` shown in a tile (`tabs`: the tile's, itself among them) in
/// `title` up to `right`, and lets the hidden ones be clicked and dragged.
pub fn tabs_ui(ui: &mut Ui, world: &World, id: &str, tabs: &[CardId], title: Rect, right: f32, events: &mut Vec<Event>) -> TabsOut {
    let painter = ui.painter().with_clip_rect(title.with_max_x(right.max(title.min.x)));
    let cards: Vec<_> = tabs.iter().filter_map(|t| world.card(t)).collect();
    let active = cards.iter().position(|c| c.id == id).unwrap_or(0);
    let names: Vec<String> = cards.iter().map(|c| if c.id == id { c.title() } else { world.told_apart(c) }).collect();
    let wants: Vec<TabWant> = cards
        .iter()
        .zip(&names)
        .map(|(c, name)| {
            let word = c.status().zip(c.status_word()).map_or(0.0, |(s, word)| widgets::text_width(ui, word, &word_font(s).0).ceil());
            TabWant { name: widgets::text_width(ui, name, &name_font()).ceil(), word }
        })
        .collect();
    let start = title.min.x + LEFT;
    let s = strip(right - start, active, &wants);
    let y = title.center().y;
    let mut out = TabsOut { end: start + s.end, drag: None, more: None, menus: Vec::new() };
    let several = cards.len() > 1;
    let eid = Id::unique(("card", id));
    for (i, (card, fit)) in cards.iter().zip(&s.tabs).enumerate() {
        let Some(fit) = fit else { continue };
        let x0 = start + fit.x;
        let shown = i == active;
        status_mark(&painter, pos2(x0 + 8.0, y), if shown { 9.0 } else { 8.0 }, card.status());
        let color = if shown { theme::TEXT } else { theme::TEXT_DIM };
        let galley = widgets::line(ui, &names[i], name_font(), color, fit.name + 1.0);
        let mut end = x0 + MARK + galley.size().x;
        painter.galley(pos2(x0 + MARK, y - galley.size().y / 2.0), galley, color);
        if fit.word
            && let Some((st, word)) = card.status().zip(card.status_word())
        {
            let (font, color) = word_font(st);
            end = painter.text(pos2(end + WORD_GAP, y), Align2::LEFT_CENTER, word, font, color).max.x;
        }
        if several && shown {
            let line = Rect::from_min_max(pos2(x0, title.max.y - 2.0), pos2(end + END, title.max.y));
            painter.rect_filled(line, CornerRadius::ZERO, theme::FOCUS);
        }
        if !shown {
            // Clipped to the title bar, and short of the close button and of what is on the right.
            let hit = Rect::from_min_max(pos2(x0, title.min.y), pos2((end + END).min(right), title.max.y));
            if hit.is_positive() {
                let resp = ui.interact(hit, eid.with(("tab", &card.id)), Sense::click_and_drag()).on_hover_text(t().show_tab_hint);
                let a11y = (t().tab_a11y)(&names[i]);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tab, true, &a11y));
                if resp.clicked() {
                    events.push(Event::GoToCard(card.id.clone()));
                }
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    out.drag = Some(card.id.clone());
                }
                out.menus.push((card.id.clone(), resp));
            }
        }
    }
    if let Some(at) = s.more {
        let rect = Rect::from_min_size(pos2(start + at, y - 10.0), vec2(MORE_W, 20.0)).intersect(title.with_max_x(right));
        let hidden: Vec<usize> = (0..cards.len()).filter(|i| s.tabs[*i].is_none()).collect();
        out.more = Some(rect);
        let resp = ui.interact(rect, eid.with("more-tabs"), Sense::click());
        let a11y = cards.get(active).map(|c| (t().more_tabs_a11y)(&world.told_apart(c), hidden.len())).unwrap_or_default();
        let resp = widgets::named(resp, &a11y);
        let fill = if resp.hovered() { theme::SURFACE_HI } else { theme::BG };
        painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
        painter.text(rect.center(), Align2::CENTER_CENTER, format!("+{}", hidden.len()), FontId::proportional(12.0), theme::TEXT);
        out.menus.push((id.to_string(), resp.clone()));
        widgets::menu(&resp, 220.0, false, |ui| {
            for &i in &hidden {
                if widgets::menu_row(ui, None, &(t().tab_a11y)(&names[i])).clicked() {
                    events.push(Event::GoToCard(cards[i].id.clone()));
                    ui.close();
                }
            }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn want(name: f32, word: f32) -> TabWant {
        TabWant { name, word }
    }

    fn fits(s: &Strip) -> Vec<Option<(f32, bool)>> {
        s.tabs.iter().map(|t| t.map(|t| (t.name, t.word))).collect()
    }

    #[test]
    fn tabs_go_left_to_right_in_their_order_whichever_is_shown() {
        let w = [want(50.0, 30.0), want(60.0, 30.0), want(40.0, 0.0)];
        let s = strip(1000.0, 1, &w);
        assert_eq!(fits(&s), [Some((50.0, true)), Some((60.0, true)), Some((40.0, false))]);
        let x: Vec<f32> = s.tabs.iter().map(|t| t.unwrap().x).collect();
        assert_eq!(x, [0.0, MARK + 50.0 + WORD_GAP + 30.0 + TAB_GAP, 2.0 * MARK + 110.0 + 2.0 * (WORD_GAP + 30.0) + 2.0 * TAB_GAP]);
        assert_eq!(s.end, x[2] + MARK + 40.0 + END);
        assert_eq!(s.more, None);
    }

    #[test]
    fn words_go_first_the_hidden_tabs_ones_then_names_shrink_then_tabs_go_behind_more() {
        let w = [want(100.0, 30.0), want(100.0, 30.0), want(100.0, 30.0)];
        let full = strip(1000.0, 0, &w).end;
        let s = strip(full - 10.0, 0, &w);
        assert_eq!(fits(&s), [Some((100.0, true)), Some((100.0, true)), Some((100.0, false))], "the last hidden tab's word first");
        let s = strip(full - 60.0, 0, &w);
        assert_eq!(fits(&s), [Some((100.0, true)), Some((100.0, false)), Some((100.0, false))]);
        let s = strip(full - 100.0, 0, &w);
        assert_eq!(fits(&s), [Some((100.0, false)), Some((100.0, false)), Some((100.0, false))], "then the shown one's");
        let no_words = s.end;
        let s = strip(no_words - 30.0, 0, &w);
        assert_eq!(fits(&s), [Some((90.0, false)), Some((90.0, false)), Some((90.0, false))], "names shrink evenly");
        let s = strip(200.0, 2, &w);
        assert_eq!(s.tabs[2].map(|t| t.word), Some(false));
        assert!(s.tabs[2].is_some(), "the shown one never goes behind +N: {s:?}");
        assert!(s.tabs.iter().any(|t| t.is_none()) && s.more.is_some());
        assert!(s.end <= 200.0 + 0.01, "{s:?}");
        assert!(s.tabs.iter().flatten().all(|t| t.name >= NAME_MIN));
    }

    #[test]
    fn the_strip_always_fits_and_a_lone_tab_is_cut_to_the_room() {
        let w = [want(80.0, 40.0), want(120.0, 50.0), want(60.0, 0.0), want(90.0, 30.0)];
        for room in (60..900).step_by(7) {
            for active in 0..w.len() {
                let s = strip(room as f32, active, &w);
                assert!(s.end <= room as f32 + 0.01 || s.tabs.iter().flatten().count() == 1, "{room} {active}: {s:?}");
                assert!(s.tabs[active].is_some());
            }
        }
        let s = strip(70.0, 0, &[want(200.0, 40.0)]);
        assert_eq!(fits(&s), [Some((70.0 - MARK - END, false))]);
        assert_eq!(s.end, 70.0);
    }
}
