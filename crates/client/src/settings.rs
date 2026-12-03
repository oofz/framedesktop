//! Persistent client settings: screen layout, quality preset and toggles.
//!
//! Pure logic only (std, no GPU / XR dependencies) so this module can be
//! unit-tested standalone and wired into any front-end by the coordinator.
//!
//! Persistence format is a deliberately simple `key=value` text file, one
//! entry per line, e.g.:
//!
//! ```text
//! version=2
//! screen_width_deg=80
//! distance_m=2.1
//! curve=0
//! picture_quad=1
//! preset=1
//! show_stats=false
//! ```
//!
//! On Linux the canonical location is `~/.config/framedesktop/settings`
//! (see [`default_settings_path`]). The file contains no secrets, so the
//! helpers intentionally rely on the process umask for permissions
//! (typically `0644` for the file, `0755` for created directories) and do
//! not set a restrictive `0600` mode.

use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Valid ranges (all values are clamped into these on parse / on `clamped()`)
// ---------------------------------------------------------------------------

/// Minimum screen angular width, degrees.
pub const SCREEN_WIDTH_DEG_MIN: f32 = 30.0;
/// Maximum screen angular width, degrees.
pub const SCREEN_WIDTH_DEG_MAX: f32 = 150.0;
/// Minimum screen distance, metres.
pub const DISTANCE_M_MIN: f32 = crate::screen::MIN_DISTANCE;
/// Maximum screen distance, metres.
pub const DISTANCE_M_MAX: f32 = crate::screen::MAX_DISTANCE;
/// Minimum vertical offset of the screen centre, metres.
pub const HEIGHT_OFFSET_M_MIN: f32 = crate::screen::MIN_HEIGHT_OFFSET;
/// Maximum vertical offset of the screen centre, metres.
pub const HEIGHT_OFFSET_M_MAX: f32 = crate::screen::MAX_HEIGHT_OFFSET;
/// Minimum screen tilt, degrees (negative tilts the top away).
pub use framedesktop_protocol::screen::TILT_MIN as TILT_DEG_MIN;
/// Maximum screen tilt, degrees.
pub use framedesktop_protocol::screen::TILT_MAX as TILT_DEG_MAX;
/// Minimum curve amount (`0.0` = flat, `1.0` = fully curved).
pub const CURVE_MIN: f32 = 0.0;
/// Maximum curve amount.
pub const CURVE_MAX: f32 = 1.0;
/// Minimum sharpen amount (`0.0`..=`1.0`).
pub const SHARPEN_MIN: f32 = 0.0;
/// Display gamma. `1` leaves the desktop unchanged.
pub const GAMMA_MIN: f32 = 0.6;
/// Display gamma.
pub const GAMMA_MAX: f32 = 1.8;
/// Display gamma when no value is saved.
pub const DEFAULT_GAMMA: f32 = 1.0;
/// Maximum sharpen amount.
pub const SHARPEN_MAX: f32 = 1.0;
/// Current settings-file schema version. Files without it, or with an
/// older version, are discarded once (see [`ClientSettings::from_text`])
/// so a layout saved by an earlier build cannot override new defaults.
pub const SETTINGS_VERSION: u32 = 2;
/// Highest valid preset index.
pub const PRESET_MAX: u8 = 3;
/// Number of quality presets.
pub const PRESET_COUNT: u8 = PRESET_MAX + 1;

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// All user-tweakable client settings.
///
/// Use [`ClientSettings::default`] for the out-of-the-box values and
/// [`ClientSettings::clamped`] to force every field into its valid range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientSettings {
    /// Angular width of the virtual screen, degrees.
    pub screen_width_deg: f32,
    /// Distance of the screen from the viewer, metres.
    pub distance_m: f32,
    /// Vertical offset of the screen centre relative to eye height, metres.
    pub height_offset_m: f32,
    /// Screen tilt, degrees.
    pub tilt_deg: f32,
    /// Screen curvature, `0.0` (flat) ..= `1.0` (fully curved).
    pub curve: f32,
    /// Quality preset index: 0 = Sharp text, 1 = Balanced,
    /// 2 = Smooth motion, 3 = Battery saver.
    pub preset: u8,
    /// Sharpening amount, `0.0` ..= `1.0`. The Sharpen slider owns this.
    /// Quality changes bitrate and frame rate only.
    pub sharpen: f32,
    /// Display gamma. `1` leaves the desktop unchanged.
    pub gamma: f32,
    /// Whether the on-screen statistics overlay is shown.
    pub show_stats: bool,
    /// Whether the on-screen keyboard starts open.
    pub keyboard_open: bool,
    /// Environment backdrop mode (H8): 0 = black void, 1 = dim room,
    /// 2 = deep blue. A backdrop colour only; the desktop stays the
    /// single lit object.
    pub env_mode: u8,
    /// Game look: follow the host's fullscreen game flag, or force it.
    pub game_look: crate::gamelook::GameLookMode,
    /// Material 3 light color theme (`false` = dark default, `true` = light).
    pub light_mode: bool,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            // Large default for a 3440x1440 (21:9) monitor: 80 degrees at
            // 2.1 m is about 3.5 m wide (2 * 2.1 * tan(40 deg)), flat for
            // the sharpest single-resample image.
            screen_width_deg: 80.0,
            distance_m: 2.1,
            height_offset_m: 0.0,
            tilt_deg: 0.0,
            curve: 0.0,
            preset: 1,
            sharpen: 0.55,
            gamma: DEFAULT_GAMMA,
            show_stats: false,
            keyboard_open: false,
            env_mode: 0,
            game_look: crate::gamelook::GameLookMode::Auto,
            light_mode: false,
        }
    }
}

