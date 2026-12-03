#![allow(unused_imports)]
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use framedesktop_protocol::{Button, MouseMove, BUTTON_LEFT};
use openvr_sys as sys;
use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D::ID3DInclude;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT,
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};

use crate::capture::{Capture, CursorFrame};
use crate::input::{apply_button, apply_mouse, desktop_point, MonitorRect};
use framedesktop_protocol::screen::grip_stick_width;

use crate::scene_menu::{format_compact, MenuUpdate, Sample, SceneMenu, ToolMotion, WIDTH_MAX, WIDTH_MIN};
use crate::scene_panel::{
    controller_forward, degrees_from_metres, grip_place, hand_span, menu_hit_uv, menu_indices, menu_sheet_mesh,
    model_matrix, placement_delta, panel_hit_uv, panel_mesh, ray_hit_panel, reveal_band_hit, tool_hit, tool_icons,
    width_from_hand_span, width_metres, GripGrab, HandSample, PanelRay, PanelTarget, PanelVertex, RayHit, Tool,
};
use crate::scene_screens::{self, ScreenPose};

use super::math::*;
use super::{APP_KEY, EYE_MAX_AXIS, ExtraScreen, FAR_M, GripFollow, MeshKey, NEAR_M};

use super::beam::*;
use super::hands::*;
use super::panel_metres;
use super::session::*;

pub(super) fn panel_target(px_w: u32, px_h: u32, menu: &SceneMenu) -> PanelTarget {
    let (width_m, panel_height_m) = panel_metres(px_w, px_h, menu);
    PanelTarget {
        x_m: menu.x_m,
        height_m: menu.height,
        distance_m: menu.distance,
        tilt_deg: menu.tilt_deg,
        yaw_deg: menu.yaw_deg,
        width_m,
        panel_height_m,
    }
}

/// One grip moves the panel the ray hits. Push and pull change distance and
/// keep the screen's physical size, so it grows as it comes closer. A twist
/// of the aim yaws it. While that grip is held, the same hand's stick Y
/// changes angular width. Stick X is not read. Both grips scale the main
/// screen's angular width from the hand span.
pub(super) fn follow_grips(
    vr: &Vr,
    poses: &[sys::TrackedDevicePose_t],
    menu: &mut SceneMenu,
    px_w: u32,
    px_h: u32,
    extras: &mut [ExtraScreen],
    state: &mut GripFollow,
    dt: f32,
) -> bool {
    let hands = hand_aims(vr, poses);
    let gripping: Vec<HandAim> = hands.into_iter().flatten().filter(|hand| hand.grip).collect();
    if gripping.len() >= 2 {
        state.role = None;
        state.grab = None;
        state.which = None;
        let span = hand_span(gripping[0].origin, gripping[1].origin);
        if !state.resizing {
            state.resizing = true;
            state.base_span = span;
            state.base_width = menu.width_deg;
        }
        let width = width_from_hand_span(state.base_width, state.base_span, span, WIDTH_MIN, WIDTH_MAX);
        let x = menu.x_m;
        let height = menu.height;
        let distance = menu.distance;
        return menu.apply_grip_pose(x, height, distance, width);
    }
    state.resizing = false;
    if gripping.len() == 1 {
        let hand = &gripping[0];
        let ray = PanelRay { origin: hand.origin, dir: hand.dir };
        let grab = if state.role == Some(hand.role) {
            state.grab
        } else if let Some((which, grab)) = grab_screen(menu, px_w, px_h, extras, ray, hand.yaw) {
            state.role = Some(hand.role);
            state.which = which;
            state.grab = Some(grab);
            Some(grab)
        } else {
            state.role = None;
            state.which = None;
            state.grab = None;
            None
        };
        let Some(grab) = grab else {
            return false;
        };
        let moved = grip_place(grab, hand.origin, hand.yaw);
        let width = resize_held(state, moved.distance_m, hand.stick_y, dt);
        if let Some(index) = state.which {
            let Some(extra) = extras.get_mut(index) else {
                return false;
            };
            extra.pose.x_m = moved.x_m;
            extra.pose.height = moved.height_m;
            extra.pose.distance = moved.distance_m;
            extra.pose.yaw_deg = moved.yaw_deg;
            extra.pose.width_deg = width;
            extra.pose.clamp();
            return true;
        }
        let placed = menu.apply_grip_pose(moved.x_m, moved.height_m, moved.distance_m, width);
        let yawed = menu.set_yaw(moved.yaw_deg);
        return placed || yawed;
    }
    state.role = None;
    state.which = None;
    state.grab = None;
    false
}

