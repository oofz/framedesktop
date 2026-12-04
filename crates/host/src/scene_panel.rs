//! Curved desktop panel for the SteamVR scene.
//!
//! Local space is centred on the origin: `+X` right, `+Y` up, `+Z` toward
//! the viewer. `curve == 0` is the plane `z = 0`. Otherwise the surface is
//! the same cylinder as the client panel: the radius interpolates from a
//! large value down to 1.2 m, the centre stays on the plane, and the left
//! and right edges move toward the viewer. Vertical edges are straight, so
//! one row of quads (the shared column count, a triangle list) is the whole panel.
//! Tool icons and the slide-down sheet use this same local space.

mod chrome;
mod grab;
mod mesh;
#[cfg(test)]
mod tests;

/// Horizontal quad columns. The centre column lands on `u = 0.5`.
pub use framedesktop_protocol::screen::{CURVE_COLUMNS as COLUMNS, FLAT_RADIUS, STRONG_RADIUS};
/// Standing eye height. The panel centre sits here plus the height offset.
pub const STANDING_Y: f32 = 1.4;
/// Menu clearance in front of the panel plane, toward the viewer.
pub const MENU_FRONT_M: f32 = 0.04;
/// Reveal slab above the panel top edge. Centre third of the width.
pub(crate) const REVEAL_BAND_M: f32 = 0.62;
/// Gap under the quad before the menu bar.
pub const BAR_GAP_M: f32 = 0.02;
/// Gap between the quad's top edge and the movement strip. Same as the headset.
pub const TOOLS_GAP_M: f32 = 0.05;

pub use chrome::{
    bar_center_y, bar_hit_frac, bar_quad, bar_reveal_hit, bar_size_m, menu_hit_uv,
    menu_hit_uv_along, menu_sheet_mesh, reveal_band_hit, tool_hit, tools_quad, Tool,
};
pub use grab::{
    controller_forward, degrees_from_metres, grip_from_target, grip_place, hand_span, move_place,
    placement_delta, ray_hit_panel, width_from_hand_span, GripGrab, HandSample, PanelRay,
    PanelTarget, RayHit,
};
pub use mesh::{menu_indices, model_matrix, panel_hit_uv, panel_mesh, width_metres, PanelVertex};
