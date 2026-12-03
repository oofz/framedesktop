//! US ANSI keyboard in key units (1u = one alphanumeric key). Five rows
//! of 15u: the number row carries Esc and Backspace, the arrows sit under
//! a shortened right Shift, and an Fn layer adds F1 to F12, Delete, the
//! backtick, and Home, End, Page Up, Page Down on the arrows. One layout
//! serves the raster and the ray hit test.

/// Modifiers, in the order a chord presses them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mod {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Mod {
    pub const ALL: [Mod; 4] = [Mod::Ctrl, Mod::Alt, Mod::Shift, Mod::Win];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn vk(self) -> u8 {
        match self {
            Mod::Ctrl => 0x11,
            Mod::Alt => 0x12,
            Mod::Shift => 0x10,
            Mod::Win => 0x5B,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A Windows virtual key.
    Vk(u8),
    Mod(Mod),
    Caps,
    Fn,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub label: &'static str,
    /// Legend with Shift, for the number row and punctuation.
    pub shifted: Option<&'static str>,
    pub kind: Kind,
    /// Legend and virtual key with Fn.
    pub fn_layer: Option<(&'static str, u8)>,
    /// Width in units.
    pub units: f32,
    /// Repeats while the trigger is held.
    pub repeats: bool,
}

const fn key(label: &'static str, vk: u8) -> Key {
    Key { label, shifted: None, kind: Kind::Vk(vk), fn_layer: None, units: 1.0, repeats: false }
}

const fn sym(label: &'static str, shifted: &'static str, vk: u8) -> Key {
    Key { shifted: Some(shifted), ..key(label, vk) }
}

const fn wide(label: &'static str, kind: Kind, units: f32) -> Key {
    Key { label, shifted: None, kind, fn_layer: None, units, repeats: false }
}

const fn with_fn(k: Key, label: &'static str, vk: u8) -> Key {
    Key { fn_layer: Some((label, vk)), ..k }
}

const fn repeating(k: Key) -> Key {
    Key { repeats: true, ..k }
}

pub const ROW_UNITS: f32 = 15.0;

const NUMBER_ROW: [Key; 14] = [
    with_fn(key("Esc", 0x1B), "`", 0xC0),
    with_fn(sym("1", "!", 0x31), "F1", 0x70),
    with_fn(sym("2", "@", 0x32), "F2", 0x71),
    with_fn(sym("3", "#", 0x33), "F3", 0x72),
    with_fn(sym("4", "$", 0x34), "F4", 0x73),
    with_fn(sym("5", "%", 0x35), "F5", 0x74),
    with_fn(sym("6", "^", 0x36), "F6", 0x75),
    with_fn(sym("7", "&", 0x37), "F7", 0x76),
    with_fn(sym("8", "*", 0x38), "F8", 0x77),
    with_fn(sym("9", "(", 0x39), "F9", 0x78),
    with_fn(sym("0", ")", 0x30), "F10", 0x79),
    with_fn(sym("-", "_", 0xBD), "F11", 0x7A),
    with_fn(sym("=", "+", 0xBB), "F12", 0x7B),
    repeating(with_fn(wide("Backspace", Kind::Vk(0x08), 2.0), "Del", 0x2E)),
];

const TOP_ROW: [Key; 14] = [
    wide("Tab", Kind::Vk(0x09), 1.5),
    key("Q", 0x51),
    key("W", 0x57),
    key("E", 0x45),
    key("R", 0x52),
    key("T", 0x54),
    key("Y", 0x59),
    key("U", 0x55),
    key("I", 0x49),
    key("O", 0x4F),
    key("P", 0x50),
    sym("[", "{", 0xDB),
    sym("]", "}", 0xDD),
    Key { shifted: Some("|"), ..wide("\\", Kind::Vk(0xDC), 1.5) },
];

const HOME_ROW: [Key; 13] = [
    wide("Caps", Kind::Caps, 1.75),
    key("A", 0x41),
    key("S", 0x53),
    key("D", 0x44),
    key("F", 0x46),
    key("G", 0x47),
    key("H", 0x48),
    key("J", 0x4A),
    key("K", 0x4B),
    key("L", 0x4C),
    sym(";", ":", 0xBA),
    sym("'", "\"", 0xDE),
    wide("Enter", Kind::Vk(0x0D), 2.25),
];

const SHIFT_ROW: [Key; 13] = [
    wide("Shift", Kind::Mod(Mod::Shift), 2.25),
    key("Z", 0x5A),
    key("X", 0x58),
    key("C", 0x43),
    key("V", 0x56),
    key("B", 0x42),
    key("N", 0x4E),
    key("M", 0x4D),
    sym(",", "<", 0xBC),
    sym(".", ">", 0xBE),
    sym("/", "?", 0xBF),
    wide("Shift", Kind::Mod(Mod::Shift), 1.75),
    repeating(with_fn(key("Up", 0x26), "PgUp", 0x21)),
];

const SPACE_ROW: [Key; 9] = [
    wide("Ctrl", Kind::Mod(Mod::Ctrl), 1.25),
    wide("Win", Kind::Mod(Mod::Win), 1.25),
    wide("Alt", Kind::Mod(Mod::Alt), 1.25),
    repeating(wide("Space", Kind::Vk(0x20), 6.25)),
    wide("Alt", Kind::Mod(Mod::Alt), 1.0),
    wide("Fn", Kind::Fn, 1.0),
    repeating(with_fn(key("Left", 0x25), "Home", 0x24)),
    repeating(with_fn(key("Down", 0x28), "PgDn", 0x22)),
    repeating(with_fn(key("Right", 0x27), "End", 0x23)),
];

pub const ROWS: [&[Key]; 5] = [&NUMBER_ROW, &TOP_ROW, &HOME_ROW, &SHIFT_ROW, &SPACE_ROW];

/// One key unit, dp. Above the 48 dp target with the gap taken off.
pub const UNIT_DP: f32 = 56.0;
pub const KEY_GAP_DP: f32 = 6.0;
pub const PAD_DP: f32 = 12.0;
/// The strip above the keys: title and the close button.
pub const TOP_DP: f32 = 52.0;
pub const CLOSE_DP: f32 = 48.0;

pub const WIDTH_DP: f32 = ROW_UNITS * UNIT_DP + PAD_DP * 2.0;
pub const HEIGHT_DP: f32 = TOP_DP + ROWS.len() as f32 * UNIT_DP + PAD_DP;

/// What a point on the keyboard selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Key { row: usize, col: usize },
    Close,
}

impl Target {
    pub fn key(self) -> Option<&'static Key> {
        match self {
            Target::Key { row, col } => ROWS.get(row).and_then(|keys| keys.get(col)),
            Target::Close => None,
        }
    }
}

