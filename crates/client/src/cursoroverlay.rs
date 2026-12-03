//! Local PC-cursor overlay: pure placement and compositing math.
//!
//! No graphics or tracking dependencies, so this module compiles and
//! tests standalone. The renderer keeps a cursor texture built from the
//! host-supplied BGRA shape and submits one quad for it on every frame
//! in which [`CursorOverlay::present`] is true. Presence depends only on
//! the latest known position and shape: a cursor that has not moved is
//! still present, because the last position packet stays valid until
//! another one replaces it.
//!
//! Panel space: origin at the panel centre, `+X` right, `+Y` up, `+Z`
//! toward the viewer. UV space: `u` left-to-right, `v` top-to-bottom.

/// Straight-alpha source-over blend of one RGBA pixel over another.
/// Both pixels and the result are non-premultiplied `[R, G, B, A]`.
pub fn blend_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return [0, 0, 0, 0];
    }
    let mut out = [0u8; 4];
    for i in 0..3 {
        let s = src[i] as f32 / 255.0;
        let d = dst[i] as f32 / 255.0;
        out[i] = (((s * sa + d * da * (1.0 - sa)) / out_a) * 255.0).round() as u8;
    }
    out[3] = (out_a * 255.0).round() as u8;
    out
}

/// A cursor texture built from a host BGRA shape.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorCanvas {
    /// Square RGBA texture, `tex_size * tex_size * 4` bytes.
    pub rgba: Vec<u8>,
    pub tex_size: u32,
    /// Pixels of the texture actually covered by the shape (top-left).
    pub drawn_w: u32,
    pub drawn_h: u32,
    /// Texture pixels per shape pixel.
    pub tex_scale: f32,
    pub shape_w: u32,
    pub shape_h: u32,
    pub hot_x: i32,
    pub hot_y: i32,
}

impl CursorCanvas {
    /// Fraction of the texture covered by the shape, `(w, h)` in `0..=1`.
    /// A quad must sample only this sub-rectangle, not the whole square,
    /// or padding shrinks and shifts the cursor and its hotspot.
    pub fn subrect_fraction(&self) -> (f32, f32) {
        if self.tex_size == 0 {
            return (0.0, 0.0);
        }
        (
            self.drawn_w as f32 / self.tex_size as f32,
            self.drawn_h as f32 / self.tex_size as f32,
        )
    }

    /// Hotspot location inside the texture, in texture pixels.
    pub fn hotspot_tex(&self) -> (f32, f32) {
        (
            self.hot_x as f32 * self.tex_scale,
            self.hot_y as f32 * self.tex_scale,
        )
    }
}

/// Build the square RGBA cursor texture from a straight-alpha BGRA shape.
///
/// The shape is scaled by one uniform nearest-neighbour factor so it
/// fits inside `tex_size` (never upscaled beyond filling the texture,
/// and never distorted). Uncovered texture pixels stay transparent.
pub fn build_canvas(bgra: &[u8], w: u32, h: u32, hot_x: i32, hot_y: i32, tex_size: u32) -> Option<CursorCanvas> {
    if w == 0 || h == 0 || tex_size == 0 || bgra.len() < (w * h * 4) as usize {
        return None;
    }
    let scale = (tex_size as f32 / w.max(h) as f32).min(tex_size as f32);
    let drawn_w = ((w as f32 * scale) as u32).clamp(1, tex_size);
    let drawn_h = ((h as f32 * scale) as u32).clamp(1, tex_size);
    let mut rgba = vec![0u8; (tex_size * tex_size * 4) as usize];
    for y in 0..drawn_h {
        for x in 0..drawn_w {
            let sx = (x as usize * w as usize) / drawn_w as usize;
            let sy = (y as usize * h as usize) / drawn_h as usize;
            let src = (sy * w as usize + sx) * 4;
            let dst = ((y * tex_size + x) * 4) as usize;
            // BGRA (host order) -> RGBA (texture order), alpha unchanged.
            rgba[dst] = bgra[src + 2];
            rgba[dst + 1] = bgra[src + 1];
            rgba[dst + 2] = bgra[src];
            rgba[dst + 3] = bgra[src + 3];
        }
    }
    Some(CursorCanvas {
        rgba,
        tex_size,
        drawn_w,
        drawn_h,
        tex_scale: scale,
        shape_w: w,
        shape_h: h,
        hot_x,
        hot_y,
    })
}

/// Latest cursor facts the renderer needs, independent of frame timing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CursorOverlay {
    /// Latest pointer position in desktop (encoded-frame) pixels.
    pub pos: Option<(i32, i32)>,
    pub visible: bool,
    pub shape_w: u32,
    pub shape_h: u32,
    pub hot_x: i32,
    pub hot_y: i32,
    pub has_shape: bool,
}

