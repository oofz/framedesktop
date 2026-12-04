//! Pointer ray smoothing (One Euro filter) and hover haptics decisions.
//!
//! Pure logic only (std, no GPU / XR dependencies). The aim ray from a
//! controller / hand is jittery at rest but must not lag during fast
//! movement; the One Euro filter (Casiez et al.) solves that by raising
//! its cutoff frequency with signal speed: heavy smoothing while slow,
//! responsive tracking while fast.
//!
//! Typical frame flow for the coordinator:
//!
//! 1. `let dir = smoother.smooth(raw_dir, dt_seconds);`
//! 2. Intersect `dir` with the panel, hit-test (see the UI model).
//! 3. `let decision = haptics.update(hit_index);` — play a short tick
//!    when the decision is [`HapticDecision::Tick`].

use std::f32::consts::TAU;

// ---------------------------------------------------------------------------
// Minimal 3D vector (direction rays)
// ---------------------------------------------------------------------------

/// Minimal `f32` 3D vector for ray directions. Self-contained on purpose:
/// this module must not depend on any math / XR crate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3 {
    /// X component.
    pub x: f32,
    /// Y component.
    pub y: f32,
    /// Z component.
    pub z: f32,
}

impl Vec3 {
    /// The zero vector.
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Creates a vector from components.
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    /// Component-wise addition.
    #[cfg(test)]
    pub fn add(self, other: Vec3) -> Vec3 {
        Vec3::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    /// Component-wise subtraction.
    #[cfg(test)]
    pub fn sub(self, other: Vec3) -> Vec3 {
        Vec3::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    /// Scales every component.
    pub fn scale(self, s: f32) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }

    /// Dot product.
    pub fn dot(self, other: Vec3) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    /// Squared length.
    pub fn length_squared(self) -> f32 {
        self.dot(self)
    }

    /// Euclidean length.
    pub fn length(self) -> f32 {
        self.length_squared().sqrt()
    }

    /// Unit-length copy, or [`Vec3::ZERO`] for a (near-)zero / non-finite
    /// vector instead of NaNs.
    pub fn normalized(self) -> Vec3 {
        let len = self.length();
        if len > 1e-9 && len.is_finite() {
            self.scale(1.0 / len)
        } else {
            Vec3::ZERO
        }
    }

    /// Whether every component is finite.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Linear interpolation towards `other` (`t = 0` => self, `1` => other).
    #[cfg(test)]
    pub fn lerp(self, other: Vec3, t: f32) -> Vec3 {
        self.add(other.sub(self).scale(t))
    }
}

// ---------------------------------------------------------------------------
// One Euro filter (scalar)
// ---------------------------------------------------------------------------

/// Default minimum cutoff, Hz: smoothing strength at rest.
pub const DEFAULT_MIN_CUTOFF: f32 = 1.0;
/// Default speed coefficient: how much faster movement raises the cutoff.
pub const DEFAULT_BETA: f32 = 0.05;
/// Default derivative cutoff, Hz.
pub const DEFAULT_D_CUTOFF: f32 = 1.0;
/// Fallback frame interval used when a caller passes a non-positive or
/// non-finite `dt` (60 Hz).
pub const FALLBACK_DT: f32 = 1.0 / 60.0;

/// Smoothing factor for a low-pass filter at `cutoff` Hz over `dt` seconds.
fn alpha(cutoff: f32, dt: f32) -> f32 {
    let tau = 1.0 / (TAU * cutoff.max(1e-6));
    1.0 / (1.0 + tau / dt)
}

fn sanitize_dt(dt: f32) -> f32 {
    if dt.is_finite() && dt > 0.0 {
        dt.min(0.5)
    } else {
        FALLBACK_DT
    }
}

/// One Euro filter for a single scalar channel.
///
/// `min_cutoff` (Hz) controls jitter at rest — lower is smoother but
/// laggier; `beta` raises the cutoff with speed — higher follows fast
/// movement sooner. Feed samples with [`OneEuroFilter::filter`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OneEuroFilter {
    /// Minimum cutoff frequency, Hz.
    pub min_cutoff: f32,
    /// Speed coefficient.
    pub beta: f32,
    /// Derivative cutoff frequency, Hz.
    pub d_cutoff: f32,
    x_prev: Option<f32>,
    dx_prev: f32,
}

