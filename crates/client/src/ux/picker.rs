//! First screens on the headset: the PC list, the pairing code with a 3x4
//! laser number pad, and the rejoin screen shown while the last PC is
//! reconnected.

use super::atlas::PICKER_DP;
use super::icons::{self, Icon};
use super::m3;
use super::paint::Painter;
use super::widgets;
use crate::grab::{plane_local, Screen, Vec3};

/// Picker phase that shows only the status line while rejoining the last PC.
pub const PICKER_AUTO_JOIN: u8 = 3;
pub const PICKER_ROWS: usize = 3;
pub const ROW_DP: f32 = 64.0;
pub const CODE_DIGITS: usize = 6;
pub const CELL_DP: (f32, f32) = (56.0, 68.0);
const CELL_GAP: f32 = 12.0;
const CELL_GROUP_GAP: f32 = 24.0;
const MARGIN: f32 = 24.0;
pub const ICON_DP: f32 = 56.0;
const TITLE_Y: f32 = 112.0;
const STATUS_Y: f32 = 142.0;
pub const LIST_TOP: f32 = 172.0;
pub const CELLS_TOP: f32 = 166.0;
/// Card height for the PC list, connecting, and auto-join phases.
pub const COMPACT_CARD_H: f32 = 440.0;
/// Top of the 3x4 number pad in phase 1, dp.
pub const NUMPAD_TOP: f32 = 252.0;
pub const PAD_COLS: usize = 3;
pub const PAD_ROWS: usize = 4;
pub const PAD_KEY_W: f32 = 128.0;
pub const PAD_KEY_H: f32 = 64.0;
pub const PAD_GAP: f32 = 12.0;

pub const ROW_REST: m3::Rgb = m3::SURFACE_CONTAINER_HIGH;

/// One button on the 3x4 pairing number pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PadKey {
    Digit(u8),
    Back,
    Backspace,
}

/// Interactive target under a controller laser on the picker card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickerTarget {
    Host(usize),
    Pad(PadKey),
}

pub const PAD_GRID: [[PadKey; PAD_COLS]; PAD_ROWS] = [
    [PadKey::Digit(1), PadKey::Digit(2), PadKey::Digit(3)],
    [PadKey::Digit(4), PadKey::Digit(5), PadKey::Digit(6)],
    [PadKey::Digit(7), PadKey::Digit(8), PadKey::Digit(9)],
    [PadKey::Back, PadKey::Digit(0), PadKey::Backspace],
];

/// Ray intersection with the visible picker card.
#[derive(Clone, Copy, Debug)]
pub struct PickerRayHit {
    pub target: Option<PickerTarget>,
    pub point: Vec3,
    pub reach: f32,
}

/// One action triggered by laser input on the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerEvent {
    Tick(usize),
    SelectHost(usize),
    Digit(u8),
    Backspace,
    Back,
}

/// Per-hand laser hover and trigger capture state for the picker card.
/// A trigger pull on a target captures that hand until release so holding
/// or drifting the beam never triggers an accidental second input.
#[derive(Clone, Copy, Debug, Default)]
pub struct PickerInput {
    pub hover: [Option<PickerTarget>; 2],
    pub captured: [Option<PickerTarget>; 2],
}

impl PickerInput {
    pub fn update(
        &mut self,
        targets: [Option<PickerTarget>; 2],
        trigger: [bool; 2],
        was: [bool; 2],
    ) -> Vec<PickerEvent> {
        let mut events = Vec::new();
        self.hover = targets;
        for hand in 0..2 {
            if self.captured[hand].is_some() {
                if !trigger[hand] {
                    self.captured[hand] = None;
                }
                continue;
            }
            let Some(target) = targets[hand] else { continue };
            if !(trigger[hand] && !was[hand]) {
                continue;
            }
            self.captured[hand] = Some(target);
            events.push(PickerEvent::Tick(hand));
            match target {
                PickerTarget::Host(index) => events.push(PickerEvent::SelectHost(index)),
                PickerTarget::Pad(PadKey::Digit(d)) => events.push(PickerEvent::Digit(d)),
                PickerTarget::Pad(PadKey::Backspace) => events.push(PickerEvent::Backspace),
                PickerTarget::Pad(PadKey::Back) => events.push(PickerEvent::Back),
            }
        }
        events
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// What the picker shows this frame.
pub struct PickerView<'a> {
    pub names: &'a [String],
    pub selected: usize,
    pub phase: u8,
    pub digits: &'a str,
    pub hover: [Option<PickerTarget>; 2],
    pub pressed: [Option<PickerTarget>; 2],
    pub status: &'a str,
    /// Seconds, turns the progress indicator.
    pub spin: f32,
    pub light_mode: bool,
}

impl<'a> PickerView<'a> {
    fn hovered(&self, target: PickerTarget) -> bool {
        self.hover.contains(&Some(target))
    }

