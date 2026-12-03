//! Game look: a color-only grade for fullscreen games (G1).
//!
//! Pure logic only, so it tests on any host. The GPU side is `gamepass`
//! and the WGSL is `gameshader`; `tone` here is the CPU reference of the
//! shader's tone curve and must stay the same formula.
//!
//! The look is off for the desktop. `Auto` follows the host's `game=1`
//! key in the `cmd=stats` reply; `On` and `Off` override it.

/// Menu choice, persisted as `game_look=auto|on|off`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GameLookMode {
    #[default]
    Auto,
    On,
    Off,
}

impl GameLookMode {
    /// Display and segment order.
    pub const ALL: [GameLookMode; 3] = [GameLookMode::Auto, GameLookMode::On, GameLookMode::Off];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&mode| mode == self).unwrap_or(0)
    }

    /// Nearest mode for a stepped slider value. Out-of-range values clamp.
    pub fn from_value(value: f32) -> Self {
        let index = if value.is_finite() { value.round().clamp(0.0, 2.0) as usize } else { 0 };
        Self::ALL[index]
    }

    pub fn label(self) -> &'static str {
        match self {
            GameLookMode::Auto => "Auto",
            GameLookMode::On => "On",
            GameLookMode::Off => "Off",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            GameLookMode::Auto => "auto",
            GameLookMode::On => "on",
            GameLookMode::Off => "off",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(GameLookMode::Auto),
            "on" | "1" | "true" => Some(GameLookMode::On),
            "off" | "0" | "false" => Some(GameLookMode::Off),
            _ => None,
        }
    }

    /// Whether the look should be showing for this host flag.
    pub fn wants_look(self, host_game: bool) -> bool {
        match self {
            GameLookMode::Auto => host_game,
            GameLookMode::On => true,
            GameLookMode::Off => false,
        }
    }
}

/// The host's game flag from a stored `cmd=stats` reply. Hosts without
/// game detection omit the key, which reads as no game.
pub fn host_game_flag(stats: &str) -> bool {
    framedesktop_protocol::control_get(stats, "game") == Some("1")
}

/// Fragment push constants for every game-look pipeline. Field order is
/// the WGSL `Look` struct order; all fields are `f32`, so offsets are
/// `4 * index` with no padding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Desktop sharpen, same as the desktop shader.
    pub sharpen: f32,
    /// Desktop gamma, same as the desktop shader.
    pub gamma: f32,
    /// Fade between the ungraded and graded picture, `0..=1`.
    pub mix: f32,
    /// Black point, in display code values `0..=1`.
    pub black: f32,
    /// S-curve strength on luma. Above `1` the curve would fold back.
    pub contrast: f32,
    /// Highlight shoulder start on max(RGB). `1` is a hard clip.
    pub shoulder: f32,
    /// Vibrance, boosts low-saturation colors more than saturated ones.
    pub vibrance: f32,
    /// Plain saturation multiplier after vibrance.
    pub saturation: f32,
    /// How much vibrance skips skin-tone chroma, `0..=1`.
    pub skin: f32,
    /// Local contrast gain on luma detail against the blurred base.
    pub clarity: f32,
    /// Detail below this is left alone, so codec block steps are not boosted.
    pub clarity_core: f32,
    /// Largest luma change clarity may make.
    pub clarity_clamp: f32,
    /// Bloom strength.
    pub bloom: f32,
    /// Bloom threshold on max(RGB).
    pub bloom_threshold: f32,
    /// Soft knee width around the bloom threshold.
    pub bloom_knee: f32,
    /// Film grain amplitude. Zero is off.
    pub grain: f32,
    /// Grain seed, advanced per frame.
    pub frame: f32,
}

/// Bytes in [`Look::to_bytes`]; the push-constant range size.
pub const LOOK_BYTES: usize = 17 * 4;

