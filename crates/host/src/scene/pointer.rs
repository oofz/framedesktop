//! Controller laser routing, One-Euro aim smoothing, click stabilization,
//! physical mouse yield/reclaim, and tool-strip hold stepping.

use std::time::{Duration, Instant};

use framedesktop_protocol::{Button, MouseMove, Wheel, BUTTON_LEFT};

use crate::capture::Capture;
use crate::input::{apply_button, apply_mouse, apply_wheel, desktop_point, MonitorRect};
use crate::scene_menu::{
    tool_gain, MenuUpdate, SceneMenu, ToolMotion, DISTANCE_TOOL_GAIN, HEIGHT_TOOL_GAIN,
    PAN_TOOL_GAIN_DEG,
};
use crate::scene_panel::{
    degrees_from_metres, grip_from_target, menu_hit_uv, menu_hit_uv_along, model_matrix, move_place,
    panel_hit_uv, placement_delta, ray_hit_panel, reveal_band_hit, tool_hit, GripGrab, HandSample,
    PanelRay, Tool,
};
use crate::scene_screens;

use super::beam::HandAim;
use super::extras::{closest_extra_point, extra_tool, raw_extra_hit};
use super::grips::{extra_pixels, panel_target};
use super::icons::tool_code;
use super::math::{local_ray, ray_point, sub3, unit3};
use super::panel_metres;
use super::ExtraScreen;

/// `menu_hit_uv` is top-left. `laser_hover` keeps overlay Y growing upward.
pub(super) fn menu_laser_px(uv: (f32, f32)) -> (f32, f32) {
    let x = (uv.0 * crate::scene_menu::MENU_TEX_W as f32).clamp(0.0, crate::scene_menu::MENU_TEX_W as f32 - 0.5);
    let y = ((1.0 - uv.1) * crate::scene_menu::MENU_TEX_H as f32).clamp(0.0, crate::scene_menu::MENU_TEX_H as f32 - 0.5);
    (x, y)
}

/// One Euro filter on the aim direction. Slow tremor is heavily damped.
/// A fast sweep raises the cutoff so the cursor still keeps up.
/// Holding the trigger damps a little more so a click stays on the target.
#[derive(Clone, Copy)]
struct AimSoft {
    x: [f32; 3],
    dx: [f32; 3],
    ready: bool,
    at: Option<Instant>,
}

impl Default for AimSoft {
    fn default() -> Self {
        Self { x: [0.0; 3], dx: [0.0; 3], ready: false, at: None }
    }
}

impl AimSoft {
    fn clear(&mut self) {
        *self = Self::default();
    }
}

fn euro_alpha(dt: f32, cutoff: f32) -> f32 {
    let tau = 1.0 / (std::f32::consts::TAU * cutoff.max(0.05));
    1.0 / (1.0 + tau / dt.max(0.0001))
}

fn soften_dir(aim: &mut AimSoft, dir: [f32; 3], held: bool) -> [f32; 3] {
    let now = Instant::now();
    let dt = aim.at.map(|at| now.saturating_duration_since(at).as_secs_f32()).unwrap_or(1.0 / 90.0);
    aim.at = Some(now);
    soften_dir_dt(aim, dir, dt, held)
}

fn soften_dir_dt(aim: &mut AimSoft, dir: [f32; 3], dt: f32, held: bool) -> [f32; 3] {
    let Some(dir) = unit3(dir) else {
        return dir;
    };
    if !aim.ready {
        aim.ready = true;
        aim.x = dir;
        aim.dx = [0.0; 3];
        return dir;
    }
    let dt = dt.clamp(0.0001, 0.1);
    let (min_cutoff, beta) = if held { (0.8, 0.8) } else { (1.2, 1.6) };
    let mut out = [0.0; 3];
    for i in 0..3 {
        let dx = (dir[i] - aim.x[i]) / dt;
        let a_d = euro_alpha(dt, 1.0);
        let dx_hat = a_d * dx + (1.0 - a_d) * aim.dx[i];
        let cutoff = min_cutoff + beta * dx_hat.abs();
        let a = euro_alpha(dt, cutoff);
        out[i] = a * dir[i] + (1.0 - a) * aim.x[i];
        aim.dx[i] = dx_hat;
    }
    let out = unit3(out).unwrap_or(dir);
    aim.x = out;
    out
}

/// Panel mesh `v = 0` is the top, matching a desktop pixel Y that grows down.
pub(super) fn desktop_px(uv: (f32, f32), width: u32, height: u32) -> (i32, i32) {
    let max_x = width.saturating_sub(1).max(1) as f32;
    let max_y = height.saturating_sub(1).max(1) as f32;
    let x = (uv.0.clamp(0.0, 1.0) * max_x).round() as i32;
    let y = (uv.1.clamp(0.0, 1.0) * max_y).round() as i32;
    (x, y)
}

