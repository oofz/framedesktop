//! Grip grab, distance, width, view reset, and curvature step.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn length_ok(self) -> bool {
        let len = (self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        len > 0.5 && len < 2.0
    }

    pub fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    pub fn scale(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k, self.z * k)
    }
}

/// Quaternion, xyzw, matching OpenXR.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Quat {
    pub const IDENTITY: Self = Self { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    pub fn axis_angle(axis: Vec3, angle_rad: f32) -> Self {
        let half = angle_rad * 0.5;
        let s = half.sin();
        Self { x: axis.x * s, y: axis.y * s, z: axis.z * s, w: half.cos() }
    }

    pub fn multiply(self, other: Self) -> Self {
        Self {
            x: self.w * other.x + self.x * other.w + self.y * other.z - self.z * other.y,
            y: self.w * other.y - self.x * other.z + self.y * other.w + self.z * other.x,
            z: self.w * other.z + self.x * other.y - self.y * other.x + self.z * other.w,
            w: self.w * other.w - self.x * other.x - self.y * other.y - self.z * other.z,
        }
    }

    pub fn rotate(self, v: Vec3) -> Vec3 {
        let q = Vec3::new(self.x, self.y, self.z);
        let t = q.cross(v).scale(2.0);
        v.add(t.scale(self.w)).add(q.cross(t))
    }
}

impl Vec3 {
    fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub center: Vec3,
    /// +Z is the front normal, toward the viewer. Identity at z = -2 faces the user.
    pub orientation: Quat,
    pub width: f32,
    pub aspect: f32,
    /// 0 flat, 1 mild, 2 strong (legacy discrete step, kept for the B button).
    pub curve: u8,
    /// Continuous curvature 0.0 (flat) to 1.0 (strong), from settings.
    pub curve_amount: f32,
}

impl Screen {
    pub fn height(self) -> f32 {
        self.width / self.aspect.max(0.1)
    }

    pub fn basis(self) -> (Vec3, Vec3, Vec3) {
        let right = self.orientation.rotate(Vec3::new(1.0, 0.0, 0.0));
        let up = self.orientation.rotate(Vec3::new(0.0, 1.0, 0.0));
        let normal = self.orientation.rotate(Vec3::new(0.0, 0.0, 1.0));
        (right, up, normal)
    }
}

pub fn default_screen(aspect: f32) -> Screen {
    // Default: about 80 degrees wide for 21:9 (60 for 16:9), 2.1 m away
    // at eye height, flat — far larger than the old 44-degree placement.
    // Geometry comes from the screen settings module.
    let settings = crate::screen::ScreenSettings::default_for(aspect);
    Screen {
        center: Vec3::new(0.0, settings.center_y(), -settings.distance),
        orientation: Quat::IDENTITY,
        width: settings.width,
        aspect: settings.aspect,
        curve: 0,
        curve_amount: 0.0,
    }
}

/// Conversion helpers between this module's math types and the screen /
/// curve modules' (same xyzw / xyz layouts).
pub fn to_curve_vec(v: Vec3) -> crate::curve::Vec3 {
    crate::curve::Vec3::new(v.x, v.y, v.z)
}

pub fn to_curve_quat(q: Quat) -> crate::curve::Quat {
    crate::curve::Quat { x: q.x, y: q.y, z: q.z, w: q.w }
}

/// World-space point on the (possibly curved) panel surface at `(u, v)`,
/// with `v = 0` at the top. Used to place the local PC cursor and aim dot.
pub fn surface_point_world(screen: &Screen, u: f32, v: f32) -> Vec3 {
    let mesh = crate::curve::panel_mesh(screen.width, screen.height(), screen.curve_amount);
    let cols = crate::curve::SEGMENTS;
    let u = u.clamp(0.0, 1.0);
    let col_f = u * cols as f32;
    let col = (col_f.floor() as usize).min(cols - 1);
    let frac = col_f - col as f32;
    let top_a = mesh.vertices[col].position;
    let top_b = mesh.vertices[col + 1].position;
    let bot_a = mesh.vertices[cols + 1 + col].position;
    let bot_b = mesh.vertices[cols + 1 + col + 1].position;
    let lerp = |a: crate::curve::Vec3, b: crate::curve::Vec3, t: f32| {
        crate::curve::Vec3::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t, a.z + (b.z - a.z) * t)
    };
    let top = lerp(top_a, top_b, frac);
    let bottom = lerp(bot_a, bot_b, frac);
    let local = lerp(top, bottom, v.clamp(0.0, 1.0));
    let local = Vec3::new(local.x, local.y, local.z);
    screen.center.add(screen.orientation.rotate(local))
}

/// Orientation for the laser beam: local `+Y` (the beam quad's long axis)
/// along `dir`, with the quad's right axis as close to `right_hint` as
/// the direction allows. Built from the *actual* aim direction, so the
/// beam always lies on the line from the controller to the hit point —
/// an orientation taken from the raw controller pose instead would point
/// the ribbon along the (different, unsmoothed or lagged) pose axis.
pub fn quat_along_y(dir: Vec3, right_hint: Vec3) -> Quat {
    let up = {
        let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
        if len > 1e-6 { dir.scale(1.0 / len) } else { Vec3::new(0.0, 0.0, -1.0) }
    };
    // Right = hint with the along-beam component removed, normalised.
    let along = right_hint.sub(up.scale(right_hint.dot(up)));
    let right = {
        let len = (along.x * along.x + along.y * along.y + along.z * along.z).sqrt();
        if len > 1e-4 {
            along.scale(1.0 / len)
        } else if up.y.abs() < 0.9 {
            Vec3::new(1.0, 0.0, 0.0)
        } else {
            Vec3::new(0.0, 0.0, 1.0)
        }
    };
    let fwd = right.cross(up);
    quat_from_basis(right, up, fwd)
}

/// Eye-billboarded orientation for a laser beam quad: local `+Y` lies along
/// `dir` (hand to hit point), and local `+Z` (the quad front face) points
/// directly toward `eye` so the ribbon always presents its full width and
/// never turns edge-on or back-face culls as the wrist rolls.
pub fn billboard_beam_orientation(mid: Vec3, dir: Vec3, eye: Vec3) -> Quat {
    let up = {
        let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
        if len > 1e-6 { dir.scale(1.0 / len) } else { Vec3::new(0.0, 0.0, -1.0) }
    };
    let to_eye = eye.sub(mid);
    // `right = up x to_eye` yields `fwd = right x up = to_eye_perp`, pointing
    // strictly toward `eye`.
    let right_hint = up.cross(to_eye);
    quat_along_y(up, right_hint)
}

/// Desktop pointer state combining continuous One Euro ray smoothing (no reset
/// jump on trigger press) with click-freeze, pre-trigger lookback, drag
/// deadzone, and double-click spatial lock.
#[derive(Clone, Debug)]
pub struct DesktopAim {
    smoother: crate::pointer::RaySmoother,
    click: framedesktop_protocol::click::ClickStabilizer,
    hand: Option<usize>,
    elapsed_ms: u64,
}

