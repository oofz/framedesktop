//! OpenXR loader setup, instance/session boot, swapchain format choice, and
//! controller action bindings.

/// Preferred Vulkan swapchain formats in order (sRGB first so filtering and
/// shading run in linear light). Returns `(raw_vk_format, display_name)`.
pub(crate) fn choose_swapchain_format_raw(listed: &[i64]) -> (i32, &'static str) {
    // sRGB first (Q1): filtering and shading happen in linear light.
    const PREFERRED: &[(i32, &str)] = &[
        (43, "R8G8B8A8_SRGB"),
        (50, "B8G8R8A8_SRGB"),
        (37, "R8G8B8A8_UNORM"),
        (44, "B8G8R8A8_UNORM"),
        (64, "A2B10G10R10_UNORM_PACK32"),
        (97, "R16G16B16A16_SFLOAT"),
        (109, "R32G32B32A32_SFLOAT"),
    ];
    for &(raw, name) in PREFERRED {
        if listed.iter().any(|item| *item == i64::from(raw)) {
            return (raw, name);
        }
    }
    for item in listed {
        let raw = *item as i32;
        // Skip depth/stencil formats (D16_UNORM .. D32_SFLOAT_S8_UINT).
        if !matches!(raw, 124 | 125 | 126 | 127 | 128 | 129 | 130) {
            return (raw, "listed");
        }
    }
    (43, "R8G8B8A8_SRGB")
}