impl CursorOverlay {
    /// Whether to submit the cursor quad on this frame. A known position
    /// plus a known shape is enough: no recent movement is required, so
    /// a stationary cursor stays on screen indefinitely.
    pub fn present(&self, desk_w: u32, desk_h: u32) -> bool {
        self.visible && self.pos.is_some() && self.has_shape && self.shape_w > 0 && self.shape_h > 0 && desk_w > 0 && desk_h > 0
    }

    /// Desktop UV of the pointer, or `None` when it is off the panel.
    pub fn uv(&self, desk_w: u32, desk_h: u32) -> Option<(f32, f32)> {
        let (x, y) = self.pos?;
        if desk_w == 0 || desk_h == 0 {
            return None;
        }
        let u = x as f32 / desk_w as f32;
        let v = y as f32 / desk_h as f32;
        if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
            Some((u, v))
        } else {
            None
        }
    }

    /// Quad placement for this cursor on a panel of `panel_w_m` by
    /// `panel_h_m` metres showing a `desk_w` by `desk_h` desktop.
    pub fn placement(&self, desk_w: u32, desk_h: u32, panel_w_m: f32, panel_h_m: f32) -> Option<CursorPlacement> {
        if !self.present(desk_w, desk_h) {
            return None;
        }
        let (u, v) = self.uv(desk_w, desk_h)?;
        Some(CursorPlacement {
            u,
            v,
            width_m: self.shape_w as f32 * panel_w_m / desk_w as f32,
            height_m: self.shape_h as f32 * panel_h_m / desk_h as f32,
            right_m: (self.shape_w as f32 / 2.0 - self.hot_x as f32) * panel_w_m / desk_w as f32,
            up_m: (self.hot_y as f32 - self.shape_h as f32 / 2.0) * panel_h_m / desk_h as f32,
        })
    }
}

/// Where the cursor quad goes, relative to the pointer's panel point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorPlacement {
    /// Pointer position on the panel, `0..=1` (v = 0 at the top).
    pub u: f32,
    pub v: f32,
    /// Quad size in metres.
    pub width_m: f32,
    pub height_m: f32,
    /// Offset of the quad centre from the pointer point, in metres:
    /// along panel-right and panel-up. The hotspot pixel of the bitmap
    /// lands on the pointer point when the quad centre is shifted by
    /// `(right_m, up_m)` and the quad samples the shape sub-rectangle.
    pub right_m: f32,
    pub up_m: f32,
}

