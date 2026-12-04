//! Material 3 tokens for the desktop window: the baseline dark and light
//! color roles, the type scale steps in use, the 4 dp grid, the shape scale,
//! state layer opacities, and the 48 dp target. Sizes are dp at 96 dpi;
//! `super::px` scales them for the monitor.

use std::sync::atomic::Ordering;

use super::rgb;

/// Material 3 baseline color scheme roles as Windows COLORREF (`0x00BBGGRR`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    pub(crate) surface: u32,
    pub(crate) surface_container: u32,
    pub(crate) surface_container_high: u32,
    pub(crate) surface_container_highest: u32,
    pub(crate) on_surface: u32,
    pub(crate) on_surface_variant: u32,
    pub(crate) primary: u32,
    pub(crate) on_primary: u32,
    pub(crate) primary_container: u32,
    pub(crate) on_primary_container: u32,
    pub(crate) secondary: u32,
    pub(crate) secondary_container: u32,
    pub(crate) on_secondary_container: u32,
    pub(crate) outline: u32,
    pub(crate) outline_variant: u32,
    /// Extended roles for the connection chip. M3 has no success or warning role.
    pub(crate) success: u32,
    pub(crate) on_success: u32,
    pub(crate) warning: u32,
    pub(crate) on_warning: u32,
    pub(crate) error: u32,
}

pub(crate) const DARK: Palette = Palette {
    surface: rgb(0x14, 0x12, 0x18),
    surface_container: rgb(0x21, 0x1F, 0x26),
    surface_container_high: rgb(0x2B, 0x29, 0x30),
    surface_container_highest: rgb(0x36, 0x34, 0x3B),
    on_surface: rgb(0xE6, 0xE0, 0xE9),
    on_surface_variant: rgb(0xCA, 0xC4, 0xD0),
    primary: rgb(0xD0, 0xBC, 0xFF),
    on_primary: rgb(0x38, 0x1E, 0x72),
    primary_container: rgb(0x4F, 0x37, 0x8B),
    on_primary_container: rgb(0xEA, 0xDD, 0xFF),
    secondary: rgb(0xCC, 0xC2, 0xDC),
    secondary_container: rgb(0x4A, 0x44, 0x58),
    on_secondary_container: rgb(0xE8, 0xDE, 0xF8),
    outline: rgb(0x93, 0x8F, 0x99),
    outline_variant: rgb(0x49, 0x45, 0x4F),
    success: rgb(0x6D, 0xD5, 0x8C),
    on_success: rgb(0x00, 0x39, 0x1C),
    warning: rgb(0xFF, 0xB9, 0x5C),
    on_warning: rgb(0x45, 0x2B, 0x00),
    error: rgb(0xF2, 0xB8, 0xB5),
};

pub(crate) const LIGHT: Palette = Palette {
    surface: rgb(0xFE, 0xF7, 0xFF),
    surface_container: rgb(0xF3, 0xED, 0xF7),
    surface_container_high: rgb(0xEC, 0xE6, 0xF0),
    surface_container_highest: rgb(0xE6, 0xE0, 0xE9),
    on_surface: rgb(0x1D, 0x1B, 0x20),
    on_surface_variant: rgb(0x49, 0x45, 0x4F),
    primary: rgb(0x67, 0x50, 0xA4),
    on_primary: rgb(0xFF, 0xFF, 0xFF),
    primary_container: rgb(0xEA, 0xDD, 0xFF),
    on_primary_container: rgb(0x21, 0x00, 0x5D),
    secondary: rgb(0x62, 0x5B, 0x71),
    secondary_container: rgb(0xE8, 0xDE, 0xF8),
    on_secondary_container: rgb(0x1D, 0x19, 0x2B),
    outline: rgb(0x79, 0x74, 0x7E),
    outline_variant: rgb(0xCA, 0xC4, 0xD0),
    success: rgb(0x14, 0x6C, 0x2E),
    on_success: rgb(0xFF, 0xFF, 0xFF),
    warning: rgb(0x8A, 0x4A, 0x00),
    on_warning: rgb(0xFF, 0xFF, 0xFF),
    error: rgb(0xB3, 0x26, 0x1E),
};

pub(crate) const fn palette(light_mode: bool) -> Palette {
    if light_mode { LIGHT } else { DARK }
}

pub(crate) fn current() -> Palette {
    palette(crate::state::LIGHT_MODE.load(Ordering::Relaxed))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TypeStyle {
    pub(crate) size: i32,
    pub(crate) line: i32,
    pub(crate) weight: i32,
}

pub(crate) const HEADLINE_MEDIUM: TypeStyle = TypeStyle { size: 28, line: 36, weight: 400 };
pub(crate) const TITLE_LARGE: TypeStyle = TypeStyle { size: 22, line: 28, weight: 400 };
pub(crate) const TITLE_SMALL: TypeStyle = TypeStyle { size: 14, line: 20, weight: 500 };
pub(crate) const BODY_MEDIUM: TypeStyle = TypeStyle { size: 14, line: 20, weight: 400 };
pub(crate) const LABEL_MEDIUM: TypeStyle = TypeStyle { size: 12, line: 16, weight: 500 };

pub(crate) const SPACE_1: i32 = 4;
pub(crate) const SPACE_2: i32 = 8;
pub(crate) const SPACE_3: i32 = 12;
pub(crate) const SPACE_4: i32 = 16;
pub(crate) const SHAPE_XS: i32 = 4;
pub(crate) const SHAPE_S: i32 = 8;
pub(crate) const SHAPE_M: i32 = 12;
/// Smallest pointer target. A control may draw smaller inside it.
pub(crate) const TARGET: i32 = 48;
pub(crate) const BUTTON_H: i32 = 40;
pub(crate) const SWITCH_W: i32 = 52;
pub(crate) const SWITCH_H: i32 = 32;
pub(crate) const SLIDER_TRACK: i32 = 4;
pub(crate) const SLIDER_HANDLE: i32 = 16;
pub(crate) const FOCUS_RING: i32 = 3;

pub(crate) const HOVER: f32 = 0.08;
pub(crate) const FOCUS: f32 = 0.10;
pub(crate) const PRESSED: f32 = 0.12;
pub(crate) const DISABLED_CONTENT: f32 = 0.38;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Rest,
    Hover,
    Focus,
    Pressed,
}