impl ClientSettings {
    /// Creates settings with the default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamps every field into its valid range in place and returns `self`
    /// for chaining.
    pub fn clamped(mut self) -> Self {
        self.clamp_in_place();
        self
    }

    /// Clamps every field into its valid range in place.
    pub fn clamp_in_place(&mut self) {
        self.screen_width_deg = clamp_or(
            self.screen_width_deg,
            SCREEN_WIDTH_DEG_MIN,
            SCREEN_WIDTH_DEG_MAX,
            Self::default().screen_width_deg,
        );
        self.distance_m = clamp_or(
            self.distance_m,
            DISTANCE_M_MIN,
            DISTANCE_M_MAX,
            Self::default().distance_m,
        );
        self.height_offset_m = clamp_or(
            self.height_offset_m,
            HEIGHT_OFFSET_M_MIN,
            HEIGHT_OFFSET_M_MAX,
            Self::default().height_offset_m,
        );
        self.tilt_deg = clamp_or(
            self.tilt_deg,
            TILT_DEG_MIN,
            TILT_DEG_MAX,
            Self::default().tilt_deg,
        );
        self.curve = clamp_or(self.curve, CURVE_MIN, CURVE_MAX, Self::default().curve);
        self.sharpen = clamp_or(
            self.sharpen,
            SHARPEN_MIN,
            SHARPEN_MAX,
            Self::default().sharpen,
        );
        self.gamma = clamp_or(self.gamma, GAMMA_MIN, GAMMA_MAX, DEFAULT_GAMMA);
        if self.preset > PRESET_MAX {
            self.preset = PRESET_MAX;
        }
        if self.env_mode > 2 {
            self.env_mode = 0;
        }
    }

    // -- Presets -----------------------------------------------------------

