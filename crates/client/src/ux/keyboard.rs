//! Raster of the headset keyboard (`kblayout`) in its atlas region.

use super::kblayout::{self, is_letter, Key, Kind, Target, CLOSE_DP, HEIGHT_DP, PAD_DP, ROWS, TOP_DP, WIDTH_DP};
use super::kbstate::{KeyboardState, Latch};
use super::m3::{self, Rgb};
use super::paint::Painter;

/// What the keyboard texture shows: state, and each hand's laser and trigger.
#[derive(Clone, Copy, Debug, Default, PartialEq, Hash)]
pub struct KeyboardView {
    pub state: KeyboardState,
    pub hover: [Option<Target>; 2],
    pub pressed: [Option<Target>; 2],
}

impl KeyboardView {
    fn hovered(&self, t: Target) -> bool {
        self.hover.contains(&Some(t))
    }

    fn pressed(&self, t: Target) -> bool {
        self.pressed.contains(&Some(t))
    }
}

const KEY_RADIUS: f32 = m3::SHAPE_S;
const RING_DP: f32 = 2.0;

/// Fill and content for a key at rest, and whether it shows the on dot.
fn colors(key: &Key, state: &KeyboardState, pal: m3::Palette) -> (Rgb, Rgb, bool) {
    let latch = match key.kind {
        Kind::Mod(m) => Some(if state.held(m) { Latch::Once } else { state.latch(m) }),
        Kind::Fn => Some(state.fn_latch),
        Kind::Caps => Some(if state.caps { Latch::Locked } else { Latch::Off }),
        Kind::Vk(_) => None,
    };
    match (latch, key.kind) {
        (Some(Latch::Locked), _) => (pal.primary, pal.on_primary, true),
        (Some(Latch::Once), _) => (pal.primary_container, pal.on_primary_container, false),
        (Some(Latch::Off), _) => (pal.secondary_container, pal.on_secondary_container, false),
        (None, Kind::Vk(0x0D)) => (pal.primary, pal.on_primary, false),
        (None, _) if key.units > 1.0 && key.label != "Space" => (pal.secondary_container, pal.on_secondary_container, false),
        (None, _) => (pal.surface_container_highest, pal.on_surface, false),
    }
}

fn arrow(p: &mut Painter, cx: f32, cy: f32, label: &str, rgb: Rgb) -> bool {
    let s = 7.0;
    let (a, b, c) = match label {
        "Up" => ((cx, cy - s), (cx - s, cy + s * 0.6), (cx + s, cy + s * 0.6)),
        "Down" => ((cx, cy + s), (cx - s, cy - s * 0.6), (cx + s, cy - s * 0.6)),
        "Left" => ((cx - s, cy), (cx + s * 0.6, cy - s), (cx + s * 0.6, cy + s)),
        "Right" => ((cx + s, cy), (cx - s * 0.6, cy - s), (cx - s * 0.6, cy + s)),
        _ => return false,
    };
    p.triangle(a, b, c, rgb);
    true
}

fn legend(p: &mut Painter, key: &Key, state: &KeyboardState, face: (f32, f32, f32, f32), content: Rgb) {
    let pal = p.palette;
    let (x, y, w, h) = face;
    let (cx, cy) = (x + w * 0.5, y + h * 0.5);
    let text = state.legend(key);
    if key.label == "Space" {
        return;
    }
    if text == key.label && arrow(p, cx, cy, text, content) {
        return;
    }
    if is_letter(key) {
        let shown = if state.upper() { text.to_string() } else { text.to_ascii_lowercase() };
        p.text_center(cx, cy, m3::TITLE_LARGE, &shown, content);
        return;
    }
    let other = match key.shifted {
        Some(shifted) if !state.fn_active() => Some(if text == shifted { key.label } else { shifted }),
        _ => None,
    };
    let single = text.chars().count() == 1;
    p.text_center(cx, cy + if other.is_some() { 4.0 } else { 0.0 }, if single { m3::TITLE_LARGE } else { m3::LABEL_LARGE }, text, content);
    if let Some(other) = other {
        p.text_mid(x + 7.0, y + 12.0, m3::LABEL_MEDIUM, other, m3::mix(content, pal.surface, 0.35));
    }
}

fn close_button(p: &mut Painter, view: &KeyboardView) {
    let pal = p.palette;
    let (x, y, w, h) = kblayout::close_rect();
    let (cx, cy, r) = (x + w * 0.5, y + h * 0.5, w * 0.5);
    let layer = match (view.hovered(Target::Close), view.pressed(Target::Close)) {
        (true, true) => m3::PRESSED,
        (true, false) => m3::HOVER,
        _ => 0.0,
    };
    if layer > 0.0 {
        p.circle(cx, cy, r - 4.0, m3::mix(pal.surface_container, pal.on_surface, layer));
    }
    let s = 7.0;
    p.polyline(&[(cx - s, cy - s), (cx + s, cy + s)], 2.0, pal.on_surface_variant);
    p.polyline(&[(cx + s, cy - s), (cx - s, cy + s)], 2.0, pal.on_surface_variant);
}

