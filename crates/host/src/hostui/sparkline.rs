//! Rolling line charts for the Connection details view.

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::GdiPlus::{GdipCreatePen1, GdipDeletePen, GdipDrawLinesI, GpGraphics, Point, UnitPixel};

use super::paint::argb;

/// Newest value at the right edge, one slot per second. Values above `top`
/// clamp to the top edge.
pub(crate) fn points(values: &[f32], slots: usize, area: RECT, top: f32) -> Vec<(i32, i32)> {
    let slots = slots.max(2);
    let shown = &values[values.len().saturating_sub(slots)..];
    let width = (area.right - area.left).max(1) as f32;
    let height = (area.bottom - area.top).max(1) as f32;
    let step = width / (slots - 1) as f32;
    let first = slots - shown.len();
    let top = if top > 0.0 { top } else { 1.0 };
    shown
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let x = area.left as f32 + (first + index) as f32 * step;
            let share = (value.max(0.0) / top).min(1.0);
            let y = area.bottom as f32 - share * height;
            (x.round() as i32, y.round() as i32)
        })
        .collect()
}

/// Chart ceiling: the larger series peak with a little headroom.
pub(crate) fn ceiling(primary: &[f32], reference: &[f32]) -> f32 {
    let peak = primary.iter().chain(reference).fold(0.0f32, |acc, value| acc.max(*value));
    if peak <= 0.0 {
        1.0
    } else {
        peak * 1.15
    }
}

pub(crate) fn draw(gfx: *mut GpGraphics, line: &[(i32, i32)], width: f32, color: u32) {
    if line.len() < 2 {
        return;
    }
    let points: Vec<Point> = line.iter().map(|(x, y)| Point { X: *x, Y: *y }).collect();
    unsafe {
        let mut pen = std::ptr::null_mut();
        if GdipCreatePen1(argb(color), width, UnitPixel, &mut pen).0 == 0 && !pen.is_null() {
            let _ = GdipDrawLinesI(gfx, pen, points.as_ptr(), points.len() as i32);
            let _ = GdipDeletePen(pen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> RECT {
        RECT { left: 0, top: 0, right: 100, bottom: 50 }
    }

    #[test]
    fn the_newest_value_sits_at_the_right_edge() {
        let line = points(&[0.0, 10.0], 11, area(), 10.0);
        assert_eq!(line, vec![(90, 50), (100, 0)]);
    }

    #[test]
    fn a_full_history_spans_the_width_and_drops_the_oldest() {
        let values: Vec<f32> = (0..20).map(|value| value as f32).collect();
        let line = points(&values, 11, area(), 20.0);
        assert_eq!(line.len(), 11);
        assert_eq!(line.first().unwrap().0, 0);
        assert_eq!(line.last().unwrap(), &(100, 3));
    }

    #[test]
    fn the_ceiling_leaves_headroom_and_never_reaches_zero() {
        assert_eq!(ceiling(&[], &[]), 1.0);
        assert!((ceiling(&[50.0], &[100.0]) - 115.0).abs() < 0.01);
    }
}
