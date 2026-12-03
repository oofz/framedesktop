//! Extra desktop panels placed in the room, beside the main screen.
//!
//! A record with only a monitor index has not been placed yet. The scene
//! fills the pose the first time it sees that record.

use crate::scene_menu::{
    SceneMenu, DISTANCE_MAX, DISTANCE_MIN, HEIGHT_MAX, HEIGHT_MIN, TILT_MAX, TILT_MIN, WIDTH_MAX, WIDTH_MIN,
    X_MAX, X_MIN,
};
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenPose {
    pub monitor: usize,
    pub x_m: f32,
    pub height: f32,
    pub distance: f32,
    pub yaw_deg: f32,
    pub tilt_deg: f32,
    pub width_deg: f32,
    pub curve: f32,
    /// False until the scene has chosen a spot beside the main screen.
    pub placed: bool,
}

impl ScreenPose {
    pub fn unset(monitor: usize) -> Self {
        Self {
            monitor,
            x_m: 0.0,
            height: 0.0,
            distance: 4.0,
            yaw_deg: 0.0,
            tilt_deg: 0.0,
            width_deg: 90.0,
            curve: 0.45,
            placed: false,
        }
    }

    pub fn clamp(&mut self) {
        self.x_m = clamp_finite(self.x_m, X_MIN, X_MAX, 0.0);
        self.height = clamp_finite(self.height, HEIGHT_MIN, HEIGHT_MAX, 0.0);
        self.distance = clamp_finite(self.distance, DISTANCE_MIN, DISTANCE_MAX, 4.0);
        self.yaw_deg = wrap_deg(self.yaw_deg);
        self.tilt_deg = clamp_finite(self.tilt_deg, TILT_MIN, TILT_MAX, 0.0);
        self.width_deg = clamp_finite(self.width_deg, WIDTH_MIN, WIDTH_MAX, 90.0);
        self.curve = clamp_finite(self.curve, 0.0, 1.0, 0.45);
    }
}

/// Pose for a new screen so it sits beside the main one without covering it.
pub fn beside(primary: &SceneMenu, primary_width_m: f32, slot: usize, monitor: usize) -> ScreenPose {
    let gap = 0.25;
    let side = if slot % 2 == 0 { 1.0 } else { -1.0 };
    let rank = (slot / 2) as f32 + 1.0;
    let span = if primary_width_m.is_finite() { primary_width_m.abs() } else { 1.0 };
    let mut pose = ScreenPose {
        monitor,
        x_m: primary.x_m + side * rank * (span + gap),
        height: primary.height,
        distance: primary.distance,
        yaw_deg: primary.yaw_deg,
        tilt_deg: primary.tilt_deg,
        width_deg: primary.width_deg,
        curve: primary.curve,
        placed: true,
    };
    pose.clamp();
    pose
}

/// Fill any unplaced record. Returns whether a pose was written.
pub fn place_unset(screens: &mut [ScreenPose], primary: &SceneMenu, primary_width_m: f32) -> bool {
    let mut changed = false;
    for (slot, screen) in screens.iter_mut().enumerate() {
        if screen.placed {
            continue;
        }
        let monitor = screen.monitor;
        *screen = beside(primary, primary_width_m, slot, monitor);
        changed = true;
    }
    changed
}

pub fn parse(text: &str) -> Vec<ScreenPose> {
    let mut out = Vec::new();
    for piece in text.split(';') {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let fields: Vec<&str> = piece.split(',').map(str::trim).collect();
        let Some(monitor) = fields.first().and_then(|value| value.parse::<usize>().ok()) else {
            continue;
        };
        if fields.len() < 8 {
            out.push(ScreenPose::unset(monitor));
            continue;
        }
        let mut pose = ScreenPose {
            monitor,
            x_m: parse_f32(fields[1]).unwrap_or(0.0),
            height: parse_f32(fields[2]).unwrap_or(0.0),
            distance: parse_f32(fields[3]).unwrap_or(4.0),
            yaw_deg: parse_f32(fields[4]).unwrap_or(0.0),
            tilt_deg: parse_f32(fields[5]).unwrap_or(0.0),
            width_deg: parse_f32(fields[6]).unwrap_or(90.0),
            curve: parse_f32(fields[7]).unwrap_or(0.45),
            placed: true,
        };
        pose.clamp();
        out.push(pose);
    }
    out
}

pub fn format_screens(screens: &[ScreenPose]) -> String {
    screens
        .iter()
        .map(|screen| {
            if !screen.placed {
                return screen.monitor.to_string();
            }
            format!(
                "{},{},{},{},{},{},{},{}",
                screen.monitor,
                compact(screen.x_m),
                compact(screen.height),
                compact(screen.distance),
                compact(screen.yaw_deg),
                compact(screen.tilt_deg),
                compact(screen.width_deg),
                compact(screen.curve),
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn parse_f32(text: &str) -> Option<f32> {
    let value: f32 = text.parse().ok()?;
    value.is_finite().then_some(value)
}

fn compact(value: f32) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

pub fn wrap_deg(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let mut wrapped = value % 360.0;
    if wrapped > 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_records_round_trip_and_place_beside() {
        let parsed = parse("1;2,1.5,0,4,10,0,80,0.2");
        assert_eq!(parsed.len(), 2);
        assert!(!parsed[0].placed);
        assert!(parsed[1].placed);
        assert!((parsed[1].yaw_deg - 10.0).abs() < 1e-4);
        let mut screens = parsed;
        let primary = SceneMenu::default();
        assert!(place_unset(&mut screens, &primary, 4.0));
        assert!(screens[0].placed);
        assert!(screens[0].x_m > 1.0);
        assert!(!place_unset(&mut screens, &primary, 4.0));
        let again = parse(&format_screens(&screens));
        assert_eq!(again.len(), 2);
        assert!(again[0].placed && again[1].placed);
    }
}
