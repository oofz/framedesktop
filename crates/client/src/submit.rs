//! Which quads may be submitted in one `xrEndFrame`.
//!
//! SteamVR aborts the session when any `XrCompositionLayerQuad.space` is
//! `XR_NULL_HANDLE`. A layer is included only when it is wanted this frame
//! and both its reference space and its swapchain are real handles. A hidden
//! menu must not contribute a quad whose space was never assigned.

/// Quads the client can place in front of the projection layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadId {
    Desktop,
    Menu,
    /// Layout icons sitting above the desktop panel.
    Icons,
    Settings,
    Cursor,
    Laser,
    Dot,
}

/// One candidate quad. `space` and `swapchain` are raw OpenXR handles; `0` is null.
#[derive(Clone, Copy, Debug)]
pub struct QuadCandidate {
    pub id: QuadId,
    pub wanted: bool,
    pub space: u64,
    pub swapchain: u64,
}

/// True when a built quad has both a reference space and a swapchain.
pub fn quad_ready(space: u64, swapchain: u64) -> bool {
    space != 0 && swapchain != 0
}

/// Quads to submit, in the order given. Unwanted quads and quads with a null
/// space or swapchain are left out.
pub fn quads_to_submit(candidates: &[QuadCandidate]) -> Vec<QuadId> {
    candidates
        .iter()
        .filter(|candidate| candidate.wanted && quad_ready(candidate.space, candidate.swapchain))
        .map(|candidate| candidate.id)
        .collect()
}

/// Curve below this is one flat full-resolution composition quad.
/// At or above it, the desktop is several full-resolution quad strips.
pub const NATIVE_QUAD_CURVE: f32 = 0.02;

/// Flat picture: one composition quad at the stream's own resolution.
/// A curve the user sets in the menu is the same texture, cut into strips.
pub fn desktop_is_native_quad(curve: f32) -> bool {
    curve < NATIVE_QUAD_CURVE
}

/// Size of the desktop swapchain: the decoded stream's own size once a
/// frame exists, else the size the host announced in its HELLO, else a
/// small placeholder that is rebuilt the moment either arrives. It must
/// never be a fixed video size below the stream (a 1920x1080 swapchain
/// under a 3440x1440 stream reads as pure pixelation on a wide panel).
pub fn desktop_swapchain_size(
    decoded: Option<(u32, u32)>,
    hinted: (u32, u32),
    pattern: bool,
) -> (u32, u32) {
    if let Some(size) = decoded {
        if size.0 >= 2 && size.1 >= 2 {
            return size;
        }
    }
    if hinted.0 >= 2 && hinted.1 >= 2 {
        return hinted;
    }
    if pattern {
        (1920, 1080) // the test card is authored at this size
    } else {
        (688, 288) // placeholder card size; rebuilt on first HELLO/frame
    }
}

/// Most desktop strips ever submitted for a curved panel.
/// The curved picture is the shared mesh. This cap remains for the
/// layer budget if a strip path is used.
pub const MAX_DESKTOP_STRIPS: usize = framedesktop_protocol::screen::CURVE_COLUMNS;

/// Eye image edge. At least the runtime's recommendation, and as large as
/// the runtime allows up to 4096 so a curved mesh keeps the desktop sharp.
pub fn eye_pixels(recommended: u32, max_rect: u32) -> u32 {
    let recommended = recommended.max(1);
    let max_rect = if max_rect < recommended { recommended } else { max_rect };
    recommended.max(max_rect.min(4096))
}

