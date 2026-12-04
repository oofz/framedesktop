use super::chrome::{menu_front_z, sheet_top_anchor, tool_icons};
use super::mesh::{panel_center, radius_for, surface_point};
use super::*;

fn transform(m: [[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3] * v[3],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3] * v[3],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3] * v[3],
        m[3][0] * v[0] + m[3][1] * v[1] + m[3][2] * v[2] + m[3][3] * v[3],
    ]
}

#[test]
fn curve_0_is_flat_and_matches_width_and_height() {
    let width = 3.5;
    let height = 1.25;
    let mesh = panel_mesh(width, height, 0.0);
    assert_eq!(mesh.vertices.len(), (COLUMNS + 1) * 2);
    assert_eq!(mesh.indices.len(), COLUMNS * 6);
    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    let mut min_y = f32::MAX;
    let mut max_y = f32::MIN;
    for vertex in &mesh.vertices {
        assert_eq!(vertex.pos[2], 0.0);
        min_x = min_x.min(vertex.pos[0]);
        max_x = max_x.max(vertex.pos[0]);
        min_y = min_y.min(vertex.pos[1]);
        max_y = max_y.max(vertex.pos[1]);
    }
    assert!((max_x - min_x - width).abs() < 1e-5);
    assert!((max_y - min_y - height).abs() < 1e-5);
    assert!(min_x < 0.0 && max_x > 0.0);
}

#[test]
fn curve_0_45_keeps_the_centre_and_pulls_the_edges_closer() {
    let mesh = panel_mesh(2.4, 1.2, 0.45);
    let centre: Vec<_> = mesh.vertices.iter().filter(|v| (v.uv[0] - 0.5).abs() < 1e-5).collect();
    assert!(!centre.is_empty());
    for vertex in &centre {
        assert_eq!(vertex.pos[2], 0.0);
    }
    let edges: Vec<_> = mesh
        .vertices
        .iter()
        .filter(|v| v.uv[0] == 0.0 || v.uv[0] == 1.0)
        .collect();
    assert!(!edges.is_empty());
    for vertex in edges {
        assert!(vertex.pos[2] > 1e-4, "edge z {}", vertex.pos[2]);
    }
}

#[test]
fn width_metres_is_the_angular_chord() {
    let width = width_metres(4.0, 90.0);
    let expect = 2.0 * 4.0 * (45.0_f32.to_radians().tan());
    assert!((width - expect).abs() < 1e-4);
}

#[test]
fn model_places_the_panel_centre() {
    let placed = model_matrix(0.35, 0.2, 4.0, 0.0, 0.0);
    let centre = transform(placed, [0.0, 0.0, 0.0, 1.0]);
    assert!((centre[0] - 0.35).abs() < 1e-5);
    assert!((centre[1] - (STANDING_Y + 0.2)).abs() < 1e-5);
    assert!((centre[2] + 4.0).abs() < 1e-5);
    let right = transform(placed, [1.0, 0.0, 0.0, 0.0]);
    assert!((right[0] - 1.0).abs() < 1e-5);
    assert!(right[1].abs() < 1e-5 && right[2].abs() < 1e-5);
}

#[test]
fn positive_tilt_moves_the_top_edge_away() {
    let placed = model_matrix(0.0, 0.0, 2.0, 20.0, 0.0);
    let centre = transform(placed, [0.0, 0.0, 0.0, 1.0]);
    let top = transform(placed, [0.0, 1.0, 0.0, 1.0]);
    assert!(top[2] < centre[2]);
}

fn centre_target() -> PanelTarget {
    PanelTarget {
        x_m: 0.0,
        height_m: 0.0,
        distance_m: 4.0,
        tilt_deg: 0.0,
        yaw_deg: 0.0,
        width_m: 2.0,
        panel_height_m: 1.0,
    }
}

#[test]
fn ray_from_the_origin_through_the_centre_hits() {
    let target = centre_target();
    let centre = panel_center(target.x_m, target.height_m, target.distance_m);
    let hit = ray_hit_panel(target, PanelRay { origin: [0.0, 0.0, 0.0], dir: centre }).unwrap();
    assert!(hit.local_x.abs() < 1e-4, "local x {}", hit.local_x);
    assert!(hit.local_y.abs() < 1e-4, "local y {}", hit.local_y);
    let expect = (centre[0] * centre[0] + centre[1] * centre[1] + centre[2] * centre[2]).sqrt();
    assert!((hit.along - expect).abs() < 1e-4);
    assert!(ray_hit_panel(target, PanelRay { origin: [0.0, 0.0, 0.0], dir: [1.0, 0.0, 0.0] }).is_none());
}

