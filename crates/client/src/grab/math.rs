//! 3D vector/quaternion math, panel geometry, ray intersection, and beam orientation.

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

    pub fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    pub fn scale(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k, self.z * k)
    }

    fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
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
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };

    pub fn axis_angle(axis: Vec3, angle_rad: f32) -> Self {
        let half = angle_rad * 0.5;
        let s = half.sin();
        Self {
            x: axis.x * s,
            y: axis.y * s,
            z: axis.z * s,
            w: half.cos(),
        }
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
    crate::curve::Quat {
        x: q.x,
        y: q.y,
        z: q.z,
        w: q.w,
    }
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
        crate::curve::Vec3::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.z + (b.z - a.z) * t,
        )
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
        if len > 1e-6 {
            dir.scale(1.0 / len)
        } else {
            Vec3::new(0.0, 0.0, -1.0)
        }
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
        if len > 1e-6 {
            dir.scale(1.0 / len)
        } else {
            Vec3::new(0.0, 0.0, -1.0)
        }
    };
    let to_eye = eye.sub(mid);
    // `right = up x to_eye` yields `fwd = right x up = to_eye_perp`, pointing
    // strictly toward `eye`.
    let right_hint = up.cross(to_eye);
    quat_along_y(up, right_hint)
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
        Quat {
            x: (m21 - m12) / s,
            y: (m02 - m20) / s,
            z: (m10 - m01) / s,
            w: s * 0.25,
        }
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        Quat {
            x: s * 0.25,
            y: (m01 + m10) / s,
            z: (m02 + m20) / s,
            w: (m21 - m12) / s,
        }
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        Quat {
            x: (m01 + m10) / s,
            y: s * 0.25,
            z: (m12 + m21) / s,
            w: (m02 - m20) / s,
        }
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        Quat {
            x: (m02 + m20) / s,
            y: (m12 + m21) / s,
            z: s * 0.25,
            w: (m10 - m01) / s,
        }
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
        let target = screen
            .center
            .add(screen.orientation.rotate(Vec3::new(last.x, last.y, last.z)));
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
            assert_eq!(
                hit_pixel(&hit, &screen, 1920, 1080),
                want,
                "corner ({sx}, {sy})"
            );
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
        for (index, want) in [
            (0usize, (0i32, 0i32)),
            (cols, (1919, 0)),
            (cols + 1, (0, 1079)),
            (2 * cols + 1, (1919, 1079)),
        ] {
            let local = mesh.vertices[index].position;
            let target = screen
                .center
                .add(screen.orientation.rotate(Vec3::new(local.x, local.y, local.z)));
            let dir = target.sub(viewer);
            let len = (dir.x * dir.x + dir.y * dir.y + dir.z * dir.z).sqrt();
            let hit = ray_hit(&screen, viewer, dir.scale(1.0 / len)).expect("curved corner hit");
            let (x, y) = hit_pixel(&hit, &screen, 1920, 1080);
            assert!(
                (x - want.0).abs() <= 2 && (y - want.1).abs() <= 2,
                "corner {index}: got ({x}, {y}), want {want:?}"
            );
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
                (axis.x - dir.x).abs() < 1e-5
                    && (axis.y - dir.y).abs() < 1e-5
                    && (axis.z - dir.z).abs() < 1e-5,
                "beam axis {axis:?} should equal aim {dir:?}"
            );
            // Right axis stays perpendicular to the beam.
            let right = q.rotate(Vec3::new(1.0, 0.0, 0.0));
            assert!(right.dot(dir).abs() < 1e-5, "right {right:?} vs dir {dir:?}");
        }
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
            let len = (to_target.x * to_target.x
                + to_target.y * to_target.y
                + to_target.z * to_target.z)
                .sqrt();
            let dir = to_target.scale(1.0 / len);
            let mid = hand.add(dir.scale(len * 0.5));
            let q = billboard_beam_orientation(mid, dir, eye);
            let axis_y = q.rotate(Vec3::new(0.0, 1.0, 0.0));
            let axis_z = q.rotate(Vec3::new(0.0, 0.0, 1.0));
            let to_eye = eye.sub(mid);
            let to_eye_perp = to_eye.sub(dir.scale(to_eye.dot(dir)));
            let perp_len = (to_eye_perp.x * to_eye_perp.x
                + to_eye_perp.y * to_eye_perp.y
                + to_eye_perp.z * to_eye_perp.z)
                .sqrt();
            let expected_z = to_eye_perp.scale(1.0 / perp_len);

            assert!(
                axis_y.dot(dir) > 0.999,
                "beam +Y must lie along aim dir: {axis_y:?} vs {dir:?}"
            );
            assert!(
                axis_z.dot(expected_z) > 0.999,
                "beam front +Z must point strictly toward eye: {axis_z:?} vs {expected_z:?}"
            );
        }
    }

    #[test]
    fn plane_local_rejects_parallel_and_behind_rays() {
        let screen = default_screen(16.0 / 9.0);
        let origin = Vec3::new(0.0, screen.center.y, 0.0);
        assert!(plane_local(&screen, origin, Vec3::new(1.0, 0.0, 0.0)).is_none());
        assert!(plane_local(&screen, origin, Vec3::new(0.0, 0.0, 1.0)).is_none());
        let (lx, ly, t) = plane_local(&screen, origin, Vec3::new(0.0, 0.0, -1.0)).unwrap();
        assert!(lx.abs() < 1e-4 && ly.abs() < 1e-4 && t > 1.0);
    }
}
