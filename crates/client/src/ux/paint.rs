//! One headset surface: a canvas region addressed in dp, with the M3 type
//! scale drawn by the exact-coverage font raster.

use super::canvas::{Canvas, Rgb};
#[cfg(test)]
use super::m3;
use super::m3::{Palette, TypeStyle};

/// Pixel rectangle of a surface inside the UI texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub struct Painter<'c, 'a> {
    pub canvas: &'c mut Canvas<'a>,
    pub region: Region,
    /// Texture pixels per dp.
    pub scale: f32,
    pub palette: Palette,
}

fn face(style: TypeStyle) -> &'static crate::font::Face {
    if style.medium { crate::font::medium() } else { crate::font::regular() }
}

impl<'c, 'a> Painter<'c, 'a> {
    #[cfg(test)]
    pub fn new(canvas: &'c mut Canvas<'a>, region: Region, scale: f32) -> Self {
        Self::with_palette(canvas, region, scale, m3::DARK)
    }

    pub fn with_palette(canvas: &'c mut Canvas<'a>, region: Region, scale: f32, palette: Palette) -> Self {
        canvas.set_clip([region.x, region.y, region.x + region.w, region.y + region.h]);
        Self { canvas, region, scale, palette }
    }

    /// Width of the surface in dp.
    pub fn width(&self) -> f32 {
        self.region.w as f32 / self.scale
    }

    /// Height of the surface in dp.
    pub fn height(&self) -> f32 {
        self.region.h as f32 / self.scale
    }

    /// Texture pixel position of a dp point.
    pub fn px(&self, x: f32, y: f32) -> (f32, f32) {
        (self.region.x as f32 + x * self.scale, self.region.y as f32 + y * self.scale)
    }

    /// Clip to a dp rectangle inside the surface.
    pub fn clip(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (x0, y0) = self.px(x, y);
        let (x1, y1) = self.px(x + w, y + h);
        let r = self.region;
        let outer = [r.x, r.y, r.x + r.w, r.y + r.h];
        self.canvas.set_clip([
            (x0.floor() as i32).max(outer[0]),
            (y0.floor() as i32).max(outer[1]),
            (x1.ceil() as i32).min(outer[2]),
            (y1.ceil() as i32).min(outer[3]),
        ]);
    }

    pub fn unclip(&mut self) {
        let r = self.region;
        self.canvas.set_clip([r.x, r.y, r.x + r.w, r.y + r.h]);
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
        self.round_rect(x, y, w, h, 0.0, rgb, 1.0);
    }

    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: Rgb, alpha: f32) {
        let (px, py) = self.px(x, y);
        let s = self.scale;
        self.canvas.round_rect(px, py, w * s, h * s, r * s, rgb, alpha);
    }

    pub fn round_rect4(&mut self, x: f32, y: f32, w: f32, h: f32, radii: [f32; 4], rgb: Rgb) {
        let (px, py) = self.px(x, y);
        let s = self.scale;
        self.canvas.round_rect4(px, py, w * s, h * s, radii.map(|r| r * s), rgb, 1.0);
    }

    pub fn outline(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, stroke: f32, rgb: Rgb) {
        self.outline_alpha(x, y, w, h, r, stroke, rgb, 1.0);
    }

    pub fn outline_alpha(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, stroke: f32, rgb: Rgb, alpha: f32) {
        let (px, py) = self.px(x, y);
        let s = self.scale;
        self.canvas.round_rect_outline(px, py, w * s, h * s, r * s, stroke * s, rgb, alpha);
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.circle_alpha(cx, cy, r, rgb, 1.0);
    }

    pub fn circle_alpha(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb, alpha: f32) {
        let (px, py) = self.px(cx, cy);
        self.canvas.circle(px, py, r * self.scale, rgb, alpha);
    }

    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, stroke: f32, rgb: Rgb) {
        let (px, py) = self.px(cx, cy);
        self.canvas.ring(px, py, r * self.scale, stroke * self.scale, rgb, 1.0);
    }

    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, stroke: f32, start: f32, sweep: f32, rgb: Rgb) {
        let (px, py) = self.px(cx, cy);
        self.canvas.arc(px, py, r * self.scale, stroke * self.scale, start, sweep, rgb, 1.0);
    }

    pub fn polyline(&mut self, points: &[(f32, f32)], stroke: f32, rgb: Rgb) {
        let pts: Vec<(f32, f32)> = points.iter().map(|&(x, y)| self.px(x, y)).collect();
        self.canvas.polyline(&pts, stroke * self.scale, rgb, 1.0);
    }

    pub fn triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), rgb: Rgb) {
        let (a, b, c) = (self.px(a.0, a.1), self.px(b.0, b.1), self.px(c.0, c.1));
        self.canvas.triangle(a, b, c, rgb, 1.0);
    }

    /// Advance of `text` in dp.
    pub fn text_width(&self, style: TypeStyle, text: &str) -> f32 {
        face(style).width_f(text, style.sp * self.scale) / self.scale
    }

    /// Draw `text` with its baseline at `baseline` dp. Returns the advance in dp.
    pub fn text(&mut self, x: f32, baseline: f32, style: TypeStyle, text: &str, rgb: Rgb) -> f32 {
        let (px, py) = self.px(x, baseline);
        let canvas = &mut *self.canvas;
        let advance = face(style).layout(text, style.sp * self.scale, px, py, |gx, gy, bitmap| {
            canvas.mask(gx, gy, bitmap.width, bitmap.height, &bitmap.coverage, rgb, 1.0);
        });
        advance / self.scale
    }

    /// Baseline that centres capitals on `center_y`.
    pub fn baseline_for(&self, center_y: f32, style: TypeStyle) -> f32 {
        center_y + face(style).cap_height(style.sp) * 0.5
    }

    /// Text whose capitals are centred on `center_y`.
    pub fn text_mid(&mut self, x: f32, center_y: f32, style: TypeStyle, text: &str, rgb: Rgb) -> f32 {
        let baseline = self.baseline_for(center_y, style);
        self.text(x, baseline, style, text, rgb)
    }

    pub fn text_center(&mut self, cx: f32, center_y: f32, style: TypeStyle, text: &str, rgb: Rgb) -> f32 {
        let w = self.text_width(style, text);
        self.text_mid(cx - w * 0.5, center_y, style, text, rgb)
    }

    pub fn text_right(&mut self, right: f32, center_y: f32, style: TypeStyle, text: &str, rgb: Rgb) -> f32 {
        let w = self.text_width(style, text);
        self.text_mid(right - w, center_y, style, text, rgb)
    }

    /// `text` shortened with an ellipsis to fit `max_w` dp.
    pub fn fit(&self, style: TypeStyle, text: &str, max_w: f32) -> String {
        if self.text_width(style, text) <= max_w {
            return text.to_string();
        }
        let mut chars: Vec<char> = text.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let candidate: String = chars.iter().collect::<String>().trim_end().to_string() + "...";
            if self.text_width(style, &candidate) <= max_w {
                return candidate;
            }
        }
        String::new()
    }
}