impl Default for Look {
    fn default() -> Self {
        Self {
            sharpen: 0.45,
            gamma: 1.0,
            mix: 0.0,
            black: 0.012,
            contrast: 0.20,
            shoulder: 0.90,
            vibrance: 0.18,
            saturation: 1.0,
            skin: 0.75,
            clarity: 0.35,
            clarity_core: 0.006,
            clarity_clamp: 0.04,
            bloom: 0.10,
            bloom_threshold: 0.78,
            bloom_knee: 0.18,
            grain: 0.0,
            frame: 0.0,
        }
    }
}

impl Look {
    fn fields(&self) -> [f32; 17] {
        [
            self.sharpen,
            self.gamma,
            self.mix,
            self.black,
            self.contrast,
            self.shoulder,
            self.vibrance,
            self.saturation,
            self.skin,
            self.clarity,
            self.clarity_core,
            self.clarity_clamp,
            self.bloom,
            self.bloom_threshold,
            self.bloom_knee,
            self.grain,
            self.frame,
        ]
    }

    pub fn to_bytes(&self) -> [u8; LOOK_BYTES] {
        let mut out = [0u8; LOOK_BYTES];
        for (index, value) in self.fields().iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// Every field forced into a range where the curves stay monotonic.
    pub fn clamped(mut self) -> Self {
        let defaults = Self::default();
        let fix = |value: f32, min: f32, max: f32, fallback: f32| if value.is_finite() { value.clamp(min, max) } else { fallback };
        self.sharpen = fix(self.sharpen, 0.0, 1.0, defaults.sharpen);
        self.gamma = fix(self.gamma, 0.6, 1.8, defaults.gamma);
        self.mix = fix(self.mix, 0.0, 1.0, 0.0);
        self.black = fix(self.black, 0.0, 0.1, defaults.black);
        self.contrast = fix(self.contrast, 0.0, 1.0, defaults.contrast);
        self.shoulder = fix(self.shoulder, 0.5, 1.0, defaults.shoulder);
        self.vibrance = fix(self.vibrance, -1.0, 1.0, defaults.vibrance);
        self.saturation = fix(self.saturation, 0.0, 2.0, defaults.saturation);
        self.skin = fix(self.skin, 0.0, 1.0, defaults.skin);
        self.clarity = fix(self.clarity, 0.0, 2.0, defaults.clarity);
        self.clarity_core = fix(self.clarity_core, 0.0, 0.1, defaults.clarity_core);
        self.clarity_clamp = fix(self.clarity_clamp, 0.0, 0.2, defaults.clarity_clamp);
        self.bloom = fix(self.bloom, 0.0, 1.0, defaults.bloom);
        self.bloom_threshold = fix(self.bloom_threshold, 0.0, 1.5, defaults.bloom_threshold);
        self.bloom_knee = fix(self.bloom_knee, 0.0, 1.0, defaults.bloom_knee);
        self.grain = fix(self.grain, 0.0, 0.2, 0.0);
        self.frame = fix(self.frame, 0.0, 65_536.0, 0.0);
        self
    }

    /// Defaults with overrides from a `key=value` tuning file, e.g.
    /// `grain=0.04`. Unknown keys and bad values are ignored.
    pub fn from_text(text: &str) -> Self {
        let mut look = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once('=') else {
                continue;
            };
            let Ok(value) = value.trim().parse::<f32>() else {
                continue;
            };
            let slot = match key.trim() {
                "black" => &mut look.black,
                "contrast" => &mut look.contrast,
                "shoulder" => &mut look.shoulder,
                "vibrance" => &mut look.vibrance,
                "saturation" => &mut look.saturation,
                "skin" => &mut look.skin,
                "clarity" => &mut look.clarity,
                "clarity_core" => &mut look.clarity_core,
                "clarity_clamp" => &mut look.clarity_clamp,
                "bloom" => &mut look.bloom,
                "bloom_threshold" => &mut look.bloom_threshold,
                "bloom_knee" => &mut look.bloom_knee,
                "grain" => &mut look.grain,
                _ => continue,
            };
            *slot = value;
        }
        look.clamped()
    }

