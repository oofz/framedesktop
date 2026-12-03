//! Modifier, Caps, and Fn state of the headset keyboard, and the chord a
//! key press sends. Each press goes out as one chord (modifiers down, key
//! down, all up) on the reliable control channel, so nothing can stay held
//! on the PC if a packet or the headset goes away.

use super::kblayout::{is_letter, Key, Kind, Mod};

/// A tapped modifier: once for the next key, twice to keep it on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Latch {
    #[default]
    Off,
    Once,
    Locked,
}

impl Latch {
    fn tapped(self) -> Self {
        match self {
            Latch::Off => Latch::Once,
            Latch::Once => Latch::Locked,
            Latch::Locked => Latch::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyboardState {
    latch: [Latch; 4],
    /// A trigger is down on this modifier key: it applies to every key
    /// pressed meanwhile, and a release after that clears it.
    held: [bool; 4],
    used_while_held: [bool; 4],
    pub caps: bool,
    pub fn_latch: Latch,
    fn_held: bool,
    fn_used: bool,
}

impl KeyboardState {
    pub fn latch(&self, m: Mod) -> Latch {
        self.latch[m.index()]
    }

    pub fn held(&self, m: Mod) -> bool {
        self.held[m.index()]
    }

    pub fn active(&self, m: Mod) -> bool {
        self.held(m) || self.latch(m) != Latch::Off
    }

    pub fn fn_active(&self) -> bool {
        self.fn_held || self.fn_latch != Latch::Off
    }

    /// Letters print in capitals.
    pub fn upper(&self) -> bool {
        self.active(Mod::Shift) != self.caps
    }

    /// Legend for `key` as it would type now.
    pub fn legend(&self, key: &Key) -> &'static str {
        if let (true, Some((label, _))) = (self.fn_active(), key.fn_layer) {
            return label;
        }
        match key.shifted {
            Some(shifted) if self.active(Mod::Shift) => shifted,
            _ => key.label,
        }
    }

    /// Trigger down on `key`. Returns the virtual keys to tap, in order.
    pub fn press(&mut self, key: &Key) -> Option<Vec<u8>> {
        match key.kind {
            Kind::Mod(m) => {
                self.held[m.index()] = true;
                self.used_while_held[m.index()] = false;
                None
            }
            Kind::Fn => {
                self.fn_held = true;
                self.fn_used = false;
                None
            }
            Kind::Caps => {
                self.caps = !self.caps;
                None
            }
            Kind::Vk(vk) => Some(self.chord(key, vk)),
        }
    }

    /// Trigger up on `key`. A modifier that was not used while held was a
    /// tap and steps its latch; one that was used is done.
    pub fn release(&mut self, key: &Key) {
        match key.kind {
            Kind::Mod(m) => {
                let i = m.index();
                if !self.held[i] {
                    return;
                }
                self.held[i] = false;
                self.latch[i] = if self.used_while_held[i] { Latch::Off } else { self.latch[i].tapped() };
            }
            Kind::Fn => {
                if !self.fn_held {
                    return;
                }
                self.fn_held = false;
                self.fn_latch = if self.fn_used { Latch::Off } else { self.fn_latch.tapped() };
            }
            Kind::Caps | Kind::Vk(_) => {}
        }
    }

    fn chord(&mut self, key: &Key, vk: u8) -> Vec<u8> {
        let vk = match (self.fn_active(), key.fn_layer) {
            (true, Some((_, fn_vk))) => fn_vk,
            _ => vk,
        };
        let mut shift = self.active(Mod::Shift);
        let shortcut = self.active(Mod::Ctrl) || self.active(Mod::Alt) || self.active(Mod::Win);
        if self.caps && is_letter(key) && !shortcut {
            shift = !shift;
        }
        let mut vks: Vec<u8> = Mod::ALL
            .iter()
            .filter(|m| if **m == Mod::Shift { shift } else { self.active(**m) })
            .map(|m| m.vk())
            .collect();
        vks.push(vk);
        for i in 0..4 {
            if self.held[i] {
                self.used_while_held[i] = true;
            }
            if self.latch[i] == Latch::Once {
                self.latch[i] = Latch::Off;
            }
        }
        if self.fn_held {
            self.fn_used = true;
        }
        if self.fn_latch == Latch::Once {
            self.fn_latch = Latch::Off;
        }
        vks
    }
}

/// Repeat on hold, at the common desktop default: a pause, then a steady rate.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Repeat {
    next: Option<f32>,
}

pub const REPEAT_DELAY_S: f32 = 0.45;
pub const REPEAT_EVERY_S: f32 = 0.05;

impl Repeat {
    pub fn start(&mut self, now: f32) {
        self.next = Some(now + REPEAT_DELAY_S);
    }