/// Angular width after this frame's stick, and the physical width the next
/// frame keeps. A stick inside the deadzone leaves the grabbed size alone.
fn resize_held(state: &mut GripFollow, distance_m: f32, stick_y: f32, dt: f32) -> f32 {
    let Some(grab) = state.grab.as_mut() else {
        return WIDTH_MIN;
    };
    let width = degrees_from_metres(distance_m, grab.width_m);
    let sized = grip_stick_width(width, stick_y, dt, WIDTH_MIN, WIDTH_MAX);
    if sized.to_bits() != width.to_bits() {
        let distance = if distance_m.is_finite() && distance_m > 0.05 { distance_m } else { 0.05 };
        grab.width_m = width_metres(distance, sized);
    }
    sized
}

pub(super) fn grab_screen(
    menu: &SceneMenu,
    px_w: u32,
    px_h: u32,
    extras: &[ExtraScreen],
    ray: PanelRay,
    hand_yaw: f32,
) -> Option<(Option<usize>, GripGrab)> {
    let mut best: Option<(f32, Option<usize>, GripGrab)> = None;
    let primary = panel_target(px_w, px_h, menu);
    if let Some(grab) = grab_from_ray(primary, ray, hand_yaw) {
        best = Some((grab.along, None, grab));
    }
    for (index, extra) in extras.iter().enumerate() {
        let (ew, eh) = extra_pixels(extra);
        let target = pose_target(&extra.pose, ew, eh);
        let Some(grab) = grab_from_ray(target, ray, hand_yaw) else {
            continue;
        };
        if best.as_ref().is_none_or(|best| grab.along < best.0) {
            best = Some((grab.along, Some(index), grab));
        }
    }
    best.map(|(_, which, grab)| (which, grab))
}

pub(super) fn grab_from_ray(target: PanelTarget, ray: PanelRay, hand_yaw: f32) -> Option<GripGrab> {
    let hit = ray_hit_panel(target, ray)?;
    Some(grip_from_hit(target, ray.origin, hit, hand_yaw))
}


pub(super) fn grip_from_hit(target: PanelTarget, origin: [f32; 3], hit: RayHit, hand_yaw: f32) -> GripGrab {
    GripGrab {
        local_x: hit.local_x,
        local_y: hit.local_y,
        along: hit.along,
        origin,
        x_m: target.x_m,
        height_m: target.height_m,
        distance_m: target.distance_m,
        yaw_deg: target.yaw_deg,
        tilt_deg: target.tilt_deg,
        width_m: target.width_m,
        hand_yaw,
    }
}


pub(super) fn extra_pixels(extra: &ExtraScreen) -> (u32, u32) {
    if let Some(tex) = extra.desktop.as_ref() {
        return (tex.width.max(1), tex.height.max(1));
    }
    if let Some(cap) = extra.capture.as_ref() {
        return (cap.width.max(1), cap.height.max(1));
    }
    (1, 1)
}


pub(super) fn pose_target(pose: &ScreenPose, px_w: u32, px_h: u32) -> PanelTarget {
    let meters_w = width_metres(pose.distance, pose.width_deg);
    let (width_m, panel_height_m) = quad_size(px_w, px_h, meters_w);
    PanelTarget {
        x_m: pose.x_m,
        height_m: pose.height,
        distance_m: pose.distance,
        tilt_deg: pose.tilt_deg,
        yaw_deg: pose.yaw_deg,
        width_m,
        panel_height_m,
    }
}