#[test]
fn controller_forward_is_local_negative_z() {
    assert_eq!(controller_forward([0.0, 0.0, 1.0]), [0.0, 0.0, -1.0]);
    assert_eq!(controller_forward([0.0, 1.0, 0.0]), [0.0, -1.0, 0.0]);
}

#[test]
fn two_hand_span_scales_angular_width() {
    let wide = width_from_hand_span(90.0, 0.4, 0.8, 30.0, 150.0);
    assert!((wide - 150.0).abs() < 1e-4);
    let narrow = width_from_hand_span(90.0, 0.5, 0.25, 30.0, 150.0);
    assert!((narrow - 45.0).abs() < 1e-4);
    let still = width_from_hand_span(90.0, 0.5, 0.5, 30.0, 150.0);
    assert!((still - 90.0).abs() < 1e-4);
    let span = hand_span([0.0, 1.2, -0.4], [0.3, 1.2, -0.4]);
    assert!((span - 0.3).abs() < 1e-5);
}

fn sheet_corners(open_t: f32, width: f32, height: f32, distance: f32) -> [[f32; 3]; 4] {
    let mesh = menu_sheet_mesh(width, height, 0.0, open_t, distance);
    [
        mesh.vertices[0].pos,
        mesh.vertices[COLUMNS].pos,
        mesh.vertices[COLUMNS + 1].pos,
        mesh.vertices[mesh.vertices.len() - 1].pos,
    ]
}

#[test]
fn open_sheet_anchors_at_the_top_of_the_quad() {
    let width = 2.4;
    let height = 1.2;
    let distance = 2.0;
    let anchor = sheet_top_anchor(height);
    assert!((anchor - height * 0.5).abs() < 1e-6, "the anchor is the top of the quad, not the bottom");
    let top_of = |open_t: f32| {
        sheet_corners(open_t, width, height, distance).iter().map(|corner| corner[1]).fold(f32::MIN, f32::max)
    };
    let bottom_of = |open_t: f32| {
        sheet_corners(open_t, width, height, distance).iter().map(|corner| corner[1]).fold(f32::MAX, f32::min)
    };
    let closed_top = top_of(0.0);
    let mid_top = top_of(0.5);
    let open_top = top_of(1.0);
    assert!((open_top - anchor).abs() < 1e-3, "open top {open_top} anchor {anchor}");
    assert!(bottom_of(1.0) < anchor, "the open sheet covers the quad downward");
    assert!(bottom_of(1.0) > -height * 0.5, "the open sheet stays over the quad");
    assert!(bottom_of(0.0) >= anchor - 1e-3, "a closed sheet is above the quad");
    assert!(mid_top < closed_top && mid_top > open_top, "the sheet moves down from the top edge");
    let (_, bar_h) = bar_size_m(distance);
    let bar_top = bar_center_y(height, bar_h) + bar_h * 0.5;
    assert!(bottom_of(1.0) > bar_top, "the sheet is not under the bar");
    let at_panel = [0.0, 0.0, -1.0];
    let sheet_mid_y = (open_top + bottom_of(1.0)) * 0.5;
    let uv = menu_hit_uv([0.0, sheet_mid_y, 1.0], at_panel, 1.0, width, height, 0.0, distance).unwrap();
    assert!((uv.0 - 0.5).abs() < 1e-3 && (uv.1 - 0.5).abs() < 1e-3, "{uv:?}");
    assert!(menu_hit_uv([0.0, anchor + 0.2, 1.0], at_panel, 1.0, width, height, 0.0, distance).is_none());
}