pub(super) struct PointerView {
    pub(super) changed: bool,
    pub(super) show_icons: bool,
    pub(super) active: Option<usize>,
    pub(super) hovered: Option<usize>,
    pub(super) pressed: bool,
    pub(super) laser_to: [Option<[f32; 3]>; 2],
    pub(super) screens_dirty: bool,
    /// Reset tool put the screen back. The keyboard takes that pose again.
    pub(super) reset: bool,
    /// Menu bar under the quad. Shown while the laser is near it or settings are open.
    pub(super) show_bar: bool,
    pub(super) bar_hot: Option<usize>,
    /// Rising trigger on a bar item.
    pub(super) bar_action: Option<crate::scene_menu::BarItem>,
}

#[derive(Default)]
pub(super) struct DeskPointer {
    pub(super) last: Option<(i32, i32)>,
    pub(super) slot: Option<usize>,
    pub(super) down: bool,
    /// Screen point last written by the laser. A different point means the physical mouse moved.
    pub(super) placed: Option<(i32, i32)>,
    pub(super) seen: Option<(i32, i32)>,
    pub(super) yield_until: Option<Instant>,
    /// Short grace window after physical mouse motion before laser aim movement can reclaim.
    pub(super) yield_grace_until: Option<Instant>,
    /// Laser desktop point when the physical mouse took over, so a resting controller stays yielded.
    pub(super) yield_anchor: Option<(i32, i32)>,
    /// Per-hand aim after tremor is taken out. Reset when the ray leaves the desktop.
    aim: [AimSoft; 2],
    /// Click stabilizer (pre-trigger lookback, drag deadzone, double-click lock).
    pub(super) click: framedesktop_protocol::click::ClickStabilizer,
    pub(super) click_slot: Option<usize>,
    pub(super) elapsed_ms: u64,
    /// Fractional vertical wheel notches accumulated from thumbstick Y.
    wheel_accum: f32,
}

pub(super) struct ToolHold {
    pub(super) slot: usize,
    pub(super) code: usize,
    pub(super) prev: HandSample,
    /// Hand travel since the press along the panel normal, up, and right.
    /// The gain applies to the total, so speed alone does not change it.
    pub(super) travel: [f32; 3],
    pub(super) grip: Option<GripGrab>,
}

