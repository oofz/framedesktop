//! Swapchain lifecycle, GPU draw passes, and OpenXR layer submission.

/// Rebuild the desktop swapchain whenever none exists or its pixel dimensions
/// no longer match the current stream size.
pub(crate) fn should_rebuild_desktop_swap(current: Option<(u32, u32)>, want: (u32, u32)) -> bool {
    current != Some(want)
}

/// After 3 consecutive OpenXR `end_frame` rejections while submitting a
/// cylinder layer, permanently fall back to the eye mesh for this session.
pub(crate) fn record_cylinder_failure(failures: &mut u32) -> bool {
    *failures = failures.saturating_add(1);
    *failures == 3
}

#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use anyhow::{bail, Context};
    use openxr as xr;

    use super::{record_cylinder_failure, should_rebuild_desktop_swap};
    use crate::clientnet::{HostSight, Shared};
    use crate::compose::{
        beam_image, cursor_layer_for, cursor_overlay_state, cylinder_layer_for, desktop_layer_for,
        dot_image, dot_layer_for, hand_pointers, push_ready_quad, ray_layer_for, ui_bar_layer,
        ui_icon_layer, ui_keyboard_layer, ui_picker_layer, ui_settings_layer, ui_stats_layer,
        update_cursor_canvas, xr_handle,
    };
    use crate::curve;
    use crate::cursoroverlay;
    use crate::decodefault;
    use crate::devlog;
    use crate::extras;
    use crate::gamelook;
    use crate::grab::{Controls, Hand, Quat, Vec3};
    use crate::interaction::{idle_ray_endpoint, AimResult, InteractionState};
    use crate::layer::{
        self, placeholder_image, test_card, DrawKind, Gpu, Swap, CURSOR_TEX, PLACEHOLDER_H,
        PLACEHOLDER_W, UI_H, UI_W,
    };
    use crate::meshpass;
    use crate::picker_flow::PickerState;
    use crate::settings::ClientSettings;
    use crate::streamstats;
    use crate::submit;
    use crate::ui::{self, UiModel};
    use crate::ui_actions::stream_rate_now;
    use crate::uipanel;
    use crate::ux;
    use crate::vrstate;

    pub(crate) struct RenderState {
        pub(crate) projection: Option<Swap>,
        pub(crate) ui_swap: Option<Swap>,
        pub(crate) cursor_swap: Option<Swap>,
        pub(crate) dot_swap: Option<Swap>,
        pub(crate) ray_swap: Option<Swap>,
        pub(crate) desktop_swap: Option<Swap>,
        pub(crate) cursor_canvas: Option<cursoroverlay::CursorCanvas>,
        pub(crate) cursor_meta: (u32, u32, i32, i32),
        pub(crate) cursor_shape_sig: u64,
        pub(crate) dot_canvas: Vec<u8>,
        pub(crate) beam_canvas: Vec<u8>,
        pub(crate) pattern_rgba: Option<Vec<u8>>,
        pub(crate) placeholder_rgba: Vec<u8>,
        pub(crate) placeholder_fault: u8,
        pub(crate) ui_stamp: Option<u64>,
        pub(crate) slot: usize,
        pub(crate) uploaded: u64,
        pub(crate) uploaded_seq: u64,
        pub(crate) curve_logged: bool,
        pub(crate) use_cylinder: bool,
        pub(crate) cylinder_failures: u32,
        pub(crate) end_frame_errors: u64,
    }

    impl RenderState {
        pub(crate) fn new(pattern_mode: bool, cylinder_ext: bool) -> Self {
            Self {
                projection: None,
                ui_swap: None,
                cursor_swap: None,
                dot_swap: None,
                ray_swap: None,
                desktop_swap: None,
                cursor_canvas: None,
                cursor_meta: (0, 0, 0, 0),
                cursor_shape_sig: 0,
                dot_canvas: dot_image(),
                beam_canvas: beam_image(),
                pattern_rgba: pattern_mode.then(|| test_card(1920, 1080)),
                placeholder_rgba: placeholder_image(),
                placeholder_fault: decodefault::DECODER_OK,
                ui_stamp: None,
                slot: 0,
                uploaded: 0,
                uploaded_seq: 0,
                curve_logged: false,
                use_cylinder: cylinder_ext,
                cylinder_failures: 0,
                end_frame_errors: 0,
            }
        }

        pub(crate) fn ensure_base_swaps(
            &mut self,
            xr_instance: &xr::Instance,
            system: xr::SystemId,
            view_type: xr::ViewConfigurationType,
            gpu: &mut Gpu,
            session: &xr::Session<xr::Vulkan>,
        ) -> anyhow::Result<()> {
            if self.projection.is_some() {
                return Ok(());
            }
            let views_cfg = xr_instance.enumerate_view_configuration_views(system, view_type)?;
            if views_cfg.len() < 2 {
                bail!("expected a stereo view configuration");
            }
            let rec_w = views_cfg[0].recommended_image_rect_width.max(1);
            let rec_h = views_cfg[0].recommended_image_rect_height.max(1);
            let want_w = submit::eye_pixels(rec_w, views_cfg[0].max_image_rect_width);
            let want_h = submit::eye_pixels(rec_h, views_cfg[0].max_image_rect_height);
            let swap = match gpu.make_swap(session, want_w, want_h, 2) {
                Ok(swap) => swap,
                Err(err) if want_w != rec_w || want_h != rec_h => {
                    devlog::error(format!(
                        "projection {want_w}x{want_h} rejected ({err}), using {rec_w}x{rec_h}"
                    ));
                    gpu.make_swap(session, rec_w, rec_h, 2)?
                }
                Err(err) => return Err(err),
            };
            devlog::action(format!("swapchain projection {}x{} array=2", swap.width, swap.height));
            self.projection = Some(swap);
            self.ui_swap = Some(gpu.make_swap(session, UI_W, UI_H, 1)?);
            self.ui_stamp = None;
            devlog::action(format!("swapchain ui {UI_W}x{UI_H} array=1"));
            self.cursor_swap = Some(gpu.make_swap(session, CURSOR_TEX, CURSOR_TEX, 1)?);
            self.dot_swap = Some(gpu.make_swap(session, CURSOR_TEX, CURSOR_TEX, 1)?);
            self.ray_swap = Some(gpu.make_swap(session, CURSOR_TEX, CURSOR_TEX, 1)?);
            devlog::action(format!("swapchain cursor {CURSOR_TEX}x{CURSOR_TEX} array=1"));
            Ok(())
        }

        #[allow(clippy::too_many_arguments)]
        pub(crate) fn render_and_submit(
            &mut self,
            gpu: &mut Gpu,
            session: &xr::Session<xr::Vulkan>,
            stage: &xr::Space,
            frame_stream: &mut xr::FrameStream<xr::Vulkan>,
            blend: xr::EnvironmentBlendMode,
            predicted_display_time: xr::Time,
            max_layer_count: u32,
            views: &[xr::View],
            head_pos: Vec3,
            hands: &[Hand; 2],
            desk_w: u32,
            desk_h: u32,
            steamvr_active: bool,
            picker: &PickerState,
            picker_hits: &[Option<ux::picker::PickerRayHit>; 2],
            sights: &Arc<Mutex<Vec<HostSight>>>,
            controls: &Controls,
            settings: &mut ClientSettings,
            ui: &mut UiModel,
            interaction: &mut InteractionState,
            aim: &AimResult,
            look_now: gamelook::Look,
            shared: &Arc<Shared>,
        ) -> anyhow::Result<()> {
            // Flat is one full-resolution composition quad. A curve is a
            // cylinder layer at that same resolution when the runtime has one,
            // so the compositor samples the stream. Otherwise it is the eye mesh.
            let show_picture = !steamvr_active && !picker.picking;
            let native_quad = show_picture && submit::desktop_is_native_quad(controls.screen.curve_amount);
            let curved = show_picture && !native_quad;
            let cylinder_now = curved
                && self.use_cylinder
                && curve::cylinder_layer(
                    controls.screen.width,
                    controls.screen.height(),
                    controls.screen.curve_amount,
                )
                .is_some();
            if native_quad || cylinder_now {
                let current = self.desktop_swap.as_ref().map(|swap| (swap.width, swap.height));
                if should_rebuild_desktop_swap(current, (desk_w, desk_h)) {
                    if let Some(old) = self.desktop_swap.take() {
                        gpu.destroy_swap_views(&old);
                    }
                    self.desktop_swap = Some(gpu.make_swap(session, desk_w, desk_h, 1)?);
                    devlog::action(format!("swapchain desktop {desk_w}x{desk_h} array=1"));
                }
            } else if let Some(old) = self.desktop_swap.take() {
                gpu.destroy_swap_views(&old);
            }
            let slot = self.slot;
            gpu.wait_reset(slot)?;
            let projection = self.projection.as_mut().unwrap();
            let ui_swap_ref = self.ui_swap.as_mut().unwrap();
            let cursor_swap_ref = self.cursor_swap.as_mut().unwrap();
            let dot_swap_ref = self.dot_swap.as_mut().unwrap();
            let ray_swap_ref = self.ray_swap.as_mut().unwrap();
            let image_index = projection.handle.acquire_image().context("acquire projection")?;
            let cursor_index = cursor_swap_ref.handle.acquire_image().context("acquire cursor")?;
            let dot_index = dot_swap_ref.handle.acquire_image().context("acquire dot")?;
            let ray_index = ray_swap_ref.handle.acquire_image().context("acquire ray")?;
            let desktop_index = if show_picture {
                match self.desktop_swap.as_mut() {
                    Some(swap) => Some(swap.handle.acquire_image().context("acquire desktop")?),
                    None => None,
                }
            } else {
                None
            };
            let eye0 = projection.framebuffers[(image_index as usize) * 2];
            let eye1 = projection.framebuffers[(image_index as usize) * 2 + 1];
            if steamvr_active {
                gpu.draw(slot, eye0, projection.width, projection.height, DrawKind::Clear, [0.0, 0.0, 0.0, 1.0]);
                gpu.draw(slot, eye1, projection.width, projection.height, DrawKind::Clear, [0.0, 0.0, 0.0, 1.0]);
            }
            let nv12_mode = {
                let guard = shared.latest.lock().unwrap();
                match guard.as_ref() {
                    Some(frame) => {
                        if frame.seq != self.uploaded_seq {
                            gpu.upload_frame(slot, frame)?;
                            self.uploaded_seq = frame.seq;
                            self.uploaded += 1;
                            if self.uploaded == 1 {
                                devlog::action(format!(
                                    "upload first nv12 {}x{} stride={} seq={}",
                                    frame.width, frame.height, frame.stride, frame.seq
                                ));
                            }
                        }
                        true
                    }
                    None => false,
                }
            };
            if !nv12_mode && show_picture {
                match &self.pattern_rgba {
                    Some(rgba) => gpu.upload_rgba(slot, 1920, 1080, rgba)?,
                    None => {
                        let fault = shared.decoder_fault.load(Ordering::Relaxed);
                        if fault != self.placeholder_fault {
                            self.placeholder_fault = fault;
                            self.placeholder_rgba =
                                layer::placeholder_with(decodefault::fault_lines(fault));
                        }
                        gpu.upload_rgba(slot, PLACEHOLDER_W, PLACEHOLDER_H, &self.placeholder_rgba)?
                    }
                }
            }
            gpu.set_picture(settings.sharpen, settings.gamma);
            gpu.set_look(if nv12_mode { look_now } else { gamelook::Look { mix: 0.0, ..look_now } });
            if !steamvr_active {
                let clear = extras::env_clear(settings.env_mode);
                let time_s = interaction.started.elapsed().as_secs_f32();
                let theme = settings.theme;
                if curved && !cylinder_now && views.len() >= 2 {
                    for eye in 0..2 {
                        let view = &views[eye];
                        let pos = Vec3::new(view.pose.position.x, view.pose.position.y, view.pose.position.z);
                        let o = view.pose.orientation;
                        let quat = Quat { x: o.x, y: o.y, z: o.z, w: o.w };
                        let fov = (
                            view.fov.angle_left,
                            view.fov.angle_right,
                            view.fov.angle_up,
                            view.fov.angle_down,
                        );
                        let verts = meshpass::build_eye_vertices(
                            &controls.screen,
                            &meshpass::view_projection(pos, quat, fov),
                        );
                        gpu.upload_mesh(slot, eye, &verts);
                        let fb = if eye == 0 { eye0 } else { eye1 };
                        let sky_bg = (theme > 0).then_some((theme, quat, fov, time_s));
                        gpu.draw_mesh(slot, fb, projection.width, projection.height, nv12_mode, eye, clear, sky_bg);
                    }
                    if !self.curve_logged {
                        self.curve_logged = true;
                        devlog::action(format!(
                            "desktop curve mesh {} columns eye {}x{} layers {max_layer_count}",
                            curve::EYE_MESH_SEGMENTS,
                            projection.width,
                            projection.height
                        ));
                    }
                } else if theme > 0 && views.len() >= 2 {
                    for eye in 0..2 {
                        let view = &views[eye];
                        let o = view.pose.orientation;
                        let quat = Quat { x: o.x, y: o.y, z: o.z, w: o.w };
                        let fov = (
                            view.fov.angle_left,
                            view.fov.angle_right,
                            view.fov.angle_up,
                            view.fov.angle_down,
                        );
                        let fb = if eye == 0 { eye0 } else { eye1 };
                        gpu.draw_sky(slot, fb, projection.width, projection.height, theme, quat, fov, time_s, clear);
                    }
                } else {
                    gpu.draw(slot, eye0, projection.width, projection.height, DrawKind::Clear, clear);
                    gpu.draw(slot, eye1, projection.width, projection.height, DrawKind::Clear, clear);
                }
            }
            if show_picture {
                if let Some(index) = desktop_index {
                    let swap = self.desktop_swap.as_ref().unwrap();
                    let kind = if nv12_mode { DrawKind::Nv12 } else { DrawKind::Rgba };
                    gpu.draw(
                        slot,
                        swap.framebuffers[index as usize],
                        swap.width,
                        swap.height,
                        kind,
                        [0.0, 0.0, 0.0, 1.0],
                    );
                }
            }
            // The UI swapchain keeps its last released image, so a frame whose
            // UI did not change skips the acquire, render, upload, and draw.
            let layout_tool = uipanel::ToolIcons::new(
                interaction.layout_hold.map(|hold| hold.tool),
                interaction.layout_hover,
                hands[aim.aim_hand].trigger,
            );
            if interaction.ui_dirty || interaction.last_ui_render.elapsed() >= Duration::from_millis(250) {
                interaction.last_ui_render = Instant::now();
                interaction.ui_dirty = false;
            }
            if !picker.picking {
                let host_line = shared.host_stats.lock().unwrap().clone();
                let net = shared.net_stats.lock().unwrap().clone();
                let (cap_mbps, _) = stream_rate_now(settings.preset, shared);
                interaction.stats_strip = interaction.stats_track.observe(
                    settings.show_stats,
                    &host_line,
                    interaction.started.elapsed().as_millis() as u64,
                    streamstats::Local {
                        codec: net.codec,
                        decoded_fps: net.decoded_fps,
                        decode_ms: net.decode_ms_x10 as f32 / 10.0,
                        cap_mbps: Some(cap_mbps),
                    },
                );
            }
            let ui_image = if picker.picking {
                let hosts = sights.lock().unwrap();
                let names: Vec<String> = hosts
                    .iter()
                    .map(|sight| if sight.name.is_empty() { sight.addr.clone() } else { sight.name.clone() })
                    .collect();
                drop(hosts);
                let view = uipanel::PickerView {
                    names: &names,
                    selected: picker.index,
                    phase: picker.phase,
                    digits: &picker.digits,
                    hover: picker.input.hover,
                    pressed: picker.input.captured,
                    status: &picker.status,
                    spin: interaction.started.elapsed().as_secs_f32(),
                    light_mode: settings.light_mode,
                };
                let stamp = uipanel::picker_stamp(&view) ^ 1;
                (self.ui_stamp != Some(stamp)).then(|| (stamp, uipanel::render_picker(&view)))
            } else {
                if shared.host_flags_known.load(Ordering::Relaxed) {
                    ui.start_with_windows = shared.host_startup.load(Ordering::Relaxed);
                    ui.show_frame_rate = shared.host_show_fps.load(Ordering::Relaxed);
                }
                if shared.host_light_known.load(Ordering::Relaxed) {
                    let host_light = shared.host_light_mode.load(Ordering::Relaxed);
                    if settings.light_mode != host_light {
                        settings.light_mode = host_light;
                        let _ = settings.save_default();
                    }
                }
                ui.light_mode = settings.light_mode;
                ui.theme = settings.theme;
                let (vr_label, _vr_enabled) = vrstate::menu_label(
                    &shared.vr_state.lock().unwrap(),
                    shared.vr_server.load(Ordering::Relaxed),
                );
                let frame = uipanel::UiFrame {
                    model: ui,
                    settings,
                    strip: &interaction.stats_strip,
                    keyboard: interaction.keyboard_open.then(|| uipanel::KeyboardView {
                        state: interaction.kb_input.state,
                        hover: interaction.kb_input.hover,
                        pressed: interaction.kb_input.captured,
                    }),
                    vr_label,
                    tools: layout_tool,
                    bar_alpha: interaction.bar_fade,
                    icon_alpha: interaction.icon_fade,
                };
                let stamp = frame.stamp();
                (self.ui_stamp != Some(stamp)).then(|| (stamp, uipanel::render(&frame)))
            };
            let ui_index = match ui_image {
                Some((stamp, image)) => {
                    let index = ui_swap_ref.handle.acquire_image().context("acquire ui")?;
                    gpu.upload_ui(slot, &image)?;
                    gpu.draw(
                        slot,
                        ui_swap_ref.framebuffers[index as usize],
                        UI_W,
                        UI_H,
                        DrawKind::Ui,
                        [0.0, 0.0, 0.0, 0.0],
                    );
                    self.ui_stamp = Some(stamp);
                    Some(index)
                }
                None => None,
            };
            // If the controller is pointing roughly toward the screen without
            // hitting a surface yet, still project an idle pointer beam from the
            // hand so you can immediately see where you are aiming.
            let mut aim_origin = aim.aim_origin;
            let mut aim_dir = aim.aim_dir;
            let mut ray_endpoint = aim.aim_point;
            if ray_endpoint.is_none() && !steamvr_active && !picker.picking {
                let raw_hands = [
                    (hands[0].active, hands[0].origin, hands[0].dir),
                    (hands[1].active, hands[1].origin, hands[1].dir),
                ];
                if let Some((orig, dir, end)) = idle_ray_endpoint(&controls.screen, &raw_hands) {
                    aim_origin = orig;
                    aim_dir = dir;
                    ray_endpoint = Some(end);
                }
            }
            // Cursor, beam, and dot each own an image. Sharing one image made
            // the cursor sample the beam, which painted a white square on it.
            if !steamvr_active && (picker.picking || ray_endpoint.is_some()) {
                gpu.upload_beam(slot, &self.beam_canvas)?;
                gpu.draw(
                    slot,
                    ray_swap_ref.framebuffers[ray_index as usize],
                    CURSOR_TEX,
                    CURSOR_TEX,
                    DrawKind::Beam,
                    [0.0, 0.0, 0.0, 0.0],
                );
                gpu.upload_dot(slot, &self.dot_canvas)?;
                gpu.draw(
                    slot,
                    dot_swap_ref.framebuffers[dot_index as usize],
                    CURSOR_TEX,
                    CURSOR_TEX,
                    DrawKind::Dot,
                    [0.0, 0.0, 0.0, 0.0],
                );
            }
            if !steamvr_active && !picker.picking {
                if let Some(cursor) = shared.cursor.lock().unwrap().clone() {
                    if cursor.visible && desk_w > 0 && desk_h > 0 {
                        update_cursor_canvas(
                            shared,
                            &mut self.cursor_canvas,
                            &mut self.cursor_meta,
                            &mut self.cursor_shape_sig,
                        );
                        if let Some(canvas) = &self.cursor_canvas {
                            gpu.upload_cursor(slot, &canvas.rgba)?;
                            gpu.draw(
                                slot,
                                cursor_swap_ref.framebuffers[cursor_index as usize],
                                CURSOR_TEX,
                                CURSOR_TEX,
                                DrawKind::Cursor,
                                [0.0, 0.0, 0.0, 0.0],
                            );
                        }
                    }
                }
            }
            projection.handle.wait_image(xr::Duration::INFINITE).ok();
            if ui_index.is_some() {
                ui_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
            }
            cursor_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
            dot_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
            ray_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
            if desktop_index.is_some() {
                if let Some(swap) = self.desktop_swap.as_mut() {
                    swap.handle.wait_image(xr::Duration::INFINITE).ok();
                }
            }
            gpu.finish(slot)?;
            projection.handle.release_image().ok();
            if ui_index.is_some() {
                ui_swap_ref.handle.release_image().ok();
            }
            cursor_swap_ref.handle.release_image().ok();
            dot_swap_ref.handle.release_image().ok();
            ray_swap_ref.handle.release_image().ok();
            if desktop_index.is_some() {
                if let Some(swap) = self.desktop_swap.as_mut() {
                    swap.handle.release_image().ok();
                }
            }

            let proj_rect = xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di { width: projection.width as i32, height: projection.height as i32 },
            };
            let left_eye = xr::CompositionLayerProjectionView::new()
                .pose(views[0].pose)
                .fov(views[0].fov)
                .sub_image(
                    xr::SwapchainSubImage::new()
                        .swapchain(&projection.handle)
                        .image_array_index(0)
                        .image_rect(proj_rect),
                );
            let right_eye = xr::CompositionLayerProjectionView::new()
                .pose(views[1].pose)
                .fov(views[1].fov)
                .sub_image(
                    xr::SwapchainSubImage::new()
                        .swapchain(&projection.handle)
                        .image_array_index(1)
                        .image_rect(proj_rect),
                );
            let eye_views = [left_eye, right_eye];
            let projection_layer = xr::CompositionLayerProjection::new().space(stage).views(&eye_views);
            if steamvr_active {
                // Stepped aside for PC VR: submit no desktop layers (V1).
                // A rejected frame must never kill the client: drop it and go on.
                if let Err(err) = frame_stream.end(predicted_display_time, blend, &[&projection_layer]) {
                    self.end_frame_errors += 1;
                    if self.end_frame_errors == 1 || self.end_frame_errors % 120 == 0 {
                        devlog::error(format!("end frame: {err} (x{})", self.end_frame_errors));
                    }
                }
            } else {
                let screen = &controls.screen;
                let (_, _, normal) = screen.basis();
                let stage_handle = xr_handle(stage.as_raw());
                let settings_wanted = !picker.picking && (ui.settings_open || interaction.keyboard_open);
                let icons_wanted = !picker.picking && !interaction.keyboard_open;
                let bar_wanted = !picker.picking;
                let cursor_overlay = cursor_overlay_state(shared, &self.cursor_canvas, self.cursor_meta);
                let cursor_wanted = !picker.picking && cursor_overlay.present(desk_w, desk_h);
                let laser_wanted = !picker.picking && ray_endpoint.is_some();
                let dot_wanted = !picker.picking && aim.aim_point.is_some();
                let plan = submit::quads_to_submit(&[
                    submit::QuadCandidate {
                        id: submit::QuadId::Desktop,
                        wanted: native_quad,
                        space: stage_handle,
                        swapchain: self
                            .desktop_swap
                            .as_ref()
                            .map(|swap| xr_handle(swap.handle.as_raw()))
                            .unwrap_or(0),
                    },
                    submit::QuadCandidate {
                        id: submit::QuadId::Menu,
                        wanted: bar_wanted,
                        space: stage_handle,
                        swapchain: xr_handle(ui_swap_ref.handle.as_raw()),
                    },
                    submit::QuadCandidate {
                        id: submit::QuadId::Icons,
                        wanted: icons_wanted,
                        space: stage_handle,
                        swapchain: xr_handle(ui_swap_ref.handle.as_raw()),
                    },
                    submit::QuadCandidate {
                        id: submit::QuadId::Settings,
                        wanted: settings_wanted,
                        space: stage_handle,
                        swapchain: xr_handle(ui_swap_ref.handle.as_raw()),
                    },
                    submit::QuadCandidate {
                        id: submit::QuadId::Cursor,
                        wanted: cursor_wanted,
                        space: stage_handle,
                        swapchain: xr_handle(cursor_swap_ref.handle.as_raw()),
                    },
                    submit::QuadCandidate {
                        id: submit::QuadId::Laser,
                        wanted: laser_wanted,
                        space: stage_handle,
                        swapchain: xr_handle(ray_swap_ref.handle.as_raw()),
                    },
                    submit::QuadCandidate {
                        id: submit::QuadId::Dot,
                        wanted: dot_wanted,
                        space: stage_handle,
                        swapchain: xr_handle(dot_swap_ref.handle.as_raw()),
                    },
                ]);
                let hand_quads = if picker.picking {
                    hand_pointers(
                        stage,
                        hands,
                        picker_hits,
                        head_pos,
                        screen.orientation,
                        normal,
                        ray_swap_ref,
                        dot_swap_ref,
                    )
                } else {
                    Vec::new()
                };
                let picker_layer = picker.picking.then(|| ui_picker_layer(stage, screen, ui_swap_ref));
                let mut layers: Vec<&xr::CompositionLayerBase<'_, xr::Vulkan>> = vec![&projection_layer];
                if let Some(layer) = &picker_layer {
                    push_ready_quad(&mut layers, layer);
                }
                for layer in &hand_quads {
                    push_ready_quad(&mut layers, layer);
                }
                let cylinder_layer = if cylinder_now {
                    self.desktop_swap
                        .as_ref()
                        .and_then(|swap| cylinder_layer_for(stage, screen, normal, swap))
                } else {
                    None
                };
                if let Some(layer) = &cylinder_layer {
                    let raw = layer.as_raw();
                    if submit::quad_ready(xr_handle(raw.space), xr_handle(raw.sub_image.swapchain)) {
                        if !self.curve_logged {
                            self.curve_logged = true;
                            devlog::action(format!(
                                "desktop cylinder radius={:.3} angle={:.3} swap {}x{}",
                                raw.radius,
                                raw.central_angle,
                                raw.sub_image.image_rect.extent.width,
                                raw.sub_image.image_rect.extent.height
                            ));
                        }
                        layers.push(layer);
                    }
                }
                let desktop_layer = if plan.contains(&submit::QuadId::Desktop) {
                    self.desktop_swap.as_ref().map(|swap| desktop_layer_for(stage, screen, swap))
                } else {
                    None
                };
                if let Some(layer) = &desktop_layer {
                    push_ready_quad(&mut layers, layer);
                }
                // Menu bar below the screen. Settings and the keyboard take the
                // sheet quad. The stream strip is its own quad under the screen.
                // A hidden menu is not submitted, and neither is a quad whose space is still null.
                let bar_layer = plan.contains(&submit::QuadId::Menu).then(|| {
                    let (_, up, normal) = aim.chrome.basis();
                    ui_bar_layer(stage, &aim.chrome, ui_swap_ref, up, normal, aim.ui_sizes, aim.bar_front)
                });
                if let Some(layer) = &bar_layer {
                    push_ready_quad(&mut layers, layer);
                }
                let icon_layer = plan.contains(&submit::QuadId::Icons).then(|| {
                    let (_, up, normal) = aim.chrome.basis();
                    ui_icon_layer(stage, &aim.chrome, ui_swap_ref, up, normal, aim.ui_sizes, aim.icon_front)
                });
                if let Some(layer) = &icon_layer {
                    push_ready_quad(&mut layers, layer);
                }
                let keyboard_layer = aim
                    .kb_plane
                    .as_ref()
                    .filter(|_| plan.contains(&submit::QuadId::Settings))
                    .map(|plane| ui_keyboard_layer(stage, plane, ui_swap_ref));
                if let Some(layer) = &keyboard_layer {
                    push_ready_quad(&mut layers, layer);
                }
                let stats_plane = (settings.show_stats && !picker.picking && !ui.settings_open).then(|| {
                    ux::statsplace::place(
                        &aim.chrome,
                        aim.ui_sizes.bar_h,
                        aim.view_distance,
                        aim.kb_plane.as_ref(),
                    )
                });
                let stats_layer = stats_plane.as_ref().map(|plane| ui_stats_layer(stage, plane, ui_swap_ref));
                if let Some(layer) = &stats_layer {
                    push_ready_quad(&mut layers, layer);
                }
                let settings_layer =
                    (plan.contains(&submit::QuadId::Settings) && aim.kb_plane.is_none()).then(|| {
                        // Slide down from the top edge of the quad over ~200 ms, latched cleanly
                        // in front of the live (possibly curved or pulled-closer) desktop screen.
                        let slide = ui::slide_progress(
                            interaction
                                .settings_opened_at
                                .map(|at| at.elapsed().as_millis() as f32)
                                .unwrap_or(1_000.0),
                        );
                        let rect = ui::settings_rect(aim.chrome.width, aim.chrome.height(), aim.ui_sizes);
                        let (_, up, normal) = aim.chrome.basis();
                        ui_settings_layer(
                            stage,
                            &aim.chrome,
                            ui_swap_ref,
                            up,
                            normal,
                            aim.ui_sizes,
                            ui::slide_offset_m(slide, rect.height()),
                            aim.settings_front,
                        )
                    });
                if let Some(layer) = &settings_layer {
                    push_ready_quad(&mut layers, layer);
                }
                // PC cursor on the panel surface, then the aim dot on top.
                let cursor_layer = plan.contains(&submit::QuadId::Cursor).then(|| {
                    self.cursor_canvas.as_ref().and_then(|canvas| {
                        cursor_layer_for(
                            stage,
                            &cursor_overlay,
                            canvas,
                            screen,
                            desk_w,
                            desk_h,
                            cursor_swap_ref,
                        )
                    })
                });
                if let Some(Some(layer)) = &cursor_layer {
                    push_ready_quad(&mut layers, layer);
                }
                let ray_layer = plan
                    .contains(&submit::QuadId::Laser)
                    .then_some(ray_endpoint)
                    .flatten()
                    .map(|point| ray_layer_for(stage, aim_origin, aim_dir, point, head_pos, ray_swap_ref));
                if let Some(layer) = &ray_layer {
                    push_ready_quad(&mut layers, layer);
                }
                let dot_layer = plan
                    .contains(&submit::QuadId::Dot)
                    .then_some(aim.aim_point)
                    .flatten()
                    .map(|point| dot_layer_for(stage, point, normal, screen.orientation, dot_swap_ref));
                if let Some(layer) = &dot_layer {
                    push_ready_quad(&mut layers, layer);
                }
                // A rejected frame must never kill the client: drop it and go on.
                if let Err(err) = frame_stream.end(predicted_display_time, blend, &layers) {
                    self.end_frame_errors += 1;
                    if cylinder_now && record_cylinder_failure(&mut self.cylinder_failures) {
                        self.use_cylinder = false;
                        self.curve_logged = false;
                        devlog::error("cylinder layer rejected, using the eye mesh");
                    }
                    if self.end_frame_errors == 1 || self.end_frame_errors % 120 == 0 {
                        devlog::error(format!("end frame: {err} (x{})", self.end_frame_errors));
                    }
                } else if cylinder_now {
                    self.cylinder_failures = 0;
                }
            }
            self.slot = (self.slot + 1) % 2;
            Ok(())
        }

        pub(crate) fn destroy_all(&mut self, gpu: &mut Gpu) {
            for swap in [
                self.projection.take(),
                self.ui_swap.take(),
                self.cursor_swap.take(),
                self.dot_swap.take(),
                self.ray_swap.take(),
                self.desktop_swap.take(),
            ]
            .into_iter()
            .flatten()
            {
                gpu.destroy_swap_views(&swap);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{record_cylinder_failure, should_rebuild_desktop_swap};

    #[test]
    fn desktop_swap_rebuilds_only_when_missing_or_resized() {
        assert!(should_rebuild_desktop_swap(None, (1920, 1080)));
        assert!(!should_rebuild_desktop_swap(Some((1920, 1080)), (1920, 1080)));
        assert!(should_rebuild_desktop_swap(Some((1920, 1080)), (3440, 1440)));
    }

    #[test]
    fn cylinder_fallback_triggers_only_on_third_consecutive_failure() {
        let mut failures = 0;
        assert!(!record_cylinder_failure(&mut failures));
        assert!(!record_cylinder_failure(&mut failures));
        assert!(record_cylinder_failure(&mut failures));
        assert!(!record_cylinder_failure(&mut failures));
        assert_eq!(failures, 4);
    }
}
