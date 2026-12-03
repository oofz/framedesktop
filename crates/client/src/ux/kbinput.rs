//! Laser input on the headset keyboard, per hand. A trigger press on a key
//! captures that hand until release: the laser can drift off the key (or
//! onto the desktop) without clicking anything, and repeating keys repeat
//! only while the laser stays on them. Either hand can hold a modifier
//! while the other types.

use super::kblayout::Target;
use super::kbstate::{KeyboardState, Repeat};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KbEvent {
    /// Tap these virtual keys as one chord.
    Send(Vec<u8>),
    Close,
    /// A key went down under this hand: haptic tick.
    Tick(usize),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyboardInput {
    pub state: KeyboardState,
    /// Target under each hand's laser.
    pub hover: [Option<Target>; 2],
    /// Target each hand's trigger went down on.
    pub captured: [Option<Target>; 2],
    repeat: [Repeat; 2],
}

impl KeyboardInput {
    pub fn capturing(&self, hand: usize) -> bool {
        self.captured[hand].is_some()
    }

    /// One frame: each hand's target and trigger, the triggers last frame,
    /// and seconds since start.
    pub fn update(&mut self, targets: [Option<Target>; 2], trigger: [bool; 2], was: [bool; 2], now: f32) -> Vec<KbEvent> {
        let mut events = Vec::new();
        self.hover = targets;
        for hand in 0..2 {
            if let Some(held) = self.captured[hand] {
                if !trigger[hand] {
                    if let Some(key) = held.key() {
                        self.state.release(key);
                    }
                    self.captured[hand] = None;
                    self.repeat[hand].stop();
                    continue;
                }
                let on_key = targets[hand] == Some(held);
                let due = if on_key { self.repeat[hand].due(now) } else { 0 };
                if !on_key {
                    self.repeat[hand].stop();
                }
                for _ in 0..due {
                    if let Some(chord) = held.key().and_then(|key| self.state.press(key)) {
                        events.push(KbEvent::Send(chord));
                    }
                }
                continue;
            }
            let Some(target) = targets[hand] else { continue };
            if !(trigger[hand] && !was[hand]) {
                continue;
            }
            events.push(KbEvent::Tick(hand));
            match target {
                Target::Close => events.push(KbEvent::Close),
                Target::Key { .. } => {
                    let key = target.key().expect("layout key");
                    self.captured[hand] = Some(target);
                    if let Some(chord) = self.state.press(key) {
                        events.push(KbEvent::Send(chord));
                    }
                    if key.repeats {
                        self.repeat[hand].start(now);
                    }
                }
            }
        }
        events
    }

    /// The keyboard closed: nothing stays captured or latched.
    pub fn reset(&mut self) {
        let caps = self.state.caps;
        *self = Self::default();
        self.state.caps = caps;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::kblayout::{Mod, ROWS};

    fn at(label: &str) -> Option<Target> {
        for (row, keys) in ROWS.iter().enumerate() {
            if let Some(col) = keys.iter().position(|k| k.label == label) {
                return Some(Target::Key { row, col });
            }
        }
        None
    }

    #[test]
    fn a_press_sends_once_and_captures_until_release() {
        let mut kb = KeyboardInput::default();
        let e = kb.update([None, at("A")], [false, true], [false, false], 0.0);
        assert_eq!(e, vec![KbEvent::Tick(1), KbEvent::Send(vec![0x41])]);
        assert!(kb.capturing(1));
        let e = kb.update([None, None], [false, true], [false, true], 0.1);
        assert!(e.is_empty(), "laser left the key with the trigger held: nothing else is pressed");
        assert!(kb.capturing(1), "the desktop under the laser gets no click while captured");
        kb.update([None, None], [false, false], [false, true], 0.2);
        assert!(!kb.capturing(1));
    }

    #[test]
    fn backspace_repeats_only_while_held_on_it() {
        let mut kb = KeyboardInput::default();
        let back = at("Backspace");
        kb.update([back, None], [true, false], [false, false], 0.0);
        let e = kb.update([back, None], [true, false], [true, false], 0.6);
        assert!(e.len() >= 3, "{e:?}");
        assert!(e.iter().all(|ev| *ev == KbEvent::Send(vec![0x08])));
        let e = kb.update([at("A"), None], [true, false], [true, false], 1.0);
        assert!(e.is_empty(), "off the key: no repeats, no new press");
        let mut kb = KeyboardInput::default();
        kb.update([at("A"), None], [true, false], [false, false], 0.0);
        assert!(kb.update([at("A"), None], [true, false], [true, false], 2.0).is_empty(), "letters do not repeat");
    }

    #[test]
    fn one_hand_holds_shift_while_the_other_types() {
        let mut kb = KeyboardInput::default();
        kb.update([at("Shift"), None], [true, false], [false, false], 0.0);
        let e = kb.update([at("Shift"), at("H")], [true, true], [true, false], 0.1);
        assert_eq!(e, vec![KbEvent::Tick(1), KbEvent::Send(vec![0x10, 0x48])]);
        kb.update([at("Shift"), at("H")], [false, false], [true, true], 0.2);
        assert!(!kb.state.active(Mod::Shift), "a used hold clears on release");
    }

    #[test]
    fn close_closes_and_reset_drops_latches_but_keeps_caps() {
        let mut kb = KeyboardInput::default();
        let e = kb.update([Some(Target::Close), None], [true, false], [false, false], 0.0);
        assert_eq!(e, vec![KbEvent::Tick(0), KbEvent::Close]);
        kb.update([at("Caps"), None], [true, false], [false, false], 0.1);
        kb.update([at("Caps"), None], [false, false], [true, false], 0.2);
        kb.update([at("Ctrl"), None], [true, false], [false, false], 0.3);
        kb.update([at("Ctrl"), None], [false, false], [true, false], 0.4);
        assert!(kb.state.active(Mod::Ctrl) && kb.state.caps);
        kb.reset();
        assert!(!kb.state.active(Mod::Ctrl) && kb.state.caps);
    }
}