pub(super) fn drive_pointers(
    menu: &mut SceneMenu,
    update: &mut MenuUpdate,
    hands: &[Option<HandAim>; 2],
    px_w: u32,
    px_h: u32,
    capture: &Capture,
    open_t: f32,
    dt: f32,
    tool_hold: &mut Option<ToolHold>,
    trigger_was: &mut [bool; 2],
    pointer: &mut DeskPointer,
    extras: &mut [ExtraScreen],
    keyboard_on: [Option<[f32; 3]>; 2],
    keyboard_claim: [bool; 2],
    hide_tools: bool,
) -> PointerView {
    let mut changed = false;
    let mut screens_dirty = false;
    let mut reset = false;
    let mut drop_hold = false;
    if let Some(hold) = tool_hold.as_mut() {
        let sample = hands[hold.slot].as_ref().filter(|hand| hand.trigger).map(|hand| (hand.origin, hand.dir));
        if let Some((origin, dir)) = sample {
            changed = step_hold(menu, hold, origin, dir, px_w, px_h);
        } else {
            drop_hold = true;
        }
    }
    if drop_hold {
        *tool_hold = None;
    }
    let model = model_matrix(menu.x_m, menu.height, menu.distance, menu.tilt_deg, menu.yaw_deg);
    let (panel_w, panel_h) = panel_metres(px_w, px_h, menu);
    let mut bar_taken = [false; 2];
    if tool_hold.is_none() {
        let primary_w = panel_metres(px_w, px_h, menu).0;
        for slot in 0..2 {
            let Some(hand) = hands[slot].as_ref() else { continue };
            if keyboard_claim[slot] || !hand.trigger || trigger_was[slot] {
                continue;
            }
            if let Some((index, tool)) = extra_tool(extras, hand) {
                bar_taken[slot] = true;
                if tool == Tool::Reset {
                    if let Some(extra) = extras.get_mut(index) {
                        let monitor = extra.pose.monitor;
                        let spawned = scene_screens::beside(menu, primary_w, index, monitor);
                        extra.pose = spawned;
                        screens_dirty = true;
                    }
                }
            }
        }
    }
    if tool_hold.is_none() {
        for slot in 0..2 {
            let Some(hand) = hands[slot].as_ref() else { continue };
            if keyboard_claim[slot] || bar_taken[slot] || !hand.trigger || trigger_was[slot] {
                continue;
            }
            let (origin, dir) = local_ray(model, hand.origin, hand.dir);
            if open_t > 0.001 && menu_hit_uv(origin, dir, open_t, panel_w, panel_h, menu.curve, menu.distance).is_some() {
                continue;
            }
            let Some(tool) = tool_hit(origin, dir, panel_w, panel_h, menu.distance) else { continue };
            let code = tool_code(&tool);
            if tool == Tool::Reset {
                update.values_changed |= menu.reset_location();
                reset = true;
                continue;
            }
            let grip = if code == 1 {
                Some(grip_from_target(panel_target(px_w, px_h, menu), hand.origin, hand.yaw))
            } else {
                None
            };
            *tool_hold = Some(ToolHold {
                slot,
                code,
                prev: HandSample { origin: hand.origin, forward: hand.dir },
                travel: [0.0; 3],
                grip,
            });
            break;
        }
    }

    let mut menu_at = [None; 2];
    let mut reach = [None; 2];
    let mut desk_at: [Option<(i32, i32)>; 2] = [None, None];
    let mut soft_dir: [Option<[f32; 3]>; 2] = [None, None];
    let mut aimed = [false; 2];
    let mut show_icons = tool_hold.is_some();
    let mut show_bar = menu.open;
    let mut bar_hot = None;
    let mut bar_action = None;
    let active = tool_hold.as_ref().map(|hold| hold.code);
    let mut hovered = None;
    let mut pressed = false;
    let owner = tool_hold.as_ref().map(|hold| hold.slot);
    for slot in 0..2 {
        if keyboard_on[slot].is_some() {
            aimed[slot] = true;
            continue;
        }
        let Some(hand) = hands[slot].as_ref() else { continue };
        let (origin, dir) = local_ray(model, hand.origin, hand.dir);
        if crate::scene_panel::bar_reveal_hit(origin, dir, panel_h, menu.distance) {
            show_bar = true;
            aimed[slot] = true;
        }
        let on_bar = crate::scene_panel::bar_hit_frac(origin, dir, panel_h, menu.distance);
        if let Some(frac) = on_bar {
            show_bar = true;
            aimed[slot] = true;
            if owner != Some(slot) {
                if let Some(item) = crate::scene_menu::BarItem::from_frac(frac) {
                    bar_hot = Some(item.index());
                    if hand.trigger && !trigger_was[slot] {
                        bar_action = Some(item);
                    }
                }
            }
        }
        if reveal_band_hit(origin, dir, panel_w, panel_h) {
            show_icons = true;
            aimed[slot] = true;
        }
        if owner != Some(slot) {
            if let Some(tool) = tool_hit(origin, dir, panel_w, panel_h, menu.distance) {
                show_icons = true;
                if owner.is_none() {
                    hovered = Some(tool_code(&tool));
                    pressed = hand.trigger;
                }
                aimed[slot] = true;
            }
        } else {
            aimed[slot] = true;
        }
        if open_t > 0.001 {
            if let Some((u, v, along)) = menu_hit_uv_along(origin, dir, open_t, panel_w, panel_h, menu.curve, menu.distance) {
                if owner != Some(slot) {
                    menu_at[slot] = Some((u, v));
                    reach[slot] = Some(along);
                    aimed[slot] = true;
                }
            }
        }
        if on_bar.is_none() && menu_at[slot].is_none() && owner.is_none() {
            if panel_hit_uv(origin, dir, panel_w, panel_h, menu.curve).is_some() {
                let held = hand.trigger;
                let softened = soften_dir(&mut pointer.aim[slot], hand.dir, held);
                let (_, soft_local) = local_ray(model, hand.origin, softened);
                if let Some(uv) = panel_hit_uv(origin, soft_local, panel_w, panel_h, menu.curve) {
                    desk_at[slot] = Some(desktop_px(uv, px_w, px_h));
                    aimed[slot] = true;
                    soft_dir[slot] = Some(softened);
                } else if let Some(uv) = panel_hit_uv(origin, dir, panel_w, panel_h, menu.curve) {
                    pointer.aim[slot].clear();
                    desk_at[slot] = Some(desktop_px(uv, px_w, px_h));
                    aimed[slot] = true;
                }
            }
        }
    }
    for slot in 0..2 {
        if soft_dir[slot].is_some() {
            continue;
        }
        let Some(hand) = hands[slot].as_ref() else {
            pointer.aim[slot].clear();
            continue;
        };
        if menu_at[slot].is_some() || owner == Some(slot) {
            pointer.aim[slot].clear();
            continue;
        }
        if raw_extra_hit(extras, hand) {
            soft_dir[slot] = Some(soften_dir(&mut pointer.aim[slot], hand.dir, hand.trigger));
        } else {
            pointer.aim[slot].clear();
        }
    }
    if menu_at.iter().all(Option::is_none) {
        menu.laser_away();
    }
    for slot in 0..2 {
        let Some(uv) = menu_at[slot] else { continue };
        let (x, y) = menu_laser_px(uv);
        menu.laser_hover(x, y);
        let down = hands[slot].as_ref().is_some_and(|hand| hand.trigger);
        if down && !trigger_was[slot] {
            update.merge(menu.laser_click(x, y));
        } else if down {
            update.merge(menu.laser_slide(x));
        }
    }
    if !hands.iter().flatten().any(|hand| hand.trigger) {
        menu.end_slide();
    }
    let mut mouse_capture = capture;
    let mut mouse_w = px_w;
    let mut mouse_h = px_h;
    if let Some((index, slot, px, along)) = closest_extra_point(extras, hands, &soft_dir) {
        let primary_along = hands
            .iter()
            .flatten()
            .filter_map(|hand| plane_along(menu, px_w, px_h, hand))
            .fold(f32::INFINITY, f32::min);
        if along < primary_along {
            if let Some(extra) = extras.get(index) {
                if let Some(extra_capture) = extra.capture.as_ref() {
                    desk_at = [None, None];
                    desk_at[slot] = Some(px);
                    aimed[slot] = true;
                    reach[slot] = Some(along);
                    let (ew, eh) = extra_pixels(extra);
                    mouse_capture = extra_capture;
                    mouse_w = ew;
                    mouse_h = eh;
                }
            }
        }
    }
    for slot in 0..2 {
        if keyboard_claim[slot] {
            desk_at[slot] = None;
            if pointer.slot == Some(slot) {
                release_pointer(pointer);
            }
        }
    }
    let allow_scroll = !menu.open && open_t <= 0.001 && !hands.iter().flatten().any(|hand| hand.grip);
    if tool_hold.is_some() {
        release_pointer(pointer);
        pointer.wheel_accum = 0.0;
    } else {
        aim_mouse(mouse_capture, mouse_w, mouse_h, hands, &desk_at, trigger_was, pointer, dt, allow_scroll);
    }
    let mut laser_to = [None; 2];
    for slot in 0..2 {
        if let Some(point) = keyboard_on[slot] {
            laser_to[slot] = Some(point);
            continue;
        }
        if !aimed[slot] {
            continue;
        }
        let Some(hand) = hands[slot].as_ref() else { continue };
        let dir = soft_dir[slot].unwrap_or(hand.dir);
        let metres = reach[slot]
            .or_else(|| plane_along_dir(menu, px_w, px_h, hand.origin, dir))
            .map(|along| (along - 0.02).max(0.05))
            .unwrap_or(1.5);
        laser_to[slot] = Some(ray_point(hand.origin, dir, metres));
    }
    for slot in 0..2 {
        trigger_was[slot] = hands[slot].as_ref().is_some_and(|hand| hand.trigger);
    }
    if hide_tools {
        show_icons = false;
    }
    PointerView { changed, show_icons, active, hovered, pressed, laser_to, screens_dirty, reset, show_bar, bar_hot, bar_action }
}

