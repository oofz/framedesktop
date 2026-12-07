use std::sync::atomic::Ordering;

use anyhow::{Context, Result};
use openvr_sys as sys;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;

use crate::capture::Capture;
use crate::scene_panel::{menu_sheet_mesh, model_matrix, panel_mesh, width_metres, PanelVertex};

use super::beam::*;
use super::extras::extra_bar_hot;
use super::gpu::*;
use super::grips::extra_pixels;
use super::hands::render_model_name;
use super::icons::*;
use super::math::*;
use super::models::ModelCache;
use super::pointer::PointerView;
use super::session::*;
use super::{ExtraScreen, FAR_M, NEAR_M};

pub(super) fn draw_and_submit(
    vr: &Vr,
    capture: &Capture,
    gpu: &mut Gpu,
    desktop: Option<&DesktopTex>,
    poses: &[sys::TrackedDevicePose_t],
    model: Mat4,
    sharpen: f32,
    gamma: f32,
    look: crate::gamelook::Look,
    theme: u8,
    time_s: f32,
    open_t: f32,
    bar_fade: f32,
    icon_fade: f32,
    keyboard_open: bool,
    curve: f32,
    panel_w: f32,
    panel_h: f32,
    distance_m: f32,
    view: &PointerView,
    hands: &[Option<HandAim>; 2],
    controllers: &ModelCache,
    extras: &[ExtraScreen],
    keyboard: Option<crate::scene_keyboard::Draw>,
    logged_submit: &mut bool,
) -> Result<()> {
    let context = &capture.context;
    let head = hmd_matrix(poses);
    let look_base_srv = if look.mix > 0.0 {
        if let Some(desktop) = desktop {
            match gpu.game_look.prepare(&capture.device, context, desktop, &look) {
                Ok(srv) => Some(srv),
                Err(err) => {
                    crate::devlog::error(format!("scene game look prepare: {err:#}"));
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    let eyes = gpu.eyes.as_ref().context("eye targets")?;
    let show_menu = open_t > 0.001 && gpu.menu_srv.is_some();
    unsafe {
        let stride = std::mem::size_of::<PanelVertex>() as u32;
        context.IASetInputLayout(&gpu.layout);
        context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.VSSetConstantBuffers(0, Some(&[Some(gpu.constants.clone())]));
        context.VSSetConstantBuffers(1, Some(&[Some(gpu.sharpen_cb.clone())]));
        context.PSSetConstantBuffers(1, Some(&[Some(gpu.sharpen_cb.clone())]));
        context.PSSetSamplers(0, Some(&[Some(gpu.sampler.clone())]));
        context.RSSetState(&gpu.raster);
        context.OMSetDepthStencilState(&gpu.depth_state, 0);
        for eye in eyes {
            let (projection, eye_to_head) = eye_matrices(vr, eye.eye)?;
            let vp = view_projection(projection, eye_to_head, head);
            let eye_m = mul(head, eye_to_head);
            let eye_pos = [eye_m[0][3], eye_m[1][3], eye_m[2][3]];
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: gpu.eye_w as f32,
                Height: gpu.eye_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.OMSetRenderTargets(Some(&[Some(eye.view.clone())]), &eye.depth_view);
            context.ClearRenderTargetView(&eye.view, &[0.0, 0.0, 0.0, 1.0]);
            context.ClearDepthStencilView(&eye.depth_view, D3D11_CLEAR_DEPTH.0, 1.0, 0);
            context.VSSetShader(&gpu.vs, None);
            if theme > 0 {
                let head_pos = [head[0][3], head[1][3], head[2][3]];
                let sky_idx = (theme as usize).saturating_sub(1).min(gpu.sky_ps.len() - 1);
                set_mvp(context, gpu, mul(vp, sky_place(head_pos)));
                context.VSSetShader(&gpu.sky_vs, None);
                context.PSSetShader(&gpu.sky_ps[sky_idx], None);
                context.OMSetDepthStencilState(&gpu.ui_depth, 0);
                set_params(context, gpu, [theme as f32, time_s, 0.0, 0.0]);
                bind_geometry(context, &gpu.sky_vb, &gpu.sky_ib, stride);
                context.DrawIndexed(gpu.sky_index_count, 0, 0);
                context.VSSetShader(&gpu.vs, None);
                context.OMSetDepthStencilState(&gpu.depth_state, 0);
            }
            context.PSSetShader(&gpu.ps, None);
            let mut overwrote = false;
            for extra in extras {
                let Some(tex) = extra.desktop.as_ref() else { continue };
                let (ew, eh) = extra_pixels(extra);
                let (mw, mh) = quad_size(ew, eh, width_metres(extra.pose.distance, extra.pose.width_deg));
                let mesh = panel_mesh(mw, mh, extra.pose.curve);
                write_dynamic(context, &gpu.panel_vb, gpu.panel_vb_cap, pod_bytes(&mesh.vertices))?;
                write_dynamic(context, &gpu.panel_ib, gpu.panel_ib_cap, pod_bytes(&mesh.indices))?;
                overwrote = true;
                let extra_model = model_matrix(
                    extra.pose.x_m,
                    extra.pose.height,
                    extra.pose.distance,
                    extra.pose.tilt_deg,
                    extra.pose.yaw_deg,
                );
                set_mvp(context, gpu, mul(vp, extra_model));
                set_params(context, gpu, [sharpen, gamma, 0.0, 0.0]);
                context.PSSetShaderResources(0, Some(&[Some(tex.view.clone())]));
                bind_geometry(context, &gpu.panel_vb, &gpu.panel_ib, stride);
                context.DrawIndexed(gpu.panel_index_count, 0, 0);
                let extra_tools = if extra_bar_hot(extra, hands) {
                    gpu.tools_srv.clone()
                } else {
                    gpu.tools_hint_srv.clone()
                };
                if let Some(tools) = extra_tools {
                    let quad = crate::scene_panel::tools_quad(mh, extra.pose.distance);
                    write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&quad) as u32, pod_bytes(&quad))?;
                    set_params(context, gpu, [0.0, 0.0, 0.0, 0.0]);
                    draw_ui_quad(context, gpu, &tools, stride)?;
                }
            }
            if overwrote {
                let mesh = panel_mesh(panel_w, panel_h, curve);
                write_dynamic(context, &gpu.panel_vb, gpu.panel_vb_cap, pod_bytes(&mesh.vertices))?;
                write_dynamic(context, &gpu.panel_ib, gpu.panel_ib_cap, pod_bytes(&mesh.indices))?;
            }
            if let Some(desktop) = desktop {
                set_mvp(context, gpu, mul(vp, model));
                if let Some(base_srv) = look_base_srv.as_ref() {
                    context.PSSetShader(&gpu.game_look.composite_ps, None);
                    context.PSSetConstantBuffers(2, Some(&[Some(gpu.game_look.look_cb.clone())]));
                    context.PSSetSamplers(1, Some(&[Some(gpu.game_look.linear_sampler.clone())]));
                    context.PSSetShaderResources(
                        0,
                        Some(&[Some(desktop.view.clone()), Some(base_srv.clone())]),
                    );
                    bind_geometry(context, &gpu.panel_vb, &gpu.panel_ib, stride);
                    context.DrawIndexed(gpu.panel_index_count, 0, 0);
                    context.PSSetShaderResources(1, Some(&[None]));
                    context.PSSetShader(&gpu.ps, None);
                } else {
                    set_params(context, gpu, [sharpen, gamma, 0.0, 0.0]);
                    context.PSSetShaderResources(0, Some(&[Some(desktop.view.clone())]));
                    bind_geometry(context, &gpu.panel_vb, &gpu.panel_ib, stride);
                    context.DrawIndexed(gpu.panel_index_count, 0, 0);
                }
            }
            if let Some(keyboard) = keyboard.as_ref() {
                draw_keyboard(context, gpu, vp, stride, keyboard)?;
            }
            {
                let quad = crate::scene_panel::bar_quad(panel_h, distance_m);
                let mut wrote_bar = false;
                if bar_fade < 0.98 {
                    if let Some(hint) = gpu.bar_hint_srv.clone() {
                        write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&quad) as u32, pod_bytes(&quad))?;
                        wrote_bar = true;
                        set_mvp(context, gpu, mul(vp, model));
                        set_params(context, gpu, [(1.0 - bar_fade).clamp(0.01, 1.0), 0.0, 0.0, 0.0]);
                        draw_ui_quad(context, gpu, &hint, stride)?;
                    }
                }
                if bar_fade > 0.02 {
                    if let Some(bar_view) = gpu.bar_srv.clone() {
                        if !wrote_bar {
                            write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&quad) as u32, pod_bytes(&quad))?;
                            set_mvp(context, gpu, mul(vp, model));
                        }
                        set_params(context, gpu, [bar_fade.clamp(0.01, 1.0), 0.0, 0.0, 0.0]);
                        draw_ui_quad(context, gpu, &bar_view, stride)?;
                    }
                }
            }
            if show_menu {
                if let Some(menu_view) = gpu.menu_srv.clone() {
                    let sheet = menu_sheet_mesh(panel_w, panel_h, curve, open_t, distance_m);
                    write_dynamic(context, &gpu.sheet_vb, gpu.sheet_vb_cap, pod_bytes(&sheet.vertices))?;
                    set_mvp(context, gpu, mul(vp, model));
                    set_params(context, gpu, [0.0, 0.0, 0.0, 0.0]);
                    context.PSSetShader(&gpu.ui_ps, None);
                    context.OMSetBlendState(&gpu.blend, None, 0xffff_ffff);
                    context.OMSetDepthStencilState(&gpu.ui_depth, 0);
                    context.PSSetShaderResources(0, Some(&[Some(menu_view)]));
                    bind_geometry(context, &gpu.sheet_vb, &gpu.sheet_ib, stride);
                    context.DrawIndexed(gpu.sheet_index_count, 0, 0);
                    context.PSSetShader(&gpu.ps, None);
                    context.OMSetBlendState(None, None, 0xffff_ffff);
                    context.OMSetDepthStencilState(&gpu.depth_state, 0);
                }
            }
            if crate::state::SHOW_FPS.load(Ordering::Relaxed) {
                if let Some(stats) = gpu.stats_srv.clone() {
                    let badge = stats_quad(panel_h, distance_m);
                    write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&badge) as u32, pod_bytes(&badge))?;
                    set_mvp(context, gpu, mul(vp, model));
                    set_params(context, gpu, [0.0, 0.0, 0.0, 0.0]);
                    draw_ui_quad(context, gpu, &stats, stride)?;
                }
            }
            if !keyboard_open {
                let quad = crate::scene_panel::tools_quad(panel_h, distance_m);
                let mut wrote_tools = false;
                if icon_fade < 0.98 {
                    if let Some(hint) = gpu.tools_hint_srv.clone() {
                        write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&quad) as u32, pod_bytes(&quad))?;
                        wrote_tools = true;
                        set_mvp(context, gpu, mul(vp, model));
                        set_params(context, gpu, [(1.0 - icon_fade).clamp(0.01, 1.0), 0.0, 0.0, 0.0]);
                        draw_ui_quad(context, gpu, &hint, stride)?;
                    }
                }
                if icon_fade > 0.02 {
                    if let Some(tools) = gpu.tools_srv.clone() {
                        if !wrote_tools {
                            write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&quad) as u32, pod_bytes(&quad))?;
                            set_mvp(context, gpu, mul(vp, model));
                        }
                        set_params(context, gpu, [icon_fade.clamp(0.01, 1.0), 0.0, 0.0, 0.0]);
                        draw_ui_quad(context, gpu, &tools, stride)?;
                    }
                }
            }
            context.PSSetShader(&gpu.flat_ps, None);
            set_params(context, gpu, [0.45, 0.42, 0.38, 1.0]);
            for hand in hands.iter().flatten() {
                let Some(name) = render_model_name(vr, hand.index) else { continue };
                let Some(mesh) = controllers.meshes.iter().find(|mesh| mesh.name == name) else { continue };
                set_mvp(context, gpu, mul(vp, hand.pose));
                bind_geometry(context, &mesh.vb, &mesh.ib, stride);
                context.DrawIndexed(mesh.count, 0, 0);
            }
            set_mvp(context, gpu, vp);
            context.OMSetBlendState(&gpu.blend, None, 0xffff_ffff);
            context.OMSetDepthStencilState(&gpu.ui_depth, 0);
            // Brand light purple #D0BCFF [0.816, 0.737, 1.0] at sleek 58% translucency.
            set_params(context, gpu, [0.816, 0.737, 1.0, 0.58]);
            for (slot, hand) in hands.iter().enumerate() {
                let Some(hand) = hand else { continue };
                let Some(end) = view.laser_to[slot] else { continue };
                context.PSSetShader(&gpu.beam_ps, None);
                let start = add3(hand.origin, scale3(unit3(hand.dir).unwrap_or([0.0, 0.0, -1.0]), 0.02));
                let ribbon = laser_ribbon(start, end, eye_pos);
                write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&ribbon) as u32, pod_bytes(&ribbon))?;
                bind_geometry(context, &gpu.quad_vb, &gpu.menu_ib, stride);
                context.DrawIndexed(gpu.menu_index_count, 0, 0);
                context.PSSetShader(&gpu.dot_ps, None);
                let dot = cursor_dot(end, eye_pos, 0.016);
                write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&dot) as u32, pod_bytes(&dot))?;
                bind_geometry(context, &gpu.quad_vb, &gpu.menu_ib, stride);
                context.DrawIndexed(gpu.menu_index_count, 0, 0);
            }
            context.OMSetBlendState(None, None, 0xffff_ffff);
            context.OMSetDepthStencilState(&gpu.depth_state, 0);
            context.PSSetShader(&gpu.flat_ps, None);
        }
        context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
        context.PSSetShaderResources(0, Some(&[None, None]));
        context.Flush();
        let submit = (*vr.compositor).Submit.context("Submit missing")?;
        for eye in eyes {
            let mut tex = sys::Texture_t {
                handle: Interface::as_raw(&eye.texture) as *mut _,
                eType: sys::ETextureType_TextureType_DirectX,
                eColorSpace: sys::EColorSpace_ColorSpace_Gamma,
            };
            let err = submit(
                eye.eye,
                &mut tex,
                std::ptr::null_mut(),
                sys::EVRSubmitFlags_Submit_Default,
            );
            if err != sys::EVRCompositorError_VRCompositorError_None && !*logged_submit {
                *logged_submit = true;
                crate::devlog::error(format!("scene submit failed ({err})"));
            }
        }
    }
    Ok(())
}