    fn pressed(&self, target: PickerTarget) -> bool {
        self.pressed.contains(&Some(target))
    }
}

/// Visible card height in dp. Phase 1 expands downward to hold the 3x4
/// number pad while keeping the header and code cells fixed in place.
pub fn card_height(phase: u8) -> f32 {
    if phase == 1 { PICKER_DP.1 } else { COMPACT_CARD_H }
}

/// The picker quad as a flat panel in stage space. Both rendering and ray
/// hit-testing use this exact pose and size.
pub fn plane(screen: &Screen) -> Screen {
    let distance = (screen.center.x * screen.center.x + screen.center.z * screen.center.z)
        .sqrt()
        .max(0.5);
    let (width, height) = crate::ux::picker_size_m(distance);
    let (_, _, normal) = screen.basis();
    Screen {
        center: screen.center.add(normal.scale(0.06)),
        orientation: screen.orientation,
        width,
        aspect: width / height,
        curve: 0,
        curve_amount: 0.0,
    }
}

/// Intersects a hand ray against the picker card in stage space.
/// Returns `Some` whenever the ray lands on the visible card surface.
pub fn ray_hit(
    picker_plane: &Screen,
    phase: u8,
    host_count: usize,
    selected: usize,
    origin: Vec3,
    dir: Vec3,
) -> Option<PickerRayHit> {
    let (lx, ly, reach) = plane_local(picker_plane, origin, dir)?;
    let x = (lx / picker_plane.width + 0.5) * PICKER_DP.0;
    let y = (0.5 - ly / picker_plane.height()) * PICKER_DP.1;
    let visible_h = card_height(phase);
    if !(0.0..=PICKER_DP.0).contains(&x) || !(0.0..=visible_h).contains(&y) {
        return None;
    }
    let (right, up, _) = picker_plane.basis();
    let point = picker_plane.center.add(right.scale(lx)).add(up.scale(ly));
    let target = target_at(phase, host_count, selected, PICKER_DP.0, x, y);
    Some(PickerRayHit { target, point, reach })
}

/// The picker only receives a status line, so a failure is recognised by
/// the two messages the pairing path shows for one.
pub fn status_is_error(status: &str) -> bool {
    status.starts_with("Code was not accepted") || status.starts_with("Could not")
}

/// First listed row when `selected` must stay in view.
pub fn first_visible(count: usize, selected: usize) -> usize {
    if count <= PICKER_ROWS { 0 } else { selected.saturating_sub(1).min(count - PICKER_ROWS) }
}

/// Left edge of code cell `index` in dp, grouped 3 + 3 to match the PC code.
pub fn code_cell_x(index: usize, surface_w: f32) -> f32 {
    let total = CODE_DIGITS as f32 * CELL_DP.0 + (CODE_DIGITS as f32 - 2.0) * CELL_GAP + CELL_GROUP_GAP;
    let group_offset = if index >= 3 { CELL_GROUP_GAP - CELL_GAP } else { 0.0 };
    (surface_w - total) * 0.5 + index as f32 * (CELL_DP.0 + CELL_GAP) + group_offset
}

/// Bounds `(x, y, w, h)` in dp of the keypad button at `(row, col)`.
pub fn pad_key_rect(row: usize, col: usize, surface_w: f32) -> (f32, f32, f32, f32) {
    let total_w = PAD_COLS as f32 * PAD_KEY_W + (PAD_COLS - 1) as f32 * PAD_GAP;
    let x = (surface_w - total_w) * 0.5 + col as f32 * (PAD_KEY_W + PAD_GAP);
    let y = NUMPAD_TOP + row as f32 * (PAD_KEY_H + PAD_GAP);
    (x, y, PAD_KEY_W, PAD_KEY_H)
}

/// Bounds `(x, y, w, h)` in dp of visible PC list row `slot` (`0..PICKER_ROWS`).
pub fn host_row_rect(slot: usize, surface_w: f32) -> (f32, f32, f32, f32) {
    (MARGIN, LIST_TOP + slot as f32 * ROW_DP, surface_w - MARGIN * 2.0, ROW_DP)
}

/// Interactive target under dp coordinates `(x, y)` on the picker surface.
pub fn target_at(
    phase: u8,
    host_count: usize,
    selected: usize,
    surface_w: f32,
    x: f32,
    y: f32,
) -> Option<PickerTarget> {
    match phase {
        0 => {
            if host_count == 0 {
                return None;
            }
            let start = first_visible(host_count, selected);
            let shown = (host_count - start).min(PICKER_ROWS);
            for slot in 0..shown {
                let (rx, ry, rw, rh) = host_row_rect(slot, surface_w);
                if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                    return Some(PickerTarget::Host(start + slot));
                }
            }
            None
        }
        1 => {
            for (row, keys) in PAD_GRID.iter().enumerate() {
                for (col, &key) in keys.iter().enumerate() {
                    let (kx, ky, kw, kh) = pad_key_rect(row, col, surface_w);
                    if x >= kx && x <= kx + kw && y >= ky && y <= ky + kh {
                        return Some(PickerTarget::Pad(key));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

pub fn render(p: &mut Painter, view: &PickerView) {
    let pal = p.palette;
    let w = p.width();
    let card_h = card_height(view.phase).min(p.height());
    p.round_rect(0.0, 0.0, w, card_h, m3::SHAPE_XL, pal.surface_container, 1.0);
    let (ix, iy) = p.px((w - ICON_DP) * 0.5, MARGIN);
    let size = ICON_DP * p.scale;
    super::brand::draw_icon(p.canvas, ix, iy, size);
    p.text_center(w * 0.5, TITLE_Y, m3::HEADLINE_SMALL, "Frame Desktop", pal.on_surface);
    let status_rgb = if status_is_error(view.status) { pal.error } else { pal.on_surface_variant };
    let status = p.fit(m3::BODY_MEDIUM, view.status, w - MARGIN * 2.0);
    p.text_center(w * 0.5, STATUS_Y, m3::BODY_MEDIUM, &status, status_rgb);
    match view.phase {
        0 => list(p, view),
        PICKER_AUTO_JOIN => {
            widgets::progress_ring(p, w * 0.5, 252.0, 24.0, view.spin);
            p.text_center(w * 0.5, 336.0, m3::BODY_MEDIUM, "B or Menu shows the PC list.", pal.on_surface_variant);
        }
        1 => {
            let active = Some(view.digits.chars().count());
            code_cells(p, view.digits, active);
            numpad(p, view);
            p.text_center(
                w * 0.5,
                NUMPAD_TOP + PAD_ROWS as f32 * PAD_KEY_H + (PAD_ROWS - 1) as f32 * PAD_GAP + 30.0,
                m3::BODY_MEDIUM,
                "Point and pull trigger. B deletes.",
                pal.on_surface_variant,
            );
        }
        _ => {
            code_cells(p, view.digits, None);
            widgets::progress_ring(p, w * 0.5, CELLS_TOP + CELL_DP.1 + 72.0, 22.0, view.spin);
        }
    }
}

fn list(p: &mut Painter, view: &PickerView) {
    let pal = p.palette;
    let w = p.width();
    if view.names.is_empty() {
        widgets::progress_ring(p, w * 0.5, 248.0, 24.0, view.spin);
        p.text_center(w * 0.5, 318.0, m3::BODY_LARGE, "Open Frame Desktop on the PC", pal.on_surface);
        return;
    }
    let start = first_visible(view.names.len(), view.selected);
    let shown: Vec<(usize, &String)> = view.names.iter().enumerate().skip(start).take(PICKER_ROWS).collect();
    for (at, (index, name)) in shown.iter().enumerate() {
        let (rx, y, row_w, row_h) = host_row_rect(at, w);
        let target = PickerTarget::Host(*index);
        let selected = *index == view.selected;
        let hovered = view.hovered(target);
        let pressed = view.pressed(target);
        let (fill, content) = pal.item_colors_pressed(selected, hovered, pressed, pal.surface_container_high);
        let first = at == 0;
        let last = at + 1 == shown.len();
        if hovered {
            widgets::list_row(p, rx, y, row_w, row_h, first, last, pal.primary);
            let top = if first { widgets::CARD_RADIUS } else { widgets::INNER_RADIUS };
            let bottom = if last { widgets::CARD_RADIUS } else { widgets::INNER_RADIUS };
            let inset_top = if first { 0.0 } else { widgets::ROW_GAP * 0.5 };
            let inset_bottom = if last { 0.0 } else { widgets::ROW_GAP * 0.5 };
            let b = 2.0;
            p.round_rect4(
                rx + b,
                y + inset_top + b,
                row_w - b * 2.0,
                row_h - inset_top - inset_bottom - b * 2.0,
                [(top - b).max(1.0), (top - b).max(1.0), (bottom - b).max(1.0), (bottom - b).max(1.0)],
                fill,
            );
        } else {
            widgets::list_row(p, rx, y, row_w, row_h, first, last, fill);
        }
        let cy = y + row_h * 0.5;
        let muted = if selected || hovered { content } else { pal.on_surface_variant };
        icons::draw(p, Icon::Computer, rx + 16.0, cy - 12.0, 24.0, muted);
        let name = p.fit(m3::BODY_LARGE, name, row_w - 112.0);
        p.text_mid(rx + 56.0, cy, m3::BODY_LARGE, &name, content);
        if selected || hovered {
            icons::draw(p, Icon::ChevronRight, rx + row_w - 40.0, cy - 12.0, 24.0, content);
        }
    }
    let below = LIST_TOP + shown.len() as f32 * ROW_DP + 32.0;
    p.text_center(w * 0.5, below, m3::BODY_MEDIUM, "Point or use stick. Trigger connects.", pal.on_surface_variant);
}

/// Six code cells grouped 3 + 3. Entered digits sit in filled cells; the
/// next slot to fill is outlined in the primary color.
fn code_cells(p: &mut Painter, digits: &str, active: Option<usize>) {
    let pal = p.palette;
    let w = p.width();
    let entered: Vec<char> = digits.chars().collect();
    let (cw, ch) = CELL_DP;
    for index in 0..CODE_DIGITS {
        let x = code_cell_x(index, w);
        let y = CELLS_TOP;
        let here = active == Some(index);
        let filled = index < entered.len();
        let fill = if here || filled { pal.surface_container_highest } else { pal.surface_container_high };
        p.round_rect(x, y, cw, ch, m3::SHAPE_M, fill, 1.0);
        if here {
            p.outline(x, y, cw, ch, m3::SHAPE_M, 2.0, pal.primary);
        }
        if let Some(&glyph) = entered.get(index) {
            p.text_center(x + cw * 0.5, y + ch * 0.5, m3::DISPLAY_SMALL, &glyph.to_string(), pal.on_surface);
        }
    }
}

/// 3x4 Material 3 numeric keypad below the code cells.
fn numpad(p: &mut Painter, view: &PickerView) {
    let pal = p.palette;
    let w = p.width();
    let has_digits = !view.digits.is_empty();
    for (row, keys) in PAD_GRID.iter().enumerate() {
        for (col, &key) in keys.iter().enumerate() {
            let target = PickerTarget::Pad(key);
            let hovered = view.hovered(target);
            let pressed = view.pressed(target);
            let (mut kx, mut ky, mut kw, mut kh) = pad_key_rect(row, col, w);
            if pressed {
                (kx, ky, kw, kh) = (kx + 1.0, ky + 1.0, kw - 2.0, kh - 2.0);
            }
            let (base, content) = match key {
                PadKey::Digit(_) => (pal.surface_container_highest, pal.on_surface),
                PadKey::Back => (pal.secondary_container, pal.on_secondary_container),
                PadKey::Backspace if has_digits => (pal.secondary_container, pal.on_secondary_container),
                PadKey::Backspace => (pal.surface_container_high, pal.on_surface_variant),
            };
            let layer = match (hovered, pressed) {
                (_, true) => m3::PRESSED,
                (true, false) => m3::HOVER,
                _ => 0.0,
            };
            let fill = m3::mix(base, content, layer);
            p.round_rect(kx, ky, kw, kh, m3::SHAPE_M, fill, 1.0);
            if hovered || pressed {
                p.outline(kx, ky, kw, kh, m3::SHAPE_M, 2.0, pal.primary);
            }
            let cx = kx + kw * 0.5;
            let cy = ky + kh * 0.5;
            match key {
                PadKey::Digit(d) => {
                    let text = char::from(b'0' + d).to_string();
                    p.text_center(cx, cy, m3::HEADLINE_MEDIUM, &text, content);
                }
                PadKey::Back => {
                    let label = "Back";
                    let icon_sz = 20.0;
                    let gap = 8.0;
                    let total = icon_sz + gap + p.text_width(m3::TITLE_MEDIUM, label);
                    let start = cx - total * 0.5;
                    icons::draw(p, Icon::Back, start, cy - icon_sz * 0.5, icon_sz, content);
                    p.text_mid(start + icon_sz + gap, cy, m3::TITLE_MEDIUM, label, content);
                }
                PadKey::Backspace => {
                    let icon_sz = 26.0;
                    icons::draw(p, Icon::Backspace, cx - icon_sz * 0.5, cy - icon_sz * 0.5, icon_sz, content);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grab::default_screen;

    #[test]
    fn numpad_targets_meet_size_gap_and_card_bounds() {
        assert!(PAD_KEY_W >= m3::MIN_TARGET_DP);
        assert!(PAD_KEY_H >= m3::MIN_TARGET_DP);
        assert!(crate::ux::dp_deg(PAD_GAP) >= crate::ux::MIN_TARGET_GAP_DEG);
        let w = PICKER_DP.0;
        let (x0, y0, _, _) = pad_key_rect(0, 0, w);
        let (x2, y3, kw, kh) = pad_key_rect(PAD_ROWS - 1, PAD_COLS - 1, w);
        assert!(x0 >= MARGIN, "left edge {x0}");
        assert!(x2 + kw <= w - MARGIN, "right edge {}", x2 + kw);
        assert!(y0 >= CELLS_TOP + CELL_DP.1 + 12.0, "clears code cells");
        assert!(y3 + kh + 40.0 <= PICKER_DP.1, "leaves room for hint");
        // Keypad left/right edges align flush with the 6 grouped code cells.
        let cells_left = code_cell_x(0, w);
        let cells_right = code_cell_x(CODE_DIGITS - 1, w) + CELL_DP.0;
        assert!((x0 - cells_left).abs() < 0.01, "left alignment {x0} vs {cells_left}");
        assert!(((x2 + kw) - cells_right).abs() < 0.01, "right alignment {} vs {cells_right}", x2 + kw);
    }

    #[test]
    fn target_at_hits_every_pad_key_and_rejects_gaps() {
        let w = PICKER_DP.0;
        for (row, keys) in PAD_GRID.iter().enumerate() {
            for (col, &key) in keys.iter().enumerate() {
                let (kx, ky, kw, kh) = pad_key_rect(row, col, w);
                assert_eq!(target_at(1, 1, 0, w, kx + kw * 0.5, ky + kh * 0.5), Some(PickerTarget::Pad(key)));
            }
        }
        // Horizontal gap between col 0 and col 1.
        let (x0, y0, kw, kh) = pad_key_rect(0, 0, w);
        assert_eq!(target_at(1, 1, 0, w, x0 + kw + PAD_GAP * 0.5, y0 + kh * 0.5), None);
        // Vertical gap between row 0 and row 1.
        assert_eq!(target_at(1, 1, 0, w, x0 + kw * 0.5, y0 + kh + PAD_GAP * 0.5), None);
        // Outside keypad (on code cells).
        assert_eq!(target_at(1, 1, 0, w, w * 0.5, CELLS_TOP + 20.0), None);
    }

    #[test]
    fn target_at_maps_scrolled_host_rows() {
        let w = PICKER_DP.0;
        // 5 hosts, selected = 4 -> visible indices are 2, 3, 4.
        for (slot, expected) in [(0, 2usize), (1, 3), (2, 4)] {
            let (rx, ry, rw, rh) = host_row_rect(slot, w);
            assert_eq!(target_at(0, 5, 4, w, rx + rw * 0.5, ry + rh * 0.5), Some(PickerTarget::Host(expected)));
        }
        assert_eq!(target_at(0, 0, 0, w, w * 0.5, LIST_TOP + 20.0), None);
    }

    #[test]
    fn picker_input_captures_trigger_until_release_and_ignores_off_key_pulls() {
        let mut input = PickerInput::default();
        // Pulling trigger while pointing at empty space does nothing.
        let events = input.update([None, None], [false, true], [false, false]);
        assert!(events.is_empty());

        // Clicking digit 5 fires once and captures hand 1 until release.
        let k5 = Some(PickerTarget::Pad(PadKey::Digit(5)));
        let k6 = Some(PickerTarget::Pad(PadKey::Digit(6)));
        let events = input.update([None, k5], [false, true], [false, false]);
        assert_eq!(events, vec![PickerEvent::Tick(1), PickerEvent::Digit(5)]);
        assert_eq!(input.captured[1], k5);

        // Drifting onto digit 6 while holding trigger fires nothing.
        let events = input.update([None, k6], [false, true], [false, true]);
        assert!(events.is_empty());
        assert_eq!(input.captured[1], k5);

        // Releasing clears capture; next click on Backspace fires.
        let events = input.update([None, k6], [false, false], [false, true]);
        assert!(events.is_empty());
        assert_eq!(input.captured[1], None);

        let bs = Some(PickerTarget::Pad(PadKey::Backspace));
        let events = input.update([bs, None], [true, false], [false, false]);
        assert_eq!(events, vec![PickerEvent::Tick(0), PickerEvent::Backspace]);
    }

    #[test]
    fn ray_hit_lands_on_pad_key_and_respects_compact_card_height() {
        let screen = default_screen(16.0 / 9.0);
        let p = plane(&screen);
        let eye = Vec3::new(0.0, screen.center.y, 0.0);
        // Aim at the center of key '5' (row 1, col 1).
        let (kx, ky, kw, kh) = pad_key_rect(1, 1, PICKER_DP.0);
        let lx = ((kx + kw * 0.5) / PICKER_DP.0 - 0.5) * p.width;
        let ly = (0.5 - (ky + kh * 0.5) / PICKER_DP.1) * p.height();
        let (right, up, _) = p.basis();
        let aim_dir = |from: Vec3, to: Vec3| -> Vec3 {
            let d = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
            let len = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt();
            d.scale(1.0 / len)
        };
        let target_pt = p.center.add(right.scale(lx)).add(up.scale(ly));
        let dir = aim_dir(eye, target_pt);

        let hit = ray_hit(&p, 1, 1, 0, eye, dir).expect("hits numpad");
        assert_eq!(hit.target, Some(PickerTarget::Pad(PadKey::Digit(5))));
        assert!(hit.reach > 0.5);

        // Aim at the bottom row (y ~ 512 dp): hits phase 1, misses compact phase 0 card (440 dp).
        let (bx, by, bw, bh) = pad_key_rect(3, 1, PICKER_DP.0);
        let lx = ((bx + bw * 0.5) / PICKER_DP.0 - 0.5) * p.width;
        let ly = (0.5 - (by + bh * 0.5) / PICKER_DP.1) * p.height();
        let bottom_pt = p.center.add(right.scale(lx)).add(up.scale(ly));
        let bottom_dir = aim_dir(eye, bottom_pt);
        assert!(ray_hit(&p, 1, 1, 0, eye, bottom_dir).is_some());
        assert!(ray_hit(&p, 0, 1, 0, eye, bottom_dir).is_none());
    }
}