pub(super) fn step_hold(menu: &mut SceneMenu, hold: &mut ToolHold, origin: [f32; 3], dir: [f32; 3], _px_w: u32, _px_h: u32) -> bool {
    let disp = sub3(origin, hold.prev.origin);
    let (distance, height, lateral) = placement_delta(menu.tilt_deg, menu.yaw_deg, disp);
    hold.prev = HandSample { origin, forward: dir };
    let before = hold.travel;
    hold.travel = [before[0] + distance, before[1] + height, before[2] + lateral];
    let gained = |axis: usize, gain: (f32, f32)| tool_gain(hold.travel[axis], gain) - tool_gain(before[axis], gain);
    match hold.code {
        0 => menu.apply_tool_motion(ToolMotion::Distance, gained(0, DISTANCE_TOOL_GAIN)),
        2 => menu.apply_tool_motion(ToolMotion::Height, gained(1, HEIGHT_TOOL_GAIN)),
        3 => menu.apply_tool_motion(ToolMotion::Pan, gained(2, PAN_TOOL_GAIN_DEG)),
        1 => {
            let Some(grab) = hold.grip else { return false };
            let moved = move_place(grab, origin);
            let width = degrees_from_metres(moved.distance_m, grab.width_m);
            menu.apply_grip_pose(moved.x_m, moved.height_m, moved.distance_m, width)
        }
        _ => false,
    }
}

