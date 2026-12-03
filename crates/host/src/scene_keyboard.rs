//! On-screen keyboard for the SteamVR scene, the same layout and chords as
//! the headset keyboard. It sits centred under the menu bar, tipped
//! back so the near edge is lowest. The top edge is one gap under that bar.
//! While it is open it keeps the pose
//! from when it appeared, so moving the screen does not drag the keys.
//!
//! OpenVR has no Y button id. The left controller's application button is
//! the toggle: on a touch controller that button is Y, and the right
//! application button stays the sheet.

use crate::scene_widgets::kbinput::{KbEvent, KeyboardInput};
use crate::scene_widgets::kblayout::{self, Target, HEIGHT_DP, WIDTH_DP};
use crate::scene_widgets::kbstate::KeyboardState;
use crate::scene_widgets::keyboard::KeyboardView;

use crate::scene_menu::SceneMenu;
use crate::scene_panel::{model_matrix, PanelVertex};

/// Tip back from the panel plane, degrees. The near edge drops toward the floor.
pub const PITCH_DEG: f32 = 38.0;
/// Share of the panel width, unless the keys would drop under a 48 dp target.
pub const SCREEN_SHARE: f32 = 0.7;
/// Gap under the panel, dp. Same gap the headset leaves under its bar.
pub const GAP_DP: f32 = 24.0;
/// A short press toggles. A hold does not, matching the headset Y button.
const HOLD_MS: u64 = 250;
const FRONT_M: f32 = 0.02;
const PX: f32 = 2.0;

pub const TEX_W: u32 = (WIDTH_DP * PX) as u32;
pub const TEX_H: u32 = (HEIGHT_DP * PX) as u32;

/// Panel pose the keyboard is laid out against.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub x_m: f32,
    pub height: f32,
    pub distance: f32,
    pub tilt_deg: f32,
    pub yaw_deg: f32,
    pub panel_w: f32,
    pub panel_h: f32,
}