#[test]
fn curved_menu_stays_in_front_of_the_panel() {
    let width = 8.0;
    let height = 3.3;
    let curve = 0.45;
    let mesh = menu_sheet_mesh(width, height, curve, 1.0, 4.0);
    let edge = mesh.vertices[COLUMNS].pos;
    let radius = radius_for(curve);
    let (menu_w, _) = {
        let aspect = crate::scene_menu::MENU_TEX_H as f32 / crate::scene_menu::MENU_TEX_W as f32;
        let menu_h = 0.72 * height;
        let menu_w = menu_h / aspect;
        (menu_w.min(0.50 * width), menu_h)
    };
    let u = 0.5 + 0.5 * (menu_w / width);
    let panel = surface_point(u, edge[1], width, radius);
    assert!(edge[2] > panel[2] + 0.02, "menu z {} panel z {}", edge[2], panel[2]);
}

#[test]
fn reveal_band_is_the_top_centre_slab_only() {
    let width = 2.4;
    let height = 1.2;
    let top = height * 0.5;
    let y = top + REVEAL_BAND_M * 0.5;
    let dir = [0.0, 0.0, -1.0];
    assert!(reveal_band_hit([0.0, y, 1.0], dir, width, height));
    assert!(!reveal_band_hit([0.0, 0.0, 1.0], dir, width, height));
    assert!(!reveal_band_hit([width * 0.5, y, 1.0], dir, width, height));
    assert!(!reveal_band_hit([0.0, top - 0.05, 1.0], dir, width, height));
    assert!(!reveal_band_hit([0.0, top + REVEAL_BAND_M + 0.05, 1.0], dir, width, height));
}

#[test]
fn each_icon_returns_its_own_tool() {
    let width = 2.4;
    let height = 1.2;
    let distance = 2.0;
    let icons = tool_icons(width, height, distance);
    assert_eq!(icons.map(|icon| icon.tool), [Tool::Distance, Tool::Move, Tool::Height, Tool::Pan, Tool::Reset]);
    let top = height * 0.5;
    for icon in icons {
        assert!(icon.center[1] - icon.half_y >= top - 1e-4);
        assert!(icon.center[1] + icon.half_y <= top + REVEAL_BAND_M + 1e-4);
        let origin = [icon.center[0], icon.center[1], icon.center[2] + 0.5];
        let dir = [0.0, 0.0, -1.0];
        assert_eq!(tool_hit(origin, dir, width, height, distance), Some(icon.tool));
    }
    assert!(tool_hit([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], width, height, distance).is_none());
}

#[test]
fn panel_uv_origin_is_the_top_left_corner() {
    let width = 2.4;
    let height = 1.2;
    let curve = 0.45;
    let mesh = panel_mesh(width, height, curve);
    let corner = mesh.vertices.iter().find(|vertex| vertex.uv == [0.0, 0.0]).unwrap().pos;
    assert!(corner[0] < 0.0 && corner[1] > 0.0 && corner[2] > 1e-4);
    let uv = panel_hit_uv([corner[0], corner[1], corner[2] + 0.4], [0.0, 0.0, -1.0], width, height, curve).unwrap();
    assert!(uv.0.abs() < 1e-3 && uv.1.abs() < 1e-3, "{uv:?}");
    let centre = panel_hit_uv([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], width, height, curve).unwrap();
    assert!((centre.0 - 0.5).abs() < 1e-3 && (centre.1 - 0.5).abs() < 1e-3, "{centre:?}");
    let flat = panel_mesh(width, height, 0.0);
    let flat_corner = flat.vertices.iter().find(|vertex| vertex.uv == [0.0, 0.0]).unwrap().pos;
    let uv = panel_hit_uv([flat_corner[0], flat_corner[1], 0.5], [0.0, 0.0, -1.0], width, height, 0.0).unwrap();
    assert!(uv.0.abs() < 1e-4 && uv.1.abs() < 1e-4, "{uv:?}");
    assert!(panel_hit_uv([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], width, height, curve).is_none());
}

#[test]
fn placement_follows_the_panel_axes() {
    let (distance, height, x) = placement_delta(0.0, 0.0, [0.0, 0.0, 0.2]);
    assert!((distance - 0.2).abs() < 1e-5);
    assert!(height.abs() < 1e-5 && x.abs() < 1e-5);
    let (_, height, _) = placement_delta(0.0, 0.0, [0.0, -0.15, 0.0]);
    assert!((height + 0.15).abs() < 1e-5);
    let (_, _, x) = placement_delta(0.0, 0.0, [0.3, 0.0, 0.0]);
    assert!((x - 0.3).abs() < 1e-5);
}