pub(super) fn plane_along(menu: &SceneMenu, px_w: u32, px_h: u32, hand: &HandAim) -> Option<f32> {
    plane_along_dir(menu, px_w, px_h, hand.origin, hand.dir)
}

pub(super) fn plane_along_dir(menu: &SceneMenu, px_w: u32, px_h: u32, origin: [f32; 3], dir: [f32; 3]) -> Option<f32> {
    let target = panel_target(px_w, px_h, menu);
    let ray = PanelRay { origin, dir };
    if let Some(hit) = ray_hit_panel(target, ray) {
        return Some(hit.along);
    }
    let mut wide = target;
    wide.width_m = 16.0;
    wide.panel_height_m = 12.0;
    ray_hit_panel(wide, ray).map(|hit| hit.along)
}

fn scroll_wheel_delta(accum: &mut f32, stick_y: f32, dt: f32, allowed: bool) -> i16 {
    framedesktop_protocol::scroll::step(accum, stick_y, dt, allowed)
}

const PHYSICAL_MOUSE_MOVE_PX: i32 = 4;
const PHYSICAL_MOUSE_HOLD: Duration = Duration::from_secs(30);
const PHYSICAL_MOUSE_GRACE: Duration = Duration::from_millis(1200);
const LASER_RECLAIM_MOVE_PX: i32 = 32;

fn stabilize_desktop_hit(
    pointer: &mut DeskPointer,
    slot: Option<usize>,
    hit: Option<(i32, i32)>,
    trigger: bool,
    dt: f32,
    px_h: u32,
) -> Option<(i32, i32)> {
    let dt_safe = if dt.is_finite() && dt > 0.0 { dt.min(0.25) } else { 1.0 / 90.0 };
    pointer.elapsed_ms = pointer.elapsed_ms.saturating_add((dt_safe * 1000.0).round() as u64);
    if slot != pointer.click_slot {
        pointer.click.clear();
        pointer.click_slot = slot;
    }
    match hit {
        Some((raw_x, raw_y)) => Some(pointer.click.update(pointer.elapsed_ms, raw_x, raw_y, trigger, px_h)),
        None => {
            pointer.click.reset_press();
            None
        }
    }
}

pub(super) fn aim_mouse(
    capture: &Capture,
    px_w: u32,
    px_h: u32,
    hands: &[Option<HandAim>; 2],
    hits: &[Option<(i32, i32)>; 2],
    trigger_was: &[bool; 2],
    pointer: &mut DeskPointer,
    dt: f32,
    allow_scroll: bool,
) {
    let slot = if pointer.slot.is_some_and(|slot| hits[slot].is_some()) {
        pointer.slot
    } else if hits[1].is_some() {
        Some(1)
    } else if hits[0].is_some() {
        Some(0)
    } else {
        None
    };
    let laser_hit = slot.and_then(|slot| hits[slot]);
    let trigger_reclaim = (0..2).any(|s| {
        hits[s].is_some() && hands[s].as_ref().is_some_and(|hand| hand.trigger) && !trigger_was[s]
    });
    if laser_yields(pointer, laser_hit, trigger_reclaim) {
        release_pointer(pointer);
        pointer.click.clear();
        pointer.click_slot = None;
        pointer.wheel_accum = 0.0;
        return;
    }
    let trigger_now = slot.and_then(|s| hands[s].as_ref()).is_some_and(|hand| hand.trigger);
    let stabilized = stabilize_desktop_hit(pointer, slot, laser_hit, trigger_now, dt, px_h);
    let mut scrolled = false;
    if let (Some(slot), Some((x, y))) = (slot, stabilized) {
        if pointer.last != Some((x, y)) {
            let rect = MonitorRect {
                left: capture.origin_x,
                top: capture.origin_y,
                width: px_w.max(1),
                height: px_h.max(1),
                source_width: capture.width.max(1),
                source_height: capture.height.max(1),
            };
            let _ = apply_mouse(rect, &MouseMove { x, y });
            pointer.last = Some((x, y));
            pointer.placed = Some(desktop_point(rect, &MouseMove { x, y }));
            pointer.seen = pointer.placed;
        }
        if trigger_now && !trigger_was[slot] && !pointer.down {
            let _ = apply_button(&Button { button: BUTTON_LEFT, down: true });
            pointer.down = true;
            pointer.slot = Some(slot);
        }
        let stick_y = framedesktop_protocol::scroll::pick_stick_y(
            hands[slot].as_ref().map(|hand| hand.stick_y),
            hands[1 - slot].as_ref().map(|hand| hand.stick_y),
        );
        scrolled = true;
        let delta = scroll_wheel_delta(&mut pointer.wheel_accum, stick_y, dt, allow_scroll);
        if delta != 0 {
            let _ = apply_wheel(&Wheel { delta, h_delta: 0 });
        }
    }
    if !scrolled {
        pointer.wheel_accum = 0.0;
    }
    if let Some(slot) = pointer.slot {
        let down = hands[slot].as_ref().is_some_and(|hand| hand.trigger);
        if !down {
            release_pointer(pointer);
        }
    }
}