/// Cell of a key in dp, gap included: x, y, width, height.
pub fn cell(row: usize, col: usize) -> (f32, f32, f32, f32) {
    let before: f32 = ROWS[row][..col].iter().map(|k| k.units).sum();
    (PAD_DP + before * UNIT_DP, TOP_DP + row as f32 * UNIT_DP, ROWS[row][col].units * UNIT_DP, UNIT_DP)
}

/// Visible key face inside its cell.
pub fn face(row: usize, col: usize) -> (f32, f32, f32, f32) {
    let (x, y, w, h) = cell(row, col);
    let half = KEY_GAP_DP * 0.5;
    (x + half, y + half, w - KEY_GAP_DP, h - KEY_GAP_DP)
}

/// Close button square, top right.
pub fn close_rect() -> (f32, f32, f32, f32) {
    (WIDTH_DP - PAD_DP - CLOSE_DP, (TOP_DP - CLOSE_DP) * 0.5, CLOSE_DP, CLOSE_DP)
}

/// Key or button at `(x, y)` dp from the keyboard's top left. Cells tile
/// each row, so the gaps between faces still select the nearer key.
pub fn target_at(x: f32, y: f32) -> Option<Target> {
    let (cx, cy, cw, ch) = close_rect();
    if x >= cx && x <= cx + cw && y >= cy && y <= cy + ch {
        return Some(Target::Close);
    }
    if !(PAD_DP..=WIDTH_DP - PAD_DP).contains(&x) || y < TOP_DP || y >= TOP_DP + ROWS.len() as f32 * UNIT_DP {
        return None;
    }
    let row = ((y - TOP_DP) / UNIT_DP) as usize;
    let mut left = PAD_DP;
    for (col, key) in ROWS[row].iter().enumerate() {
        left += key.units * UNIT_DP;
        if x < left || col + 1 == ROWS[row].len() {
            return Some(Target::Key { row, col });
        }
    }
    None
}