impl Pose {
    pub fn from_menu(menu: &SceneMenu, panel_w: f32, panel_h: f32) -> Self {
        Self {
            x_m: menu.x_m,
            height: menu.height,
            distance: menu.distance,
            tilt_deg: menu.tilt_deg,
            yaw_deg: menu.yaw_deg,
            panel_w,
            panel_h,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub origin: [f32; 3],
    pub dir: [f32; 3],
    pub trigger: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Typing {
    pub chords: Vec<Vec<u8>>,
    /// World point on a key, when the ray hits the keyboard.
    pub on_board: [Option<[f32; 3]>; 2],
    /// This hand must not click or move the desktop pointer.
    pub claim: [bool; 2],
    pub closed: bool,
}

/// Quad to draw in the pinned panel's space.
pub struct Draw {
    pub model: [[f32; 4]; 4],
    pub verts: [PanelVertex; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct View {
    state: KeyboardState,
    hover: [Option<Target>; 2],
    pressed: [Option<Target>; 2],
}

#[derive(Clone, Copy)]
struct Pin {
    epoch: u32,
    pose: Pose,
}

struct Quad {
    center: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    normal: [f32; 3],
    width: f32,
    height: f32,
}

pub struct Board {
    open: bool,
    epoch: u32,
    pin: Option<Pin>,
    input: KeyboardInput,
    was_trigger: [bool; 2],
    y_down: bool,
    y_at: Option<u64>,
    stamp: u64,
    painted: View,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            open: false,
            epoch: 0,
            pin: None,
            input: KeyboardInput::default(),
            was_trigger: [false, false],
            y_down: false,
            y_at: None,
            stamp: 0,
            painted: View::default(),
        }
    }
}

impl Board {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Rising edge remembers the time. A release within [`HOLD_MS`] toggles.
    /// Returns whether this call opened the keyboard.
    pub fn note_button(&mut self, down: bool, now_ms: u64) -> bool {
        let mut opened = false;
        if down && !self.y_down {
            self.y_at = Some(now_ms);
        }
        if !down && self.y_down {
            let held = self.y_at.map(|at| now_ms.saturating_sub(at)).unwrap_or(u64::MAX);
            self.y_at = None;
            if held <= HOLD_MS {
                if self.open {
                    self.close();
                } else {
                    self.open = true;
                    self.epoch = self.epoch.wrapping_add(1);
                    opened = true;
                    crate::devlog::action("scene keyboard open");
                }
            }
        }
        self.y_down = down;
        opened
    }

    /// Menu bar Keyboard item. A short toggle, not the Y-button hold rule.
    pub fn toggle_from_bar(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.epoch = self.epoch.wrapping_add(1);
            crate::devlog::action("scene keyboard open");
        }
    }

    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.pin = None;
        self.input.reset();
        self.was_trigger = [false, false];
        self.note_paint();
        crate::devlog::action("scene keyboard closed");
    }

    /// The screen was recentered or reset. The next sync takes the new pose.
    pub fn relocate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Keep the pose from when the keyboard opened, until [relocate].
    pub fn sync(&mut self, pose: Pose) {
        if !self.open {
            self.pin = None;
            return;
        }
        if self.pin.as_ref().is_some_and(|pin| pin.epoch == self.epoch) {
            return;
        }
        self.pin = Some(Pin { epoch: self.epoch, pose });
    }

    pub fn aim(&mut self, rays: &[Option<Ray>; 2], now_s: f32) -> Typing {
        let mut typing = Typing::default();
        if !self.open {
            return typing;
        }
        let Some(pin) = self.pin else {
            return typing;
        };
        let quad = place_local(pin.pose.panel_w, pin.pose.panel_h, pin.pose.distance);
        let model = panel_model(pin.pose);
        let mut targets = [None; 2];
        let mut trigger = [false; 2];
        for slot in 0..2 {
            let Some(ray) = rays[slot] else { continue };
            trigger[slot] = ray.trigger;
            let (origin, dir) = world_to_local(model, ray.origin, ray.dir);
            let Some(target) = hit_local(&quad, origin, dir) else { continue };
            targets[slot] = Some(target);
            let local = point_of(&quad, target);
            let world = add(transform_point(model, local), scale(transform_dir(model, quad.normal), 0.01));
            typing.on_board[slot] = Some(world);
        }
        let was = self.was_trigger;
        let mut closed = false;
        for event in self.input.update(targets, trigger, was, now_s) {
            match event {
                KbEvent::Send(vks) if !vks.is_empty() => typing.chords.push(vks),
                KbEvent::Close => closed = true,
                KbEvent::Send(_) | KbEvent::Tick(_) => {}
            }
        }
        self.was_trigger = trigger;
        if closed {
            self.close();
            typing.closed = true;
            typing.claim = [true, true];
            return typing;
        }
        for slot in 0..2 {
            typing.claim[slot] = typing.on_board[slot].is_some() || self.input.capturing(slot);
        }
        self.note_paint();
        typing
    }

    pub fn draw(&self) -> Option<Draw> {
        let pin = self.pin.as_ref()?;
        if !self.open || pin.epoch != self.epoch {
            return None;
        }
        let quad = place_local(pin.pose.panel_w, pin.pose.panel_h, pin.pose.distance);
        Some(Draw { model: panel_model(pin.pose), verts: verts_of(&quad) })
    }

    pub fn raster(&self, light_mode: bool) -> Vec<u8> {
        raster_view(&self.painted, light_mode)
    }

    fn snapshot(&self) -> View {
        View {
            state: self.input.state,
            hover: self.input.hover,
            pressed: self.input.captured,
        }
    }

    fn note_paint(&mut self) {
        let view = self.snapshot();
        if view != self.painted {
            self.painted = view;
            self.stamp = self.stamp.wrapping_add(1);
        }
    }
}

fn panel_model(pose: Pose) -> [[f32; 4]; 4] {
    model_matrix(pose.x_m, pose.height, pose.distance, pose.tilt_deg, pose.yaw_deg)
}

fn dp_m(dp: f32, distance: f32) -> f32 {
    dp * 0.001 * distance.max(0.1)
}

fn place_local(panel_w: f32, panel_h: f32, distance: f32) -> Quad {
    let panel_w = if panel_w.is_finite() { panel_w.abs().max(1e-3) } else { 1e-3 };
    let panel_h = if panel_h.is_finite() { panel_h.abs() } else { 0.0 };
    let distance = if distance.is_finite() { distance } else { 1.0 };
    let width = (panel_w * SCREEN_SHARE).max(dp_m(WIDTH_DP, distance));
    let height = width * HEIGHT_DP / WIDTH_DP;
    let gap = dp_m(GAP_DP, distance);
    let (_, bar_h) = crate::scene_panel::bar_size_m(distance);
    let pitch = PITCH_DEG.to_radians();
    let (s, c) = pitch.sin_cos();
    let down = [0.0, -c, s];
    let up = [0.0, c, -s];
    let right = [1.0, 0.0, 0.0];
    let normal = [0.0, s, c];
    let top = [0.0, -panel_h * 0.5 - crate::scene_panel::BAR_GAP_M - bar_h - gap, FRONT_M];
    let center = add(top, scale(down, height * 0.5));
    Quad { center, right, up, normal, width, height }
}

fn verts_of(quad: &Quad) -> [PanelVertex; 4] {
    let hw = quad.width * 0.5;
    let hh = quad.height * 0.5;
    let corner = |x: f32, y: f32, u: f32, v: f32| PanelVertex {
        pos: add(quad.center, add(scale(quad.right, x), scale(quad.up, y))),
        uv: [u, v],
    };
    [
        corner(-hw, -hh, 0.0, 1.0),
        corner(-hw, hh, 0.0, 0.0),
        corner(hw, -hh, 1.0, 1.0),
        corner(hw, hh, 1.0, 0.0),
    ]
}

fn point_of(quad: &Quad, target: Target) -> [f32; 3] {
    let (x, y, w, h) = match target {
        Target::Key { row, col } => kblayout::face(row, col),
        Target::Close => kblayout::close_rect(),
    };
    let lx = ((x + w * 0.5) / WIDTH_DP - 0.5) * quad.width;
    let ly = (0.5 - (y + h * 0.5) / HEIGHT_DP) * quad.height;
    add(quad.center, add(scale(quad.right, lx), scale(quad.up, ly)))
}

fn hit_local(quad: &Quad, origin: [f32; 3], dir: [f32; 3]) -> Option<Target> {
    let denom = dot(dir, quad.normal);
    if !denom.is_finite() || denom.abs() < 1e-5 {
        return None;
    }
    let t = dot(sub(quad.center, origin), quad.normal) / denom;
    if !t.is_finite() || t < 0.0 {
        return None;
    }
    let point = add(origin, scale(dir, t));
    let rel = sub(point, quad.center);
    let lx = dot(rel, quad.right);
    let ly = dot(rel, quad.up);
    if lx.abs() > quad.width * 0.5 + 1e-3 || ly.abs() > quad.height * 0.5 + 1e-3 {
        return None;
    }
    let x = (lx / quad.width + 0.5) * WIDTH_DP;
    let y = (0.5 - ly / quad.height) * HEIGHT_DP;
    kblayout::target_at(x, y)
}

fn world_to_local(model: [[f32; 4]; 4], origin: [f32; 3], dir: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let inv = invert_rigid(model);
    (transform_point(inv, origin), transform_dir(inv, dir))
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn transform_point(m: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3],
    ]
}

