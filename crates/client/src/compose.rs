//! Procedural pointer textures (`beam_image`, `dot_image`) and OpenXR
//! composition-layer builders for the desktop, UI quads, cursor, and beams.

/// Pixel size of the cursor, laser beam, and aim-dot textures.
pub(crate) const CURSOR_TEX: u32 = 128;

/// Smooth Hermite interpolation matching HLSL `smoothstep(edge0, edge1, x)`.
pub(crate) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Laser texture matching SteamVR's tapered light-purple brand beam
/// (`#D0BCFF`, `[0.816, 0.737, 1.0]`), tapering from ~7.2 mm at the controller
/// base (`y = size - 1`) down to a fine ~1.25 mm tip (`y = 0`) with sleek ~58%
/// translucency so text stays legible.
pub(crate) fn beam_image() -> Vec<u8> {
    let size = CURSOR_TEX as usize;
    let mut out = vec![0u8; size * size * 4];
    let half = size as f32 * 0.5;
    for y in 0..size {
        let ty = y as f32 / (size - 1) as f32;
        // Taper from 80% half-width near the controller (7.2 mm on a 9 mm quad)
        // down to 14% near the target tip (~1.26 mm).
        let half_w = 0.14 + 0.66 * ty;
        // Soft emergence near the controller base (`ty` near 1.0).
        let length_fade = if ty > 0.80 {
            let f = (1.0 - ty) / 0.20;
            0.12 + 0.88 * f.clamp(0.0, 1.0)
        } else if y < 2 {
            (y as f32 + 1.0) / 3.0
        } else {
            1.0
        };
        for x in 0..size {
            let d = ((x as f32 + 0.5) - half).abs() / half;
            if d >= half_w {
                continue;
            }
            let u = (d / half_w).clamp(0.0, 1.0);
            let edge = 1.0 - smoothstep(0.45, 1.0, u);
            let core = 1.0 - smoothstep(0.0, 0.65, u);
            // Brand light purple #D0BCFF [208, 188, 255] with soft lavender-white core [242, 232, 255].
            let r = 208.0 + (242.0 - 208.0) * core;
            let g = 188.0 + (232.0 - 188.0) * core;
            let alpha = 0.58 * edge * length_fade;
            let o = (y * size + x) * 4;
            out[o] = r.round() as u8;
            out[o + 1] = g.round() as u8;
            out[o + 2] = 255;
            out[o + 3] = (alpha * 255.0).clamp(0.0, 255.0).round() as u8;
        }
    }
    out
}

/// Aim-dot texture matching SteamVR's `ps_dot`: vibrant brand purple rim
/// `[0.60, 0.48, 1.0]` blending smoothly into a soft lavender-white center
/// `[0.96, 0.93, 1.0]` with crisp anti-aliased edges.
pub(crate) fn dot_image() -> Vec<u8> {
    let size = CURSOR_TEX as i32;
    let mut out = vec![0u8; (CURSOR_TEX * CURSOR_TEX * 4) as usize];
    let center = size as f32 * 0.5;
    let radius = 44.0f32;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5) - center;
            let dy = (y as f32 + 0.5) - center;
            let rn = (dx * dx + dy * dy).sqrt() / radius;
            if rn >= 1.0 {
                continue;
            }
            let core = smoothstep(0.55, 0.0, rn);
            let edge = smoothstep(1.0, 0.86, rn);
            let r = 153.0 + (245.0 - 153.0) * core;
            let g = 122.0 + (237.0 - 122.0) * core;
            let o = ((y * size + x) * 4) as usize;
            out[o] = r.round() as u8;
            out[o + 1] = g.round() as u8;
            out[o + 2] = 255;
            out[o + 3] = (edge * 0.92 * 255.0).clamp(0.0, 255.0).round() as u8;
        }
    }
    out
}