impl Default for OneEuroFilter {
    fn default() -> Self {
        Self::new(DEFAULT_MIN_CUTOFF, DEFAULT_BETA)
    }
}

impl OneEuroFilter {
    /// Creates a filter with the default derivative cutoff.
    pub fn new(min_cutoff: f32, beta: f32) -> Self {
        Self::with_derivative_cutoff(min_cutoff, beta, DEFAULT_D_CUTOFF)
    }

    /// Creates a filter with an explicit derivative cutoff.
    pub fn with_derivative_cutoff(min_cutoff: f32, beta: f32, d_cutoff: f32) -> Self {
        Self {
            min_cutoff: if min_cutoff.is_finite() {
                min_cutoff.max(1e-4)
            } else {
                DEFAULT_MIN_CUTOFF
            },
            beta: if beta.is_finite() { beta.max(0.0) } else { 0.0 },
            d_cutoff: if d_cutoff.is_finite() {
                d_cutoff.max(1e-4)
            } else {
                DEFAULT_D_CUTOFF
            },
            x_prev: None,
            dx_prev: 0.0,
        }
    }

    /// Updates `min_cutoff` and `beta` in place without clearing filter
    /// history, avoiding a single-frame discontinuity on state transitions
    /// (such as pulling or releasing a trigger).
    pub fn set_params(&mut self, min_cutoff: f32, beta: f32) {
        if min_cutoff.is_finite() {
            self.min_cutoff = min_cutoff.max(1e-4);
        }
        if beta.is_finite() {
            self.beta = beta.max(0.0);
        }
    }

    /// Forgets all history; the next sample passes through unchanged.
    pub fn reset(&mut self) {
        self.x_prev = None;
        self.dx_prev = 0.0;
    }

    /// Whether at least one sample has been filtered.
    #[cfg(test)]
    pub fn is_primed(&self) -> bool {
        self.x_prev.is_some()
    }

    /// Last filtered value, if any.
    #[cfg(test)]
    pub fn last(&self) -> Option<f32> {
        self.x_prev
    }

    /// Filters one sample taken `dt` seconds after the previous one and
    /// returns the smoothed value. The first sample passes through
    /// unchanged; non-finite samples are ignored (previous value kept).
    pub fn filter(&mut self, x: f32, dt: f32) -> f32 {
        if !x.is_finite() {
            return self.x_prev.unwrap_or(0.0);
        }
        let dt = sanitize_dt(dt);
        let Some(x_prev) = self.x_prev else {
            self.x_prev = Some(x);
            self.dx_prev = 0.0;
            return x;
        };
        // Smoothed derivative of the signal.
        let dx = (x - x_prev) / dt;
        let a_d = alpha(self.d_cutoff, dt);
        let dx_hat = a_d * dx + (1.0 - a_d) * self.dx_prev;
        // Cutoff rises with speed; then the value itself is low-passed.
        let cutoff = self.min_cutoff + self.beta * dx_hat.abs();
        let a = alpha(cutoff, dt);
        let x_hat = a * x + (1.0 - a) * x_prev;
        self.x_prev = Some(x_hat);
        self.dx_prev = dx_hat;
        x_hat
    }
}

// ---------------------------------------------------------------------------
// One Euro filter (Vec3) and ray smoother
// ---------------------------------------------------------------------------

/// One Euro filter over the three components of a [`Vec3`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OneEuroFilter3 {
    axes: [OneEuroFilter; 3],
}

impl Default for OneEuroFilter3 {
    fn default() -> Self {
        Self::new(DEFAULT_MIN_CUTOFF, DEFAULT_BETA)
    }
}

impl OneEuroFilter3 {
    /// Creates a 3-axis filter sharing one parameter set.
    pub fn new(min_cutoff: f32, beta: f32) -> Self {
        Self {
            axes: [OneEuroFilter::new(min_cutoff, beta); 3],
        }
    }