    /// Tuning from `$HOME/.config/framedesktop/gamelook`, else defaults.
    pub fn load_tuning() -> Self {
        let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
            return Self::default();
        };
        let path = std::path::PathBuf::from(home).join(".config").join("framedesktop").join("gamelook");
        std::fs::read_to_string(path).map(|text| Self::from_text(&text)).unwrap_or_default()
    }
}

/// Black point, then the luma S-curve, then the max(RGB) shoulder, for a
/// gray input. Same steps and order as `look()` in the WGSL.
#[cfg(test)]
pub fn tone(x: f32, look: &Look) -> f32 {
    shoulder(s_curve(black_point(x, look.black), look.contrast), look.shoulder)
}

#[cfg(test)]
fn black_point(x: f32, black: f32) -> f32 {
    (x - black).max(0.0) / (1.0 - black).max(1e-3)
}

/// SweetFX Curves, luma mode: `mix(x, smoothstep(x), c)` inside `0..=1`,
/// identity outside, so sharpen overshoot passes through to the shoulder.
#[cfg(test)]
fn s_curve(x: f32, contrast: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    let s = t * t * (3.0 - 2.0 * t);
    x + (s - t) * contrast
}

/// Quadratic shoulder above `start`: slope 1 at the knee, reaching 1.0 at
/// `2 - start`, flat after.
#[cfg(test)]
fn shoulder(m: f32, start: f32) -> f32 {
    if m <= start {
        return m;
    }
    let width = (2.0 * (1.0 - start)).max(1e-4);
    let u = ((m - start) / width).clamp(0.0, 1.0);
    start + (1.0 - start) * u * (2.0 - u)
}

/// Seconds for the look to fade in after it is wanted.
pub const FADE_IN_S: f32 = 0.5;
/// Seconds to fade out. Shorter, so desktop text clears quickly.
pub const FADE_OUT_S: f32 = 0.2;

/// Fade and per-frame state between the menu choice and the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GameLookState {
    mix: f32,
    frame: u32,
}