pub fn is_letter(key: &Key) -> bool {
    matches!(key.kind, Kind::Vk(vk) if vk.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_fifteen_units() {
        for (row, keys) in ROWS.iter().enumerate() {
            let units: f32 = keys.iter().map(|k| k.units).sum();
            assert!((units - ROW_UNITS).abs() < 1e-4, "row {row}: {units}u");
        }
    }

    #[test]
    fn widths_are_standard_keycap_sizes() {
        let standard = [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.75, 6.25];
        for keys in ROWS {
            for key in keys {
                assert!(standard.contains(&key.units), "{} is {}u", key.label, key.units);
            }
        }
        let find = |label: &str| ROWS.iter().flat_map(|r| r.iter()).find(|k| k.label == label).unwrap().units;
        assert_eq!(find("Space"), 6.25);
        assert_eq!(find("Tab"), 1.5);
        assert_eq!(find("Caps"), 1.75);
        assert_eq!(find("Enter"), 2.25);
        assert_eq!(find("Backspace"), 2.0);
        assert_eq!(find("Ctrl"), 1.25);
    }

    #[test]
    fn every_key_is_hit_at_its_centre_and_faces_do_not_overlap() {
        let mut faces = Vec::new();
        for (row, keys) in ROWS.iter().enumerate() {
            for col in 0..keys.len() {
                let (x, y, w, h) = cell(row, col);
                assert_eq!(target_at(x + w * 0.5, y + h * 0.5), Some(Target::Key { row, col }), "{}", keys[col].label);
                assert!(w - KEY_GAP_DP >= 48.0 && h - KEY_GAP_DP >= 48.0, "{} face is a 48 dp target", keys[col].label);
                faces.push(face(row, col));
            }
        }
        for (i, a) in faces.iter().enumerate() {
            for b in &faces[i + 1..] {
                let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn gaps_pick_a_neighbour_and_the_strip_holds_only_close() {
        let (x, y, w, _) = cell(1, 1);
        assert!(matches!(target_at(x + w + KEY_GAP_DP * 0.25, y + 10.0), Some(Target::Key { row: 1, .. })));
        let (cx, cy, cw, ch) = close_rect();
        assert_eq!(target_at(cx + cw * 0.5, cy + ch * 0.5), Some(Target::Close));
        assert_eq!(target_at(WIDTH_DP * 0.3, TOP_DP * 0.5), None, "the title is not a key");
        assert_eq!(target_at(WIDTH_DP * 0.5, HEIGHT_DP - 2.0), None);
        assert_eq!(target_at(-1.0, TOP_DP + 10.0), None);
    }

    #[test]
    fn modifiers_and_arrows_are_where_ansi_puts_them() {
        assert_eq!(ROWS[4][0].kind, Kind::Mod(Mod::Ctrl));
        assert_eq!(ROWS[3][0].kind, Kind::Mod(Mod::Shift));
        assert_eq!(ROWS[3].last().unwrap().kind, Kind::Vk(0x26));
        assert_eq!(ROWS[2][0].kind, Kind::Caps);
        assert!(ROWS[0].last().unwrap().repeats, "Backspace repeats");
        assert!(ROWS.iter().flat_map(|r| r.iter()).filter(|k| k.label.len() == 1 && k.label.as_bytes()[0].is_ascii_uppercase()).count() == 26);
    }
}
