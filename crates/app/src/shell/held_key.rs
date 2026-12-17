//! A key held down while the keyboard moves to a terminal must not type there: the Escape that
//! closed a window, the Enter that chose a row. The system repeats the last key pressed, and the
//! events do not say so; what follows tells a repeat from typing, and lets through whatever is not
//! surely a repeat: a repeat that slips is better than a letter that is lost.

use std::time::{Duration, Instant};

use egui::{Event, Key};

use super::world::CardId;

/// Two repeats of a held key are never further apart, the first one included (systems wait a second
/// at most): past this, its release was lost, and this is a new press.
const REPEAT_WITHIN: Duration = Duration::from_millis(1200);

/// The last key pressed, while it is down.
struct Held {
    key: Key,
    physical: Option<Key>,
    /// The text its press typed.
    text: Option<String>,
    /// The terminal that got the press (`None`: the app did).
    to: Option<CardId>,
    /// Its press, or its last repeat.
    at: Instant,
}

impl Held {
    /// The same key of the keyboard. A key is named after what it types, which changes with the
    /// modifiers (`:` is released as `;` once Shift is up): its place tells, where known.
    fn is(&self, key: Key, physical: Option<Key>) -> bool {
        match (self.physical, physical) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.key == key,
            _ => false,
        }
    }

    /// `is`, or it cannot be told.
    fn may_be(&self, key: Key, physical: Option<Key>) -> bool {
        self.is(key, physical) || self.physical.is_some() != physical.is_some()
    }
}

/// One key at most: the system only repeats the last one pressed.
#[derive(Default)]
pub struct HeldKey(Option<Held>);

impl HeldKey {
    /// Goes through the input of a frame, on its way to the terminal `to` (`None`: to the app), and
    /// drops from what goes to a terminal the repeats of a key pressed elsewhere, each with its text.
    /// Dropped only when all of this holds: the same key as the last one pressed, no release of it
    /// nor loss of the window's focus since, less than `REPEAT_WITHIN` ago, its press gone elsewhere.
    pub fn drop_repeats(&mut self, events: &mut Vec<Event>, to: Option<&CardId>, now: Instant) {
        // The event just before: a press (`Some`), dropped or not. Its text comes right after it.
        let mut press: Option<bool> = None;
        events.retain(|ev| {
            let before = press.take();
            match ev {
                Event::Key { key, physical_key, pressed: true, .. } => {
                    let held = self.0.as_mut().filter(|h| h.is(*key, *physical_key) && now.saturating_duration_since(h.at) < REPEAT_WITHIN);
                    let dropped = match held {
                        Some(held) => {
                            held.at = now;
                            to.is_some() && held.to.as_ref() != to
                        }
                        None => {
                            self.0 = Some(Held { key: *key, physical: *physical_key, text: None, to: to.cloned(), at: now });
                            false
                        }
                    };
                    press = Some(dropped);
                    !dropped
                }
                Event::Key { key, physical_key, pressed: false, .. } => {
                    self.0.take_if(|h| h.may_be(*key, *physical_key));
                    true
                }
                Event::Text(text) => match (before, &mut self.0) {
                    (Some(true), Some(held)) => held.text.as_ref() != Some(text),
                    (Some(false), Some(held)) => {
                        held.text = Some(text.clone());
                        true
                    }
                    _ => true,
                },
                // Ctrl+C, X and V come as these, without their key: another key was pressed.
                Event::Copy | Event::Cut | Event::Paste(_) | Event::PasteImage(_) | Event::WindowFocused(_) => {
                    self.0 = None;
                    true
                }
                _ => true,
            }
        });
    }
}

#[cfg(test)]
mod tests {
    //! The events are those egui-winit makes (`on_keyboard_input`): the key is the logical one, else
    //! the physical one; its text follows its press, never with Ctrl; `repeat` is never set.
    use super::*;
    use egui::Modifiers;

