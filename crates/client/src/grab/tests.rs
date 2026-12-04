use super::*;

fn aimed() -> Controls {
    let mut controls = Controls::new(16.0 / 9.0, false);
    controls.apply_settings(&crate::settings::ClientSettings::default());
    controls
}

#[test]
fn view_reports_edge_and_b_is_ignored_without_cylinder() {
    let mut controls = Controls::new(16.0 / 9.0, false);
    controls.screen.width = 3.0;
    controls.screen.curve = 2;
    let mut hand = Hand::idle();
    hand.active = true;
    hand.view = true;
    let out = controls.update([&hand, &Hand::idle()], 0.016, 1920, 1080);
    assert!(out.view_pressed);
    // Recenter preserves the user's size; it is applied by the caller.
    assert!((controls.screen.width - 3.0).abs() < 1e-4);
    hand.view = false;
    hand.b = true;
    controls.update([&hand, &Hand::idle()], 0.016, 1920, 1080);
    // Without the cylinder path the B button is ignored: no change.
    assert_eq!(controls.screen.curve, 2);
}

#[test]
fn recenter_places_panel_in_front_of_turned_head() {
    let mut controls = Controls::new(16.0 / 9.0, false);
    controls.recenter(std::f32::consts::FRAC_PI_2);
    // Turned 90 degrees left: the panel must sit in the -X direction.
    assert!(
        controls.screen.center.x < -1.0,
        "center {:?}",
        controls.screen.center
    );
    assert!(
        controls.screen.center.z.abs() < 0.2,
        "center {:?}",
        controls.screen.center
    );
    // The panel normal (+Z local) must face back toward the viewer.
    let (_, _, normal) = controls.screen.basis();
    assert!(normal.x > 0.9, "normal {:?}", normal);
}

#[test]
fn layout_hold_matches_the_scene_tools() {
    let controls = aimed();
    let origin = Vec3::new(0.0, controls.screen.center.y, -0.4);
    let forward = Vec3::new(0.0, 0.0, -1.0);
    let height = LayoutHold::begin(crate::ui::LayoutTool::Height, 1, origin, forward, &controls);
    let mut moved = aimed();
    let hand = Vec3::new(0.0, origin.y + 0.2, -0.4);
    height.step(&mut moved, hand, forward);
    let lifted = tool_gain(0.2, HEIGHT_TOOL_GAIN);
    assert!(
        (moved.pose.height_m - lifted).abs() < 1e-4,
        "{}",
        moved.pose.height_m
    );
    assert!((moved.pose.distance_m - controls.pose.distance_m).abs() < 1e-4);
    assert!(moved.pose.x_m.abs() < 1e-4);
    height.step(&mut moved, hand, forward);
    assert!(
        (moved.pose.height_m - lifted).abs() < 1e-4,
        "{}",
        moved.pose.height_m
    );

    // Pan orbits around the viewer: the screen keeps its distance and faces the head.
    let pan = LayoutHold::begin(crate::ui::LayoutTool::Pan, 1, origin, forward, &controls);
    let mut slid = aimed();
    pan.step(&mut slid, Vec3::new(0.1, origin.y, -0.4), forward);
    let swung = tool_gain(0.1, PAN_TOOL_GAIN_DEG);
    assert!(
        (slid.pose.basis_yaw.to_degrees() + swung).abs() < 1e-3,
        "{}",
        slid.pose.basis_yaw.to_degrees()
    );
    assert!(
        slid.screen.center.x > 0.3,
        "the screen swings right: {:?}",
        slid.screen.center
    );
    let radius = (slid.screen.center.x.powi(2) + slid.screen.center.z.powi(2)).sqrt();
    assert!((radius - controls.pose.distance_m).abs() < 1e-3, "{radius}");
    let (_, _, normal) = slid.screen.basis();
    let to_head = Vec3::new(-slid.screen.center.x, 0.0, -slid.screen.center.z).scale(1.0 / radius);
    assert!(normal.dot(to_head) > 0.999, "faces the viewer");
    assert!((slid.pose.height_m).abs() < 1e-4);
    let mut around = aimed();
    pan.step(&mut around, Vec3::new(-3.0, origin.y, -0.4), forward);
    assert_eq!(
        around.pose.basis_yaw.to_degrees().round(),
        PAN_LIMIT_DEG,
        "a long reach stops at the limit"
    );

    // Pull toward the viewer (+Z). Distance adds the normal component, so the screen moves away.
    let distance = LayoutHold::begin(
        crate::ui::LayoutTool::Distance,
        1,
        origin,
        forward,
        &controls,
    );
    let mut far = aimed();
    distance.step(&mut far, Vec3::new(0.0, origin.y, -0.3), forward);
    let pushed = tool_gain(0.1, DISTANCE_TOOL_GAIN);
    assert!(
        (far.pose.distance_m - (controls.pose.distance_m + pushed)).abs() < 1e-3,
        "{}",
        far.pose.distance_m
    );
    assert!(far.pose.x_m.abs() < 1e-4 && far.pose.height_m.abs() < 1e-4);
    distance.step(&mut far, Vec3::new(0.0, origin.y, 0.4), forward);
    assert_eq!(
        far.pose.distance_m,
        crate::screen::MAX_DISTANCE,
        "a long pull reaches 10 m"
    );

    // Move translates left/right, up/down, and closer/further without twisting yaw.
    let mut start_moved = aimed();
    start_moved.pose.yaw_deg = 15.0;
    start_moved.rebuild_screen();
    let drag = LayoutHold::begin(crate::ui::LayoutTool::Move, 1, origin, forward, &start_moved);
    let mut placed = aimed();
    placed.pose.yaw_deg = 15.0;
    placed.rebuild_screen();
    let twisted = Vec3::new(0.866, 0.0, -0.5); // 60 deg sideways wrist/arm swing
    drag.step(&mut placed, Vec3::new(0.1, origin.y + 0.08, -0.4), twisted);
    assert!((placed.pose.x_m - 0.3).abs() < 1e-2, "{}", placed.pose.x_m);
    assert!((placed.pose.height_m - 0.24).abs() < 1e-2, "{}", placed.pose.height_m);
    assert_eq!(placed.pose.yaw_deg, 15.0, "Move icon must never rotate yaw");
    drag.step(&mut placed, Vec3::new(0.1, origin.y + 0.08, -0.4), twisted);
    assert!((placed.pose.x_m - 0.3).abs() < 1e-2, "{}", placed.pose.x_m);
    assert_eq!(placed.pose.yaw_deg, 15.0, "Move icon stays yaw-locked on repeated steps");
    let mut closer = aimed();
    let drag_flat = LayoutHold::begin(crate::ui::LayoutTool::Move, 1, origin, forward, &controls);
    drag_flat.step(&mut closer, Vec3::new(0.0, origin.y, -0.3), twisted);
    assert!(
        closer.pose.distance_m < controls.pose.distance_m - 0.2,
        "{}",
        closer.pose.distance_m
    );
    assert_eq!(closer.pose.yaw_deg, 0.0, "Move icon pull-in keeps yaw unchanged");
}