    /// Human-readable name of the current preset.
    pub fn preset_name(&self) -> &'static str {
        Self::preset_name_for(self.preset)
    }

    /// Human-readable name for a preset index (out-of-range indices are
    /// clamped to the last preset).
    pub fn preset_name_for(preset: u8) -> &'static str {
        match preset.min(PRESET_MAX) {
            0 => "Sharp text",
            1 => "Balanced",
            2 => "Smooth motion",
            _ => "Battery saver",
        }
    }

    /// Streaming parameters for the current preset:
    /// `(bitrate_cap_mbps, fps, sharpen)`.
    pub fn preset_params(&self) -> (u32, u32, f32) {
        Self::preset_params_for(self.preset)
    }

    /// Streaming parameters for a preset index:
    /// `(bitrate_cap_mbps, fps, sharpen)`. Out-of-range indices are clamped.
    /// Bitrate and rate are the preset's reference point from
    /// `framedesktop_protocol::rate::stream_rate`, before any display has
    /// reported; the stream itself follows the displays.
    /// The third number is an unused sharpen hint. The Sharpen slider is separate.
    pub fn preset_params_for(preset: u8) -> (u32, u32, f32) {
        let preset = preset.min(PRESET_MAX);
        let (mbps, fps) = framedesktop_protocol::rate::stream_rate(preset, 0, 0);
        let sharpen = match preset {
            0 => 0.35,
            1 => 0.25,
            2 => 0.15,
            _ => 0.10,
        };
        (mbps, fps, sharpen)
    }

    /// Advances to the next preset, wrapping from the last back to 0.
    /// Sharpen stays where the slider left it. Returns the new preset index.
    pub fn cycle_preset(&mut self) -> u8 {
        self.preset = (self.preset.min(PRESET_MAX) + 1) % PRESET_COUNT;
        self.preset
    }

    /// Sets the preset (clamped). Sharpen is unchanged.
    pub fn set_preset(&mut self, preset: u8) {
        self.preset = preset.min(PRESET_MAX);
    }

    // -- Text persistence --------------------------------------------------

    /// Serializes to the `key=value` text format (one entry per line,
    /// trailing newline included). Inverse of [`ClientSettings::from_text`].
    pub fn to_text(&self) -> String {
        let s = self.clamped();
        format!(
            "version={SETTINGS_VERSION}\n\
             screen_width_deg={}\n\
             distance_m={}\n\
             height_offset_m={}\n\
             tilt_deg={}\n\
             curve={}\n\
             picture_quad=1\n\
             preset={}\n\
             sharpen={}\n\
             gamma={}\n\
             show_stats={}\n\
             keyboard_open={}\n\
             env_mode={}\n\
             game_look={}\n\
             light_mode={}\n",
            fmt_f32(s.screen_width_deg),
            fmt_f32(s.distance_m),
            fmt_f32(s.height_offset_m),
            fmt_f32(s.tilt_deg),
            fmt_f32(s.curve),
            s.preset,
            fmt_f32(s.sharpen),
            fmt_f32(s.gamma),
            s.show_stats,
            s.keyboard_open,
            s.env_mode,
            s.game_look.key(),
            s.light_mode,
        )
    }

    /// Parses the `key=value` text format.
    ///
    /// Unknown keys, blank lines, `#`/`;` comment lines and malformed values
    /// are ignored; missing keys keep their defaults. A `version=2` file
    /// with no `picture_quad=1` keeps size and distance but forces curve
    /// to 0. All recognized values are clamped into their valid ranges,
    /// so this never fails.
    pub fn from_text(text: &str) -> Self {
        // Schema gate: a file written before `version=2` (including every
        // pre-large-screen layout) is discarded once and the current
        // defaults apply. Files this build writes carry the version, so
        // a user's newer choices are kept afterwards.
        let version = text.lines().find_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            (key.trim() == "version").then(|| value.trim().parse::<u32>().ok())?
        });
        if version != Some(SETTINGS_VERSION) {
            return Self::default();
        }
        let mut out = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "screen_width_deg" => parse_f32(value, &mut out.screen_width_deg),
                "distance_m" => parse_f32(value, &mut out.distance_m),
                "height_offset_m" => parse_f32(value, &mut out.height_offset_m),
                "tilt_deg" => parse_f32(value, &mut out.tilt_deg),
                "curve" => parse_f32(value, &mut out.curve),
                "sharpen" => parse_f32(value, &mut out.sharpen),
                "gamma" => parse_f32(value, &mut out.gamma),
                "preset" => {
                    if let Ok(v) = value.parse::<i64>() {
                        out.preset = v.clamp(0, PRESET_MAX as i64) as u8;
                    }
                }
                "show_stats" => parse_bool(value, &mut out.show_stats),
                "keyboard_open" => parse_bool(value, &mut out.keyboard_open),
                "env_mode" => {
                    if let Ok(v) = value.parse::<i64>() {
                        out.env_mode = v.clamp(0, 2) as u8;
                    }
                }
                "game_look" => {
                    if let Some(mode) = crate::gamelook::GameLookMode::from_key(value) {
                        out.game_look = mode;
                    }
                }
                "light_mode" => parse_bool(value, &mut out.light_mode),
                _ => {} // Unknown keys are ignored for forward compatibility.
            }
        }
        out.clamp_in_place();
        // A file from before the flat full-resolution picture has no
        // `picture_quad=1`. Zero the curve for that load so a leftover
        // curve cannot force the eye-pass mesh. Size and distance stay.
        // A later save writes the key plus whatever curve the user sets.
        if !keeps_saved_curve(text) {
            out.curve = 0.0;
        }
        out
    }

    // -- File persistence (Linux path convention, std only) -----------------

    /// Saves to `path`, creating parent directories if needed.
    ///
    /// File-mode note: permissions come from the process umask (typically
    /// `0644`); the file holds no secrets, so no restrictive mode is set.
    pub fn save_to_path(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(path, self.to_text())
    }

    /// Loads from `path`. A missing/unreadable file is an `Err`; malformed
    /// contents are tolerated by [`ClientSettings::from_text`].
    pub fn load_from_path(path: &std::path::Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Ok(Self::from_text(&text))
    }

    /// Loads from `path`, falling back to defaults if the file cannot be
    /// read (e.g. first run).
    pub fn load_or_default_from_path(path: &std::path::Path) -> Self {
        Self::load_from_path(path).unwrap_or_default()
    }

    /// Saves to [`default_settings_path`]. Returns `Ok(false)` if no home
    /// directory could be determined (nothing was written).
    pub fn save_default(&self) -> std::io::Result<bool> {
        match default_settings_path() {
            Some(path) => {
                self.save_to_path(&path)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Loads from [`default_settings_path`], falling back to defaults when
    /// the file is absent or no home directory could be determined.
    pub fn load_default() -> Self {
        match default_settings_path() {
            Some(path) => Self::load_or_default_from_path(&path),
            None => Self::default(),
        }
    }
}

/// True when the file opts into keeping a saved curve. The marker is
/// `picture_quad=1`, written by every save. Without it, [`ClientSettings::from_text`]
/// forces curve to 0 for that load.
pub fn keeps_saved_curve(text: &str) -> bool {
    text.lines().any(|line| {
        let Some((key, value)) = line.trim().split_once('=') else {
            return false;
        };
        key.trim() == "picture_quad" && value.trim() == "1"
    })
}

/// Canonical settings path: `$HOME/.config/framedesktop/settings`.
///
/// Returns `None` when `$HOME` is unset or empty. This follows the Linux
/// convention named in the module docs; the helper itself is plain std and
/// works anywhere `$HOME` is set.
pub fn default_settings_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    let mut path = PathBuf::from(home);
    path.push(".config");
    path.push("framedesktop");
    path.push("settings");
    Some(path)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn clamp_or(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn parse_f32(text: &str, out: &mut f32) {
    if let Ok(v) = text.parse::<f32>() {
        if v.is_finite() {
            *out = v;
        }
    }
}

fn parse_bool(text: &str, out: &mut bool) {
    match text.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => *out = true,
        "false" | "0" | "no" | "off" => *out = false,
        _ => {} // Malformed booleans keep the current (default) value.
    }
}

/// Formats an `f32` compactly but losslessly enough for a round-trip:
/// integers print without a decimal point, everything else uses Rust's
/// shortest round-trip representation.
fn fmt_f32(value: f32) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let s = ClientSettings::default();
        assert_eq!(s.screen_width_deg, 80.0);
        assert_eq!(s.distance_m, 2.1);
        assert_eq!(s.curve, 0.0);
        // About 3.5 m wide for the 3440x1440 monitor: inside 3.2..=3.6 m.
        let width_m = 2.0 * s.distance_m * (s.screen_width_deg.to_radians() * 0.5).tan();
        assert!((3.2..=3.6).contains(&width_m), "default width {width_m} m");
        assert_eq!(s.height_offset_m, 0.0);
        assert_eq!(s.tilt_deg, 0.0);
        assert!((0..=PRESET_MAX).contains(&s.preset));
        assert!((SHARPEN_MIN..=SHARPEN_MAX).contains(&s.sharpen));
        assert!(!s.show_stats);
        assert!(!s.keyboard_open);
    }

    #[test]
    fn round_trip_all_fields() {
        let original = ClientSettings {
            screen_width_deg: 95.5,
            distance_m: 2.25,
            height_offset_m: -0.3,
            tilt_deg: 12.5,
            curve: 0.8,
            preset: 2,
            sharpen: 0.42,
            gamma: 1.2,
            show_stats: true,
            keyboard_open: true,
            env_mode: 2,
            game_look: crate::gamelook::GameLookMode::Off,
            light_mode: true,
        };
        let text = original.to_text();
        let parsed = ClientSettings::from_text(&text);
        assert_eq!(parsed, original, "text was:\n{text}");

        // And the reverse direction is stable (formatting is idempotent).
        assert_eq!(parsed.to_text(), text);
    }

    #[test]
    fn game_look_persists_and_defaults_to_auto() {
        use crate::gamelook::GameLookMode;
        assert_eq!(ClientSettings::default().game_look, GameLookMode::Auto);
        assert!(ClientSettings::default().to_text().contains("game_look=auto\n"));
        let on = ClientSettings::from_text("version=2\ngame_look=on\n");
        assert_eq!(on.game_look, GameLookMode::On);
        let junk = ClientSettings::from_text("version=2\ngame_look=sometimes\n");
        assert_eq!(junk.game_look, GameLookMode::Auto);
        let older = ClientSettings::from_text("version=2\npicture_quad=1\nsharpen=0.3\n");
        assert_eq!(older.game_look, GameLookMode::Auto, "files from before the row keep Auto");
    }

    #[test]
    fn round_trip_defaults() {
        let s = ClientSettings::default();
        assert_eq!(ClientSettings::from_text(&s.to_text()), s);
    }

    #[test]
    fn clamping_out_of_range_values() {
        let s = ClientSettings::from_text(
            "version=2\n\
             picture_quad=1\n\
             screen_width_deg=9999\n\
             distance_m=0.01\n\
             height_offset_m=-99\n\
             tilt_deg=999\n\
             curve=7.5\n\
             preset=42\n\
             sharpen=-3\n",
        );
        assert_eq!(s.screen_width_deg, SCREEN_WIDTH_DEG_MAX);
        assert_eq!(s.distance_m, DISTANCE_M_MIN);
        assert_eq!(s.height_offset_m, HEIGHT_OFFSET_M_MIN);
        assert_eq!(s.tilt_deg, TILT_DEG_MAX);
        assert_eq!(s.curve, CURVE_MAX);
        assert_eq!(s.preset, PRESET_MAX);
        assert_eq!(s.sharpen, SHARPEN_MIN);

        let low = ClientSettings {
            screen_width_deg: 1.0,
            distance_m: f32::NAN,
            height_offset_m: 99.0,
            tilt_deg: -999.0,
            curve: -1.0,
            preset: 200,
            sharpen: f32::INFINITY,
            ..ClientSettings::default()
        }
        .clamped();
        assert_eq!(low.screen_width_deg, SCREEN_WIDTH_DEG_MIN);
        assert_eq!(low.distance_m, ClientSettings::default().distance_m);
        assert_eq!(low.height_offset_m, HEIGHT_OFFSET_M_MAX);
        assert_eq!(low.tilt_deg, TILT_DEG_MIN);
        assert_eq!(low.curve, CURVE_MIN);
        assert_eq!(low.preset, PRESET_MAX);
        assert_eq!(low.sharpen, ClientSettings::default().sharpen);
    }

    #[test]
    fn unknown_and_malformed_lines_are_ignored() {
        let s = ClientSettings::from_text(
            "version=2\n\
             # a comment\n\
             ; another comment\n\
             \n\
             not_a_key_line\n\
             unknown_key=123\n\
             distance_m=banana\n\
             show_stats=maybe\n\
             distance_m=2.5\n",
        );
        // Only the well-formed, known line took effect.
        assert_eq!(s.distance_m, 2.5);
        assert_eq!(s.screen_width_deg, ClientSettings::default().screen_width_deg);
        assert_eq!(s.show_stats, ClientSettings::default().show_stats);
    }

    #[test]
    fn missing_keys_keep_defaults() {
        let s = ClientSettings::from_text("");
        assert_eq!(s, ClientSettings::default());
        let s = ClientSettings::from_text("version=2\npicture_quad=1\ncurve=0.5\n");
        assert_eq!(s.curve, 0.5);
        assert_eq!(s.distance_m, ClientSettings::default().distance_m);
    }

    #[test]
    fn bool_spellings_parse() {
        for (text, expected) in [
            ("version=2\nshow_stats=true", true),
            ("version=2\nshow_stats=1", true),
            ("version=2\nshow_stats=false", false),
            ("version=2\nshow_stats=0", false),
        ] {
            assert_eq!(ClientSettings::from_text(text).show_stats, expected, "{text}");
        }
    }

    #[test]
    fn preset_table_is_distinct() {
        let params: Vec<(u32, u32, f32)> = (0..PRESET_COUNT)
            .map(ClientSettings::preset_params_for)
            .collect();
        assert_eq!(params.len(), 4);
        for i in 0..params.len() {
            for j in (i + 1)..params.len() {
                assert_ne!(params[i], params[j], "presets {i} and {j} collide");
            }
        }
        // Each dimension varies somewhere across the table.
        assert!(params.iter().any(|p| p.0 != params[0].0));
        assert!(params.iter().any(|p| p.1 != params[0].1));
        assert!(params.iter().any(|p| p.2 != params[0].2));
        // Battery saver is the cheapest; Smooth motion is the fastest.
        assert!(params[3].0 < params[0].0 && params[3].0 < params[1].0);
        assert!(params[2].1 > params[0].1 && params[2].1 > params[1].1);
        // Sharp text sharpens the most.
        assert!(params[0].2 > params[1].2 && params[0].2 > params[3].2);

        let names: Vec<&str> = (0..PRESET_COUNT)
            .map(ClientSettings::preset_name_for)
            .collect();
        assert_eq!(names, ["Sharp text", "Balanced", "Smooth motion", "Battery saver"]);
    }

    #[test]
    fn preset_params_clamps_and_cycles() {
        assert_eq!(
            ClientSettings::preset_params_for(250),
            ClientSettings::preset_params_for(PRESET_MAX)
        );
        let mut s = ClientSettings::default();
        s.preset = PRESET_MAX;
        let sharpen = s.sharpen;
        assert_eq!(s.cycle_preset(), 0, "cycle wraps to first preset");
        assert_eq!(s.sharpen, sharpen, "quality leaves the sharpen slider alone");
        let mut seen = vec![s.preset];
        for _ in 0..3 {
            seen.push(s.cycle_preset());
        }
        assert_eq!(seen, [0, 1, 2, 3]);
    }

    #[test]
    fn pre_version_layouts_are_discarded_once() {
        // A layout saved by the earlier 75-degree/1.6 m build (no version,
        // or version 1) must not override the larger new default.
        for old in [
            "screen_width_deg=75\ndistance_m=1.6\ncurve=0.35\nkeyboard_open=true\n",
            "version=1\nscreen_width_deg=75\ndistance_m=1.6\ncurve=0.35\n",
            "version=999\nscreen_width_deg=30\n",
        ] {
            assert_eq!(ClientSettings::from_text(old), ClientSettings::default(), "{old}");
        }
        // A current file keeps the user's own newer choices afterwards.
        let kept = ClientSettings::from_text("version=2\nscreen_width_deg=95\ndistance_m=2.8\n");
        assert_eq!(kept.screen_width_deg, 95.0);
        assert_eq!(kept.distance_m, 2.8);
        // Everything this build saves is stamped with the current version.
        assert!(ClientSettings::default().to_text().starts_with("version=2\n"));
    }

    #[test]
    fn missing_picture_quad_zeros_curve_and_keeps_layout() {
        let legacy = ClientSettings::from_text(
            "version=2\n\
             screen_width_deg=95\n\
             distance_m=2.8\n\
             curve=0.5\n",
        );
        assert_eq!(legacy.curve, 0.0);
        assert_eq!(legacy.screen_width_deg, 95.0);
        assert_eq!(legacy.distance_m, 2.8);
        assert!(!keeps_saved_curve("version=2\ncurve=0.5\n"));

        let kept = ClientSettings::from_text(
            "version=2\n\
             picture_quad=1\n\
             screen_width_deg=95\n\
             distance_m=2.8\n\
             curve=0.5\n",
        );
        assert_eq!(kept.curve, 0.5);
        assert_eq!(kept.screen_width_deg, 95.0);
        assert_eq!(kept.distance_m, 2.8);

        let text = ClientSettings::default().to_text();
        assert!(text.contains("picture_quad=1\n"), "{text}");
        assert!(text.contains("curve=0\n"), "{text}");
        assert_eq!(ClientSettings::from_text(&text).curve, 0.0);
    }

    #[test]
    fn file_round_trip_via_temp_path() {
        let dir = std::env::temp_dir().join(format!(
            "framedesktop-settings-test-{}",
            std::process::id()
        ));
        let path = dir.join("nested").join("settings");
        let s = ClientSettings {
            screen_width_deg: 88.0,
            keyboard_open: true,
            ..ClientSettings::default()
        };
        s.save_to_path(&path).expect("save");
        assert_eq!(ClientSettings::load_from_path(&path).expect("load"), s);
        // Missing file: explicit load errors, or-default load falls back.
        let missing = dir.join("does-not-exist");
        assert!(ClientSettings::load_from_path(&missing).is_err());
        assert_eq!(
            ClientSettings::load_or_default_from_path(&missing),
            ClientSettings::default()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_path_uses_home_config_layout() {
        // Only assert the shape when HOME is available in this environment;
        // the path builder itself is exercised everywhere it returns Some.
        if let Some(path) = default_settings_path() {
            let text = path.to_string_lossy().replace('\\', "/");
            assert!(text.ends_with(".config/framedesktop/settings"), "{text}");
        }
    }
}