    /// Updates `min_cutoff` and `beta` across all axes without resetting history.
    pub fn set_params(&mut self, min_cutoff: f32, beta: f32) {
        for axis in &mut self.axes {
            axis.set_params(min_cutoff, beta);
        }
    }

    /// Forgets all history on every axis.
    pub fn reset(&mut self) {
        for axis in &mut self.axes {
            axis.reset();
        }
    }

    /// Filters one vector sample; see [`OneEuroFilter::filter`].
    pub fn filter(&mut self, v: Vec3, dt: f32) -> Vec3 {
        Vec3::new(
            self.axes[0].filter(v.x, dt),
            self.axes[1].filter(v.y, dt),
            self.axes[2].filter(v.z, dt),
        )
    }
}

/// Smoothing state for one aim ray: a [`OneEuroFilter3`] plus
/// re-normalization so the output is always a usable direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaySmoother {
    filter: OneEuroFilter3,
    last_dir: Option<Vec3>,
}

impl Default for RaySmoother {
    fn default() -> Self {
        Self::new(DEFAULT_MIN_CUTOFF, DEFAULT_BETA)
    }
}

impl RaySmoother {
    /// Creates a ray smoother. Start from `min_cutoff = 1.0, beta = 0.05`
    /// and tune: raise `beta` if fast flicks feel laggy, lower
    /// `min_cutoff` if the resting ray still shimmers.
    pub fn new(min_cutoff: f32, beta: f32) -> Self {
        Self {
            filter: OneEuroFilter3::new(min_cutoff, beta),
            last_dir: None,
        }
    }

    /// Updates filter tuning without clearing history, preventing a raw-ray
    /// jump when switching between hover and drag modes.
    pub fn set_params(&mut self, min_cutoff: f32, beta: f32) {
        self.filter.set_params(min_cutoff, beta);
    }

    /// Forgets history (e.g. when the pointing hand changes); the next
    /// direction passes through unchanged.
    pub fn reset(&mut self) {
        self.filter.reset();
        self.last_dir = None;
    }

    /// Last smoothed direction, if any sample has been processed.
    #[cfg(test)]
    pub fn last(&self) -> Option<Vec3> {
        self.last_dir
    }

    /// Smooths a raw ray direction sampled `dt` seconds after the previous
    /// one and returns a unit-length direction.
    ///
    /// Degenerate input (zero / non-finite direction) returns the previous
    /// output, or [`Vec3::ZERO`] if there is none yet, so callers never
    /// receive NaNs.
    pub fn smooth(&mut self, raw_dir: Vec3, dt: f32) -> Vec3 {
        if !raw_dir.is_finite() || raw_dir.length_squared() < 1e-12 {
            return self.last_dir.unwrap_or(Vec3::ZERO);
        }
        let filtered = self.filter.filter(raw_dir.normalized(), dt);
        let dir = filtered.normalized();
        if dir == Vec3::ZERO {
            return self.last_dir.unwrap_or(Vec3::ZERO);
        }
        self.last_dir = Some(dir);
        dir
    }
}

// ---------------------------------------------------------------------------
// Hover haptics
// ---------------------------------------------------------------------------

/// Whether the caller should play a haptic tick this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HapticDecision {
    /// Play no haptics.
    None,
    /// Play a short, subtle tick (new target hovered).
    Tick,
}

/// Whether the hovered target changed between two frames.
///
/// `Some(a) -> Some(b)` with `a != b` and `None -> Some(_)` are changes;
/// staying on the same target or dropping to `None` is reported by
/// [`hover_changed`] as a raw change for the second case only — see
/// [`HoverHaptics`] for the tick policy built on top of it.
pub fn hover_changed(previous: Option<usize>, current: Option<usize>) -> bool {
    previous != current
}

/// Stateful hover tracker that decides when to tick.
///
/// Policy: tick exactly when the pointer moves onto a *new* target
/// (`None -> Some`, or `Some(a) -> Some(b)`). Leaving a target
/// (`Some -> None`) and resting on one target do not tick, so dragging
/// across a row of buttons ticks once per button without buzzing on exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HoverHaptics {
    hovered: Option<usize>,
}

impl HoverHaptics {
    /// Creates a tracker with nothing hovered.
    pub fn new() -> Self {
        Self { hovered: None }
    }