fn draw_ui_quad(context: &ID3D11DeviceContext, gpu: &Gpu, view: &ID3D11ShaderResourceView, stride: u32) -> Result<()> {
    unsafe {
        context.PSSetShader(&gpu.ui_ps, None);
        context.OMSetBlendState(&gpu.blend, None, 0xffff_ffff);
        context.OMSetDepthStencilState(&gpu.ui_depth, 0);
        context.PSSetShaderResources(0, Some(&[Some(view.clone())]));
        bind_geometry(context, &gpu.quad_vb, &gpu.menu_ib, stride);
        context.DrawIndexed(gpu.menu_index_count, 0, 0);
        context.PSSetShader(&gpu.ps, None);
        context.OMSetBlendState(None, None, 0xffff_ffff);
        context.OMSetDepthStencilState(&gpu.depth_state, 0);
    }
    Ok(())
}

fn draw_keyboard(
    context: &ID3D11DeviceContext,
    gpu: &Gpu,
    vp: Mat4,
    stride: u32,
    keyboard: &crate::scene_keyboard::Draw,
) -> Result<()> {
    let Some(srv) = gpu.kb_srv.clone() else {
        return Ok(());
    };
    write_dynamic(context, &gpu.quad_vb, std::mem::size_of_val(&keyboard.verts) as u32, pod_bytes(&keyboard.verts))?;
    set_mvp(context, gpu, mul(vp, keyboard.model));
    set_params(context, gpu, [0.0, 0.0, 0.0, 0.0]);
    draw_ui_quad(context, gpu, &srv, stride)
}