    fn down(key: Key, physical: Key) -> Event {
        Event::Key { key, physical_key: Some(physical), pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    fn up(key: Key, physical: Key) -> Event {
        Event::Key { key, physical_key: Some(physical), pressed: false, repeat: false, modifiers: Modifiers::NONE }
    }

    fn text(t: &str) -> Event {
        Event::Text(t.into())
    }

    struct Keyboard {
        held: HeldKey,
        now: Instant,
    }

    impl Keyboard {
        fn new() -> Self {
            Self { held: HeldKey::default(), now: Instant::now() }
        }

        /// What is left of `events`, 30 ms after the ones before.
        fn send(&mut self, to: &str, events: &[Event]) -> Vec<Event> {
            self.later(30, to, events)
        }

        fn later(&mut self, ms: u64, to: &str, events: &[Event]) -> Vec<Event> {
            self.now += Duration::from_millis(ms);
            let mut events = events.to_vec();
            let to = Some(to.to_string()).filter(|to| !to.is_empty());
            self.held.drop_repeats(&mut events, to.as_ref(), self.now);
            events
        }

        #[track_caller]
        fn all_pass(&mut self, to: &str, events: &[Event]) {
            assert_eq!(self.send(to, events), events);
        }
    }

    #[test]
    fn shifted_symbols_are_typed_in_every_terminal_whichever_key_is_released_first() {
        let shift = |down: bool| Event::Key { key: Key::ShiftLeft, physical_key: Some(Key::ShiftLeft), pressed: down, repeat: false, modifiers: Modifiers::SHIFT };
        let symbols = [(Key::Colon, Key::Semicolon, ":"), (Key::Questionmark, Key::Slash, "?"), (Key::Pipe, Key::Backslash, "|"), (Key::Plus, Key::Equals, "+")];
        for (shifted, plain, typed) in symbols {
            let mut k = Keyboard::new();
            for to in ["a", "b", "", "c", "c", "a"] {
                k.all_pass(to, &[shift(true), down(shifted, plain), text(typed), shift(false), up(plain, plain)]);
                k.all_pass(to, &[shift(true), down(shifted, plain), text(typed), up(shifted, plain), shift(false)]);
            }
        }
    }

    #[test]
    fn azerty_digits_altgr_and_dead_keys_are_typed_in_every_terminal() {
        let mut k = Keyboard::new();
        for to in ["a", "b", "", "c"] {
            // Shift+& is 1, released as & (no logical key for it: the physical one, 1).
            k.all_pass(to, &[down(Key::Num1, Key::Num1), text("1")]);
            k.all_pass(to, &[up(Key::Num1, Key::Num1)]);
            // AltGr+0 is @, let go after AltGr: released as the key of "a" with a grave accent.
            k.all_pass(to, &[down(Key::Num0, Key::Num0), text("@"), up(Key::Num0, Key::Num0)]);
            k.all_pass(to, &[down(Key::OpenCurlyBracket, Key::Num4), text("{"), up(Key::Quote, Key::Num4)]);
            // The circumflex types nothing, then comes with its letter; a key egui does not know has
            // its text only.
            k.all_pass(to, &[down(Key::OpenBracket, Key::OpenBracket), up(Key::OpenBracket, Key::OpenBracket), down(Key::E, Key::E), text("\u{ea}"), up(Key::E, Key::E), text("\u{b2}")]);
        }
    }

    #[test]
    fn a_key_held_down_types_only_where_it_was_pressed() {
        for (key, typed) in [(Key::ArrowUp, None), (Key::Backspace, None), (Key::Enter, None), (Key::Escape, None), (Key::X, Some("x"))] {
            let press: Vec<Event> = [Some(down(key, key)), typed.map(text)].into_iter().flatten().collect();
            let mut k = Keyboard::new();
            k.all_pass("a", &press);
            assert_eq!(k.later(1000, "a", &press), press, "its repeats");
            // Another terminal is clicked meanwhile; back to the first one, it goes on.
            assert_eq!(k.send("b", &press), [], "{key:?}");
            k.all_pass("a", &press);
            assert_eq!(k.send("b", &press), []);
            // Pressed again on purpose.
            k.all_pass("b", &[up(key, key)]);
            k.all_pass("b", &press);
            k.all_pass("b", &press);
        }
    }

    #[test]
    fn only_the_text_of_the_dropped_key_goes_with_it() {
        let mut k = Keyboard::new();
        k.all_pass("a", &[down(Key::X, Key::X), text("x")]);
        let typed = [down(Key::X, Key::X), text("x"), text("\u{b2}"), down(Key::Y, Key::Y), text("y")];
        assert_eq!(k.send("b", &typed), [text("\u{b2}"), down(Key::Y, Key::Y), text("y")]);
        // Escape types nothing: a text right after it is another key's.
        let mut k = Keyboard::new();
        k.all_pass("", &[down(Key::Escape, Key::Escape)]);
        assert_eq!(k.send("b", &[down(Key::Escape, Key::Escape), text("\u{b2}")]), [text("\u{b2}")]);
    }

    #[test]
    fn fast_typing_with_overlapping_keys_is_never_lost() {
        let mut k = Keyboard::new();
        for to in ["a", "b", "", "a"] {
            // "lala", each key pressed before the one before is released, the first one held.
            k.all_pass(to, &[down(Key::L, Key::L), text("l"), down(Key::A, Key::A), text("a"), up(Key::L, Key::L)]);
            k.all_pass(to, &[down(Key::L, Key::L), text("l"), up(Key::A, Key::A), down(Key::A, Key::A), text("a")]);
            k.all_pass(to, &[up(Key::L, Key::L), up(Key::A, Key::A)]);
        }
        // Two keys held in turn: only the last one repeats, and the first one pressed again types.
        k.all_pass("a", &[down(Key::L, Key::L), text("l"), down(Key::A, Key::A), text("a")]);
        assert_eq!(k.send("b", &[down(Key::A, Key::A), text("a")]), []);
        k.all_pass("b", &[down(Key::L, Key::L), text("l")]);
        // The release of another key does not end it.
        k.all_pass("b", &[up(Key::A, Key::A)]);
        assert_eq!(k.send("a", &[down(Key::L, Key::L), text("l")]), []);
    }

    #[test]
    fn a_lost_release_loses_no_typing() {
        let a = [down(Key::A, Key::A), text("a")];
        // With the window's focus.
        let mut k = Keyboard::new();
        k.all_pass("a", &a);
        k.all_pass("a", &[Event::WindowFocused(false), Event::WindowFocused(true)]);
        k.all_pass("b", &a);
        // For any other reason: no repeat comes that late.
        let mut k = Keyboard::new();
        k.all_pass("a", &a);
        assert_eq!(k.later(1300, "b", &a), a);
        // Behind a Ctrl+C, whose key is not told.
        let mut k = Keyboard::new();
        k.all_pass("a", &a);
        k.all_pass("a", &[Event::Copy]);
        k.all_pass("b", &a);
        // Released as a key whose place is not known.
        let mut k = Keyboard::new();
        k.all_pass("a", &a);
        k.all_pass("a", &[Event::Key { key: Key::Q, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }]);
        k.all_pass("b", &a);
    }

    #[test]
    fn without_places_names_tell() {
        let key = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        let mut k = Keyboard::new();
        k.all_pass("", &[key(true)]);
        assert_eq!(k.send("b", &[key(true)]), []);
        k.all_pass("b", &[key(false), key(true)]);
    }
}