/// Local surface point of a panel at `(u, v)`, matching the segmented
/// curved-panel geometry: flat when `curve <= 0`, otherwise wrapped on
/// a cylinder whose radius interpolates from 10 m down to 1.2 m as
/// `curve` goes to 1, arc length preserved, centre at `z = 0` and the
/// edges toward the viewer (`+Z`).
pub fn surface_point_local(u: f32, v: f32, panel_w_m: f32, panel_h_m: f32, curve: f32) -> (f32, f32, f32) {
    let u = u.clamp(0.0, 1.0);
    let y = (0.5 - v.clamp(0.0, 1.0)) * panel_h_m;
    let curve = if curve.is_finite() { curve.clamp(0.0, 1.0) } else { 0.0 };
    if curve <= 0.0 || panel_w_m <= 0.0 {
        return ((u - 0.5) * panel_w_m, y, 0.0);
    }
    let radius = 10.0 + (1.2 - 10.0) * curve;
    let theta = (u - 0.5) * panel_w_m / radius;
    (radius * theta.sin(), y, radius * (1.0 - theta.cos()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay() -> CursorOverlay {
        CursorOverlay {
            pos: Some((960, 540)),
            visible: true,
            shape_w: 32,
            shape_h: 32,
            hot_x: 6,
            hot_y: 2,
            has_shape: true,
        }
    }

    // ---- alpha blending ----

    #[test]
    fn blend_transparent_src_leaves_dst() {
        assert_eq!(blend_over([10, 20, 30, 255], [200, 100, 50, 0]), [10, 20, 30, 255]);
        assert_eq!(blend_over([10, 20, 30, 128], [0, 0, 0, 0]), [10, 20, 30, 128]);
    }

    #[test]
    fn blend_opaque_src_replaces_dst() {
        assert_eq!(blend_over([10, 20, 30, 255], [200, 100, 50, 255]), [200, 100, 50, 255]);
    }

    #[test]
    fn blend_half_alpha_is_the_midpoint_over_opaque() {
        // 50% white over black, and 50% black over white.
        assert_eq!(blend_over([0, 0, 0, 255], [255, 255, 255, 128]), [128, 128, 128, 255]);
        assert_eq!(blend_over([255, 255, 255, 255], [0, 0, 0, 128]), [127, 127, 127, 255]);
    }

    #[test]
    fn blend_both_transparent_is_transparent() {
        assert_eq!(blend_over([0, 0, 0, 0], [9, 9, 9, 0]), [0, 0, 0, 0]);
    }

    // ---- canvas ----

    #[test]
    fn canvas_swaps_bgra_to_rgba_and_keeps_alpha() {
        let bgra = vec![10, 20, 30, 128, 1, 2, 3, 255];
        let canvas = build_canvas(&bgra, 2, 1, 1, 0, 4).unwrap();
        // Scale 2 (fit height? fit by max side): drawn 4x2 at the top-left.
        assert_eq!((canvas.drawn_w, canvas.drawn_h), (4, 2));
        assert_eq!(&canvas.rgba[0..4], &[30, 20, 10, 128]);
        // Uncovered texture stays transparent.
        let last = ((3 * 4 + 3) * 4) as usize;
        assert_eq!(&canvas.rgba[last..last + 4], &[0, 0, 0, 0]);
        assert_eq!(canvas.subrect_fraction(), (1.0, 0.5));
    }

    #[test]
    fn canvas_rejects_bad_input() {
        assert!(build_canvas(&[], 0, 0, 0, 0, 128).is_none());
        assert!(build_canvas(&[0; 4], 2, 2, 0, 0, 128).is_none());
        assert!(build_canvas(&[0; 16], 2, 2, 0, 0, 0).is_none());
    }

    // ---- presence: the stationary-cursor case ----

    #[test]
    fn cursor_is_present_when_it_has_not_moved() {
        // Position and shape were received once; no new position packet
        // has arrived since. The cursor must still be submitted.
        let state = overlay();
        assert!(state.present(1920, 1080));
        assert!(state.placement(1920, 1080, 2.4, 1.35).is_some());
    }

    #[test]
    fn cursor_is_absent_without_position_shape_or_visibility() {
        let mut state = overlay();
        state.pos = None;
        assert!(!state.present(1920, 1080));
        state = overlay();
        state.has_shape = false;
        assert!(!state.present(1920, 1080));
        state = overlay();
        state.visible = false;
        assert!(!state.present(1920, 1080));
        assert!(!overlay().present(0, 0));
    }

    // ---- hotspot / placement ----

    #[test]
    fn hotspot_offset_moves_centre_off_the_pointer_point() {
        // 32x32 cursor, hotspot (6, 2), on a 1920x1080 desktop shown on
        // a 2.4 m x 1.35 m panel: one desktop pixel is 1.25 mm.
        let p = overlay().placement(1920, 1080, 2.4, 1.35).unwrap();
        assert_eq!((p.u, p.v), (0.5, 0.5));
        assert!((p.width_m - 0.04).abs() < 1e-6);
        assert!((p.height_m - 0.04).abs() < 1e-6);
        // Centre is (16 - 6) px right and (2 - 16) px up from the point.
        assert!((p.right_m - 10.0 * 0.00125).abs() < 1e-6);
        assert!((p.up_m - (-14.0 * 0.00125)).abs() < 1e-6);
    }

    #[test]
    fn hotspot_at_centre_has_no_offset() {
        let mut state = overlay();
        state.hot_x = 16;
        state.hot_y = 16;
        let p = state.placement(1920, 1080, 2.4, 1.35).unwrap();
        assert_eq!((p.right_m, p.up_m), (0.0, 0.0));
    }

    #[test]
    fn off_panel_position_has_no_placement() {
        let mut state = overlay();
        state.pos = Some((-5, 540));
        assert_eq!(state.uv(1920, 1080), None);
        assert!(state.placement(1920, 1080, 2.4, 1.35).is_none());
        state.pos = Some((1920, 1080));
        assert_eq!(state.uv(1920, 1080), Some((1.0, 1.0)));
    }

    // ---- flat / curved surface mapping ----

    #[test]
    fn flat_surface_point_is_the_panel_plane() {
        assert_eq!(surface_point_local(0.0, 0.0, 2.4, 1.35, 0.0), (-1.2, 0.675, 0.0));
        assert_eq!(surface_point_local(1.0, 1.0, 2.4, 1.35, 0.0), (1.2, -0.675, 0.0));
        assert_eq!(surface_point_local(0.5, 0.5, 2.4, 1.35, 0.0), (0.0, 0.0, 0.0));
    }

    #[test]
    fn curved_surface_point_wraps_edges_toward_the_viewer() {
        let centre = surface_point_local(0.5, 0.5, 2.4, 1.35, 1.0);
        assert_eq!(centre, (0.0, 0.0, 0.0));
        let left = surface_point_local(0.0, 0.5, 2.4, 1.35, 1.0);
        let right = surface_point_local(1.0, 0.5, 2.4, 1.35, 1.0);
        assert!(left.2 > 0.05 && (left.2 - right.2).abs() < 1e-6);
        assert!((left.0 + right.0).abs() < 1e-6);
        // Chord is narrower than the arc-length panel width.
        assert!(right.0 - left.0 < 2.4 && right.0 > 0.0);
        // Vertical placement is unaffected by the curve.
        assert_eq!(surface_point_local(0.0, 0.0, 2.4, 1.35, 1.0).1, 0.675);
    }
}