impl State {
    /// Pressed wins over focus, focus over hover.
    pub(crate) fn of(hover: bool, focus: bool, pressed: bool) -> State {
        if pressed {
            State::Pressed
        } else if focus {
            State::Focus
        } else if hover {
            State::Hover
        } else {
            State::Rest
        }
    }

    pub(crate) fn opacity(self) -> f32 {
        match self {
            State::Rest => 0.0,
            State::Hover => HOVER,
            State::Focus => FOCUS,
            State::Pressed => PRESSED,
        }
    }
}

/// `over` laid on `base` at `opacity`, both COLORREF.
pub(crate) fn mix(base: u32, over: u32, opacity: f32) -> u32 {
    let t = opacity.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let b = ((base >> shift) & 0xFF) as f32;
        let o = ((over >> shift) & 0xFF) as f32;
        ((b + (o - b) * t).round() as u32) << shift
    };
    channel(0) | channel(8) | channel(16)
}

/// Container color with the state layer of its content color on top.
pub(crate) fn state_layer(container: u32, content: u32, state: State) -> u32 {
    mix(container, content, state.opacity())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: u32) -> f32 {
        let linear = |shift: u32| {
            let c = ((color >> shift) & 0xFF) as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(0) + 0.7152 * linear(8) + 0.0722 * linear(16)
    }

    fn contrast(a: u32, b: u32) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_roles_read_on_their_containers() {
        for (name, p) in [("dark", DARK), ("light", LIGHT)] {
            let pairs = [
                (p.on_surface, p.surface),
                (p.on_surface, p.surface_container_high),
                (p.on_surface, p.outline_variant),
                (p.on_surface_variant, p.surface_container),
                (p.on_primary, p.primary),
                (p.on_primary_container, p.primary_container),
                (p.on_secondary_container, p.secondary_container),
                (p.on_success, p.success),
                (p.on_warning, p.warning),
                (p.error, p.surface_container),
            ];
            for (text, fill) in pairs {
                assert!(
                    contrast(text, fill) >= 4.5,
                    "{name}: {text:06x} on {fill:06x} is {}",
                    contrast(text, fill)
                );
            }
            let pressed = state_layer(p.surface_container_high, p.on_surface, State::Pressed);
            assert!(contrast(p.on_surface, pressed) >= 4.5, "{name} pressed contrast");
        }
    }

    #[test]
    fn surfaces_step_in_tone() {
        let dark = [
            DARK.surface,
            DARK.surface_container,
            DARK.surface_container_high,
            DARK.surface_container_highest,
        ];
        assert!(dark.windows(2).all(|pair| luminance(pair[0]) < luminance(pair[1])));

        let light = [
            LIGHT.surface,
            LIGHT.surface_container,
            LIGHT.surface_container_high,
            LIGHT.surface_container_highest,
        ];
        assert!(light.windows(2).all(|pair| luminance(pair[0]) > luminance(pair[1])));
    }

    #[test]
    fn sizes_sit_on_the_4dp_grid() {
        let sizes = [
            SPACE_1, SPACE_2, SPACE_3, SPACE_4, SHAPE_XS, SHAPE_S, SHAPE_M, TARGET, BUTTON_H, SWITCH_W,
            SWITCH_H, SLIDER_TRACK, SLIDER_HANDLE,
        ];
        assert!(sizes.iter().all(|size| size % 4 == 0), "{sizes:?}");
        for style in [HEADLINE_MEDIUM, TITLE_LARGE, TITLE_SMALL, BODY_MEDIUM, LABEL_MEDIUM] {
            assert_eq!(style.line % 4, 0, "{style:?}");
        }
        assert!(BUTTON_H <= TARGET && SWITCH_H <= TARGET);
    }

    #[test]
    fn state_layers_follow_the_spec_order() {
        assert_eq!(State::of(true, true, true), State::Pressed);
        assert_eq!(State::of(true, true, false), State::Focus);
        assert_eq!(State::of(true, false, false), State::Hover);
        assert_eq!(State::of(false, false, false), State::Rest);
        assert!(HOVER < FOCUS && FOCUS < PRESSED);
        assert_eq!(state_layer(DARK.surface, DARK.on_surface, State::Rest), DARK.surface);
        assert_eq!(state_layer(LIGHT.surface, LIGHT.on_surface, State::Rest), LIGHT.surface);
        assert_eq!(mix(0, 0xFFFFFF, 1.0), 0xFFFFFF);
        assert_eq!(mix(rgb(0, 0, 0), rgb(200, 100, 50), 0.5), rgb(100, 50, 25));
    }
}