/// Stabilized desktop aim result for one frame.
#[derive(Clone, Copy, Debug)]
pub struct DesktopAimSample {
    pub hit: Hit,
    pub pixel: (i32, i32),
    pub world_point: Vec3,
    pub pinned: bool,
}

const DESK_HOVER_CUTOFF: f32 = 3.5;
const DESK_HOVER_BETA: f32 = 25.0;
const DESK_DRAG_CUTOFF: f32 = 2.0;
const DESK_DRAG_BETA: f32 = 18.0;

impl Default for DesktopAim {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopAim {
    pub fn new() -> Self {
        Self {
            smoother: crate::pointer::RaySmoother::new(DESK_HOVER_CUTOFF, DESK_HOVER_BETA),
            click: framedesktop_protocol::click::ClickStabilizer::new(),
            hand: None,
            elapsed_ms: 0,
        }
    }

    /// Clears smoothing and click-stabilization history (for example when the
    /// laser leaves the desktop panel or enters a UI sheet).
    pub fn clear(&mut self) {
        self.smoother.reset();
        self.click.clear();
        self.hand = None;
    }

    /// Advances the pointer by one frame for `hand_index` aiming at `screen`.
    /// Returns `None` when the ray misses `screen`.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        hand_index: usize,
        screen: &Screen,
        origin: Vec3,
        raw_dir: Vec3,
        trigger: bool,
        dt: f32,
        px_w: u32,
        px_h: u32,
    ) -> Option<DesktopAimSample> {
        let dt_safe = if dt.is_finite() && dt > 0.0 { dt.min(0.25) } else { 1.0 / 90.0 };
        self.elapsed_ms = self.elapsed_ms.saturating_add((dt_safe * 1000.0).round() as u64);

        // Require the raw ray to hit the panel before priming/updating.
        let raw_hit = ray_hit(screen, origin, raw_dir)?;
        if self.hand != Some(hand_index) {
            self.smoother.reset();
            self.click.clear();
            self.hand = Some(hand_index);
        }

        if trigger {
            self.smoother.set_params(DESK_DRAG_CUTOFF, DESK_DRAG_BETA);
        } else {
            self.smoother.set_params(DESK_HOVER_CUTOFF, DESK_HOVER_BETA);
        }
        let smoothed = self.smoother.smooth(
            crate::pointer::Vec3::new(raw_dir.x, raw_dir.y, raw_dir.z),
            dt_safe,
        );
        let dir = Vec3::new(smoothed.x, smoothed.y, smoothed.z);
        let hit = ray_hit(screen, origin, dir).unwrap_or(raw_hit);

        let (px, py, world_point) = if px_w > 0 && px_h > 0 {
            let (raw_x, raw_y) = hit_pixel(&hit, screen, px_w, px_h);
            let (sx, sy) = self.click.update(self.elapsed_ms, raw_x, raw_y, trigger, px_h);
            let u = (sx as f32 / px_w.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0);
            let v = (sy as f32 / px_h.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0);
            (sx, sy, surface_point_world(screen, u, v))
        } else {
            (0, 0, origin.add(dir.scale(hit.distance)))
        };

        Some(DesktopAimSample {
            hit,
            pixel: (px, py),
            world_point,
            pinned: self.click.is_pinned(),
        })
    }
}

/// Build a quaternion from orthonormal basis vectors (columns right/up/fwd).
pub fn quat_from_basis(right: Vec3, up: Vec3, fwd: Vec3) -> Quat {
    // Rotation matrix with columns right/up/fwd, converted to a quaternion.
    let (m00, m01, m02) = (right.x, up.x, fwd.x);
    let (m10, m11, m12) = (right.y, up.y, fwd.y);
    let (m20, m21, m22) = (right.z, up.z, fwd.z);
    let trace = m00 + m11 + m22;
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        Quat { x: (m21 - m12) / s, y: (m02 - m20) / s, z: (m10 - m01) / s, w: s * 0.25 }
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        Quat { x: s * 0.25, y: (m01 + m10) / s, z: (m02 + m20) / s, w: (m21 - m12) / s }
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        Quat { x: (m01 + m10) / s, y: s * 0.25, z: (m12 + m21) / s, w: (m02 - m20) / s }
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        Quat { x: (m02 + m20) / s, y: (m12 + m21) / s, z: s * 0.25, w: (m10 - m01) / s }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub distance: f32,
    pub local_x: f32,
    pub local_y: f32,
}

pub fn ray_hit(screen: &Screen, origin: Vec3, dir: Vec3) -> Option<Hit> {
    // Curved-panel intersection (Item B): flat when curve_amount is 0.
    let (u, v, distance) = crate::curve::ray_panel_intersect(
        to_curve_vec(origin),
        to_curve_vec(dir),
        to_curve_vec(screen.center),
        to_curve_quat(screen.orientation),
        screen.width,
        screen.height(),
        screen.curve_amount,
    )?;
    if distance < 0.05 {
        return None;
    }
    Some(Hit {
        distance,
        local_x: (u - 0.5) * screen.width,
        local_y: (0.5 - v) * screen.height(),
    })
}

/// Panel-local coordinates of a ray on the panel plane (z = 0 in panel
/// space), without bounds checks. Used for menu hit-testing: the menu bar
/// hangs below the panel and the settings panel overlays its top region.
pub fn plane_local(screen: &Screen, origin: Vec3, dir: Vec3) -> Option<(f32, f32, f32)> {
    let (right, up, normal) = screen.basis();
    let denom = dir.dot(normal);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = screen.center.sub(origin).dot(normal) / denom;
    if t < 0.05 {
        return None;
    }
    let point = origin.add(dir.scale(t));
    let rel = point.sub(screen.center);
    Some((rel.dot(right), rel.dot(up), t))
}

pub fn hit_pixel(hit: &Hit, screen: &Screen, px_w: u32, px_h: u32) -> (i32, i32) {
    let x = ((hit.local_x / screen.width) + 0.5) * px_w as f32;
    let y = (0.5 - (hit.local_y / screen.height())) * px_h as f32;
    (
        x.round().clamp(0.0, px_w.saturating_sub(1) as f32) as i32,
        y.round().clamp(0.0, px_h.saturating_sub(1) as f32) as i32,
    )
}

#[derive(Clone, Copy, Debug)]
pub struct CylinderPose {
    pub axis: Vec3,
    pub orientation: Quat,
    pub radius: f32,
    pub central_angle: f32,
    pub aspect: f32,
}