#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use anyhow::{bail, Context};
    use openxr as xr;

    use super::choose_swapchain_format_raw;
    use crate::clientnet::Shared;
    use crate::curve;
    use crate::devlog;
    use crate::extras;
    use crate::grab::{Hand, Quat, Vec3};
    use crate::layer::Gpu;

    pub(crate) struct XrBoot {
        pub(crate) instance: xr::Instance,
        pub(crate) system: xr::SystemId,
        pub(crate) max_layer_count: u32,
        pub(crate) blend: xr::EnvironmentBlendMode,
        pub(crate) cylinder_ext: bool,
        pub(crate) refresh_ext: bool,
        pub(crate) gpu: Gpu,
        pub(crate) session: xr::Session<xr::Vulkan>,
        pub(crate) frame_wait: xr::FrameWaiter,
        pub(crate) frame_stream: xr::FrameStream<xr::Vulkan>,
        pub(crate) actions: Actions,
        pub(crate) aim_space: [xr::Space; 2],
        pub(crate) stage: xr::Space,
    }

    impl XrBoot {
        pub(crate) fn init(shared: &Arc<Shared>) -> anyhow::Result<Self> {
            let loader = prepare_loader();
            devlog::action(format!(
                "OpenXR runtime path {}",
                std::env::var("XR_RUNTIME_JSON").unwrap_or_else(|_| "unset".into())
            ));
            devlog::action(format!("OpenXR loader {}", loader.display()));

            let entry = unsafe { xr::Entry::load_from(&loader, &()) }.map_err(|err| {
                devlog::error(format!("OpenXR loader {}: {err}", loader.display()));
                anyhow::anyhow!("OpenXR loader {}: {err}", loader.display())
            })?;
            let available = entry.enumerate_extensions().context("enumerate extensions")?;
            write_extensions(&available);
            let cylinder_ext = available.khr_composition_layer_cylinder;
            devlog::action(format!(
                "cylinder extension {cylinder_ext} (curve uses the cylinder layer when it is listed, otherwise the {}-column mesh)",
                curve::EYE_MESH_SEGMENTS
            ));
            if !available.khr_vulkan_enable2 {
                bail!("the OpenXR runtime does not list XR_KHR_vulkan_enable2");
            }
            let mut enabled = xr::ExtensionSet::default();
            enabled.khr_vulkan_enable2 = true;
            let valve = extension_present(&available, "XR_VALVE_frame_controller_interaction");
            if valve {
                enabled.other.push(b"XR_VALVE_frame_controller_interaction\0".to_vec());
            }
            let refresh_ext = extension_present(&available, "XR_FB_display_refresh_rate");
            if refresh_ext {
                enabled.fb_display_refresh_rate = true;
            }
            if cylinder_ext {
                enabled.khr_composition_layer_cylinder = true;
            }
            let presence_ext = available.ext_user_presence;
            if presence_ext {
                enabled.ext_user_presence = true;
            }
            devlog::action(format!("refresh-rate extension {refresh_ext}"));
            devlog::action(format!("user-presence extension {presence_ext}"));
            let instance = entry
                .create_instance(
                    &xr::ApplicationInfo {
                        application_name: "FrameDesktop",
                        application_version: 1,
                        engine_name: "FrameDesktop",
                        engine_version: 1,
                        api_version: xr::Version::new(1, 0, 0),
                    },
                    &enabled,
                    &[],
                    &(),
                )
                .map_err(|err| {
                    devlog::error(format!("xrCreateInstance failed: {err}"));
                    anyhow::anyhow!("xrCreateInstance failed: {err}")
                })?;
            let props = instance.properties().context("runtime properties")?;
            devlog::action(format!("runtime {} {}", props.runtime_name, props.runtime_version));
            let system = instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY).map_err(|err| {
                devlog::error(format!("xrGetSystem HEAD_MOUNTED_DISPLAY failed: {err}"));
                anyhow::anyhow!("xrGetSystem HEAD_MOUNTED_DISPLAY failed: {err}")
            })?;
            let mut max_layer_count: u32 = 16;
            if let Ok(sys_props) = instance.system_properties(system) {
                max_layer_count = sys_props.graphics_properties.max_layer_count;
                devlog::action(format!("system max layer count {max_layer_count}"));
            }
            let blend_modes =
                instance.enumerate_environment_blend_modes(system, xr::ViewConfigurationType::PRIMARY_STEREO)?;
            for mode in &blend_modes {
                devlog::action(format!("blend mode {mode:?}"));
            }
            let blend = blend_modes.into_iter().next().context("blend mode")?;
            let _requirements = instance.graphics_requirements::<xr::Vulkan>(system)?;

            let mut gpu = Gpu::new(&instance, system)?;
            let info = gpu.session_info();
            let (session, frame_wait, frame_stream) =
                match unsafe { instance.create_session::<xr::Vulkan>(system, &info) } {
                    Ok(session) => session,
                    Err(err) => {
                        devlog::error(format!("xrCreateSession failed: {err}"));
                        return Err(anyhow::anyhow!("xrCreateSession failed: {err}"));
                    }
                };
            devlog::action("session create");
            if refresh_ext {
                if let Ok(rates) = session.enumerate_display_refresh_rates() {
                    *shared.refresh_rates.lock().unwrap() =
                        rates.iter().map(|rate| (rate * 1000.0).round() as u32).collect();
                    for rate in &rates {
                        devlog::action(format!("display refresh rate {rate}"));
                    }
                    if let Some(rate) = extras::choose_refresh(&rates, f32::MAX) {
                        let result = session.request_display_refresh_rate(rate);
                        let granted = session.get_display_refresh_rate();
                        devlog::action(format!(
                            "display refresh requested {rate} result={} granted={} available={rates:?}",
                            match &result {
                                Ok(()) => "ok".to_string(),
                                Err(err) => err.to_string(),
                            },
                            match granted {
                                Ok(hz) => hz.to_string(),
                                Err(err) => err.to_string(),
                            },
                        ));
                    }
                }
            }
            let formats = session.enumerate_swapchain_formats().context("swapchain formats")?;
            let listed: Vec<i64> = formats.iter().map(|item| *item as i64).collect();
            for item in &listed {
                devlog::action(format!("swapchain enumerated format {item}"));
            }
            let (format, format_name) = choose_swapchain_format(&listed);
            devlog::action(format!("swapchain format {format_name} ({})", format.as_raw()));
            gpu.init_format(format).context("swapchain format pipelines")?;

            let actions = Actions::bind(&instance, valve)?;
            session.attach_action_sets(&[&actions.set]).context("attach actions")?;
            let aim_space = [
                actions.aim[0]
                    .create_space(&session, xr::Path::NULL, xr::Posef::IDENTITY)
                    .context("left aim space")?,
                actions.aim[1]
                    .create_space(&session, xr::Path::NULL, xr::Posef::IDENTITY)
                    .context("right aim space")?,
            ];
            let stage_ty = {
                let spaces = session.enumerate_reference_spaces().context("reference spaces")?;
                if spaces.contains(&xr::ReferenceSpaceType::STAGE) {
                    xr::ReferenceSpaceType::STAGE
                } else {
                    xr::ReferenceSpaceType::LOCAL
                }
            };
            let stage = session
                .create_reference_space(stage_ty, xr::Posef::IDENTITY)
                .context("stage space")?;
            devlog::action(format!("reference space {stage_ty:?}"));

            Ok(Self {
                instance,
                system,
                max_layer_count,
                blend,
                cylinder_ext,
                refresh_ext,
                gpu,
                session,
                frame_wait,
                frame_stream,
                actions,
                aim_space,
                stage,
            })
        }
    }

    pub(crate) struct Actions {
        pub(crate) set: xr::ActionSet,
        pub(crate) aim: [xr::Action<xr::Posef>; 2],
        grip: [xr::Action<bool>; 2],
        trigger: [xr::Action<bool>; 2],
        stick: [xr::Action<xr::Vector2f>; 2],
        stick_click: [xr::Action<bool>; 2],
        haptic: [xr::Action<xr::Haptic>; 2],
        hand_path: [xr::Path; 2],
        a: xr::Action<bool>,
        b: xr::Action<bool>,
        view: xr::Action<bool>,
        menu: xr::Action<bool>,
        y: xr::Action<bool>,
    }

    impl Actions {
        pub(crate) fn bind(instance: &xr::Instance, valve: bool) -> anyhow::Result<Self> {
            let set = instance
                .create_action_set("framedesktop", "Frame Desktop", 0)
                .context("action set")?;
            let aim = [
                set.create_action::<xr::Posef>("aim_l", "Left aim", &[]).context("aim")?,
                set.create_action::<xr::Posef>("aim_r", "Right aim", &[]).context("aim")?,
            ];
            let grip = [
                set.create_action::<bool>("grip_l", "Left grip", &[]).context("grip")?,
                set.create_action::<bool>("grip_r", "Right grip", &[]).context("grip")?,
            ];
            let trigger = [
                set.create_action::<bool>("trigger_l", "Left trigger", &[]).context("trigger")?,
                set.create_action::<bool>("trigger_r", "Right trigger", &[]).context("trigger")?,
            ];
            let stick = [
                set.create_action::<xr::Vector2f>("stick_l", "Left stick", &[]).context("stick")?,
                set.create_action::<xr::Vector2f>("stick_r", "Right stick", &[]).context("stick")?,
            ];
            let stick_click = [
                set.create_action::<bool>("stickclick_l", "Left stick click", &[])
                    .context("stick click")?,
                set.create_action::<bool>("stickclick_r", "Right stick click", &[])
                    .context("stick click")?,
            ];
            let haptic = [
                set.create_action::<xr::Haptic>("haptic_l", "Left haptic", &[]).context("haptic")?,
                set.create_action::<xr::Haptic>("haptic_r", "Right haptic", &[]).context("haptic")?,
            ];
            let a = set.create_action::<bool>("a", "A", &[]).context("a")?;
            let b = set.create_action::<bool>("b", "B", &[]).context("b")?;
            let view = set.create_action::<bool>("view", "View", &[]).context("view")?;
            let menu = set.create_action::<bool>("menu", "Menu", &[]).context("menu")?;
            let y = set.create_action::<bool>("y", "Y", &[]).context("y")?;
            let hand_path = [
                instance.string_to_path("/user/hand/left").unwrap_or(xr::Path::NULL),
                instance.string_to_path("/user/hand/right").unwrap_or(xr::Path::NULL),
            ];
            if valve {
                // The intended interaction profile only (Item C): suggesting a
                // second profile produced unsupported-binding noise before.
                let mut bound = Vec::new();
                bind_path(instance, &mut bound, &aim[0], "/user/hand/left/input/aim/pose");
                bind_path(instance, &mut bound, &aim[1], "/user/hand/right/input/aim/pose");
                bind_path(instance, &mut bound, &grip[0], "/user/hand/left/input/squeeze/click");
                bind_path(instance, &mut bound, &grip[1], "/user/hand/right/input/squeeze/click");
                bind_path(instance, &mut bound, &trigger[0], "/user/hand/left/input/trigger/click");
                bind_path(instance, &mut bound, &trigger[1], "/user/hand/right/input/trigger/click");
                bind_path(instance, &mut bound, &stick[0], "/user/hand/left/input/thumbstick");
                bind_path(instance, &mut bound, &stick[1], "/user/hand/right/input/thumbstick");
                bind_path(instance, &mut bound, &stick_click[0], "/user/hand/left/input/thumbstick/click");
                bind_path(instance, &mut bound, &stick_click[1], "/user/hand/right/input/thumbstick/click");
                bind_path(instance, &mut bound, &haptic[0], "/user/hand/left/output/haptic");
                bind_path(instance, &mut bound, &haptic[1], "/user/hand/right/output/haptic");
                bind_path(instance, &mut bound, &a, "/user/hand/right/input/a/click");
                bind_path(instance, &mut bound, &b, "/user/hand/right/input/b/click");
                bind_path(instance, &mut bound, &view, "/user/hand/left/input/view/click");
                bind_path(instance, &mut bound, &menu, "/user/hand/right/input/menu/click");
                bind_path(instance, &mut bound, &y, "/user/hand/right/input/y/click");
                suggest(instance, "/interaction_profiles/valve/frame_controller_valve", &bound);
            } else {
                // Only the Frame controller profile is suggested (Item C); the
                // runtime provides it whenever the controller extension is listed.
                devlog::action("frame controller profile not listed, no bindings suggested");
            }
            Ok(Self { set, aim, grip, trigger, stick, stick_click, haptic, hand_path, a, b, view, menu, y })
        }

        /// Short haptic tick for hover/selection feedback (Doherty-style immediacy).
        pub(crate) fn tick(&self, session: &xr::Session<xr::Vulkan>, hand: usize) {
            let haptic = xr::HapticVibration::new()
                .amplitude(0.5)
                .duration(xr::Duration::from_nanos(20_000_000));
            let _ = self.haptic[hand].apply_feedback(session, self.hand_path[hand], &haptic);
        }

        pub(crate) fn read(
            &self,
            session: &xr::Session<xr::Vulkan>,
            stage: &xr::Space,
            aim_space: &[xr::Space; 2],
            time: xr::Time,
            hand: usize,
        ) -> anyhow::Result<Hand> {
            let located = aim_space[hand].locate(stage, time);
            let Ok(located) = located else {
                return Ok(Hand::idle());
            };
            let flags = located.location_flags;
            let pose = located.pose;
            let orientation = Quat {
                x: pose.orientation.x,
                y: pose.orientation.y,
                z: pose.orientation.z,
                w: pose.orientation.w,
            };
            let stick = self.stick[hand]
                .state(session, xr::Path::NULL)
                .map(|state| if state.is_active { state.current_state } else { xr::Vector2f { x: 0.0, y: 0.0 } })
                .unwrap_or(xr::Vector2f { x: 0.0, y: 0.0 });
            let down = |action: &xr::Action<bool>| {
                action
                    .state(session, xr::Path::NULL)
                    .map(|state| state.is_active && state.current_state)
                    .unwrap_or(false)
            };
            Ok(Hand {
                active: flags.contains(xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID),
                origin: Vec3::new(pose.position.x, pose.position.y, pose.position.z),
                dir: orientation.rotate(Vec3::new(0.0, 0.0, -1.0)),
                orientation,
                grip: down(&self.grip[hand]),
                trigger: down(&self.trigger[hand]),
                stick_x: stick.x,
                stick_y: stick.y,
                stick_click: down(&self.stick_click[hand]),
                a: if hand == 1 { down(&self.a) } else { false },
                b: if hand == 1 { down(&self.b) } else { false },
                view: if hand == 0 { down(&self.view) } else { false },
                menu: if hand == 1 { down(&self.menu) } else { false },
                y: if hand == 1 { down(&self.y) } else { false },
            })
        }
    }

    fn bind_path<'a, T: xr::ActionTy>(
        instance: &xr::Instance,
        out: &mut Vec<xr::Binding<'a>>,
        action: &'a xr::Action<T>,
        path: &str,
    ) {
        if let Ok(xr_path) = instance.string_to_path(path) {
            out.push(xr::Binding::new(action, xr_path));
        } else {
            devlog::error(format!("bindings missing path {path}"));
        }
    }

    fn suggest(instance: &xr::Instance, profile: &str, bound: &[xr::Binding<'_>]) {
        let Ok(profile_path) = instance.string_to_path(profile) else {
            devlog::error(format!("bindings missing profile {profile}"));
            return;
        };
        if let Err(err) = instance.suggest_interaction_profile_bindings(profile_path, bound) {
            devlog::error(format!("bindings unsupported {profile}: {err}"));
        } else {
            devlog::action(format!("bindings suggested {profile}"));
        }
    }

    fn choose_swapchain_format(listed: &[i64]) -> (ash::vk::Format, &'static str) {
        let (raw, name) = choose_swapchain_format_raw(listed);
        (ash::vk::Format::from_raw(raw), name)
    }

    fn prepare_loader() -> PathBuf {
        let dir = Path::new("/opt/steamvr/bin/linuxarm64");
        let old = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        if !old.split(':').any(|part| part == dir) {
            let joined = if old.is_empty() {
                dir.display().to_string()
            } else {
                format!("{}:{old}", dir.display())
            };
            std::env::set_var("LD_LIBRARY_PATH", joined);
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
        if std::env::var_os("XR_RUNTIME_JSON").is_none() {
            let path = Path::new(&home).join("framedesktop-runtime.json");
            let json = "{\n  \"file_format_version\": \"1.0.0\",\n  \"runtime\": {\n    \"name\": \"SteamVR\",\n    \"library_path\": \"/opt/steamvr/bin/linuxarm64/vrclient.so\"\n  }\n}\n";
            if std::fs::write(&path, json).is_ok() {
                std::env::set_var("XR_RUNTIME_JSON", &path);
            }
        }
        let candidates = [
            dir.join("libopenxr_loader.so.1"),
            dir.join("libopenxr_loader.so"),
            Path::new(&home).join("framedesktop-lib/libopenxr_loader.so.1"),
        ];
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .unwrap_or_else(|| dir.join("libopenxr_loader.so.1"))
    }

    /// Lists the runtime's extensions in the dev log, and in a `dev` build also
    /// in `~/framedesktop-extensions.txt`.
    fn write_extensions(set: &xr::ExtensionSet) {
        let mut text = String::new();
        for name in set.names() {
            let end = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
            let line = String::from_utf8_lossy(&name[..end]);
            devlog::action(format!("extension {line}"));
            text.push_str(&line);
            text.push('\n');
        }
        text.push_str(&format!("cylinder={}\n", set.khr_composition_layer_cylinder));
        #[cfg(feature = "dev")]
        {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
            let path = Path::new(&home).join("framedesktop-extensions.txt");
            match std::fs::write(&path, &text) {
                Ok(()) => eprintln!("wrote {}", path.display()),
                Err(err) => eprintln!("could not write {}: {err}", path.display()),
            }
        }
    }

    fn extension_present(set: &xr::ExtensionSet, want: &str) -> bool {
        set.names().iter().any(|name| {
            let end = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
            &name[..end] == want.as_bytes()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapchain_format_prefers_srgb_and_skips_depth_formats() {
        assert_eq!(choose_swapchain_format_raw(&[37, 50, 43]), (43, "R8G8B8A8_SRGB"));
        assert_eq!(choose_swapchain_format_raw(&[37, 50]), (50, "B8G8R8A8_SRGB"));
        assert_eq!(choose_swapchain_format_raw(&[124, 126, 129, 77]), (77, "listed"));
        assert_eq!(choose_swapchain_format_raw(&[124, 130]), (43, "R8G8B8A8_SRGB"));
        assert_eq!(choose_swapchain_format_raw(&[]), (43, "R8G8B8A8_SRGB"));
    }
}