/// Desktop strip count that keeps one frame within the layer budget:
/// 1 projection layer + `strips` desktop layers + `optional_layers`
/// menu/settings/cursor/laser/dot layers must not exceed `max_layers`
/// (the runtime's `maxLayerCount`; `0` means unknown, treated as 16).
/// Exceeding it makes `xrEndFrame` fail and must never happen, so the
/// strip count shrinks whenever an overlay opens.
pub fn strip_count(curved: bool, optional_layers: usize, max_layers: u32) -> usize {
    if !curved {
        return 1;
    }
    let max_layers = if max_layers == 0 { 16 } else { max_layers as usize };
    max_layers
        .saturating_sub(1)
        .saturating_sub(optional_layers)
        .clamp(1, MAX_DESKTOP_STRIPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_space_or_swapchain_is_not_submitted() {
        let stage = 42u64;
        let plan = quads_to_submit(&[
            QuadCandidate { id: QuadId::Desktop, wanted: true, space: 0, swapchain: 1 },
            QuadCandidate { id: QuadId::Menu, wanted: true, space: stage, swapchain: 0 },
            QuadCandidate { id: QuadId::Settings, wanted: true, space: 0, swapchain: 0 },
            QuadCandidate { id: QuadId::Cursor, wanted: true, space: stage, swapchain: 3 },
        ]);
        assert_eq!(plan, vec![QuadId::Cursor]);
        assert!(!quad_ready(0, 1));
        assert!(!quad_ready(stage, 0));
        assert!(quad_ready(stage, 3));
    }

    #[test]
    fn hidden_menu_with_uninitialized_space_is_not_submitted() {
        // First frame, settings closed: the desktop uses the stage space.
        // Menu, settings, cursor, and laser were added later and must not be
        // submitted while their space is still null.
        let stage = 42u64;
        let plan = quads_to_submit(&[
            QuadCandidate { id: QuadId::Desktop, wanted: true, space: stage, swapchain: 7 },
            QuadCandidate { id: QuadId::Menu, wanted: false, space: 0, swapchain: 8 },
            QuadCandidate { id: QuadId::Settings, wanted: false, space: 0, swapchain: 8 },
            QuadCandidate { id: QuadId::Cursor, wanted: false, space: 0, swapchain: 3 },
            QuadCandidate { id: QuadId::Laser, wanted: false, space: 0, swapchain: 4 },
            QuadCandidate { id: QuadId::Dot, wanted: false, space: 0, swapchain: 4 },
        ]);
        assert_eq!(plan, vec![QuadId::Desktop]);
    }

    #[test]
    fn flat_picture_is_one_quad_and_curve_is_strips() {
        assert!(desktop_is_native_quad(0.0));
        assert!(desktop_is_native_quad(0.019));
        assert!(!desktop_is_native_quad(NATIVE_QUAD_CURVE));
        assert!(!desktop_is_native_quad(0.02));
        assert!(!desktop_is_native_quad(0.5));
        assert!(!desktop_is_native_quad(1.0));
    }

    #[test]
    fn desktop_swapchain_matches_the_stream_never_a_fixed_size() {
        // Decoded size wins, at full stream resolution.
        assert_eq!(desktop_swapchain_size(Some((3440, 1440)), (1920, 1080), false), (3440, 1440));
        // Before the first frame, the host-announced size is used.
        assert_eq!(desktop_swapchain_size(None, (3440, 1440), false), (3440, 1440));
        // Nothing known yet: a placeholder, not a downscaled video size.
        let early = desktop_swapchain_size(None, (0, 0), false);
        assert_ne!(early, (1920, 1080));
        assert_eq!(early, (688, 288));
        // Pattern mode keeps its authored test-card size.
        assert_eq!(desktop_swapchain_size(None, (0, 0), true), (1920, 1080));
    }

    #[test]
    fn strip_count_keeps_every_overlay_inside_the_layer_budget() {
        // Regression: 12 strips + projection + menu + a newly opened
        // settings/keyboard panel (plus laser/dot) exceeded the runtime's
        // 16-layer limit, xrEndFrame failed, and selecting a menu item
        // killed the client.
        for optional in 0..=5usize {
            let strips = strip_count(true, optional, 16);
            assert!(strips <= MAX_DESKTOP_STRIPS);
            assert!(1 + strips + optional <= 16, "optional={optional} strips={strips}");
        }
        // Five overlays leave ten strips inside a 16-layer frame.
        // With nothing else open, the panel uses the full strip count.
        assert_eq!(strip_count(true, 5, 16), 10);
        assert_eq!(strip_count(true, 0, 16), 15);
        assert_eq!(strip_count(true, 0, 128), MAX_DESKTOP_STRIPS);
        assert_eq!(eye_pixels(2160, 4096), 4096);
        assert_eq!(eye_pixels(2160, 1800), 2160);
        assert_eq!(eye_pixels(0, 0), 1);
        // Flat panels are a single quad; unknown limits fall back to 16.
        assert_eq!(strip_count(false, 5, 16), 1);
        assert_eq!(strip_count(true, 5, 0), 10);
        // A tiny reported limit still yields at least one strip.
        assert_eq!(strip_count(true, 5, 4), 1);
    }
}