/// The laser must not fight the physical mouse. Cursor motion we did not write
/// suspends injection until either the timer expires, the user pulls a VR
/// trigger on the desktop, or the laser deliberately moves after a brief grace
/// period. An open desktop settings window does not block VR pointer control.
pub(super) fn laser_yields(
    pointer: &mut DeskPointer,
    laser_hit: Option<(i32, i32)>,
    trigger_reclaim: bool,
) -> bool {
    update_laser_yield(pointer, Instant::now(), cursor_screen(), laser_hit, trigger_reclaim)
}

fn update_laser_yield(
    pointer: &mut DeskPointer,
    now: Instant,
    cursor_pos: Option<(i32, i32)>,
    laser_hit: Option<(i32, i32)>,
    trigger_reclaim: bool,
) -> bool {
    let moved = match (pointer.placed, cursor_pos) {
        (Some(placed), Some(pos)) => {
            (pos.0 - placed.0).abs() > PHYSICAL_MOUSE_MOVE_PX
                || (pos.1 - placed.1).abs() > PHYSICAL_MOUSE_MOVE_PX
        }
        (None, Some(pos)) => pointer.seen.is_some_and(|seen| {
            (pos.0 - seen.0).abs() > PHYSICAL_MOUSE_MOVE_PX
                || (pos.1 - seen.1).abs() > PHYSICAL_MOUSE_MOVE_PX
        }),
        _ => false,
    };
    pointer.seen = cursor_pos;

    if moved {
        pointer.placed = None;
        pointer.last = None;
        pointer.yield_until = Some(now + PHYSICAL_MOUSE_HOLD);
        pointer.yield_grace_until = Some(now + PHYSICAL_MOUSE_GRACE);
        pointer.yield_anchor = laser_hit;
        return true;
    }

    let yielding = pointer.yield_until.is_some_and(|until| now < until);
    if !yielding {
        pointer.yield_until = None;
        pointer.yield_grace_until = None;
        pointer.yield_anchor = None;
        return false;
    }

    let aim_reclaim = pointer.yield_grace_until.is_none_or(|grace| now >= grace)
        && match (pointer.yield_anchor, laser_hit) {
            (Some(anchor), Some(hit)) => {
                (hit.0 - anchor.0).abs() > LASER_RECLAIM_MOVE_PX
                    || (hit.1 - anchor.1).abs() > LASER_RECLAIM_MOVE_PX
            }
            (None, Some(_)) => true,
            (_, None) => false,
        };

    if trigger_reclaim || aim_reclaim {
        pointer.yield_until = None;
        pointer.yield_grace_until = None;
        pointer.yield_anchor = None;
        pointer.placed = None;
        pointer.last = None;
        return false;
    }

    true
}

pub(super) fn cursor_screen() -> Option<(i32, i32)> {
    let mut point = windows::Win32::Foundation::POINT::default();
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) }.is_err() {
        return None;
    }
    Some((point.x, point.y))
}

