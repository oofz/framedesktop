//! Secondary room monitors: pose reconciliation, tool-strip hits,
//! and closest-screen ray picking.

use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext};

use crate::scene_menu::SceneMenu;
use crate::scene_panel::{
    model_matrix, ray_hit_panel, reveal_band_hit, tool_hit, width_metres, PanelRay, RayHit, Tool,
};
use crate::scene_screens::{self, ScreenPose};

use super::beam::HandAim;
use super::grips::{extra_pixels, pose_target};
use super::math::{local_ray, Mat4};
use super::panel_metres;
use super::pointer::desktop_px;
use super::session::quad_size;
use super::ExtraScreen;

pub(super) fn extra_model(extra: &ExtraScreen) -> Mat4 {
    model_matrix(
        extra.pose.x_m,
        extra.pose.height,
        extra.pose.distance,
        extra.pose.tilt_deg,
        extra.pose.yaw_deg,
    )
}

pub(super) fn extra_tool(extras: &[ExtraScreen], hand: &HandAim) -> Option<(usize, Tool)> {
    let mut best: Option<(f32, usize, Tool)> = None;
    for (index, extra) in extras.iter().enumerate() {
        let (ew, eh) = extra_pixels(extra);
        let (mw, mh) = quad_size(ew, eh, width_metres(extra.pose.distance, extra.pose.width_deg));
        let (origin, dir) = local_ray(extra_model(extra), hand.origin, hand.dir);
        let Some(tool) = tool_hit(origin, dir, mw, mh, extra.pose.distance) else { continue };
        let along = ray_hit_panel(pose_target(&extra.pose, ew, eh), PanelRay { origin: hand.origin, dir: hand.dir })
            .map(|hit| hit.along)
            .unwrap_or(4.0);
        if best.as_ref().is_none_or(|item| along < item.0) {
            best = Some((along, index, tool));
        }
    }
    best.map(|(_, index, tool)| (index, tool))
}

pub(super) fn extra_bar_hot(extra: &ExtraScreen, hands: &[Option<HandAim>; 2]) -> bool {
    let (ew, eh) = extra_pixels(extra);
    let (mw, mh) = quad_size(ew, eh, width_metres(extra.pose.distance, extra.pose.width_deg));
    let model = extra_model(extra);
    hands.iter().flatten().any(|hand| {
        let (origin, dir) = local_ray(model, hand.origin, hand.dir);
        reveal_band_hit(origin, dir, mw, mh) || tool_hit(origin, dir, mw, mh, extra.pose.distance).is_some()
    })
}

pub(super) fn raw_extra_hit(extras: &[ExtraScreen], hand: &HandAim) -> bool {
    extras.iter().any(|extra| {
        if extra.capture.is_none() {
            return false;
        }
        let (ew, eh) = extra_pixels(extra);
        let target = pose_target(&extra.pose, ew, eh);
        ray_hit_panel(target, PanelRay { origin: hand.origin, dir: hand.dir }).is_some()
    })
}

pub(super) fn closest_extra_point(
    extras: &[ExtraScreen],
    hands: &[Option<HandAim>; 2],
    soft: &[Option<[f32; 3]>; 2],
) -> Option<(usize, usize, (i32, i32), f32)> {
    let mut best: Option<(usize, usize, (i32, i32), f32)> = None;
    for (index, extra) in extras.iter().enumerate() {
        if extra.capture.is_none() {
            continue;
        }
        let (ew, eh) = extra_pixels(extra);
        let target = pose_target(&extra.pose, ew, eh);
        for (slot, hand) in hands.iter().enumerate() {
            let Some(hand) = hand else { continue };
            let dir = soft.get(slot).and_then(|dir| *dir).unwrap_or(hand.dir);
            let Some(hit) = ray_hit_panel(target, PanelRay { origin: hand.origin, dir }) else { continue };
            let px = local_to_px(hit, target.width_m, target.panel_height_m, ew, eh);
            if best.as_ref().is_none_or(|item| hit.along < item.3) {
                best = Some((index, slot, px, hit.along));
            }
        }
    }
    best
}

pub(super) fn local_to_px(hit: RayHit, width_m: f32, height_m: f32, px_w: u32, px_h: u32) -> (i32, i32) {
    let u = (hit.local_x / width_m.max(1e-4) + 0.5).clamp(0.0, 1.0);
    let v = (0.5 - hit.local_y / height_m.max(1e-4)).clamp(0.0, 1.0);
    desktop_px((u, v), px_w, px_h)
}

pub(super) fn store_screens(settings: &mut crate::settings::Settings, extras: &[ExtraScreen]) {
    let poses: Vec<ScreenPose> = extras.iter().map(|extra| extra.pose.clone()).collect();
    let text = scene_screens::format_screens(&poses);
    if let Ok(mut guard) = crate::state::SCENE_SCREENS.lock() {
        *guard = text.clone();
    }
    if settings.get("scene_screens") != Some(text.as_str()) {
        settings.set("scene_screens", &text);
    }
}

pub(super) fn reconcile_screens(
    extras: &mut Vec<ExtraScreen>,
    settings: &mut crate::settings::Settings,
    menu: &SceneMenu,
    px_w: u32,
    px_h: u32,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    primary: usize,
    seen: &mut u64,
) {
    let gen = crate::state::SCENE_SCREENS_GEN.load(Ordering::Relaxed);
    let primary_clash = extras.iter().any(|extra| extra.pose.monitor == primary);
    if gen == *seen && !primary_clash {
        return;
    }
    *seen = gen;
    let text = crate::state::SCENE_SCREENS
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .filter(|text| !text.is_empty())
        .or_else(|| settings.get("scene_screens").map(str::to_string))
        .unwrap_or_default();
    let mut poses = scene_screens::parse(&text);
    let before = poses.len();
    poses.retain(|pose| pose.monitor != primary);
    let (primary_w, _) = panel_metres(px_w, px_h, menu);
    let placed = scene_screens::place_unset(&mut poses, menu, primary_w);
    let mut next = Vec::new();
    for pose in poses {
        if let Some(pos) = extras.iter().position(|extra| extra.pose.monitor == pose.monitor) {
            let mut kept = extras.swap_remove(pos);
            kept.pose = pose;
            next.push(kept);
            continue;
        }
        let capture = match crate::capture::open_shared(device, context, pose.monitor) {
            Ok(capture) => Some(capture),
            Err(err) => {
                crate::devlog::error(format!("added screen {}: {err:#}", pose.monitor));
                None
            }
        };
        next.push(ExtraScreen { pose, capture, desktop: None });
    }
    *extras = next;
    if placed || extras.len() != before {
        store_screens(settings, extras);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_to_px_maps_panel_corners_and_clamps_out_of_bounds() {
        let top_left = local_to_px(RayHit { along: 2.0, local_x: -1.0, local_y: 0.5 }, 2.0, 1.0, 1920, 1080);
        assert_eq!(top_left, (0, 0));

        let bottom_right = local_to_px(RayHit { along: 2.0, local_x: 1.0, local_y: -0.5 }, 2.0, 1.0, 1920, 1080);
        assert_eq!(bottom_right, (1919, 1079));

        let clamped = local_to_px(RayHit { along: 2.0, local_x: 9.0, local_y: -9.0 }, 2.0, 1.0, 1920, 1080);
        assert_eq!(clamped, (1919, 1079));
    }
}
