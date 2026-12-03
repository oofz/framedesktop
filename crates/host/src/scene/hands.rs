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
use super::session::*;

/// Left and right controller rays. The pose is the frame pose when it is
/// valid, otherwise the pose that came with the button state. Forward is
/// the device's local -Z.
pub(super) fn hand_aims(vr: &Vr, poses: &[sys::TrackedDevicePose_t]) -> [Option<HandAim>; 2] {
    let mut hands = [None, None];
    unsafe {
        let Some(role_of) = (*vr.system).GetControllerRoleForTrackedDeviceIndex else {
            return hands;
        };
        let Some(state_with_pose) = (*vr.system).GetControllerStateWithPose else {
            return hands;
        };
        let count = (sys::k_unMaxTrackedDeviceCount as u32).min(poses.len() as u32);
        for index in 0..count {
            let role = role_of(index);
            let slot = if role == sys::ETrackedControllerRole_TrackedControllerRole_LeftHand {
                0
            } else if role == sys::ETrackedControllerRole_TrackedControllerRole_RightHand {
                1
            } else {
                continue;
            };
            let mut state = sys::VRControllerState_t::default();
            let mut pose = sys::TrackedDevicePose_t::default();
            let ok = state_with_pose(
                sys::ETrackingUniverseOrigin_TrackingUniverseStanding,
                index,
                &mut state,
                std::mem::size_of::<sys::VRControllerState_t>() as u32,
                &mut pose,
            );
            if !ok {
                continue;
            }
            let tracking = if poses.get(index as usize).is_some_and(|item| item.bPoseIsValid) {
                poses[index as usize].mDeviceToAbsoluteTracking
            } else if pose.bPoseIsValid {
                pose.mDeviceToAbsoluteTracking
            } else {
                continue;
            };
            let m = tracking.m;
            let (origin, dir) = aim_from_tip(vr, index, &mut state, &tracking);
            let (_, stick_y) = stick_axis(vr, index, &state);
            hands[slot] = Some(HandAim {
                role: role as i32,
                index,
                origin,
                dir,
                pose: from_hmd34(&tracking),
                grip: button_down(state.ulButtonPressed, sys::EVRButtonId_k_EButton_Grip),
                trigger: button_down(state.ulButtonPressed, sys::EVRButtonId_k_EButton_SteamVR_Trigger),
                yaw: aim_yaw(dir),
                stick_y,
            });
        }
    }
    hands
}

/// SteamVR's pointer starts at the controller `tip` component, aimed along that
/// component's local -Z. The raw device origin sits in the body, so a ray from
/// there leaves through the top of the model.
pub(super) fn aim_from_tip(
    vr: &Vr,
    index: u32,
    state: &mut sys::VRControllerState_t,
    device: &sys::HmdMatrix34_t,
) -> ([f32; 3], [f32; 3]) {
    let origin = [device.m[0][3], device.m[1][3], device.m[2][3]];
    let dir = controller_forward([device.m[0][2], device.m[1][2], device.m[2][2]]);
    if vr.models.is_null() {
        return (origin, dir);
    }
    let Some(name) = render_model_name(vr, index) else {
        return (origin, dir);
    };
    let Ok(model) = CString::new(name) else {
        return (origin, dir);
    };
    unsafe {
        let Some(get) = (*vr.models).GetComponentState else {
            return (origin, dir);
        };
        for component in ["tip", "laser", "point"] {
            let Ok(name) = CString::new(component) else { continue };
            let mut mode = sys::RenderModel_ControllerMode_State_t::default();
            let mut pose = sys::RenderModel_ComponentState_t::default();
            let ok = get(model.as_ptr() as *mut _, name.as_ptr() as *mut _, state, &mut mode, &mut pose);
            if !ok {
                continue;
            }
            let world = mul(from_hmd34(device), from_hmd34(&pose.mTrackingToComponentLocal));
            let tip = [world[0][3], world[1][3], world[2][3]];
            let aim = controller_forward([world[0][2], world[1][2], world[2][2]]);
            if unit3(aim).is_some() && tip.iter().all(|value| value.is_finite()) {
                return (tip, aim);
            }
        }
    }
    (origin, dir)
}