pub(super) fn set_mvp(context: &ID3D11DeviceContext, gpu: &Gpu, mvp: Mat4) {
    let packed = column_major(mvp);
    unsafe {
        context.UpdateSubresource(&gpu.constants, 0, None, packed.as_ptr() as *const _, 0, 0);
    }
}

pub(super) fn set_params(context: &ID3D11DeviceContext, gpu: &Gpu, params: [f32; 4]) {
    unsafe {
        context.UpdateSubresource(&gpu.sharpen_cb, 0, None, params.as_ptr() as *const _, 0, 0);
    }
}

pub(super) fn bind_geometry(context: &ID3D11DeviceContext, vertices: &ID3D11Buffer, indices: &ID3D11Buffer, stride: u32) {
    unsafe {
        let offset = 0u32;
        let buffers = [Some(vertices.clone())];
        context.IASetVertexBuffers(0, 1, Some(buffers.as_ptr()), Some(&stride), Some(&offset));
        context.IASetIndexBuffer(indices, DXGI_FORMAT_R32_UINT, 0);
    }
}

pub(super) fn eye_matrices(vr: &Vr, eye: sys::EVREye) -> Result<(Mat4, Mat4)> {
    unsafe {
        let projection = (*vr.system).GetProjectionMatrix.context("GetProjectionMatrix missing")?;
        let to_head = (*vr.system).GetEyeToHeadTransform.context("GetEyeToHeadTransform missing")?;
        Ok((from_hmd44(&projection(eye, NEAR_M, FAR_M)), from_hmd34(&to_head(eye))))
    }
}