#[test]
fn grip_place_pulls_the_screen_closer_and_ignores_a_small_twist() {
    let grab = GripGrab {
        along: 2.0,
        origin: [0.0, 1.2, -0.5],
        x_m: 0.0,
        height_m: 0.0,
        distance_m: 4.0,
        yaw_deg: 0.0,
        tilt_deg: 0.0,
        width_m: 2.0,
        hand_yaw: 0.0,
    };
    let closer = grip_place(grab, [0.0, 1.2, -0.3], 0.0);
    assert!(closer.distance_m < grab.distance_m - 0.2, "distance {}", closer.distance_m);
    assert!(closer.x_m.abs() < 1e-4);
    assert!((closer.yaw_deg).abs() < 1e-4);
    let twisted = grip_place(grab, grab.origin, 20.0);
    assert!((twisted.yaw_deg - 8.0).abs() < 1e-3, "yaw {}", twisted.yaw_deg);
    let still = grip_place(grab, [0.2, 1.4, -0.5], 5.0);
    assert!((still.x_m - 0.6).abs() < 1e-3);
    assert!((still.height_m - 0.6).abs() < 1e-3);
    assert!((still.distance_m - 4.0).abs() < 1e-3);
    assert!(still.yaw_deg.abs() < 1e-4);
}

#[test]
fn move_place_translates_without_rotating_yaw() {
    let grab = grip_from_target(
        PanelTarget {
            x_m: 0.0,
            height_m: 0.0,
            distance_m: 3.0,
            tilt_deg: 0.0,
            yaw_deg: 15.0,
            width_m: 2.0,
            panel_height_m: 1.0,
        },
        [0.0, 1.2, -0.5],
        0.0,
    );
    let moved = move_place(grab, [0.25, 1.35, -0.3]);
    assert!(moved.x_m > 0.5, "moved sideways: {}", moved.x_m);
    assert!(moved.height_m > 0.3, "moved vertically: {}", moved.height_m);
    assert!(moved.distance_m < grab.distance_m - 0.2, "pulled closer: {}", moved.distance_m);
    assert_eq!(moved.yaw_deg, 15.0, "Move icon never changes screen yaw");
}

#[test]
fn latched_settings_menu_clears_curved_and_close_screens_at_every_vertex() {
    for (width, height, curve, distance) in [
        (2.4f32, 1.2f32, 0.0f32, 2.0f32),
        (8.0, 3.3, 0.45, 4.0),
        (3.5, 1.9, 1.0, 2.0),
        (1.4, 0.8, 1.0, 0.7),
        (8.0, 4.5, 1.0, 4.0),
    ] {
        let front = menu_front_z(width, height, curve, distance);
        let sheet = menu_sheet_mesh(width, height, curve, 1.0, distance);
        let panel = panel_mesh(width, height, curve);
        let min_sheet_x = sheet.vertices.iter().map(|v| v.pos[0]).fold(f32::INFINITY, f32::min);
        let max_sheet_x = sheet.vertices.iter().map(|v| v.pos[0]).fold(f32::NEG_INFINITY, f32::max);
        for v in &sheet.vertices {
            assert!((v.pos[2] - front).abs() < 1e-5, "flat latched plane");
        }
        // Every desktop panel vertex behind the settings sheet must sit strictly behind front_z.
        for pv in &panel.vertices {
            if pv.pos[0] >= min_sheet_x && pv.pos[0] <= max_sheet_x {
                assert!(
                    front > pv.pos[2] + 0.04,
                    "curve={curve} d={distance} w={width}: menu z {front} must clear panel z {} at x={}",
                    pv.pos[2],
                    pv.pos[0],
                );
            }
        }
        // Raycast hits at the exact latched front plane.
        let mid_y = (sheet.vertices[0].pos[1] + sheet.vertices[COLUMNS + 1].pos[1]) * 0.5;
        let ray_z = front + 1.0;
        let (u, v, along) = menu_hit_uv_along([0.0, mid_y, ray_z], [0.0, 0.0, -1.0], 1.0, width, height, curve, distance)
            .expect("latched menu hit");
        assert!((u - 0.5).abs() < 1e-3 && (v - 0.5).abs() < 1e-3, "uv=({u},{v})");
        assert!((along - 1.0).abs() < 1e-3, "along={along} should match ray_z - front_z");
    }
}