impl GameLookState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advance the fade by `dt` seconds toward the wanted state and return
    /// the push constants for this frame. `mix` zero means draw the
    /// desktop pipeline instead.
    pub fn tick(&mut self, mode: GameLookMode, host_game: bool, dt: f32, base: &Look) -> Look {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.25) } else { 0.0 };
        let target = if mode.wants_look(host_game) { 1.0 } else { 0.0 };
        let rate = if target > self.mix { 1.0 / FADE_IN_S } else { 1.0 / FADE_OUT_S };
        let step = rate * dt;
        self.mix = if target > self.mix { (self.mix + step).min(target) } else { (self.mix - step).max(target) };
        self.frame = (self.frame + 1) % 4096;
        Look { mix: self.mix, frame: self.frame as f32, ..*base }
    }

    #[cfg(test)]
    pub fn mix(&self) -> f32 {
        self.mix
    }

    pub fn active(&self) -> bool {
        self.mix > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_curve_is_monotonic_and_keeps_the_ends() {
        let look = Look::default();
        let mut last = tone(0.0, &look);
        assert!(last.abs() < 1e-4, "0 maps to {last}");
        for step in 1..=1200 {
            let x = step as f32 / 1000.0;
            let y = tone(x, &look);
            assert!(y + 1e-6 >= last, "not monotonic at {x}: {last} then {y}");
            last = y;
        }
        let white = tone(1.0, &look);
        assert!((white - 1.0).abs() < 0.03, "1 maps to {white}");
        assert!(tone(1.2, &look) <= 1.0 + 1e-6, "overshoot must not pass white");
    }

    #[test]
    fn tone_curve_stays_monotonic_at_every_clamped_extreme() {
        for contrast in [0.0, 0.5, 1.0, 5.0] {
            for shoulder_start in [0.0, 0.5, 0.9, 1.0] {
                for black in [0.0, 0.05, 0.5] {
                    let look = Look { contrast, shoulder: shoulder_start, black, ..Look::default() }.clamped();
                    let mut last = tone(0.0, &look);
                    assert!(last.abs() < 1e-4);
                    for step in 1..=200 {
                        let y = tone(step as f32 / 100.0, &look);
                        assert!(y + 1e-6 >= last, "{look:?} at {step}");
                        last = y;
                    }
                }
            }
        }
    }

    #[test]
    fn s_curve_darkens_shadows_and_lifts_highlights() {
        let look = Look::default();
        assert!(tone(0.2, &look) < 0.2);
        assert!(tone(0.75, &look) > 0.75);
        let mid = tone(0.5, &look);
        assert!((mid - 0.5).abs() < 0.02, "mid gray moved to {mid}");
    }

    #[test]
    fn auto_follows_the_host_and_overrides_win() {
        assert!(!GameLookMode::Auto.wants_look(false));
        assert!(GameLookMode::Auto.wants_look(true));
        assert!(GameLookMode::On.wants_look(false));
        assert!(GameLookMode::On.wants_look(true));
        assert!(!GameLookMode::Off.wants_look(true));
        assert!(!GameLookMode::Off.wants_look(false));
        assert_eq!(GameLookMode::default(), GameLookMode::Auto);
    }

    #[test]
    fn host_flag_reads_the_stats_reply() {
        assert!(host_game_flag("cmd=stats;game=1;fps=120"));
        assert!(!host_game_flag("cmd=stats;game=0;fps=120"));
        assert!(!host_game_flag("cmd=stats;fps=120"), "an older host has no flag");
        assert!(!host_game_flag(""));
    }

    #[test]
    fn mode_keys_and_values_round_trip() {
        for mode in GameLookMode::ALL {
            assert_eq!(GameLookMode::from_key(mode.key()), Some(mode));
            assert_eq!(GameLookMode::from_value(mode.index() as f32), mode);
            assert!(!mode.label().contains('\u{2014}'));
        }
        assert_eq!(GameLookMode::from_key("maybe"), None);
        assert_eq!(GameLookMode::from_value(9.0), GameLookMode::Off);
        assert_eq!(GameLookMode::from_value(f32::NAN), GameLookMode::Auto);
    }

    #[test]
    fn fade_follows_the_resolved_flag() {
        let base = Look::default();
        let mut state = GameLookState::new();
        let look = state.tick(GameLookMode::Auto, false, 0.1, &base);
        assert_eq!(look.mix, 0.0);
        assert!(!state.active(), "desktop keeps the plain pipeline");
        for _ in 0..10 {
            state.tick(GameLookMode::Auto, true, 0.1, &base);
        }
        assert_eq!(state.mix(), 1.0);
        state.tick(GameLookMode::Off, true, 0.1, &base);
        assert!(state.mix() < 1.0 && state.mix() > 0.0);
        state.tick(GameLookMode::Off, true, 0.1, &base);
        assert_eq!(state.mix(), 0.0, "fade out takes {FADE_OUT_S} s");
        let look = state.tick(GameLookMode::On, false, 0.25, &base);
        assert!((look.mix - 0.25 / FADE_IN_S).abs() < 1e-6);
        assert_eq!(look.clarity, base.clarity);
    }

    #[test]
    fn push_bytes_follow_the_field_order() {
        let look = Look { sharpen: 0.5, gamma: 1.25, frame: 7.0, ..Look::default() };
        let bytes = look.to_bytes();
        assert_eq!(bytes.len(), LOOK_BYTES);
        assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0.5);
        assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1.25);
        assert_eq!(f32::from_le_bytes(bytes[LOOK_BYTES - 4..].try_into().unwrap()), 7.0);
    }

    #[test]
    fn tuning_text_overrides_and_clamps() {
        let look = Look::from_text("grain=0.04\nclarity=9\nbogus=1\ncontrast=abc\n");
        assert_eq!(look.grain, 0.04);
        assert_eq!(look.clarity, 2.0);
        assert_eq!(look.contrast, Look::default().contrast);
        assert_eq!(Look::from_text(""), Look::default());
        assert_eq!(Look::default().grain, 0.0, "grain is off by default");
    }
}