pub fn render(p: &mut Painter, view: &KeyboardView) {
    let pal = p.palette;
    p.round_rect(0.0, 0.0, WIDTH_DP, HEIGHT_DP, m3::SHAPE_XL, pal.surface_container, 1.0);
    p.text_mid(PAD_DP + 8.0, TOP_DP * 0.5, m3::TITLE_MEDIUM, "Keyboard", pal.on_surface);
    let hint = if view.state.fn_active() { "Fn: F1 to F12, Home, End, Page Up, Page Down" } else { "Tap Shift, Ctrl, Alt, or Win once for one key, twice to keep it" };
    p.text_right(WIDTH_DP - PAD_DP - CLOSE_DP - 12.0, TOP_DP * 0.5, m3::BODY_MEDIUM, hint, pal.on_surface_variant);
    close_button(p, view);
    for (row, keys) in ROWS.iter().enumerate() {
        for (col, key) in keys.iter().enumerate() {
            let target = Target::Key { row, col };
            let (fill, content, dot) = colors(key, &view.state, pal);
            let pressed = view.pressed(target);
            let hovered = view.hovered(target);
            let layer = if pressed { m3::PRESSED } else if hovered { m3::HOVER } else { 0.0 };
            let (mut x, mut y, mut w, mut h) = kblayout::face(row, col);
            if pressed {
                (x, y, w, h) = (x + 1.0, y + 1.0, w - 2.0, h - 2.0);
            }
            p.round_rect(x, y, w, h, KEY_RADIUS, m3::mix(fill, content, layer), 1.0);
            if hovered {
                let o = RING_DP * 1.25;
                p.outline(x - o, y - o, w + o * 2.0, h + o * 2.0, KEY_RADIUS + o, RING_DP, pal.primary);
            }
            if dot {
                p.circle(x + w - 8.0, y + 8.0, 3.0, content);
            }
            legend(p, key, &view.state, (x, y, w, h), content);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::canvas::Canvas;
    use super::super::kblayout::face;
    use super::super::paint::Region;

    fn draw(view: &KeyboardView) -> (Vec<u8>, Region) {
        let rw = (WIDTH_DP * m3::PX_PER_DP).round() as i32;
        let rh = (HEIGHT_DP * m3::PX_PER_DP).round() as i32;
        let r = Region { x: 0, y: 0, w: rw, h: rh };
        let (w, h) = (r.w as usize, r.h as usize);
        let mut px = vec![0u8; w * h * 4];
        let mut canvas = Canvas::new(&mut px, w, h);
        render(&mut Painter::new(&mut canvas, r, m3::PX_PER_DP), view);
        (px, r)
    }

    fn at(px: &[u8], r: Region, x: f32, y: f32) -> [u8; 3] {
        let (x, y) = ((x * m3::PX_PER_DP) as usize, (y * m3::PX_PER_DP) as usize);
        let o = (y * r.w as usize + x) * 4;
        [px[o], px[o + 1], px[o + 2]]
    }

    #[test]
    fn keys_show_rest_hover_pressed_and_latched_apart() {
        let shift = Target::Key { row: 3, col: 0 };
        let g = Target::Key { row: 2, col: 5 };
        let probe = |px: &[u8], r, t: Target| {
            let Target::Key { row, col } = t else { unreachable!() };
            let (x, y, _, _) = face(row, col);
            at(px, r, x + 4.0, y + 20.0)
        };
        let (rest, r) = draw(&KeyboardView::default());
        assert_eq!(probe(&rest, r, g), m3::SURFACE_CONTAINER_HIGHEST);
        assert_eq!(probe(&rest, r, shift), m3::SECONDARY_CONTAINER);
        let (hover, _) = draw(&KeyboardView { hover: [Some(g), None], ..Default::default() });
        assert_eq!(probe(&hover, r, g), m3::mix(m3::SURFACE_CONTAINER_HIGHEST, m3::ON_SURFACE, m3::HOVER));
        let (pressed, _) = draw(&KeyboardView { hover: [Some(g), None], pressed: [Some(g), None], ..Default::default() });
        assert_eq!(probe(&pressed, r, g), m3::mix(m3::SURFACE_CONTAINER_HIGHEST, m3::ON_SURFACE, m3::PRESSED));
        let mut state = KeyboardState::default();
        let key = shift.key().unwrap();
        state.press(key);
        state.release(key);
        let (latched, _) = draw(&KeyboardView { state, ..Default::default() });
        assert_eq!(probe(&latched, r, shift), m3::PRIMARY_CONTAINER, "a tapped Shift waits for the next key");
    }
}