    pub fn stop(&mut self) {
        self.next = None;
    }

    /// Number of repeats due at `now`.
    pub fn due(&mut self, now: f32) -> u32 {
        let Some(mut next) = self.next else { return 0 };
        let mut count = 0;
        while now >= next && count < 8 {
            count += 1;
            next += REPEAT_EVERY_S;
        }
        if now >= next {
            next = now + REPEAT_EVERY_S;
        }
        self.next = Some(next);
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::kblayout::ROWS;

    fn find(label: &str) -> &'static Key {
        ROWS.iter().flat_map(|r| r.iter()).find(|k| k.label == label).unwrap()
    }

    fn tap(state: &mut KeyboardState, label: &str) -> Option<Vec<u8>> {
        let key = find(label);
        let out = state.press(key);
        state.release(key);
        out
    }

    #[test]
    fn a_tapped_shift_applies_to_the_next_key_only() {
        let mut s = KeyboardState::default();
        assert_eq!(tap(&mut s, "Shift"), None);
        assert_eq!(s.latch(Mod::Shift), Latch::Once);
        assert!(s.upper());
        assert_eq!(s.legend(find("1")), "!");
        assert_eq!(tap(&mut s, "A"), Some(vec![0x10, 0x41]));
        assert_eq!(tap(&mut s, "B"), Some(vec![0x42]));
        assert!(!s.upper());
    }

    #[test]
    fn a_double_tap_locks_and_a_third_releases() {
        let mut s = KeyboardState::default();
        tap(&mut s, "Ctrl");
        tap(&mut s, "Ctrl");
        assert_eq!(s.latch(Mod::Ctrl), Latch::Locked);
        assert_eq!(tap(&mut s, "C"), Some(vec![0x11, 0x43]));
        assert_eq!(tap(&mut s, "V"), Some(vec![0x11, 0x56]));
        tap(&mut s, "Ctrl");
        assert_eq!(tap(&mut s, "V"), Some(vec![0x56]));
    }

    #[test]
    fn holding_a_modifier_chords_every_key_and_clears_on_release() {
        let mut s = KeyboardState::default();
        let alt = find("Alt");
        s.press(alt);
        assert!(s.active(Mod::Alt));
        assert_eq!(tap(&mut s, "Tab"), Some(vec![0x12, 0x09]));
        assert_eq!(tap(&mut s, "Tab"), Some(vec![0x12, 0x09]), "still held");
        s.release(alt);
        assert_eq!(s.latch(Mod::Alt), Latch::Off, "a used hold does not latch");
        assert_eq!(tap(&mut s, "Tab"), Some(vec![0x09]));
    }

    #[test]
    fn modifiers_go_down_in_a_fixed_order() {
        let mut s = KeyboardState::default();
        tap(&mut s, "Win");
        tap(&mut s, "Shift");
        tap(&mut s, "Ctrl");
        assert_eq!(tap(&mut s, "S"), Some(vec![0x11, 0x10, 0x5B, 0x53]));
    }

    #[test]
    fn caps_inverts_letters_but_not_symbols_or_shortcuts() {
        let mut s = KeyboardState::default();
        tap(&mut s, "Caps");
        assert!(s.caps && s.upper());
        assert_eq!(tap(&mut s, "Q"), Some(vec![0x10, 0x51]));
        assert_eq!(tap(&mut s, "1"), Some(vec![0x31]));
        tap(&mut s, "Shift");
        assert_eq!(tap(&mut s, "Q"), Some(vec![0x51]), "Shift with Caps types lower case");
        tap(&mut s, "Ctrl");
        assert_eq!(tap(&mut s, "C"), Some(vec![0x11, 0x43]), "Ctrl+C stays Ctrl+C with Caps");
    }

    #[test]
    fn fn_switches_layers_once() {
        let mut s = KeyboardState::default();
        tap(&mut s, "Fn");
        assert_eq!(s.legend(find("1")), "F1");
        assert_eq!(s.legend(find("Up")), "PgUp");
        assert_eq!(tap(&mut s, "4"), Some(vec![0x73]));
        assert_eq!(tap(&mut s, "4"), Some(vec![0x34]));
        tap(&mut s, "Fn");
        assert_eq!(tap(&mut s, "Backspace"), Some(vec![0x2E]), "Fn+Backspace is Delete");
    }

    #[test]
    fn repeat_waits_then_runs_at_a_steady_rate() {
        let mut r = Repeat::default();
        r.start(0.0);
        assert_eq!(r.due(0.2), 0);
        assert_eq!(r.due(0.46), 1);
        assert_eq!(r.due(0.47), 0);
        assert_eq!(r.due(0.61), 3);
        r.stop();
        assert_eq!(r.due(5.0), 0);
    }
}