fn transform_dir(m: [[f32; 4]; 4], d: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * d[0] + m[0][1] * d[1] + m[0][2] * d[2],
        m[1][0] * d[0] + m[1][1] * d[1] + m[1][2] * d[2],
        m[2][0] * d[0] + m[2][1] * d[1] + m[2][2] * d[2],
    ]
}

fn invert_rigid(m: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    out[0][0] = m[0][0];
    out[0][1] = m[1][0];
    out[0][2] = m[2][0];
    out[1][0] = m[0][1];
    out[1][1] = m[1][1];
    out[1][2] = m[2][1];
    out[2][0] = m[0][2];
    out[2][1] = m[1][2];
    out[2][2] = m[2][2];
    let t = [m[0][3], m[1][3], m[2][3]];
    out[0][3] = -(out[0][0] * t[0] + out[0][1] * t[1] + out[0][2] * t[2]);
    out[1][3] = -(out[1][0] * t[0] + out[1][1] * t[1] + out[1][2] * t[2]);
    out[2][3] = -(out[2][0] * t[0] + out[2][1] * t[1] + out[2][2] * t[2]);
    out
}

fn raster_view(view: &View, light_mode: bool) -> Vec<u8> {
    let kb_view = KeyboardView {
        state: view.state,
        hover: view.hover,
        pressed: view.pressed,
    };
    crate::scene_widgets::keyboard_rgba(TEX_W, TEX_H, PX, &kb_view, light_mode)
}