#[test]
fn two_grips_scale_width_and_one_grip_places() {
    let mut controls = aimed();
    let width = controls.pose.width_deg;
    let mut left = Hand::idle();
    let mut right = Hand::idle();
    left.active = true;
    right.active = true;
    left.grip = true;
    right.grip = true;
    left.origin = Vec3::new(-0.2, controls.screen.center.y, -0.5);
    right.origin = Vec3::new(0.2, controls.screen.center.y, -0.5);
    left.dir = Vec3::new(0.0, 0.0, -1.0);
    right.dir = Vec3::new(0.0, 0.0, -1.0);
    controls.update([&left, &right], 0.016, 1920, 1080);
    assert!(
        (controls.pose.width_deg - width).abs() < 1e-3,
        "{}",
        controls.pose.width_deg
    );
    left.origin.x = -0.4;
    right.origin.x = 0.4;
    controls.update([&left, &right], 0.016, 1920, 1080);
    let expected = (width * 2.0).clamp(
        crate::screen::MIN_ANGULAR_WIDTH_DEG,
        crate::screen::MAX_ANGULAR_WIDTH_DEG,
    );
    assert!(
        (controls.pose.width_deg - expected).abs() < 1e-2,
        "{} vs {expected}",
        controls.pose.width_deg
    );
    assert!(controls.pose.x_m.abs() < 1e-3);

    let mut one = aimed();
    let distance = one.pose.distance_m;
    let mut hand = Hand::idle();
    hand.active = true;
    hand.grip = true;
    hand.origin = Vec3::new(0.0, one.screen.center.y, -0.5);
    hand.dir = Vec3::new(0.0, 0.0, -1.0);
    one.update([&Hand::idle(), &hand], 0.016, 1920, 1080);
    hand.origin.z = -0.3;
    one.update([&Hand::idle(), &hand], 0.016, 1920, 1080);
    assert!(
        one.pose.distance_m < distance - 0.2,
        "{}",
        one.pose.distance_m
    );
}

