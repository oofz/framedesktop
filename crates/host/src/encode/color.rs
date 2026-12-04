//! CPU BGRA <-> NV12 <-> RGB conversion, stride compaction, MAE error metrics,
//! and PNG writing used for encoder fallback and diagnostics.

use std::path::Path;

use anyhow::Result;

pub(super) fn tight_planes(nv12: &[u8], width: u32, height: u32, stride: u32) -> Option<(Vec<u8>, Vec<u8>)> {
    let stride = stride as usize;
    let width_n = width as usize;
    let height_n = height as usize;
    if width_n == 0 || stride < width_n {
        return None;
    }
    let y_size = stride.saturating_mul(height_n);
    let uv_rows = height_n / 2;
    if nv12.len() < y_size.saturating_add(stride.saturating_mul(uv_rows)) {
        return None;
    }
    let mut y = vec![0u8; width_n * height_n];
    let mut uv = vec![0u8; width_n * uv_rows];
    for row in 0..height_n {
        let from = row * stride;
        let to = row * width_n;
        y[to..to + width_n].copy_from_slice(&nv12[from..from + width_n]);
    }
    for row in 0..uv_rows {
        let from = y_size + row * stride;
        let to = row * width_n;
        uv[to..to + width_n].copy_from_slice(&nv12[from..from + width_n]);
    }
    Some((y, uv))
}

pub(super) fn bytes_mae(left: &[u8], right: &[u8]) -> (f32, u32) {
    let count = left.len().min(right.len());
    if count == 0 {
        return (0.0, 0);
    }
    let mut sum = 0u64;
    let mut max = 0u32;
    for index in 0..count {
        let diff = u32::from(left[index].abs_diff(right[index]));
        sum += u64::from(diff);
        max = max.max(diff);
    }
    (sum as f32 / count as f32, max)
}

/// Mean absolute error of a converted frame against the full-range BT.709
/// point sample used by `bgra_to_nv12`. Chroma is that same point sample,
/// so a converter that averages the 2x2 block shows up here.
pub(super) fn conversion_error(
    src: &[u8],
    src_pitch: usize,
    src_w: u32,
    src_h: u32,
    y_plane: &[u8],
    uv_plane: &[u8],
    dst_w: u32,
    dst_h: u32,
) -> (f32, u32, f32, u32) {
    let src_w = src_w.max(1) as usize;
    let src_h = src_h.max(1) as usize;
    let dst_w = dst_w as usize;
    let dst_h = dst_h as usize;
    let mut luma_sum = 0u64;
    let mut luma_max = 0u32;
    let mut luma_n = 0u64;
    let mut chroma_sum = 0u64;
    let mut chroma_max = 0u32;
    let mut chroma_n = 0u64;
    for dy in 0..dst_h {
        let sy = dy * src_h / dst_h;
        for dx in 0..dst_w {
            let sx = dx * src_w / dst_w;
            let offset = sy * src_pitch + sx * 4;
            if offset + 2 >= src.len() || dy * dst_w + dx >= y_plane.len() {
                continue;
            }
            let b = src[offset] as f32;
            let g = src[offset + 1] as f32;
            let r = src[offset + 2] as f32;
            let y = (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 255.0) as u8;
            let diff = u32::from(y.abs_diff(y_plane[dy * dst_w + dx]));
            luma_sum += u64::from(diff);
            luma_max = luma_max.max(diff);
            luma_n += 1;
            if dy % 2 == 0 && dx % 2 == 0 {
                let cb = ((-0.1146 * r - 0.3854 * g + 0.5 * b) + 128.0).clamp(0.0, 255.0) as u8;
                let cr = ((0.5 * r - 0.4542 * g - 0.0458 * b) + 128.0).clamp(0.0, 255.0) as u8;
                let uv_index = (dy / 2) * dst_w + dx;
                if uv_index + 1 < uv_plane.len() {
                    let cb_diff = u32::from(cb.abs_diff(uv_plane[uv_index]));
                    let cr_diff = u32::from(cr.abs_diff(uv_plane[uv_index + 1]));
                    chroma_sum += u64::from(cb_diff + cr_diff);
                    chroma_max = chroma_max.max(cb_diff).max(cr_diff);
                    chroma_n += 2;
                }
            }
        }
    }
    let mae = |sum: u64, n: u64| if n == 0 { 0.0 } else { sum as f32 / n as f32 };
    (mae(luma_sum, luma_n), luma_max, mae(chroma_sum, chroma_n), chroma_max)
}