#[cfg(test)]
fn px(dp: f32) -> i32 {
    (dp * PX).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(panel_w: f32, panel_h: f32, distance: f32) -> Pose {
        Pose { x_m: 0.0, height: 0.0, distance, tilt_deg: 0.0, yaw_deg: 0.0, panel_w, panel_h }
    }

    fn open_board(pose: Pose) -> Board {
        let mut board = Board::default();
        assert!(!board.note_button(true, 0), "the press itself does not open");
        assert!(board.note_button(false, 100));
        assert!(board.is_open());
        board.sync(pose);
        board
    }

    fn pixel(buf: &[u8], x: i32, y: i32) -> [u8; 3] {
        let o = ((y as u32 * TEX_W + x as u32) * 4) as usize;
        [buf[o], buf[o + 1], buf[o + 2]]
    }

    #[test]
    fn the_steamvr_scene_keeps_the_keyboard_under_the_quad() {
        let scene = include_str!("scene.rs");
        let draw = include_str!("scene/draw.rs");
        let pointer = include_str!("scene/pointer.rs");
        assert!(scene.contains("board.sync("), "scene dropped the keyboard pose");
        assert!(scene.contains("board.close()"), "opening the sheet no longer closes the keyboard");
        assert!(scene.contains("keyboard_toggle_down("), "scene dropped the keyboard button");
        assert!(scene.contains("send_chord("), "scene dropped keyboard chords");
        assert!(draw.contains("draw_keyboard("), "scene dropped the keyboard quad");
        assert!(pointer.contains("keyboard_claim"), "a key press can click the desktop again");

        let quad = place_local(3.0, 0.8, 2.0);
        let bottom = -0.4;
        for corner in verts_of(&quad) {
            assert!(corner.pos[1] < bottom - 0.01, "corner {:?} is not under the panel", corner.pos);
        }
        assert!(quad.center[0].abs() < 1e-4, "centred");
        let tilt = dot(quad.normal, [0.0, 0.0, 1.0]).clamp(-1.0, 1.0).acos().to_degrees();
        assert!((tilt - PITCH_DEG).abs() < 0.05, "tip {tilt}");
        assert!(quad.normal[1] > 0.5, "faces upward");
        let verts = verts_of(&quad);
        let top_z = verts[1].pos[2];
        let bottom_z = verts[0].pos[2];
        assert!(bottom_z > top_z, "the near edge is the bottom");
        assert!((quad.width - 2.1).abs() < 1e-3, "70 percent of a 3 m panel");

        let small = place_local(0.4, 0.3, 2.0);
        let min_w = dp_m(WIDTH_DP, 2.0);
        assert!((small.width - min_w).abs() < 1e-3, "keys stay 48 dp on a small screen");
        assert!((small.width / small.height - WIDTH_DP / HEIGHT_DP).abs() < 1e-4);
    }

    #[test]
    fn the_keyboard_holds_still_while_the_screen_moves_and_returns_on_reset() {
        let mut board = open_board(pose(2.0, 1.0, 2.0));
        let first = board.draw().expect("open");
        let mut moved = pose(2.0, 1.0, 2.0);
        moved.x_m = 0.8;
        moved.distance = 3.2;
        moved.panel_w = 2.6;
        board.sync(moved);
        let held = board.draw().expect("still open");
        assert_eq!(held.model, first.model);
        assert_eq!(held.verts[0].pos, first.verts[0].pos);
        board.relocate();
        board.sync(moved);
        let again = board.draw().expect("replaced");
        assert_ne!(again.model, first.model, "reset or reopen places it again");
    }

    #[test]
    fn a_short_press_toggles_and_a_hold_does_not() {
        let mut board = Board::default();
        board.note_button(true, 0);
        board.note_button(false, HOLD_MS + 1);
        assert!(!board.is_open(), "a hold is not a toggle");
        assert!(!board.note_button(true, 1000));
        assert!(board.note_button(false, 1100));
        assert!(board.is_open());
        board.close();
        assert!(!board.is_open());
    }

    #[test]
    fn a_ray_through_a_sends_one_chord_and_does_not_click_through() {
        let placed = pose(2.0, 1.0, 2.0);
        let mut board = open_board(placed);
        let quad = place_local(placed.panel_w, placed.panel_h, placed.distance);
        let model = panel_model(placed);
        assert_eq!(kblayout::ROWS[2][1].label, "A");
        let local = point_of(&quad, Target::Key { row: 2, col: 1 });
        let world = transform_point(model, local);
        let normal = transform_dir(model, quad.normal);
        let origin = add(world, scale(normal, 0.4));
        let ray = Ray { origin, dir: scale(normal, -1.0), trigger: true };
        let typing = board.aim(&[None, Some(ray)], 0.0);
        assert_eq!(typing.chords, vec![vec![0x41]]);
        assert!(typing.claim[1], "the desktop does not take the click");
        assert!(typing.on_board[1].is_some());
        let away = Ray { origin: [0.0, 5.0, 0.0], dir: [0.0, 1.0, 0.0], trigger: true };
        let held = board.aim(&[None, Some(away)], 0.1);
        assert!(held.chords.is_empty(), "leaving the key does not press whatever is under the laser");
        assert!(held.claim[1], "the hand stays captured until the trigger lifts");
    }

    #[test]
    fn letter_keys_use_the_surface_and_a_hover_lays_the_state_layer() {
        use crate::scene_widgets::kblayout::{PAD_DP, TOP_DP};
        use crate::scene_widgets::m3;
        for light in [false, true] {
            let pal = m3::palette(light);
            let rest = raster_view(&View::default(), light);
            assert_eq!(rest[3], 0, "rounded top-left corner stays transparent");
            let (x, y, _, _) = kblayout::face(2, 5);
            assert_eq!(kblayout::ROWS[2][5].label, "G");
            let at = pixel(&rest, px(x) + 8, px(y) + 8);
            assert_eq!(at, pal.surface_container_highest);
            let g = Target::Key { row: 2, col: 5 };
            let hover = raster_view(&View { hover: [Some(g), None], ..View::default() }, light);
            let want = m3::mix(pal.surface_container_highest, pal.on_surface, m3::HOVER);
            assert_eq!(pixel(&hover, px(x) + 8, px(y) + 8), want);
            let mut differed = false;
            for py in 8..px(TOP_DP) - 4 {
                for pxi in px(PAD_DP)..px(PAD_DP + 100.0) {
                    if pixel(&rest, pxi, py) != pal.surface_container {
                        differed = true;
                    }
                }
            }
            assert!(differed, "the Keyboard title is drawn");
        }
    }
}