#[test]
fn grip_stick_y_resizes_while_held_and_stops_on_release() {
    let mut controls = aimed();
    let start = controls.pose.width_deg;
    let mut hand = Hand::idle();
    hand.active = true;
    hand.grip = true;
    hand.origin = Vec3::new(0.0, controls.screen.center.y, -0.5);
    hand.dir = Vec3::new(0.0, 0.0, -1.0);
    let dt = 0.05;
    let step = framedesktop_protocol::screen::GRIP_STICK_DEG_PER_SEC * dt;
    hand.stick_y = 1.0;
    controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
    assert!(
        (controls.pose.width_deg - (start + step)).abs() < 1e-2,
        "{}",
        controls.pose.width_deg
    );
    let grown = controls.pose.width_deg;

    hand.stick_y = 0.1;
    hand.stick_x = 1.0;
    let out = controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
    assert!(
        (controls.pose.width_deg - grown).abs() < 1e-2,
        "{}",
        controls.pose.width_deg
    );
    assert_eq!(out.wheel, 0);
    assert_eq!(out.wheel_h, 0);

    hand.stick_x = 0.0;
    hand.stick_y = -1.0;
    controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
    assert!(
        (controls.pose.width_deg - start).abs() < 1e-2,
        "{}",
        controls.pose.width_deg
    );

    hand.grip = false;
    hand.stick_y = 1.0;
    let frozen = controls.pose.width_deg;
    controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
    assert!(
        (controls.pose.width_deg - frozen).abs() < 1e-3,
        "{}",
        controls.pose.width_deg
    );
}

#[test]
fn reset_location_clears_offset_and_keeps_width() {
    let mut controls = aimed();
    let width = controls.pose.width_deg;
    controls.pose.x_m = 1.0;
    controls.pose.height_m = 0.4;
    controls.pose.yaw_deg = 25.0;
    controls.screen.curve_amount = 0.2;
    controls.reset_location();
    assert_eq!(controls.pose.x_m, 0.0);
    assert_eq!(controls.pose.height_m, 0.0);
    assert_eq!(controls.pose.distance_m, crate::screen::DEFAULT_DISTANCE);
    assert_eq!(controls.pose.yaw_deg, 0.0);
    assert!((controls.pose.width_deg - width).abs() < 1e-4);
    assert!((controls.screen.curve_amount - 0.2).abs() < 1e-4);
    assert_eq!(crate::screen::DEFAULT_DISTANCE, 2.1);
}

#[test]
fn thumbstick_scroll_matches_steamvr_smooth_vertical_and_either_hand() {
    let mut controls = Controls::new(16.0 / 9.0, false);
    let dt = 1.0 / 90.0;
    let mut right = Hand::idle();
    right.active = true;
    right.origin = Vec3::new(0.0, controls.screen.center.y, 0.0);
    right.dir = Vec3::new(0.0, 0.0, -1.0);
    let mut left = Hand::idle();
    left.active = true;
    left.origin = Vec3::new(-0.3, controls.screen.center.y, 0.0);
    left.dir = Vec3::new(0.0, 0.0, 1.0); // pointing away from screen

    // Inside deadzone (and horizontal deflection): zero scroll.
    right.stick_y = 0.06;
    right.stick_x = 1.0;
    for _ in 0..60 {
        let out = controls.update([&left, &right], dt, 1920, 1080);
        assert_eq!(out.wheel, 0);
        assert_eq!(out.wheel_h, 0);
    }

    // Smooth per-frame vertical scroll from aiming hand, vertical-only.
    right.stick_y = -0.5;
    let mut total = 0i32;
    let mut frames = 0usize;
    for _ in 0..90 {
        let out = controls.update([&left, &right], dt, 1920, 1080);
        assert_eq!(out.wheel_h, 0);
        if out.wheel != 0 {
            frames += 1;
            total += out.wheel as i32;
            assert!(
                out.wheel < 0 && out.wheel.abs() < 120,
                "smooth fractional delta: {}",
                out.wheel
            );
        }
    }
    assert!(
        frames >= 80 && total < -400,
        "smooth downward scroll: frames={frames} total={total}"
    );

    // Aiming hand neutral, other hand scrolls -> fallback works.
    right.stick_y = 0.0;
    left.stick_y = 1.0;
    let out = controls.update([&left, &right], dt, 1920, 1080);
    assert!(
        out.wheel > 0,
        "other hand thumbstick scrolls while aiming hand points"
    );
}