pub(super) fn poll_right_controller(vr: &Vr) -> Sample {
    unsafe {
        let Some(role_of) = (*vr.system).GetControllerRoleForTrackedDeviceIndex else {
            return Sample::default();
        };
        let Some(state_with_pose) = (*vr.system).GetControllerStateWithPose else {
            return Sample::default();
        };
        let count = sys::k_unMaxTrackedDeviceCount as u32;
        for index in 0..count {
            if role_of(index) != sys::ETrackedControllerRole_TrackedControllerRole_RightHand {
                continue;
            }
            let mut state = sys::VRControllerState_t::default();
            let mut pose = sys::TrackedDevicePose_t::default();
            let ok = state_with_pose(
                sys::ETrackingUniverseOrigin_TrackingUniverseStanding,
                index,
                &mut state,
                std::mem::size_of::<sys::VRControllerState_t>() as u32,
                &mut pose,
            );
            if !ok {
                return Sample::default();
            }
            let (stick_x, stick_y) = stick_axis(vr, index, &state);
            return Sample {
                menu_down: button_down(state.ulButtonPressed, sys::EVRButtonId_k_EButton_ApplicationMenu),
                accept_down: button_down(state.ulButtonPressed, sys::EVRButtonId_k_EButton_A),
                stick_x,
                stick_y,
            };
        }
    }
    Sample::default()
}

/// Picks the controller's active joystick or trackpad axis (`rAxis[0..5]`),
/// skipping triggers. Handles both single-stick controllers (`rAxis[0]`) and
/// dual trackpad+joystick controllers such as Valve Index (`rAxis[2]`).
fn stick_axis(vr: &Vr, index: u32, state: &sys::VRControllerState_t) -> (f32, f32) {
    let mut best = (0.0f32, 0.0f32);
    let mut best_sq = -1.0f32;
    let mut found_typed = false;
    unsafe {
        if let Some(get_i32) = (*vr.system).GetInt32TrackedDeviceProperty {
            for axis_idx in 0..state.rAxis.len() {
                let mut err = sys::ETrackedPropertyError_TrackedProp_Success;
                let prop = sys::ETrackedDeviceProperty_Prop_Axis0Type_Int32
                    + axis_idx as sys::ETrackedDeviceProperty;
                let kind = get_i32(index, prop, &mut err);
                if err != sys::ETrackedPropertyError_TrackedProp_Success {
                    continue;
                }
                if kind == sys::EVRControllerAxisType_k_eControllerAxis_Joystick
                    || kind == sys::EVRControllerAxisType_k_eControllerAxis_TrackPad
                {
                    found_typed = true;
                    let a = state.rAxis[axis_idx];
                    let sq = a.x * a.x + a.y * a.y;
                    if sq > best_sq {
                        best_sq = sq;
                        best = (a.x, a.y);
                    }
                }
            }
        }
    }
    if found_typed {
        best
    } else {
        (state.rAxis[0].x, state.rAxis[0].y)
    }
}

/// Left application button. OpenVR has no Y id; on a touch controller this
/// is Y, and the right application button stays the sheet.
pub(super) fn keyboard_toggle_down(vr: &Vr) -> bool {
    unsafe {
        let Some(role_of) = (*vr.system).GetControllerRoleForTrackedDeviceIndex else {
            return false;
        };
        let Some(state_with_pose) = (*vr.system).GetControllerStateWithPose else {
            return false;
        };
        let count = sys::k_unMaxTrackedDeviceCount as u32;
        for index in 0..count {
            if role_of(index) != sys::ETrackedControllerRole_TrackedControllerRole_LeftHand {
                continue;
            }
            let mut state = sys::VRControllerState_t::default();
            let mut pose = sys::TrackedDevicePose_t::default();
            let ok = state_with_pose(
                sys::ETrackingUniverseOrigin_TrackingUniverseStanding,
                index,
                &mut state,
                std::mem::size_of::<sys::VRControllerState_t>() as u32,
                &mut pose,
            );
            if !ok {
                return false;
            }
            return button_down(state.ulButtonPressed, sys::EVRButtonId_k_EButton_ApplicationMenu);
        }
    }
    false
}

pub(super) fn button_down(pressed: u64, id: sys::EVRButtonId) -> bool {
    let id = id as u32;
    id < 64 && (pressed & (1u64 << id)) != 0
}

pub(super) fn aim_yaw(dir: [f32; 3]) -> f32 {
    dir[0].atan2(-dir[2]).to_degrees()
}


pub(super) fn render_model_name(vr: &Vr, index: u32) -> Option<String> {
    unsafe {
        let get = (*vr.system).GetStringTrackedDeviceProperty?;
        let mut buf = [0u8; 256];
        let mut err = sys::ETrackedPropertyError_TrackedProp_Success;
        let n = get(
            index,
            sys::ETrackedDeviceProperty_Prop_RenderModelName_String,
            buf.as_mut_ptr() as *mut _,
            buf.len() as u32,
            &mut err,
        );
        if err != sys::ETrackedPropertyError_TrackedProp_Success || n <= 1 {
            return None;
        }
        let end = buf.iter().position(|byte| *byte == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }
}

