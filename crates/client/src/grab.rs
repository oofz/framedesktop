//! Grip grab, distance, width, view reset, and curvature step.

mod aim;
mod math;
mod pose;
#[cfg(test)]
mod tests;

pub use aim::DesktopAim;
#[cfg(target_os = "linux")]
pub use aim::DesktopAimSample;
pub use math::{default_screen, plane_local, Hit, Quat, Screen, Vec3};
#[cfg(target_os = "linux")]
pub use math::{billboard_beam_orientation, surface_point_world};
pub use pose::{
    tool_gain, DISTANCE_TOOL_GAIN, HEIGHT_TOOL_GAIN, PAN_LIMIT_DEG, PAN_TOOL_GAIN_DEG,
};
use pose::{
    aim_yaw, apply_grip_motion, apply_move_motion, clamp_distance, clamp_height, clamp_width_deg,
    hand_span, pose_center, pose_orientation, width_from_hand_span, wrap_deg, GripGrab, ScreenPose,
};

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

impl LayoutHold {
    pub fn begin(
        tool: crate::ui::LayoutTool,
        hand: usize,
        origin: Vec3,
        dir: Vec3,
        controls: &Controls,
    ) -> Self {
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
    pub fn step(&self, controls: &mut Controls, hand: Vec3, _dir: Vec3) {
        let disp = hand.sub(self.origin);
        match self.tool {
            crate::ui::LayoutTool::Distance => {
                controls.pose.distance_m = clamp_distance(
                    self.start_distance + tool_gain(disp.dot(self.normal), DISTANCE_TOOL_GAIN),
                );
            }
            crate::ui::LayoutTool::Height => {
                controls.pose.height_m = clamp_height(
                    self.start_height + tool_gain(disp.dot(self.up), HEIGHT_TOOL_GAIN),
                );
            }
            crate::ui::LayoutTool::Pan => {
                let start_deg = self.start_basis_yaw.to_degrees();
                let orbit = (start_deg - tool_gain(disp.dot(self.right), PAN_TOOL_GAIN_DEG))
                    .clamp(-PAN_LIMIT_DEG, PAN_LIMIT_DEG);
                controls.pose.basis_yaw = orbit.to_radians();
                controls.pose.yaw_deg = wrap_deg(self.start_yaw_deg + orbit - start_deg);
            }
            crate::ui::LayoutTool::Move => {
                apply_move_motion(&mut controls.pose, &self.grab, hand)
            }
            crate::ui::LayoutTool::Reset => {}
        }
        controls.rebuild_screen();
    }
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
        crate::devlog::action(format!(
            "screen recenter yaw={head_yaw:.2} distance={distance:.2}"
        ));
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
            settings
                .tilt_deg
                .clamp(crate::screen::MIN_TILT_DEG, crate::screen::MAX_TILT_DEG)
        } else {
            0.0
        };
        self.pose.width_deg = clamp_width_deg(settings.screen_width_deg);
        self.screen.curve_amount = if settings.curve.is_finite() {
            settings.curve.clamp(0.0, 1.0)
        } else {
            0.0
        };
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
        let gripping: Vec<usize> = [0usize, 1]
            .into_iter()
            .filter(|&index| hands[index].active && hands[index].grip)
            .collect();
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
                        stored.width_m =
                            crate::screen::width_for_angular(self.pose.distance_m, sized);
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
        let view_edge = hands
            .iter()
            .enumerate()
            .any(|(i, hand)| hand.view && !self.prev_view[i]);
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
                out.wheel = framedesktop_protocol::scroll::step(
                    &mut self.wheel_accum,
                    stick_y,
                    dt,
                    allow_scroll,
                );
                out.wheel_h = 0;
            }
            let b_edge = hands
                .iter()
                .enumerate()
                .any(|(i, hand)| hand.b && !self.prev_b[i]);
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