pub(super) fn bgra_to_nv12(
    src: &[u8],
    src_pitch: usize,
    src_w: u32,
    src_h: u32,
    y_plane: &mut [u8],
    uv_plane: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    let src_w = src_w.max(1) as usize;
    let src_h = src_h.max(1) as usize;
    let dst_w = dst_w as usize;
    let dst_h = dst_h as usize;
    for dy in 0..dst_h {
        let sy = dy * src_h / dst_h;
        for dx in 0..dst_w {
            let sx = dx * src_w / dst_w;
            let offset = sy * src_pitch + sx * 4;
            if offset + 2 >= src.len() {
                continue;
            }
            let b = src[offset] as f32;
            let g = src[offset + 1] as f32;
            let r = src[offset + 2] as f32;
            // Full-range BT.709 (Q2), matching the GPU video-processor path.
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            y_plane[dy * dst_w + dx] = y.clamp(0.0, 255.0) as u8;
            if dy % 2 == 0 && dx % 2 == 0 {
                let cb = (-0.1146 * r - 0.3854 * g + 0.5 * b) + 128.0;
                let cr = (0.5 * r - 0.4542 * g - 0.0458 * b) + 128.0;
                let uv_index = (dy / 2) * dst_w + dx;
                if uv_index + 1 < uv_plane.len() {
                    uv_plane[uv_index] = cb.clamp(0.0, 255.0) as u8;
                    uv_plane[uv_index + 1] = cr.clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

pub(super) fn nv12_to_rgb(nv12: &[u8], width: u32, height: u32, stride: u32) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let stride = stride as usize;
    let y_size = stride * height;
    let mut rgb = vec![0u8; width * height * 3];
    if nv12.len() < y_size + stride * height / 2 {
        return rgb;
    }
    for y in 0..height {
        for x in 0..width {
            let yv = nv12[y * stride + x] as f32;
            let uv_index = y_size + (y / 2) * stride + (x & !1);
            let cb = nv12.get(uv_index).copied().unwrap_or(128) as f32;
            let cr = nv12.get(uv_index + 1).copied().unwrap_or(128) as f32;
            let yy = yv; // full range
            let u = cb - 128.0;
            let v = cr - 128.0;
            let r = (yy + 1.5748 * v).clamp(0.0, 255.0) as u8;
            let g = (yy - 0.1873 * u - 0.4681 * v).clamp(0.0, 255.0) as u8;
            let b = (yy + 1.8556 * u).clamp(0.0, 255.0) as u8;
            let o = (y * width + x) * 3;
            rgb[o] = r;
            rgb[o + 1] = g;
            rgb[o + 2] = b;
        }
    }
    rgb
}

pub(super) fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgb)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_planes_strips_row_padding_and_rejects_short_buffers() {
        // 2x2 NV12 with stride 4: Y has 2 rows of 4 bytes, UV has 1 row of 4 bytes.
        let padded = [
            10, 20, 99, 99,
            30, 40, 99, 99,
            120, 130, 99, 99,
        ];
        let (y, uv) = tight_planes(&padded, 2, 2, 4).expect("tight planes");
        assert_eq!(y, vec![10, 20, 30, 40]);
        assert_eq!(uv, vec![120, 130]);
        assert!(tight_planes(&padded, 0, 2, 4).is_none());
        assert!(tight_planes(&padded, 4, 2, 2).is_none());
        assert!(tight_planes(&padded[..6], 2, 2, 4).is_none());
    }

    #[test]
    fn bytes_mae_measures_mean_and_max_error() {
        assert_eq!(bytes_mae(&[], &[]), (0.0, 0));
        let (mae, max) = bytes_mae(&[10, 20, 30, 40], &[10, 22, 26, 50]);
        assert!((mae - 4.0).abs() < 1e-5);
        assert_eq!(max, 10);
    }

    #[test]
    fn bgra_to_nv12_and_nv12_to_rgb_roundtrip_solid_color() {
        let bgra = [50u8, 120, 200, 255].repeat(4);
        let mut y = vec![0u8; 4];
        let mut uv = vec![0u8; 2];
        bgra_to_nv12(&bgra, 8, 2, 2, &mut y, &mut uv, 2, 2);
        let mut packed = y;
        packed.extend_from_slice(&uv);
        let rgb = nv12_to_rgb(&packed, 2, 2, 2);
        assert_eq!(rgb.len(), 12);
        // BT.709 full-range 8-bit truncating roundtrip stays within +-3 of (200, 120, 50).
        assert!(rgb[0].abs_diff(200) <= 3, "r={}", rgb[0]);
        assert!(rgb[1].abs_diff(120) <= 3, "g={}", rgb[1]);
        assert!(rgb[2].abs_diff(50) <= 3, "b={}", rgb[2]);
    }
}