/// Pose position is the cylinder axis. The visible surface stays on `screen.center`.
/// The arc length stays the width the user set. Radius 3 m is mild, 1.2 m is strong.
pub fn cylinder(screen: &Screen) -> Option<CylinderPose> {
    let base = match screen.curve {
        1 => 3.0,
        2 => 1.2,
        _ => return None,
    };
    let mut angle = screen.width / base;
    let mut radius = base;
    if angle > 2.8 {
        angle = 2.8;
        radius = screen.width / angle;
    }
    let (_right, _up, normal) = screen.basis();
    Some(CylinderPose {
        axis: screen.center.add(normal.scale(radius)),
        orientation: screen.orientation,
        radius,
        central_angle: angle,
        aspect: screen.aspect,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct Hand {
    pub active: bool,
    pub origin: Vec3,
    pub dir: Vec3,
    pub orientation: Quat,
    pub grip: bool,
    pub trigger: bool,
    pub stick_x: f32,
    pub stick_y: f32,
    pub stick_click: bool,
    pub a: bool,
    pub b: bool,
    pub view: bool,
    /// Right-hand Menu button (opens the in-headset menu focus).
    pub menu: bool,
    /// Right-hand Y button (keyboard shortcut).
    pub y: bool,
}

impl Hand {
    pub fn idle() -> Self {
        Self {
            active: false,
            origin: Vec3::new(0.0, 0.0, 0.0),
            dir: Vec3::new(0.0, 0.0, -1.0),
            orientation: Quat::IDENTITY,
            grip: false,
            trigger: false,
            stick_x: 0.0,
            stick_y: 0.0,
            stick_click: false,
            a: false,
            b: false,
            view: false,
            menu: false,
            y: false,
        }
    }
}

const PLANE_GAIN: f32 = 3.0;
const DISTANCE_GAIN: f32 = 4.0;
const DEPTH_DEADZONE_M: f32 = 0.015;
/// Wrist turn inside this angle does not rotate the screen. Matches the scene.
const YAW_DEADZONE_DEG: f32 = 12.0;
const X_MIN: f32 = -8.0;
const X_MAX: f32 = 8.0;

/// Placement the scene stores as `scene_x_m`, `scene_height_m`, `scene_distance_m`,
/// plus yaw. `basis_yaw` is radians and only rotates that frame, so a recenter
/// still faces the head. Defaults stay the client's (width 80 is applied from
/// settings, distance 2.1, curve 0).
#[derive(Clone, Copy, Debug)]
struct ScreenPose {
    x_m: f32,
    height_m: f32,
    distance_m: f32,
    tilt_deg: f32,
    yaw_deg: f32,
    width_deg: f32,
    basis_yaw: f32,
}

/// Grip frozen when squeeze or the Move tool went down. The shift is from
/// the hand, the same way the scene's `grip_place` moves the centre.
#[derive(Clone, Copy, Debug)]
struct GripGrab {
    hand: usize,
    origin: Vec3,
    start_center: Vec3,
    start_yaw: f32,
    hand_yaw: f32,
    width_m: f32,
    normal: Vec3,
}

/// A layout icon captured on trigger-down. Distance, Height, and Pan add the
/// hand's travel along the panel axes. Move uses the grip shift. Calling
/// [`LayoutHold::step`] again with the same hand leaves the values where they are.
#[derive(Clone, Copy, Debug)]
pub struct LayoutHold {
    pub tool: crate::ui::LayoutTool,
    pub hand: usize,
    origin: Vec3,
    right: Vec3,
    up: Vec3,
    normal: Vec3,
    start_height: f32,
    start_distance: f32,
    start_basis_yaw: f32,
    start_yaw_deg: f32,
    grab: GripGrab,
}

/// Tool travel for `travel_m` of hand travel: `base` per metre for small
/// motions, rising by `boost` per metre moved, so a short reach is precise
/// and a long one crosses the room.
pub fn tool_gain(travel_m: f32, (base, boost): (f32, f32)) -> f32 {
    if travel_m.is_finite() { travel_m * (base + boost * travel_m.abs()) } else { 0.0 }
}

/// Metres of distance per metre of hand travel along the panel normal.
pub const DISTANCE_TOOL_GAIN: (f32, f32) = (2.0, 20.0);
/// Metres of height per metre of hand travel along the panel up.
pub const HEIGHT_TOOL_GAIN: (f32, f32) = (1.5, 12.0);
/// Degrees of orbit per metre of hand travel along the panel right.
pub const PAN_TOOL_GAIN_DEG: (f32, f32) = (60.0, 600.0);
/// Pan orbits the screen around the user up to this far either way.
pub const PAN_LIMIT_DEG: f32 = 180.0;

impl LayoutHold {
    pub fn begin(tool: crate::ui::LayoutTool, hand: usize, origin: Vec3, dir: Vec3, controls: &Controls) -> Self {
        let (right, up, normal) = controls.screen.basis();
        let pose = controls.pose;
        Self {
            tool,
            hand,
            origin,
            right,
            up,
            normal,
            start_height: pose.height_m,
            start_distance: pose.distance_m,
            start_basis_yaw: pose.basis_yaw,
            start_yaw_deg: pose.yaw_deg,
            grab: GripGrab {
                hand,
                origin,
                start_center: controls.screen.center,
                start_yaw: pose.yaw_deg,
                hand_yaw: aim_yaw(dir),
                width_m: controls.screen.width,
                normal,
            },
        }
    }

    /// Apply the captured tool from the hand's current pose.
    pub fn step(&self, controls: &mut Controls, hand: Vec3, dir: Vec3) {
        let disp = hand.sub(self.origin);
        match self.tool {
            crate::ui::LayoutTool::Distance => {
                controls.pose.distance_m = clamp_distance(self.start_distance + tool_gain(disp.dot(self.normal), DISTANCE_TOOL_GAIN));
            }
            crate::ui::LayoutTool::Height => {
                controls.pose.height_m = clamp_height(self.start_height + tool_gain(disp.dot(self.up), HEIGHT_TOOL_GAIN));
            }
            crate::ui::LayoutTool::Pan => {
                let start_deg = self.start_basis_yaw.to_degrees();
                let orbit = (start_deg - tool_gain(disp.dot(self.right), PAN_TOOL_GAIN_DEG)).clamp(-PAN_LIMIT_DEG, PAN_LIMIT_DEG);
                controls.pose.basis_yaw = orbit.to_radians();
                controls.pose.yaw_deg = wrap_deg(self.start_yaw_deg + orbit - start_deg);
            }
            crate::ui::LayoutTool::Move => apply_grip_motion(&mut controls.pose, &self.grab, hand, dir),
            crate::ui::LayoutTool::Reset => {}
        }
        controls.rebuild_screen();
    }
}

fn yaw_quat(rad: f32) -> Quat {
    Quat::axis_angle(Vec3::new(0.0, 1.0, 0.0), rad)
}

fn pose_center(pose: &ScreenPose) -> Vec3 {
    let local = Vec3::new(pose.x_m, crate::screen::DEFAULT_EYE_HEIGHT + pose.height_m, -pose.distance_m);
    yaw_quat(pose.basis_yaw).rotate(local)
}

fn pose_orientation(pose: &ScreenPose) -> Quat {
    let tilt = Quat::axis_angle(Vec3::new(1.0, 0.0, 0.0), pose.tilt_deg.to_radians());
    yaw_quat(pose.yaw_deg.to_radians()).multiply(tilt)
}

fn to_basis(v: Vec3, basis_yaw: f32) -> Vec3 {
    yaw_quat(-basis_yaw).rotate(v)
}

fn decompose_center(center: Vec3, basis_yaw: f32) -> (f32, f32, f32) {
    let local = to_basis(center, basis_yaw);
    (local.x, local.y - crate::screen::DEFAULT_EYE_HEIGHT, -local.z)
}

fn aim_yaw(dir: Vec3) -> f32 {
    dir.x.atan2(-dir.z).to_degrees()
}

fn wrap_deg(value: f32) -> f32 {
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

fn yaw_after_twist(panel_yaw: f32, hand_yaw_at_grab: f32, hand_yaw: f32) -> f32 {
    let delta = wrap_deg(hand_yaw - hand_yaw_at_grab);
    if delta.abs() < YAW_DEADZONE_DEG {
        return wrap_deg(panel_yaw);
    }
    wrap_deg(panel_yaw + delta.signum() * (delta.abs() - YAW_DEADZONE_DEG))
}

fn clamp_distance(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(crate::screen::MIN_DISTANCE, crate::screen::MAX_DISTANCE)
    } else {
        crate::screen::DEFAULT_DISTANCE
    }
}

fn clamp_height(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(crate::screen::MIN_HEIGHT_OFFSET, crate::screen::MAX_HEIGHT_OFFSET)
    } else {
        0.0
    }
}

fn clamp_x(value: f32) -> f32 {
    if value.is_finite() { value.clamp(X_MIN, X_MAX) } else { 0.0 }
}

fn clamp_width_deg(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(crate::screen::MIN_ANGULAR_WIDTH_DEG, crate::screen::MAX_ANGULAR_WIDTH_DEG)
    } else {
        crate::screen::MIN_ANGULAR_WIDTH_DEG
    }
}

/// Angular width scales with the distance between the two controllers.
/// A still pair does not jump the width. Matches the scene.
fn width_from_hand_span(base_deg: f32, base_span_m: f32, span_m: f32, min_deg: f32, max_deg: f32) -> f32 {
    let fallback = if base_deg.is_finite() { base_deg.clamp(min_deg, max_deg) } else { min_deg };
    if !span_m.is_finite() || !base_span_m.is_finite() || base_span_m < 1e-3 {
        return fallback;
    }
    let scaled = base_deg * (span_m / base_span_m);
    if scaled.is_finite() { scaled.clamp(min_deg, max_deg) } else { fallback }
}

fn hand_span(a: Vec3, b: Vec3) -> f32 {
    let delta = a.sub(b);
    (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt()
}

fn apply_grip_motion(pose: &mut ScreenPose, grab: &GripGrab, hand: Vec3, dir: Vec3) {
    let center = grab.start_center.add(grip_shift(grab.normal, grab.origin, hand));
    let (x_m, height_m, distance_m) = decompose_center(center, pose.basis_yaw);
    pose.x_m = clamp_x(x_m);
    pose.height_m = clamp_height(height_m);
    pose.distance_m = clamp_distance(distance_m);
    pose.yaw_deg = yaw_after_twist(grab.start_yaw, grab.hand_yaw, aim_yaw(dir));
    pose.width_deg = clamp_width_deg(crate::screen::angular_for_width(grab.width_m, pose.distance_m));
}

/// Plane motion is tripled and depth is quadrupled, with a small depth
/// deadzone, matching the scene grip.
fn grip_shift(normal: Vec3, hand_origin: Vec3, origin: Vec3) -> Vec3 {
    let delta = origin.sub(hand_origin);
    let along = delta.dot(normal);
    let along = if along.is_finite() { along } else { 0.0 };
    let depth = if along.abs() < DEPTH_DEADZONE_M {
        0.0
    } else {
        along.signum() * (along.abs() - DEPTH_DEADZONE_M)
    };
    let plane = delta.sub(normal.scale(along));
    plane.scale(PLANE_GAIN).add(normal.scale(depth * DISTANCE_GAIN))
}

pub struct Controls {
    pub screen: Screen,
    pose: ScreenPose,
    grab: Option<GripGrab>,
    resizing: bool,
    base_span: f32,
    base_width_deg: f32,
    /// A layout tool is held, so squeeze does not also move the screen.
    tool_busy: bool,
    prev_trigger: [bool; 2],
    prev_a: [bool; 2],
    prev_b: [bool; 2],
    prev_view: [bool; 2],
    prev_stick_click: [bool; 2],
    pub curve_available: bool,
    desk_aim: DesktopAim,
    wheel_accum: f32,
    last_tilt_deg: f32,
    /// Bumped by every recenter and location reset. The menu keeps its own
    /// pose while it is open and takes the screen's again when this moves.
    pub relocations: u32,
}

pub struct ControlOut {
    pub mouse: Option<(i32, i32)>,
    pub left_down: Option<bool>,
    pub right_down: Option<bool>,
    pub middle_down: Option<bool>,
    pub wheel: i16,
    pub wheel_h: i16,
    /// View button rising edge; the caller recenters with the head yaw.
    pub view_pressed: bool,
    /// Aiming hand index and panel hit, for the aim dot / ray and UI routing.
    pub aim: Option<(usize, Hit)>,
}

impl Controls {
    /// Recenter the panel in front of the current head yaw (Item A/H2).
    /// Size, curve, and the current distance stay. Lateral offset clears.
    pub fn recenter(&mut self, head_yaw: f32) {
        let distance = clamp_distance(self.pose.distance_m);
        self.pose.distance_m = distance;
        self.pose.x_m = 0.0;
        self.pose.basis_yaw = head_yaw;
        self.pose.yaw_deg = head_yaw.to_degrees();
        self.grab = None;
        self.resizing = false;
        self.relocations = self.relocations.wrapping_add(1);
        self.rebuild_screen();
        #[cfg(target_os = "linux")]
        crate::devlog::action(format!("screen recenter yaw={head_yaw:.2} distance={distance:.2}"));
    }

    /// Put the screen back on the room forward axis. Size and curve stay.
    /// Distance and height return to the client defaults, not the scene's.
    pub fn reset_location(&mut self) {
        self.pose.x_m = 0.0;
        self.pose.height_m = 0.0;
        self.pose.distance_m = crate::screen::DEFAULT_DISTANCE;
        self.pose.tilt_deg = 0.0;
        self.pose.yaw_deg = 0.0;
        self.pose.basis_yaw = 0.0;
        self.grab = None;
        self.resizing = false;
        self.relocations = self.relocations.wrapping_add(1);
        self.rebuild_screen();
    }

    /// True while a squeeze grip or a two-hand resize owns the screen.
    pub fn screen_moving(&self) -> bool {
        self.grab.is_some() || self.resizing
    }

    /// The caller sets this before [`Controls::update`] while a layout tool
    /// is held. Squeeze then waits, instead of fighting the tool.
    pub fn set_tool_busy(&mut self, busy: bool) {
        self.tool_busy = busy;
    }

    /// Copy the live pose into the settings the sheet and the saver read.
    /// Lateral offset and yaw are runtime only; the settings file has no
    /// fields for them. Returns whether a stored field changed.
    pub fn copy_pose_to_settings(&self, settings: &mut crate::settings::ClientSettings) -> bool {
        let before = (
            settings.distance_m.to_bits(),
            settings.height_offset_m.to_bits(),
            settings.tilt_deg.to_bits(),
            settings.screen_width_deg.to_bits(),
        );
        settings.distance_m = self.pose.distance_m;
        settings.height_offset_m = self.pose.height_m;
        settings.tilt_deg = self.pose.tilt_deg;
        settings.screen_width_deg = self.pose.width_deg;
        let after = (
            settings.distance_m.to_bits(),
            settings.height_offset_m.to_bits(),
            settings.tilt_deg.to_bits(),
            settings.screen_width_deg.to_bits(),
        );
        before != after
    }

    /// Apply live settings (size/distance/height/tilt/curve) to the panel.
    /// Lateral offset, yaw, and the recenter heading are kept.
    pub fn apply_settings(&mut self, settings: &crate::settings::ClientSettings) {
        self.pose.distance_m = clamp_distance(settings.distance_m);
        self.pose.height_m = clamp_height(settings.height_offset_m);
        self.pose.tilt_deg = if settings.tilt_deg.is_finite() {
            settings.tilt_deg.clamp(crate::screen::MIN_TILT_DEG, crate::screen::MAX_TILT_DEG)
        } else {
            0.0
        };
        self.pose.width_deg = clamp_width_deg(settings.screen_width_deg);
        self.screen.curve_amount = if settings.curve.is_finite() { settings.curve.clamp(0.0, 1.0) } else { 0.0 };
        self.rebuild_screen();
    }

    fn rebuild_screen(&mut self) {
        let distance = clamp_distance(self.pose.distance_m);
        self.pose.distance_m = distance;
        self.screen.center = pose_center(&self.pose);
        self.screen.orientation = pose_orientation(&self.pose);
        self.screen.width = crate::screen::width_for_angular(distance, self.pose.width_deg);
        self.last_tilt_deg = self.pose.tilt_deg;
    }

    /// One grip on the panel moves it (`grip_place`). While that grip is held,
    /// the same hand's stick Y changes angular width. Stick X is not read.
    /// Both grips scale the angular width from the hand span.
    fn follow_grips(&mut self, hands: [&Hand; 2], dt: f32) {
        let gripping: Vec<usize> = [0usize, 1].into_iter().filter(|&index| hands[index].active && hands[index].grip).collect();
        if gripping.len() >= 2 {
            self.grab = None;
            let span = hand_span(hands[gripping[0]].origin, hands[gripping[1]].origin);
            if !self.resizing {
                self.resizing = true;
                self.base_span = span;
                self.base_width_deg = self.pose.width_deg;
            }
            self.pose.width_deg = width_from_hand_span(
                self.base_width_deg,
                self.base_span,
                span,
                crate::screen::MIN_ANGULAR_WIDTH_DEG,
                crate::screen::MAX_ANGULAR_WIDTH_DEG,
            );
            self.rebuild_screen();
            return;
        }
        self.resizing = false;
        if gripping.len() == 1 {
            let index = gripping[0];
            let hand = hands[index];
            if self.grab.is_none_or(|grab| grab.hand != index) {
                self.grab = self.try_grip(index, hand);
            }
            if let Some(grab) = self.grab {
                apply_grip_motion(&mut self.pose, &grab, hand.origin, hand.dir);
                let sized = framedesktop_protocol::screen::grip_stick_width(
                    self.pose.width_deg,
                    hand.stick_y,
                    dt,
                    crate::screen::MIN_ANGULAR_WIDTH_DEG,
                    crate::screen::MAX_ANGULAR_WIDTH_DEG,
                );
                if sized.to_bits() != self.pose.width_deg.to_bits() {
                    self.pose.width_deg = sized;
                    if let Some(stored) = self.grab.as_mut() {
                        stored.width_m = crate::screen::width_for_angular(self.pose.distance_m, sized);
                    }
                }
                self.rebuild_screen();
            }
            return;
        }
        self.grab = None;
    }

    fn try_grip(&self, index: usize, hand: &Hand) -> Option<GripGrab> {
        let (local_x, local_y, _) = plane_local(&self.screen, hand.origin, hand.dir)?;
        let half_w = self.screen.width * 0.5;
        let half_h = self.screen.height() * 0.5;
        if local_x.abs() > half_w + 1e-4 || local_y.abs() > half_h + 1e-4 {
            return None;
        }
        let (_, _, normal) = self.screen.basis();
        Some(GripGrab {
            hand: index,
            origin: hand.origin,
            start_center: self.screen.center,
            start_yaw: self.pose.yaw_deg,
            hand_yaw: aim_yaw(hand.dir),
            width_m: self.screen.width,
            normal,
        })
    }
}

impl Controls {
    pub fn new(aspect: f32, curve_available: bool) -> Self {
        let screen = default_screen(aspect);
        let distance = (-screen.center.z).max(crate::screen::MIN_DISTANCE);
        Self {
            pose: ScreenPose {
                x_m: 0.0,
                height_m: screen.center.y - crate::screen::DEFAULT_EYE_HEIGHT,
                distance_m: distance,
                tilt_deg: 0.0,
                yaw_deg: 0.0,
                width_deg: crate::screen::angular_for_width(screen.width, distance),
                basis_yaw: 0.0,
            },
            screen,
            grab: None,
            resizing: false,
            base_span: 0.0,
            base_width_deg: 0.0,
            tool_busy: false,
            prev_trigger: [false; 2],
            prev_a: [false; 2],
            prev_b: [false; 2],
            prev_view: [false; 2],
            prev_stick_click: [false; 2],
            curve_available,
            desk_aim: DesktopAim::new(),
            wheel_accum: 0.0,
            last_tilt_deg: 0.0,
            relocations: 0,
        }
    }

    pub fn update(&mut self, hands: [&Hand; 2], dt: f32, px_w: u32, px_h: u32) -> ControlOut {
        let mut out = ControlOut {
            mouse: None,
            left_down: None,
            right_down: None,
            middle_down: None,
            wheel: 0,
            wheel_h: 0,
            view_pressed: false,
            aim: None,
        };
        let view_edge = hands.iter().enumerate().any(|(i, hand)| hand.view && !self.prev_view[i]);
        if view_edge {
            // Recenter is applied by the caller, which knows the head yaw.
            out.view_pressed = true;
            self.grab = None;
            self.resizing = false;
        } else if self.tool_busy {
            // The trigger tool owns the screen until release, same as the
            // scene skipping grips while a tool hold is active.
            self.grab = None;
            self.resizing = false;
        } else {
            self.follow_grips(hands, dt);
        }
        if !self.screen_moving() && !self.tool_busy {
            let mut aiming = None;
            for index in [1usize, 0] {
                let hand = hands[index];
                if !hand.active {
                    continue;
                }
                if let Some(sample) = self.desk_aim.step(
                    index,
                    &self.screen,
                    hand.origin,
                    hand.dir,
                    hand.trigger,
                    dt,
                    px_w,
                    px_h,
                ) {
                    aiming = Some((index, sample));
                    break;
                }
            }
            if aiming.is_none() {
                self.desk_aim.clear();
                self.wheel_accum = 0.0;
            }
            if let Some((index, sample)) = aiming {
                out.aim = Some((index, sample.hit));
                if px_w > 0 && px_h > 0 {
                    out.mouse = Some(sample.pixel);
                }
                let hand = hands[index];
                if hand.trigger != self.prev_trigger[index] {
                    out.left_down = Some(hand.trigger);
                }
                if hand.a != self.prev_a[index] {
                    out.right_down = Some(hand.a);
                }
                if hand.stick_click != self.prev_stick_click[index] {
                    out.middle_down = Some(hand.stick_click);
                }
                let other = hands[1 - index];
                let stick_y = framedesktop_protocol::scroll::pick_stick_y(
                    hand.active.then_some(hand.stick_y),
                    other.active.then_some(other.stick_y),
                );
                let allow_scroll = !hands[0].grip && !hands[1].grip;
                out.wheel = framedesktop_protocol::scroll::step(&mut self.wheel_accum, stick_y, dt, allow_scroll);
                out.wheel_h = 0;
            }
            let b_edge = hands.iter().enumerate().any(|(i, hand)| hand.b && !self.prev_b[i]);
            if b_edge && self.curve_available {
                self.screen.curve = (self.screen.curve + 1) % 3;
                self.screen.curve_amount = match self.screen.curve {
                    1 => 0.55,
                    2 => 1.0,
                    _ => 0.0,
                };
            }
        } else {
            self.wheel_accum = 0.0;
        }
        for (i, hand) in hands.iter().enumerate() {
            self.prev_trigger[i] = hand.trigger;
            self.prev_a[i] = hand.a;
            self.prev_b[i] = hand.b;
            self.prev_view[i] = hand.view;
            self.prev_stick_click[i] = hand.stick_click;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_ray_hits_the_middle_pixel() {
        let screen = default_screen(16.0 / 9.0);
        let hit = ray_hit(&screen, Vec3::new(0.0, 1.45, 0.0), Vec3::new(0.0, 0.0, -1.0)).unwrap();
        assert!(hit.local_x.abs() < 1e-3 && hit.local_y.abs() < 1e-3);
        let (x, y) = hit_pixel(&hit, &screen, 1920, 1080);
        assert_eq!((x, y), (960, 540));
    }

    #[test]
    fn panel_top_left_is_screen_top_left() {
        // The panel shows an upright image, so aiming at its top-left corner
        // must land on pixel (0,0) of the PC screen.
        let screen = default_screen(16.0 / 9.0);
        let hit = Hit {
            distance: 2.0,
            local_x: -screen.width * 0.5,
            local_y: screen.height() * 0.5,
        };
        assert_eq!(hit_pixel(&hit, &screen, 1920, 1080), (0, 0));
        let hit_br = Hit {
            distance: 2.0,
            local_x: screen.width * 0.5,
            local_y: -screen.height() * 0.5,
        };
        assert_eq!(hit_pixel(&hit_br, &screen, 1920, 1080), (1919, 1079));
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
        assert!(controls.screen.center.x < -1.0, "center {:?}", controls.screen.center);
        assert!(controls.screen.center.z.abs() < 0.2, "center {:?}", controls.screen.center);
        // The panel normal (+Z local) must face back toward the viewer.
        let (_, _, normal) = controls.screen.basis();
        assert!(normal.x > 0.9, "normal {:?}", normal);
    }

    #[test]
    fn curved_ray_hits_centre_and_edges() {
        let mut screen = default_screen(16.0 / 9.0);
        // Fixed panel size: this tests curve math, not the default layout
        // (at the larger default width a full-strength curve wraps the
        // edge past what a centre ray can reach).
        screen.width = 1.8;
        screen.curve_amount = 1.0;
        let hit = ray_hit(&screen, Vec3::new(0.0, 1.45, 0.0), Vec3::new(0.0, 0.0, -1.0)).unwrap();
        let (x, y) = hit_pixel(&hit, &screen, 1920, 1080);
        assert_eq!((x, y), (960, 540));
        // A ray aimed at the curved right edge maps near the right pixels.
        let edge = crate::curve::panel_mesh(screen.width, screen.height(), 1.0);
        let last = edge.vertices[crate::curve::SEGMENTS].position;
        let target = screen.center.add(screen.orientation.rotate(Vec3::new(last.x, last.y, last.z)));
        let dir = target.sub(Vec3::new(0.0, 1.45, 0.0));
        let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
        let dir = dir.scale(1.0 / len);
        let hit = ray_hit(&screen, Vec3::new(0.0, 1.45, 0.0), dir).unwrap();
        let (x, _) = hit_pixel(&hit, &screen, 1920, 1080);
        assert!(x > 1700, "edge pixel x={x}");
    }

    #[test]
    fn flat_ray_hits_corners_and_misses_when_pointing_away() {
        let screen = default_screen(16.0 / 9.0);
        let viewer = Vec3::new(0.0, 1.45, 0.0);
        // Aim exactly at each panel corner: the hit must land on the
        // matching desktop corner pixel.
        let (right, up, _n) = screen.basis();
        for (sx, sy, want) in [
            (-0.5f32, 0.5f32, (0i32, 0i32)),
            (0.5, 0.5, (1919, 0)),
            (-0.5, -0.5, (0, 1079)),
            (0.5, -0.5, (1919, 1079)),
        ] {
            let target = screen
                .center
                .add(right.scale(sx * screen.width))
                .add(up.scale(sy * screen.height()));
            let dir = target.sub(viewer);
            let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
            let hit = ray_hit(&screen, viewer, dir.scale(1.0 / len)).expect("corner hit");
            assert_eq!(hit_pixel(&hit, &screen, 1920, 1080), want, "corner ({sx}, {sy})");
        }
        // Pointing away from the panel, or along it, never hits.
        assert!(ray_hit(&screen, viewer, Vec3::new(0.0, 0.0, 1.0)).is_none());
        assert!(ray_hit(&screen, viewer, Vec3::new(1.0, 0.0, 0.0)).is_none());
    }

    #[test]
    fn curved_ray_hits_corners_at_max_curve() {
        // Analytic cylinder intersection: aiming at the curved surface
        // corners must land on the corner pixels, same as flat.
        let mut screen = default_screen(16.0 / 9.0);
        screen.width = 1.8;
        screen.curve_amount = 1.0;
        let viewer = Vec3::new(0.0, 1.45, 0.0);
        let mesh = crate::curve::panel_mesh(screen.width, screen.height(), 1.0);
        let cols = crate::curve::SEGMENTS;
        for (index, want) in [(0usize, (0i32, 0i32)), (cols, (1919, 0)), (cols + 1, (0, 1079)), (2 * cols + 1, (1919, 1079))] {
            let local = mesh.vertices[index].position;
            let target = screen.center.add(screen.orientation.rotate(Vec3::new(local.x, local.y, local.z)));
            let dir = target.sub(viewer);
            let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
            let hit = ray_hit(&screen, viewer, dir.scale(1.0 / len)).expect("curved corner hit");
            let (x, y) = hit_pixel(&hit, &screen, 1920, 1080);
            assert!((x - want.0).abs() <= 2 && (y - want.1).abs() <= 2, "corner {index}: got ({x}, {y}), want {want:?}");
        }
        // Pointing away still misses on the curved panel.
        assert!(ray_hit(&screen, viewer, Vec3::new(0.0, 0.0, 1.0)).is_none());
    }

    #[test]
    fn beam_orientation_lies_along_the_aim_direction() {
        // The laser quad's long axis (+Y) must map onto the aim direction
        // itself, for level and for steep aim alike.
        for dir in [
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(0.3, -0.4, -1.0),
            Vec3::new(-0.8, 0.5, -0.6),
        ] {
            let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
            let dir = dir.scale(1.0 / len);
            let q = quat_along_y(dir, Vec3::new(1.0, 0.0, 0.0));
            let axis = q.rotate(Vec3::new(0.0, 1.0, 0.0));
            assert!(
                (axis.x - dir.x).abs() < 1e-5 && (axis.y - dir.y).abs() < 1e-5 && (axis.z - dir.z).abs() < 1e-5,
                "beam axis {axis:?} should equal aim {dir:?}"
            );
            // Right axis stays perpendicular to the beam.
            let right = q.rotate(Vec3::new(1.0, 0.0, 0.0));
            assert!(right.dot(dir).abs() < 1e-5, "right {right:?} vs dir {dir:?}");
        }
    }

    #[test]
    fn mild_curve_keeps_the_arc_length() {
        let mut screen = default_screen(16.0 / 9.0);
        screen.curve = 1;
        let curve = cylinder(&screen).unwrap();
        let arc = curve.radius * curve.central_angle;
        assert!((arc - screen.width).abs() < 1e-3);
    }

    #[test]
    fn grip_shift_matches_the_scene_gains() {
        let normal = Vec3::new(0.0, 0.0, 1.0);
        let start = Vec3::new(0.0, 1.0, 0.0);
        let shift = grip_shift(normal, start, Vec3::new(0.1, 1.0, 0.1));
        assert!((shift.x - 0.3).abs() < 1e-4, "{shift:?}");
        assert!((shift.z - 0.34).abs() < 1e-4, "{shift:?}");
        let held = grip_shift(normal, start, Vec3::new(0.0, 1.0, 0.01));
        assert_eq!(held.z, 0.0);
    }

    #[test]
    fn tool_gain_is_fine_near_the_hand_and_far_reaching() {
        assert!(tool_gain(0.01, DISTANCE_TOOL_GAIN) < 0.03, "a centimetre stays a few centimetres");
        assert!(tool_gain(0.5, DISTANCE_TOOL_GAIN) >= crate::screen::MAX_DISTANCE - crate::screen::DEFAULT_DISTANCE - 2.0);
        assert!(tool_gain(0.5, HEIGHT_TOOL_GAIN) >= crate::screen::MAX_HEIGHT_OFFSET);
        assert!(tool_gain(0.5, PAN_TOOL_GAIN_DEG) >= PAN_LIMIT_DEG);
        assert_eq!(tool_gain(-0.2, HEIGHT_TOOL_GAIN), -tool_gain(0.2, HEIGHT_TOOL_GAIN));
        let mut last = 0.0;
        for step in 1..50 {
            let out = tool_gain(step as f32 * 0.01, DISTANCE_TOOL_GAIN);
            assert!(out > last);
            last = out;
        }
        assert_eq!(tool_gain(f32::NAN, DISTANCE_TOOL_GAIN), 0.0);
    }

    fn aimed() -> Controls {
        let mut controls = Controls::new(16.0 / 9.0, false);
        controls.apply_settings(&crate::settings::ClientSettings::default());
        controls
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
        assert!((moved.pose.height_m - lifted).abs() < 1e-4, "{}", moved.pose.height_m);
        assert!((moved.pose.distance_m - controls.pose.distance_m).abs() < 1e-4);
        assert!(moved.pose.x_m.abs() < 1e-4);
        height.step(&mut moved, hand, forward);
        assert!((moved.pose.height_m - lifted).abs() < 1e-4, "{}", moved.pose.height_m);

        // Pan orbits around the viewer: the screen keeps its distance and faces the head.
        let pan = LayoutHold::begin(crate::ui::LayoutTool::Pan, 1, origin, forward, &controls);
        let mut slid = aimed();
        pan.step(&mut slid, Vec3::new(0.1, origin.y, -0.4), forward);
        let swung = tool_gain(0.1, PAN_TOOL_GAIN_DEG);
        assert!((slid.pose.basis_yaw.to_degrees() + swung).abs() < 1e-3, "{}", slid.pose.basis_yaw.to_degrees());
        assert!(slid.screen.center.x > 0.3, "the screen swings right: {:?}", slid.screen.center);
        let radius = (slid.screen.center.x.powi(2) + slid.screen.center.z.powi(2)).sqrt();
        assert!((radius - controls.pose.distance_m).abs() < 1e-3, "{radius}");
        let (_, _, normal) = slid.screen.basis();
        let to_head = Vec3::new(-slid.screen.center.x, 0.0, -slid.screen.center.z).scale(1.0 / radius);
        assert!(normal.dot(to_head) > 0.999, "faces the viewer");
        assert!((slid.pose.height_m).abs() < 1e-4);
        let mut around = aimed();
        pan.step(&mut around, Vec3::new(-3.0, origin.y, -0.4), forward);
        assert_eq!(around.pose.basis_yaw.to_degrees().round(), PAN_LIMIT_DEG, "a long reach stops at the limit");

        // Pull toward the viewer (+Z). Distance adds the normal component, so the screen moves away.
        let distance = LayoutHold::begin(crate::ui::LayoutTool::Distance, 1, origin, forward, &controls);
        let mut far = aimed();
        distance.step(&mut far, Vec3::new(0.0, origin.y, -0.3), forward);
        let pushed = tool_gain(0.1, DISTANCE_TOOL_GAIN);
        assert!((far.pose.distance_m - (controls.pose.distance_m + pushed)).abs() < 1e-3, "{}", far.pose.distance_m);
        assert!(far.pose.x_m.abs() < 1e-4 && far.pose.height_m.abs() < 1e-4);
        distance.step(&mut far, Vec3::new(0.0, origin.y, 0.4), forward);
        assert_eq!(far.pose.distance_m, crate::screen::MAX_DISTANCE, "a long pull reaches 10 m");

        // Move is the grip: the same pull brings the screen closer, and a sideways hand is gained.
        let drag = LayoutHold::begin(crate::ui::LayoutTool::Move, 1, origin, forward, &controls);
        let mut placed = aimed();
        drag.step(&mut placed, Vec3::new(0.1, origin.y, -0.4), forward);
        assert!((placed.pose.x_m - 0.3).abs() < 1e-3, "{}", placed.pose.x_m);
        drag.step(&mut placed, Vec3::new(0.1, origin.y, -0.4), forward);
        assert!((placed.pose.x_m - 0.3).abs() < 1e-3, "{}", placed.pose.x_m);
        let mut closer = aimed();
        drag.step(&mut closer, Vec3::new(0.0, origin.y, -0.3), forward);
        assert!(closer.pose.distance_m < controls.pose.distance_m - 0.2, "{}", closer.pose.distance_m);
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
        assert!((controls.pose.width_deg - width).abs() < 1e-3, "{}", controls.pose.width_deg);
        left.origin.x = -0.4;
        right.origin.x = 0.4;
        controls.update([&left, &right], 0.016, 1920, 1080);
        let expected = (width * 2.0).clamp(crate::screen::MIN_ANGULAR_WIDTH_DEG, crate::screen::MAX_ANGULAR_WIDTH_DEG);
        assert!((controls.pose.width_deg - expected).abs() < 1e-2, "{} vs {expected}", controls.pose.width_deg);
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
        assert!(one.pose.distance_m < distance - 0.2, "{}", one.pose.distance_m);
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
        assert!((controls.pose.width_deg - (start + step)).abs() < 1e-2, "{}", controls.pose.width_deg);
        let grown = controls.pose.width_deg;

        hand.stick_y = 0.1;
        hand.stick_x = 1.0;
        let out = controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
        assert!((controls.pose.width_deg - grown).abs() < 1e-2, "{}", controls.pose.width_deg);
        assert_eq!(out.wheel, 0);
        assert_eq!(out.wheel_h, 0);

        hand.stick_x = 0.0;
        hand.stick_y = -1.0;
        controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
        assert!((controls.pose.width_deg - start).abs() < 1e-2, "{}", controls.pose.width_deg);

        hand.grip = false;
        hand.stick_y = 1.0;
        let frozen = controls.pose.width_deg;
        controls.update([&Hand::idle(), &hand], dt, 1920, 1080);
        assert!((controls.pose.width_deg - frozen).abs() < 1e-3, "{}", controls.pose.width_deg);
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
    fn billboard_beam_always_faces_the_viewer_eye() {
        let eye = Vec3::new(0.0, 1.6, 0.0);
        for (hand, target) in [
            (Vec3::new(0.25, 1.25, -0.35), Vec3::new(0.0, 1.45, -2.1)),
            (Vec3::new(-0.30, 1.30, -0.30), Vec3::new(0.5, 1.75, -2.1)),
            (Vec3::new(0.15, 1.85, -0.25), Vec3::new(-0.4, 1.15, -2.1)),
            (Vec3::new(0.0, 1.0, -0.5), Vec3::new(0.0, 1.6, -2.1)),
        ] {
            let to_target = target.sub(hand);
            let len = (to_target.x * to_target.x + to_target.y * to_target.y + to_target.z * to_target.z).sqrt();
            let dir = to_target.scale(1.0 / len);
            let mid = hand.add(dir.scale(len * 0.5));
            let q = billboard_beam_orientation(mid, dir, eye);
            let axis_y = q.rotate(Vec3::new(0.0, 1.0, 0.0));
            let axis_z = q.rotate(Vec3::new(0.0, 0.0, 1.0));
            let to_eye = eye.sub(mid);
            let to_eye_perp = to_eye.sub(dir.scale(to_eye.dot(dir)));
            let perp_len = (to_eye_perp.x * to_eye_perp.x + to_eye_perp.y * to_eye_perp.y + to_eye_perp.z * to_eye_perp.z).sqrt();
            let expected_z = to_eye_perp.scale(1.0 / perp_len);

            assert!(axis_y.dot(dir) > 0.999, "beam +Y must lie along aim dir: {axis_y:?} vs {dir:?}");
            assert!(
                axis_z.dot(expected_z) > 0.999,
                "beam front +Z must point strictly toward eye: {axis_z:?} vs {expected_z:?}"
            );
        }
    }

    #[test]
    fn desktop_aim_stabilizes_clicks_unlocks_drags_and_locks_double_clicks() {
        let mut aim = DesktopAim::new();
        let screen = default_screen(16.0 / 9.0);
        let origin = Vec3::new(0.0, screen.center.y, 0.0);
        let dt = 1.0 / 90.0;
        let (w, h) = (2560, 1440);

        // Settle hover straight at screen center.
        let center_dir = Vec3::new(0.0, 0.0, -1.0);
        let mut hover_px = (0, 0);
        for _ in 0..10 {
            let s = aim.step(1, &screen, origin, center_dir, false, dt, w, h).unwrap();
            hover_px = s.pixel;
            assert!(!s.pinned);
        }

        // Pull trigger with a slight recoil jitter (~0.5 deg down): stays pinned at pre-squeeze aim.
        let jitter_dir = Vec3::new(0.004, -0.009, -1.0);
        let press = aim.step(1, &screen, origin, jitter_dir, true, dt, w, h).unwrap();
        assert_eq!(press.pixel, hover_px, "pre-trigger lookback pins exact hover pixel");
        assert!(press.pinned);

        for frame in 0..6 {
            let s = if frame % 2 == 0 { 0.008 } else { -0.008 };
            let wobble = Vec3::new(s, -0.007, -1.0);
            let held = aim.step(1, &screen, origin, wobble, true, dt, w, h).unwrap();
            assert_eq!(held.pixel, hover_px, "jitter during click never drags");
            assert!(held.pinned);
        }

        // Release stays on the pinned pixel.
        let release = aim.step(1, &screen, origin, jitter_dir, false, dt, w, h).unwrap();
        assert_eq!(release.pixel, hover_px);
        assert!(!release.pinned);

        // Quick second click ~100 ms later with ~0.6 deg wrist drift locks to click 1.
        let drifted = Vec3::new(0.009, 0.006, -1.0);
        for _ in 0..8 {
            aim.step(1, &screen, origin, drifted, false, dt, w, h);
        }
        let click2 = aim.step(1, &screen, origin, drifted, true, dt, w, h).unwrap();
        assert_eq!(click2.pixel, hover_px, "double-click locks onto click 1");
        assert!(click2.pinned);

        // Intentional drag 6 deg to the right breaks out of the deadzone cleanly.
        let drag_dir = Vec3::new(0.11, 0.0, -1.0);
        let mut dragged = click2;
        for _ in 0..12 {
            dragged = aim.step(1, &screen, origin, drag_dir, true, dt, w, h).unwrap();
        }
        assert!(!dragged.pinned, "deliberate drag unlocks deadzone");
        assert!(dragged.pixel.0 > hover_px.0 + 100, "drag moved right: {:?}", dragged.pixel);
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
                assert!(out.wheel < 0 && out.wheel.abs() < 120, "smooth fractional delta: {}", out.wheel);
            }
        }
        assert!(frames >= 80 && total < -400, "smooth downward scroll: frames={frames} total={total}");

        // Aiming hand neutral, other hand scrolls -> fallback works.
        right.stick_y = 0.0;
        left.stick_y = 1.0;
        let out = controls.update([&left, &right], dt, 1920, 1080);
        assert!(out.wheel > 0, "other hand thumbstick scrolls while aiming hand points");
    }
}
