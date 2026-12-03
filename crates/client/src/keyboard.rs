//! On-screen keyboard model (H4, Section 6 owns this module).
//!
//! The keyboard panel occupies the same region below/over the screen as
//! the settings panel. Rows of keys are hit-tested in panel-local metres;
//! activation yields a `KeyAction` the client turns into host key events:
//! typed text (Unicode), a virtual-key tap, a shortcut chord, or a
//! modifier toggle. Sticky modifiers are tracked here so shortcuts like
//! Ctrl+C work from the controllers alone.

/// What one key press should do on the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Type this text (Unicode injection).
    Text(String),
    /// Tap a virtual-key code.
    Tap(u8),
    /// Press a shortcut chord (virtual-key codes, released in reverse).
    Chord(Vec<u8>),
    /// Close the keyboard panel.
    Close,
    None,
}

pub const VK_TAB: u8 = 0x09;
pub const VK_RETURN: u8 = 0x0D;
pub const VK_ESCAPE: u8 = 0x1B;
pub const VK_SPACE: u8 = 0x20;
pub const VK_DELETE: u8 = 0x2E;
pub const VK_LEFT: u8 = 0x25;
pub const VK_UP: u8 = 0x26;
pub const VK_RIGHT: u8 = 0x27;
pub const VK_DOWN: u8 = 0x28;
pub const VK_CONTROL: u8 = 0x11;
pub const VK_MENU_ALT: u8 = 0x12;
pub const VK_SHIFT: u8 = 0x10;
pub const VK_LWIN: u8 = 0x5B;
pub const VK_C: u8 = 0x43;
pub const VK_V: u8 = 0x56;
pub const VK_X: u8 = 0x58;
pub const VK_Z: u8 = 0x5A;

/// Key rows, top to bottom. Each row is a list of key labels; the actual
/// keys are produced by `key_for` so hit indices map to actions.
pub const ROWS: [&str; 5] = [
    "1234567890",
    "QWERTYUIOP",
    "ASDFGHJKL",
    "ZXCVBNM",
    ".,-_/ ",
];

/// Shortcut row labels shown above the letter rows.
pub const SHORTCUTS: [&str; 8] = ["Esc", "Tab", "Win", "AltTab", "Copy", "Paste", "Cut", "Undo"];

#[derive(Clone, Debug, Default)]
pub struct Keyboard {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Keyboard {
    /// Action for the shortcut-row cell at `index`.
    pub fn shortcut_action(&mut self, index: usize) -> KeyAction {
        match SHORTCUTS.get(index) {
            Some(&"Esc") => KeyAction::Tap(VK_ESCAPE),
            Some(&"Tab") => KeyAction::Tap(VK_TAB),
            Some(&"Win") => KeyAction::Tap(VK_LWIN),
            Some(&"AltTab") => KeyAction::Chord(vec![VK_MENU_ALT, VK_TAB]),
            Some(&"Copy") => KeyAction::Chord(vec![VK_CONTROL, VK_C]),
            Some(&"Paste") => KeyAction::Chord(vec![VK_CONTROL, VK_V]),
            Some(&"Cut") => KeyAction::Chord(vec![VK_CONTROL, VK_X]),
            Some(&"Undo") => KeyAction::Chord(vec![VK_CONTROL, VK_Z]),
            _ => KeyAction::None,
        }
    }

    /// Action for a letter-row cell. Returns a chord when sticky Ctrl/Alt
    /// is armed, otherwise typed text.
    pub fn cell_action(&mut self, row: usize, col: usize) -> KeyAction {
        let Some(row_text) = ROWS.get(row) else {
            // Bottom control row: Space, Enter, Delete, Close.
            return match col {
                0 => KeyAction::Tap(VK_SPACE),
                1 => KeyAction::Tap(VK_RETURN),
                2 => KeyAction::Tap(VK_DELETE),
                _ => KeyAction::Close,
            };
        };
        let Some(ch) = row_text.chars().nth(col) else {
            return KeyAction::None;
        };
        if self.ctrl || self.alt {
            let mut vks = Vec::new();
            if self.ctrl {
                vks.push(VK_CONTROL);
            }
            if self.alt {
                vks.push(VK_MENU_ALT);
            }
            // Letters map to their virtual-key codes directly.
            let vk = if ch.is_ascii_alphabetic() {
                ch.to_ascii_uppercase() as u8
            } else if ch.is_ascii_digit() {
                ch as u8
            } else {
                0
            };
            if vk != 0 {
                vks.push(vk);
                self.ctrl = false;
                self.alt = false;
                return KeyAction::Chord(vks);
            }
        }
        let text = if self.shift && ch.is_ascii_alphabetic() {
            ch.to_ascii_uppercase().to_string()
        } else if ch.is_ascii_alphabetic() {
            ch.to_ascii_lowercase().to_string()
        } else {
            ch.to_string()
        };
        if self.shift {
            self.shift = false;
        }
        KeyAction::Text(text)
    }