#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::Arc;

    use openxr as xr;

    use super::CURSOR_TEX;
    use crate::clientnet::Shared;
    use crate::curve;
    use crate::cursoroverlay;
    use crate::devlog;
    use crate::grab::{self, Hand, Quat, Screen, Vec3};
    use crate::layer::{pose_of, Swap};
    use crate::submit;
    use crate::ui;
    use crate::uipanel;
    use crate::ux;

    /// Rebuild the cursor canvas when the host sends a new shape (Item D).
    /// Conversion/placement math lives in `cursoroverlay` (pure, tested);
    /// the host already converted every shape type to straight-alpha BGRA.
    pub(crate) fn update_cursor_canvas(
        shared: &Arc<Shared>,
        canvas: &mut Option<cursoroverlay::CursorCanvas>,
        meta: &mut (u32, u32, i32, i32),
        sig: &mut u64,
    ) {
        let Some((w, h, hot_x, hot_y, bgra)) = shared.cursor_shape.lock().unwrap().clone() else {
            return;
        };
        let new_sig = bgra
            .iter()
            .fold((w as u64) << 32 | h as u64, |acc, b| acc.wrapping_mul(31).wrapping_add(u64::from(*b)));
        if new_sig == *sig && canvas.is_some() {
            return;
        }
        *sig = new_sig;
        *meta = (w, h, hot_x, hot_y);
        *canvas = cursoroverlay::build_canvas(&bgra, w, h, hot_x, hot_y, CURSOR_TEX);
        devlog::action(format!("cursor canvas updated {w}x{h} hot={hot_x},{hot_y}"));
    }

    /// Latest cursor facts for this frame. Presence is position + shape +
    /// visibility only — a stationary cursor stays present every frame.
    pub(crate) fn cursor_overlay_state(
        shared: &Arc<Shared>,
        canvas: &Option<cursoroverlay::CursorCanvas>,
        meta: (u32, u32, i32, i32),
    ) -> cursoroverlay::CursorOverlay {
        let cursor = shared.cursor.lock().unwrap().clone();
        cursoroverlay::CursorOverlay {
            pos: cursor.as_ref().map(|c| (c.x, c.y)),
            visible: cursor.is_some_and(|c| c.visible),
            shape_w: meta.0,
            shape_h: meta.1,
            hot_x: meta.2,
            hot_y: meta.3,
            has_shape: canvas.is_some(),
        }
    }

    pub(crate) fn xr_handle(handle: impl xr::sys::Handle) -> u64 {
        handle.into_raw()
    }

    /// Drop a quad whose reference space or swapchain is still null. SteamVR
    /// kills the session on the first such layer (`ComposeLayerQuad: Invalid
    /// CSxrSpace handle: 0`).
    pub(crate) fn push_ready_quad<'a>(
        layers: &mut Vec<&'a xr::CompositionLayerBase<'a, xr::Vulkan>>,
        layer: &'a xr::CompositionLayerQuad<'a, xr::Vulkan>,
    ) {
        let raw = layer.as_raw();
        if submit::quad_ready(xr_handle(raw.space), xr_handle(raw.sub_image.swapchain)) {
            layers.push(layer);
        }
    }

    pub(crate) fn layer_alpha() -> xr::CompositionLayerFlags {
        xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA | xr::CompositionLayerFlags::UNPREMULTIPLIED_ALPHA
    }

    pub(crate) fn hand_pointers<'a>(
        stage: &'a xr::Space,
        hands: &[Hand],
        hits: &[Option<ux::picker::PickerRayHit>; 2],
        head_pos: Vec3,
        panel_orientation: Quat,
        panel_normal: Vec3,
        ray: &'a Swap,
        dot: &'a Swap,
    ) -> Vec<xr::CompositionLayerQuad<'a, xr::Vulkan>> {
        let image = |swap: &'a Swap| {
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: 0, y: 0 },
                    extent: xr::Extent2Di { width: CURSOR_TEX as i32, height: CURSOR_TEX as i32 },
                })
        };
        let mut layers = Vec::new();
        for (index, hand) in hands.iter().enumerate() {
            if !hand.active {
                continue;
            }
            let hit = hits.get(index).copied().flatten();
            let reach = hit.map(|h| h.reach.max(0.08)).unwrap_or(0.85f32);
            let start_off = 0.03f32.min(reach * 0.25);
            let len = (reach - start_off).max(0.05);
            let mid = hand.origin.add(hand.dir.scale(start_off + len * 0.5));
            let aim = grab::billboard_beam_orientation(mid, hand.dir, head_pos);
            layers.push(
                xr::CompositionLayerQuad::new()
                    .layer_flags(layer_alpha())
                    .space(stage)
                    .pose(pose_of(mid, aim))
                    .size(xr::Extent2Df { width: 0.009, height: len })
                    .sub_image(image(ray)),
            );
            let body = hand.origin.add(hand.dir.scale(-0.03));
            layers.push(
                xr::CompositionLayerQuad::new()
                    .layer_flags(layer_alpha())
                    .space(stage)
                    .pose(pose_of(body, hand.orientation))
                    .size(xr::Extent2Df { width: 0.045, height: 0.11 })
                    .sub_image(image(dot)),
            );
            if let Some(hit) = hit {
                layers.push(
                    xr::CompositionLayerQuad::new()
                        .layer_flags(layer_alpha())
                        .space(stage)
                        .pose(pose_of(hit.point.add(panel_normal.scale(0.008)), panel_orientation))
                        .size(xr::Extent2Df { width: 0.024, height: 0.024 })
                        .sub_image(image(dot)),
                );
            }
        }
        layers
    }

    pub(crate) fn cylinder_layer_for<'a>(
        stage: &'a xr::Space,
        screen: &Screen,
        normal: Vec3,
        swap: &'a Swap,
    ) -> Option<xr::CompositionLayerCylinderKHR<'a, xr::Vulkan>> {
        let layer = curve::cylinder_layer(screen.width, screen.height(), screen.curve_amount)?;
        let axis = screen.center.add(normal.scale(layer.radius));
        Some(
            xr::CompositionLayerCylinderKHR::new()
                .space(stage)
                .pose(pose_of(axis, screen.orientation))
                .radius(layer.radius)
                .central_angle(layer.central_angle)
                .aspect_ratio(layer.aspect)
                .sub_image(
                    xr::SwapchainSubImage::new()
                        .swapchain(&swap.handle)
                        .image_array_index(0)
                        .image_rect(xr::Rect2Di {
                            offset: xr::Offset2Di { x: 0, y: 0 },
                            extent: xr::Extent2Di { width: swap.width as i32, height: swap.height as i32 },
                        }),
                ),
        )
    }

    pub(crate) fn desktop_layer_for<'a>(
        stage: &'a xr::Space,
        screen: &Screen,
        swap: &'a Swap,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        xr::CompositionLayerQuad::new()
            .space(stage)
            .pose(pose_of(screen.center, screen.orientation))
            .size(xr::Extent2Df { width: screen.width, height: screen.height() })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: 0, y: 0 },
                        extent: xr::Extent2Di { width: swap.width as i32, height: swap.height as i32 },
                    }),
            )
    }

    pub(crate) fn ui_picker_layer<'a>(
        stage: &'a xr::Space,
        screen: &Screen,
        swap: &'a Swap,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        let plane = ux::picker::plane(screen);
        let rect = uipanel::picker_tex_rect();
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(plane.center, plane.orientation))
            .size(xr::Extent2Df { width: plane.width, height: plane.height() })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: rect.x, y: rect.y },
                        extent: xr::Extent2Di { width: rect.w, height: rect.h },
                    }),
            )
    }

    pub(crate) fn ui_icon_layer<'a>(
        stage: &'a xr::Space,
        screen: &Screen,
        swap: &'a Swap,
        up: Vec3,
        normal: Vec3,
        sizes: ui::UiSizes,
        front_m: f32,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        let center = screen
            .center
            .add(up.scale(screen.height() / 2.0 + ui::ICON_GAP + sizes.icon_h / 2.0))
            .add(normal.scale(front_m));
        let rect = uipanel::icon_tex_rect();
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(center, screen.orientation))
            .size(xr::Extent2Df { width: sizes.icon_w, height: sizes.icon_h })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: rect.x, y: rect.y },
                        extent: xr::Extent2Di { width: rect.w, height: rect.h },
                    }),
            )
    }

    pub(crate) fn ui_bar_layer<'a>(
        stage: &'a xr::Space,
        screen: &Screen,
        swap: &'a Swap,
        up: Vec3,
        normal: Vec3,
        sizes: ui::UiSizes,
        front_m: f32,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        // Fixed toolbar size (see ux::ui_sizes), centred below the panel —
        // never the desktop panel's own width.
        let bar_h = sizes.bar_h;
        let center = screen
            .center
            .add(up.scale(-(screen.height() / 2.0 + ui::BAR_GAP + bar_h / 2.0)))
            .add(normal.scale(front_m));
        let rect = uipanel::bar_tex_rect();
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(center, screen.orientation))
            .size(xr::Extent2Df { width: sizes.bar_w, height: bar_h })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: rect.x, y: rect.y },
                        extent: xr::Extent2Di { width: rect.w, height: rect.h },
                    }),
            )
    }

    pub(crate) fn ui_settings_layer<'a>(
        stage: &'a xr::Space,
        screen: &Screen,
        swap: &'a Swap,
        up: Vec3,
        normal: Vec3,
        sizes: ui::UiSizes,
        slide_up_m: f32,
        front_m: f32,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        // Top edge anchors to the top edge of the desktop quad and slides down
        // over the quad, matching the SteamVR scene. `slide_up_m` is zero at rest
        // and positive while sliding down from above.
        let rect = ui::settings_rect(screen.width, screen.height(), sizes);
        let (w, h) = (rect.width(), rect.height());
        let (_, cy) = rect.center();
        let center = screen.center.add(up.scale(cy + slide_up_m)).add(normal.scale(front_m));
        let tex = uipanel::sheet_tex_rect();
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(center, screen.orientation))
            .size(xr::Extent2Df { width: w, height: h })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: tex.x, y: tex.y },
                        extent: xr::Extent2Di { width: tex.w, height: tex.h },
                    }),
            )
    }

    /// Stream strip under the screen, or beside the keyboard (`ux::statsplace`).
    pub(crate) fn ui_stats_layer<'a>(
        stage: &'a xr::Space,
        plane: &Screen,
        swap: &'a Swap,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        let rect = uipanel::stats_tex_rect();
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(plane.center, plane.orientation))
            .size(xr::Extent2Df { width: plane.width, height: plane.height() })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: rect.x, y: rect.y },
                        extent: xr::Extent2Di { width: rect.w, height: rect.h },
                    }),
            )
    }

    /// The keyboard quad, tipped back under the screen (`ux::kbplace`).
    pub(crate) fn ui_keyboard_layer<'a>(
        stage: &'a xr::Space,
        plane: &Screen,
        swap: &'a Swap,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        let rect = uipanel::keyboard_tex_rect();
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(plane.center, plane.orientation))
            .size(xr::Extent2Df { width: plane.width, height: plane.height() })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: rect.x, y: rect.y },
                        extent: xr::Extent2Di { width: rect.w, height: rect.h },
                    }),
            )
    }

    /// Local PC cursor layer at the cursor's panel position: rendered on
    /// the headset every frame from the latest position + shape, on the
    /// (possibly curved) panel surface, sampling only the shape's
    /// sub-rectangle of the cursor texture so neither padding nor the
    /// hotspot shifts it. It is never part of the video stream.
    pub(crate) fn cursor_layer_for<'a>(
        stage: &'a xr::Space,
        overlay: &cursoroverlay::CursorOverlay,
        canvas: &cursoroverlay::CursorCanvas,
        screen: &Screen,
        desk_w: u32,
        desk_h: u32,
        swap: &'a Swap,
    ) -> Option<xr::CompositionLayerQuad<'a, xr::Vulkan>> {
        let placement = overlay.placement(desk_w, desk_h, screen.width, screen.height())?;
        let point = grab::surface_point_world(screen, placement.u, placement.v);
        let (right, up, normal) = screen.basis();
        // Quad centre offset from the pointer point by the hotspot, so the
        // hotspot pixel lands exactly on the pointer point.
        let center = point
            .add(right.scale(placement.right_m))
            .add(up.scale(placement.up_m))
            .add(normal.scale(0.008));
        Some(
            xr::CompositionLayerQuad::new()
                .layer_flags(layer_alpha())
                .space(stage)
                .pose(pose_of(center, screen.orientation))
                .size(xr::Extent2Df { width: placement.width_m, height: placement.height_m })
                .sub_image(
                    xr::SwapchainSubImage::new()
                        .swapchain(&swap.handle)
                        .image_array_index(0)
                        .image_rect(xr::Rect2Di {
                            offset: xr::Offset2Di { x: 0, y: 0 },
                            extent: xr::Extent2Di { width: canvas.drawn_w as i32, height: canvas.drawn_h as i32 },
                        }),
                ),
        )
    }

    /// Full-length eye-billboarded laser from the controller to `point`:
    /// local +Y runs along the ray and local +Z faces the viewer's head so it
    /// never turns edge-on.
    pub(crate) fn ray_layer_for<'a>(
        stage: &'a xr::Space,
        aim_origin: Vec3,
        aim_dir: Vec3,
        point: Vec3,
        head_pos: Vec3,
        swap: &'a Swap,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        let to_hit = Vec3::new(point.x - aim_origin.x, point.y - aim_origin.y, point.z - aim_origin.z);
        let reach = to_hit.dot(aim_dir).max(0.08);
        let start_off = 0.03f32.min(reach * 0.25);
        let len = (reach - start_off).max(0.05);
        let mid = aim_origin.add(aim_dir.scale(start_off + len * 0.5));
        let orientation = grab::billboard_beam_orientation(mid, aim_dir, head_pos);
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(mid, orientation))
            .size(xr::Extent2Df { width: 0.009, height: len })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: 0, y: 0 },
                        extent: xr::Extent2Di { width: CURSOR_TEX as i32, height: CURSOR_TEX as i32 },
                    }),
            )
    }

    pub(crate) fn dot_layer_for<'a>(
        stage: &'a xr::Space,
        point: Vec3,
        normal: Vec3,
        orientation: Quat,
        swap: &'a Swap,
    ) -> xr::CompositionLayerQuad<'a, xr::Vulkan> {
        let size = 0.026f32;
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(point.add(normal.scale(0.012)), orientation))
            .size(xr::Extent2Df { width: size, height: size })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: 0, y: 0 },
                        extent: xr::Extent2Di { width: CURSOR_TEX as i32, height: CURSOR_TEX as i32 },
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothstep_clamps_and_interpolates_midpoint() {
        assert_eq!(smoothstep(0.0, 1.0, -0.5), 0.0);
        assert_eq!(smoothstep(0.0, 1.0, 0.0), 0.0);
        assert!((smoothstep(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(smoothstep(0.0, 1.0, 1.0), 1.0);
        assert_eq!(smoothstep(0.0, 1.0, 2.0), 1.0);
    }

    #[test]
    fn beam_image_is_tapered_centered_and_transparent_at_corners() {
        let img = beam_image();
        let size = CURSOR_TEX as usize;
        assert_eq!(img.len(), size * size * 4);
        // Corner pixels are outside the beam (alpha = 0).
        assert_eq!(img[3], 0);
        assert_eq!(img[((size - 1) * size + (size - 1)) * 4 + 3], 0);
        // Centerline midway down has translucent brand-purple alpha.
        let mid_alpha = img[((size / 2) * size + (size / 2)) * 4 + 3];
        assert!(mid_alpha > 100 && mid_alpha < 180, "mid_alpha={mid_alpha}");
    }

    #[test]
    fn dot_image_is_opaque_center_and_transparent_outside_radius() {
        let img = dot_image();
        let size = CURSOR_TEX as usize;
        assert_eq!(img.len(), size * size * 4);
        assert_eq!(img[3], 0);
        let center_o = ((size / 2) * size + (size / 2)) * 4;
        assert!(img[center_o + 3] > 220);
        assert_eq!(img[center_o + 2], 255);
    }
}