pub(super) fn release_pointer(pointer: &mut DeskPointer) {
    if pointer.down {
        let _ = apply_button(&Button { button: BUTTON_LEFT, down: false });
        pointer.down = false;
        pointer.slot = None;
    }
    if pointer.click.is_pinned() || pointer.click.is_dragging() {
        pointer.click.reset_press();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaky_aim_stays_near_the_centre_and_a_flick_still_arrives() {
        let centre = [0.0, 0.0, -1.0];
        let mut aim = AimSoft::default();
        let _ = soften_dir_dt(&mut aim, centre, 1.0 / 90.0, false);
        let mut peak = 0.0f32;
        for frame in 0..48 {
            let wobble = if frame % 2 == 0 { 0.012 } else { -0.012 };
            let sample = unit3([wobble, wobble * 0.4, -1.0]).unwrap();
            let out = soften_dir_dt(&mut aim, sample, 1.0 / 90.0, false);
            peak = peak.max(out[0].abs());
        }
        assert!(peak < 0.007, "tremor left the centre by {peak}");

        let mut held = AimSoft::default();
        let _ = soften_dir_dt(&mut held, centre, 1.0 / 90.0, true);
        let mut held_peak = 0.0f32;
        for frame in 0..48 {
            let wobble = if frame % 2 == 0 { 0.012 } else { -0.012 };
            let sample = unit3([wobble, 0.0, -1.0]).unwrap();
            let out = soften_dir_dt(&mut held, sample, 1.0 / 90.0, true);
            held_peak = held_peak.max(out[0].abs());
        }
        assert!(held_peak < 0.005, "a click still jittered by {held_peak}");

        let flick = unit3([0.4, 0.0, -1.0]).unwrap();
        let mut last = centre;
        for _ in 0..12 {
            last = soften_dir_dt(&mut aim, flick, 1.0 / 90.0, false);
        }
        assert!(last[0] > 0.2, "flick did not arrive: {last:?}");

        let drag = unit3([0.35, 0.0, -1.0]).unwrap();
        let mut at = centre;
        for _ in 0..24 {
            at = soften_dir_dt(&mut held, drag, 1.0 / 90.0, true);
        }
        assert!(at[0] > 0.12, "a held drag did not follow: {at:?}");
    }

    #[test]
    fn thumbstick_scroll_respects_deadzone_guards_direction_and_rate() {
        let mut accum = 0.0;
        for _ in 0..120 {
            assert_eq!(scroll_wheel_delta(&mut accum, 0.06, 1.0 / 90.0, true), 0, "drift inside deadzone never scrolls");
        }
        assert_eq!(accum, 0.0);

        // Light tilt emits smooth sub-notch deltas quickly instead of waiting for a 120-unit chunk.
        let mut light_total = 0i32;
        let mut light_events = 0u32;
        let mut max_light_step = 0i32;
        for _ in 0..90 {
            let d = scroll_wheel_delta(&mut accum, -0.25, 1.0 / 90.0, true) as i32;
            if d != 0 {
                light_events += 1;
                max_light_step = max_light_step.max(d.abs());
                light_total += d;
            }
        }
        assert!(light_total < 0, "stick down scrolls negative: {light_total}");
        assert!(light_events >= 30, "light tilt emits smooth frequent deltas: {light_events}");
        assert!(max_light_step < 20, "light tilt never jumps in 120-unit chunks: {max_light_step}");

        // Full tilt scrolls much faster and smoothly on every frame.
        let mut up_total = 0i32;
        let mut up_events = 0u32;
        accum = 0.0;
        for _ in 0..90 {
            let d = scroll_wheel_delta(&mut accum, 1.0, 1.0 / 90.0, true) as i32;
            if d != 0 {
                up_events += 1;
                up_total += d;
            }
        }
        assert_eq!(up_events, 90, "full tilt emits smooth wheel delta every frame");
        assert!(up_total >= 16 * 120 && up_total <= 20 * 120, "full stick up for 1s: {up_total}");
        assert!(light_total.abs() < up_total / 8, "light tilt is much slower than full tilt: {light_total} vs {up_total}");

        // Reversal clears opposite-sign remainder and blocking clears leftover scroll.
        let _ = scroll_wheel_delta(&mut accum, 1.0, 0.05, true);
        assert_eq!(scroll_wheel_delta(&mut accum, 1.0, 0.05, false), 0, "blocked when menu/grip active");
        assert_eq!(accum, 0.0, "blocking clears leftover fractional scroll");
    }

    #[test]
    fn laser_yield_respects_physical_mouse_and_reclaims_cleanly() {
        let t0 = Instant::now();
        let mut pointer = DeskPointer::default();

        // First observation without prior cursor position never blocks VR mouse.
        assert!(!update_laser_yield(&mut pointer, t0, Some((400, 300)), Some((400, 300)), false));

        // Laser places cursor at (400, 300); tiny +/-2px rounding does not count as physical mouse motion.
        pointer.last = Some((400, 300));
        pointer.placed = Some((400, 300));
        assert!(!update_laser_yield(&mut pointer, t0 + Duration::from_millis(16), Some((402, 299)), Some((400, 300)), false));

        // Physical mouse moves to (600, 300) while controller rests at (400, 300): laser yields and clears stale last.
        let t_move = t0 + Duration::from_millis(100);
        assert!(update_laser_yield(&mut pointer, t_move, Some((600, 300)), Some((400, 300)), false));
        assert_eq!(pointer.last, None);
        assert_eq!(pointer.placed, None);

        // Inside the 1.2s grace window, even deliberate laser motion stays yielded.
        assert!(update_laser_yield(&mut pointer, t_move + Duration::from_millis(500), Some((600, 300)), Some((550, 300)), false));

        // Past the 1.2s grace window, a resting controller with small jitter stays yielded.
        assert!(update_laser_yield(&mut pointer, t_move + Duration::from_secs(3), Some((600, 300)), Some((405, 297)), false));

        // Deliberate laser sweep (> 32px from resting anchor) after 1.2s stillness reclaims cursor automatically.
        assert!(!update_laser_yield(&mut pointer, t_move + Duration::from_secs(3), Some((600, 300)), Some((500, 300)), false));
        assert_eq!(pointer.last, None);

        // Moving the physical mouse again yields, and a fresh VR trigger pull reclaims immediately even inside 1.2s.
        let t_move2 = t_move + Duration::from_secs(4);
        assert!(update_laser_yield(&mut pointer, t_move2, Some((700, 350)), Some((500, 300)), false));
        assert!(!update_laser_yield(&mut pointer, t_move2 + Duration::from_millis(100), Some((700, 350)), Some((500, 300)), true));
        assert_eq!(pointer.last, None);

        // If the controller was pointed off-screen when the physical mouse moved, aiming onto the desktop after 1.2s reclaims.
        let t_move3 = t_move2 + Duration::from_secs(1);
        assert!(update_laser_yield(&mut pointer, t_move3, Some((800, 400)), None, false));
        assert!(update_laser_yield(&mut pointer, t_move3 + Duration::from_millis(500), Some((800, 400)), Some((200, 200)), false));
        assert!(!update_laser_yield(&mut pointer, t_move3 + Duration::from_millis(1300), Some((800, 400)), Some((200, 200)), false));
    }

    #[test]
    fn steamvr_desktop_pointer_freezes_clicks_unlocks_drags_and_locks_double_clicks() {
        let mut pointer = DeskPointer::default();
        let dt = 1.0 / 90.0;
        let h = 1440;

        // Hover at (900, 500) then recoil 15 px downward right as trigger engages.
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((900, 500)), false, dt, h), Some((900, 500)));
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((901, 500)), false, dt, h), Some((901, 500)));
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((904, 515)), true, dt, h), Some((900, 500)));
        assert!(pointer.click.is_pinned());

        // Jitter while holding stays pinned at (900, 500).
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((892, 520)), true, dt, h), Some((900, 500)));
        // Clean release emits (900, 500).
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((908, 514)), false, dt, h), Some((900, 500)));

        // Second click 110 ms later 20 px away locks onto (900, 500) for Windows double-click.
        for _ in 0..10 {
            let _ = stabilize_desktop_hit(&mut pointer, Some(1), Some((914, 514)), false, dt, h);
        }
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((914, 514)), true, dt, h), Some((900, 500)));

        // Intentional drag 60 px right breaks out of the deadzone immediately.
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(1), Some((960, 514)), true, dt, h), Some((960, 514)));
        assert!(pointer.click.is_dragging());

        // Switching hands resets click state so a left-hand click never snaps to a right-hand click.
        assert_eq!(stabilize_desktop_hit(&mut pointer, Some(0), Some((905, 505)), true, dt, h), Some((905, 505)));
    }

    #[test]
    fn move_tool_hold_translates_without_yaw_and_captures_above_panel() {
        let mut menu = SceneMenu::default();
        menu.yaw_deg = 12.0;
        let target = panel_target(1920, 1080, &menu);
        // Ray aimed at the Move icon above the top edge of the screen misses the panel rectangle...
        let above_dir = unit3([0.0, target.panel_height_m * 0.5 + 0.15, -target.distance_m]).unwrap();
        assert!(ray_hit_panel(target, PanelRay { origin: [0.0, crate::scene_panel::STANDING_Y, 0.0], dir: above_dir }).is_none());
        // ...but grip_from_target still captures the Move hold cleanly.
        let start_origin = [0.0, 1.2, -0.4];
        let mut hold = ToolHold {
            slot: 1,
            code: 1,
            prev: HandSample { origin: start_origin, forward: above_dir },
            travel: [0.0; 3],
            grip: Some(grip_from_target(target, start_origin, 0.0)),
        };
        // Sweep hand far right and twist aim 60 degrees sideways: screen moves right, yaw stays 12.0.
        let twisted_dir = unit3([0.866, 0.0, -0.5]).unwrap();
        let changed = step_hold(&mut menu, &mut hold, [0.25, 1.35, -0.4], twisted_dir, 1920, 1080);
        assert!(changed);
        assert!(menu.x_m > 0.5, "x_m={}", menu.x_m);
        assert!(menu.height > 0.3, "height={}", menu.height);
        assert_eq!(menu.yaw_deg, 12.0, "Move tool must never rotate screen yaw");
    }
}