    pub fn toggle_shift(&mut self) {
        self.shift = !self.shift;
    }
    pub fn toggle_ctrl(&mut self) {
        self.ctrl = !self.ctrl;
    }
    pub fn toggle_alt(&mut self) {
        self.alt = !self.alt;
    }
}

/// Hit-test the keyboard region in panel-local coordinates. The keyboard
/// occupies the settings-panel region (top area). Returns
/// ("shortcut", index), ("cell", row * 16 + col), ("control", col) for the
/// bottom control row, or ("modifier", 0=Shift, 1=Ctrl, 2=Alt).
pub fn hit(local_x: f32, local_y: f32, panel_w: f32, panel_h: f32) -> Option<(&'static str, usize)> {
    // Region mirrors the settings panel: top 0.70 m of the panel.
    let top = panel_h.abs() * 0.5 - 0.05;
    let bottom = top - 0.70;
    if local_x < -panel_w.abs() * 0.5 || local_x > panel_w.abs() * 0.5 || local_y < bottom || local_y > top {
        return None;
    }
    let frac_y = (top - local_y) / 0.70; // 0 at top
    let frac_x = (local_x + panel_w.abs() * 0.5) / panel_w.abs().max(0.01);
    // Layout: shortcut row (1), letter rows (5), modifier row (1), control row (1) = 8 bands.
    let band = (frac_y * 8.0).floor() as usize;
    match band {
        0 => Some(("shortcut", (frac_x * SHORTCUTS.len() as f32).floor() as usize)),
        1..=5 => {
            let row = band - 1;
            let count = ROWS[row].chars().count().max(1);
            Some(("cell", row * 16 + (frac_x * count as f32).floor() as usize))
        }
        6 => Some(("modifier", (frac_x * 3.0).floor() as usize)),
        _ => Some(("control", (frac_x * 4.0).floor() as usize)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_type_lowercase_and_shift_uppercases_once() {
        let mut kb = Keyboard::default();
        assert_eq!(kb.cell_action(1, 0), KeyAction::Text("q".into()));
        kb.toggle_shift();
        assert_eq!(kb.cell_action(1, 0), KeyAction::Text("Q".into()));
        assert!(!kb.shift);
    }

    #[test]
    fn sticky_ctrl_makes_chords() {
        let mut kb = Keyboard::default();
        kb.toggle_ctrl();
        // Row 2 (ASDFGHJKL): index of C is not here; use row 3 ZXCVBNM col 2 = C.
        assert_eq!(kb.cell_action(3, 2), KeyAction::Chord(vec![VK_CONTROL, VK_C]));
        assert!(!kb.ctrl);
    }

    #[test]
    fn shortcut_row_actions() {
        let mut kb = Keyboard::default();
        assert_eq!(kb.shortcut_action(0), KeyAction::Tap(VK_ESCAPE));
        assert_eq!(kb.shortcut_action(4), KeyAction::Chord(vec![VK_CONTROL, VK_C]));
        assert_eq!(kb.shortcut_action(3), KeyAction::Chord(vec![VK_MENU_ALT, VK_TAB]));
    }

    #[test]
    fn hit_testing_bands() {
        // Panel 2.4 x 1.0 m: top region y in [-0.25, 0.45].
        let hit = hit(0.0, 0.44, 2.4, 1.0).unwrap();
        assert_eq!(hit.0, "shortcut");
        let cell = hit(-1.1, 0.2, 2.4, 1.0).unwrap();
        assert_eq!(cell.0, "cell");
        assert!(hit(0.0, -0.4, 2.4, 1.0).is_none());
    }
}