    /// Currently hovered target index, if any.
    #[cfg(test)]
    pub fn current(&self) -> Option<usize> {
        self.hovered
    }

    /// Forgets the hovered target (next hover ticks again).
    #[cfg(test)]
    pub fn reset(&mut self) {
        self.hovered = None;
    }

    /// Feeds the hovered target for this frame and returns the haptic
    /// decision. Indices are opaque to this helper — bar items and
    /// settings rows should use disjoint index spaces (or separate
    /// trackers) so moving between lists still ticks.
    pub fn update(&mut self, next: Option<usize>) -> HapticDecision {
        let changed = hover_changed(self.hovered, next);
        self.hovered = next;
        if changed && next.is_some() {
            HapticDecision::Tick
        } else {
            HapticDecision::None
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    fn mean(values: &[f32]) -> f32 {
        values.iter().sum::<f32>() / values.len() as f32
    }

    fn std_dev(values: &[f32]) -> f32 {
        let m = mean(values);
        (values.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / values.len() as f32).sqrt()
    }

    #[test]
    fn vec3_basics() {
        let a = Vec3::new(1.0, 2.0, 2.0);
        assert_eq!(a.length(), 3.0);
        assert!((a.normalized().length() - 1.0).abs() < 1e-6);
        assert_eq!(Vec3::ZERO.normalized(), Vec3::ZERO, "no NaNs from zero");
        assert_eq!(
            Vec3::new(1.0, 0.0, 0.0).dot(Vec3::new(0.0, 1.0, 0.0)),
            0.0
        );
        assert_eq!(
            Vec3::new(0.0, 0.0, 0.0).lerp(Vec3::new(2.0, 4.0, 6.0), 0.5),
            Vec3::new(1.0, 2.0, 3.0)
        );
    }

    #[test]
    fn filter_converges_to_constant_input() {
        let mut filter = OneEuroFilter::new(1.0, 0.05);
        // First sample passes through.
        assert_eq!(filter.filter(0.0, DT), 0.0);
        // Step to a constant target: output must converge onto it.
        let mut out = 0.0;
        for _ in 0..300 {
            out = filter.filter(1.0, DT);
        }
        assert!((out - 1.0).abs() < 1e-3, "converged to {out}");
        assert_eq!(filter.last(), Some(out));

        // Reset makes the next sample pass through again.
        filter.reset();
        assert!(!filter.is_primed());
        assert_eq!(filter.filter(-2.0, DT), -2.0);
    }

    #[test]
    fn filter_reduces_jitter_vs_raw() {
        // Deterministic pseudo-jitter around a fixed value (no RNG needed):
        // alternating +/- noise plus a faster wobble.
        let jitter: Vec<f32> = (0..500)
            .map(|i| {
                let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                0.5 + sign * 0.05 + ((i * 7 % 5) as f32 - 2.0) * 0.01
            })
            .collect();
        let mut filter = OneEuroFilter::new(1.0, 0.02);
        let smoothed: Vec<f32> = jitter.iter().map(|&x| filter.filter(x, DT)).collect();

        let raw_std = std_dev(&jitter[100..]);
        let out_std = std_dev(&smoothed[100..]);
        assert!(
            out_std < raw_std * 0.5,
            "filtered std {out_std} should be well below raw std {raw_std}"
        );
        // And it stays centred on the true value.
        assert!((mean(&smoothed[100..]) - 0.5).abs() < 0.02);
    }

    #[test]
    fn filter_follows_fast_steps_without_excess_lag() {
        // With a healthy beta, a fast step is mostly tracked within a few
        // frames rather than creeping like a plain heavy low-pass.
        let mut filter = OneEuroFilter::new(1.0, 0.5);
        for _ in 0..60 {
            filter.filter(0.0, DT);
        }
        let mut out = 0.0;
        for _ in 0..10 {
            out = filter.filter(1.0, DT);
        }
        assert!(out > 0.5, "after 10 frames at 90 Hz, reached {out}");
    }

    #[test]
    fn filter_tolerates_bad_input() {
        let mut filter = OneEuroFilter::default();
        assert_eq!(filter.filter(1.0, 0.0), 1.0, "bad dt uses fallback");
        let v = filter.filter(f32::NAN, DT);
        assert_eq!(v, 1.0, "NaN sample keeps previous value");
        let v = filter.filter(1.0, -5.0);
        assert!(v.is_finite());
    }

    #[test]
    fn ray_smoother_converges_and_stays_unit_length() {
        let mut smoother = RaySmoother::default();
        let target = Vec3::new(0.3, -0.2, -1.0).normalized();
        let mut out = Vec3::ZERO;
        for _ in 0..300 {
            out = smoother.smooth(target, DT);
            assert!((out.length() - 1.0).abs() < 1e-5, "unit length: {out:?}");
        }
        assert!(out.sub(target).length() < 1e-3, "{out:?} vs {target:?}");
        assert_eq!(smoother.last(), Some(out));

        // Degenerate input holds the last direction.
        assert_eq!(smoother.smooth(Vec3::ZERO, DT), out);
        smoother.reset();
        assert_eq!(smoother.last(), None);
        assert_eq!(smoother.smooth(Vec3::ZERO, DT), Vec3::ZERO);
    }

    #[test]
    fn ray_smoother_reduces_direction_jitter() {
        let base = Vec3::new(0.0, 0.0, -1.0);
        let raw: Vec<Vec3> = (0..300)
            .map(|i| {
                let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                Vec3::new(sign * 0.02, sign * -0.015, -1.0).normalized()
            })
            .collect();
        let mut smoother = RaySmoother::new(1.0, 0.02);
        let smoothed: Vec<Vec3> = raw.iter().map(|&d| smoother.smooth(d, DT)).collect();

        let spread = |dirs: &[Vec3]| -> f32 {
            dirs.iter().map(|d| d.sub(base).length()).sum::<f32>() / dirs.len() as f32
        };
        let raw_spread = spread(&raw[100..]);
        let out_spread = spread(&smoothed[100..]);
        assert!(
            out_spread < raw_spread * 0.6,
            "smoothed spread {out_spread} vs raw {raw_spread}"
        );
    }

    #[test]
    fn ray_smoother_set_params_keeps_continuity_without_jumping() {
        let mut smoother = RaySmoother::new(3.5, 25.0);
        let steady = Vec3::new(0.0, 0.0, -1.0);
        for _ in 0..30 {
            smoother.smooth(steady, DT);
        }
        let before = smoother.last().unwrap();
        // Switch to tighter drag tuning and feed a single-frame tremor spike:
        // history stays intact so the output barely moves instead of jumping
        // straight to the raw spike as a reset filter would.
        smoother.set_params(2.0, 18.0);
        let spike = Vec3::new(0.05, 0.0, -1.0).normalized();
        let after = smoother.smooth(spike, DT);
        assert!(
            after.sub(before).length() < spike.sub(before).length() * 0.4,
            "switching params jumped too far: before={before:?} after={after:?} spike={spike:?}"
        );
    }

    #[test]
    fn hover_change_detection_and_tick_policy() {
        assert!(hover_changed(None, Some(1)));
        assert!(hover_changed(Some(1), Some(2)));
        assert!(hover_changed(Some(1), None));
        assert!(!hover_changed(Some(1), Some(1)));
        assert!(!hover_changed(None, None));

        let mut haptics = HoverHaptics::new();
        assert_eq!(haptics.update(None), HapticDecision::None);
        assert_eq!(haptics.update(Some(2)), HapticDecision::Tick, "enter ticks");
        assert_eq!(haptics.update(Some(2)), HapticDecision::None, "resting is quiet");
        assert_eq!(haptics.update(Some(3)), HapticDecision::Tick, "new target ticks");
        assert_eq!(haptics.update(None), HapticDecision::None, "leaving is quiet");
        assert_eq!(haptics.update(Some(3)), HapticDecision::Tick, "re-enter ticks");
        assert_eq!(haptics.current(), Some(3));
        haptics.reset();
        assert_eq!(haptics.current(), None);
        assert_eq!(haptics.update(Some(3)), HapticDecision::Tick);
    }
}
