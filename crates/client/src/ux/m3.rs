//! Material 3 tokens for the headset panel: baseline dark and light color
//! roles, the type scale, the 4 dp grid, the shape scale, the hover state
//! layer, and the minimum target. Sizes are dp. One dp is one millimetre
//! seen from one metre, so a 48 dp target is the same angle at any panel
//! distance; the raster turns dp into texture pixels with [`PX_PER_DP`].

pub type Rgb = [u8; 3];

/// One Material 3 tonal palette (baseline dark or light).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub surface: Rgb,
    pub surface_container_low: Rgb,
    pub surface_container: Rgb,
    pub surface_container_high: Rgb,
    pub surface_container_highest: Rgb,
    pub on_surface: Rgb,
    pub on_surface_variant: Rgb,
    pub primary: Rgb,
    pub on_primary: Rgb,
    pub primary_container: Rgb,
    pub on_primary_container: Rgb,
    pub secondary_container: Rgb,
    pub on_secondary_container: Rgb,
    pub outline: Rgb,
    pub outline_variant: Rgb,
    pub inverse_surface: Rgb,
    pub inverse_on_surface: Rgb,
    pub error: Rgb,
}

pub const DARK: Palette = Palette {
    surface: [0x14, 0x12, 0x18],
    surface_container_low: [0x1D, 0x1B, 0x20],
    surface_container: [0x21, 0x1F, 0x26],
    surface_container_high: [0x2B, 0x29, 0x30],
    surface_container_highest: [0x36, 0x34, 0x3B],
    on_surface: [0xE6, 0xE0, 0xE9],
    on_surface_variant: [0xCA, 0xC4, 0xD0],
    primary: [0xD0, 0xBC, 0xFF],
    on_primary: [0x38, 0x1E, 0x72],
    primary_container: [0x4F, 0x37, 0x8B],
    on_primary_container: [0xEA, 0xDD, 0xFF],
    secondary_container: [0x4A, 0x44, 0x58],
    on_secondary_container: [0xE8, 0xDE, 0xF8],
    outline: [0x93, 0x8F, 0x99],
    outline_variant: [0x49, 0x45, 0x4F],
    inverse_surface: [0xE6, 0xE0, 0xE9],
    inverse_on_surface: [0x32, 0x2F, 0x35],
    error: [0xF2, 0xB8, 0xB5],
};

pub const LIGHT: Palette = Palette {
    surface: [0xFE, 0xF7, 0xFF],
    surface_container_low: [0xF7, 0xF2, 0xFA],
    surface_container: [0xF3, 0xED, 0xF7],
    surface_container_high: [0xEC, 0xE6, 0xF0],
    surface_container_highest: [0xE6, 0xE0, 0xE9],
    on_surface: [0x1D, 0x1B, 0x20],
    on_surface_variant: [0x49, 0x45, 0x4F],
    primary: [0x67, 0x50, 0xA4],
    on_primary: [0xFF, 0xFF, 0xFF],
    primary_container: [0xEA, 0xDD, 0xFF],
    on_primary_container: [0x21, 0x00, 0x5D],
    secondary_container: [0xE8, 0xDE, 0xF8],
    on_secondary_container: [0x1D, 0x19, 0x2B],
    outline: [0x79, 0x74, 0x7E],
    outline_variant: [0xCA, 0xC4, 0xD0],
    inverse_surface: [0x32, 0x2F, 0x35],
    inverse_on_surface: [0xF5, 0xEF, 0xF7],
    error: [0xB3, 0x26, 0x1E],
};

pub const fn palette(light_mode: bool) -> Palette {
    if light_mode { LIGHT } else { DARK }
}

impl Palette {
    pub fn item_colors(self, selected: bool, hovered: bool, rest: Rgb) -> (Rgb, Rgb) {
        self.item_colors_pressed(selected, hovered, false, rest)
    }

    pub fn item_colors_pressed(self, selected: bool, hovered: bool, pressed: bool, rest: Rgb) -> (Rgb, Rgb) {
        let (container, content) = if selected {
            (self.primary_container, self.on_primary_container)
        } else {
            (rest, self.on_surface)
        };
        let layer = match (hovered, pressed) {
            (true, true) => PRESSED,
            (true, false) => HOVER,
            _ => 0.0,
        };
        (mix(container, content, layer), content)
    }
}

pub const SURFACE_CONTAINER: Rgb = DARK.surface_container;
pub const SURFACE_CONTAINER_HIGH: Rgb = DARK.surface_container_high;
pub const SURFACE_CONTAINER_HIGHEST: Rgb = DARK.surface_container_highest;
pub const ON_SURFACE: Rgb = DARK.on_surface;
pub const PRIMARY: Rgb = DARK.primary;
pub const PRIMARY_CONTAINER: Rgb = DARK.primary_container;
pub const ON_PRIMARY_CONTAINER: Rgb = DARK.on_primary_container;
pub const SECONDARY_CONTAINER: Rgb = DARK.secondary_container;
pub const INVERSE_SURFACE: Rgb = DARK.inverse_surface;
pub const ERROR: Rgb = DARK.error;

/// Texture pixels per dp on every headset surface: about 30 pixels a
/// degree, twice the old sheet. The UI swapchain has no mip chain (the
/// headset runtime allocates one level), so this stays near the display's
/// density rather than far above it.
pub const PX_PER_DP: f32 = 1.75;

/// One type style: em size in sp (dp for text) and weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeStyle {
    pub sp: f32,
    pub medium: bool,
}

pub const DISPLAY_SMALL: TypeStyle = TypeStyle { sp: 36.0, medium: false };
pub const HEADLINE_MEDIUM: TypeStyle = TypeStyle { sp: 28.0, medium: false };
pub const HEADLINE_SMALL: TypeStyle = TypeStyle { sp: 24.0, medium: false };
pub const TITLE_LARGE: TypeStyle = TypeStyle { sp: 22.0, medium: false };
pub const TITLE_MEDIUM: TypeStyle = TypeStyle { sp: 16.0, medium: true };
pub const TITLE_SMALL: TypeStyle = TypeStyle { sp: 14.0, medium: true };
pub const BODY_LARGE: TypeStyle = TypeStyle { sp: 16.0, medium: false };
pub const BODY_MEDIUM: TypeStyle = TypeStyle { sp: 14.0, medium: false };
pub const LABEL_LARGE: TypeStyle = TypeStyle { sp: 14.0, medium: true };
pub const LABEL_MEDIUM: TypeStyle = TypeStyle { sp: 12.0, medium: true };

pub const SPACE: [f32; 6] = [4.0, 8.0, 12.0, 16.0, 24.0, 32.0];

pub const SHAPE_XS: f32 = 4.0;
pub const SHAPE_S: f32 = 8.0;
pub const SHAPE_M: f32 = 12.0;
pub const SHAPE_L: f32 = 16.0;
pub const SHAPE_XL: f32 = 28.0;

/// Opacity of the content color laid over a container under the ray.
pub const HOVER: f32 = 0.08;
/// Same, while the trigger is held on it.
pub const PRESSED: f32 = 0.12;

/// Degrees covered by one dp.
pub const DP_DEG: f32 = 0.0573;
pub const MIN_TARGET_DP: f32 = 48.0;
/// Smallest ray target, degrees.
pub const MIN_TARGET_DEG: f32 = MIN_TARGET_DP * DP_DEG;

pub fn mix(base: Rgb, over: Rgb, opacity: f32) -> Rgb {
    let t = opacity.clamp(0.0, 1.0);
    let channel = |i: usize| (base[i] as f32 + (over[i] as f32 - base[i] as f32) * t).round() as u8;
    [channel(0), channel(1), channel(2)]
}

pub const fn opaque(color: Rgb) -> [u8; 4] {
    [color[0], color[1], color[2], 255]
}

/// Container and content for a list row or bar item. Selected is the
/// stick focus; hovered is the ray. The ray adds its layer on top.
pub fn item_colors(selected: bool, hovered: bool, rest: Rgb) -> (Rgb, Rgb) {
    item_colors_pressed(selected, hovered, false, rest)
}

/// `item_colors` with the pressed layer, which only shows under the ray.
pub fn item_colors_pressed(selected: bool, hovered: bool, pressed: bool, rest: Rgb) -> (Rgb, Rgb) {
    let (container, content) = if selected { (PRIMARY_CONTAINER, ON_PRIMARY_CONTAINER) } else { (rest, ON_SURFACE) };
    let layer = match (hovered, pressed) {
        (true, true) => PRESSED,
        (true, false) => HOVER,
        _ => 0.0,
    };
    (mix(container, content, layer), content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Rgb) -> f32 {
        let linear = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
    }

    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn content_reads_on_every_container_and_state() {
        for (name, p) in [("dark", DARK), ("light", LIGHT)] {
            let pairs = [
                (p.on_surface, p.surface),
                (p.on_surface_variant, p.surface_container),
                (p.on_primary, p.primary),
                (p.on_primary_container, p.primary_container),
                (p.primary, p.primary_container),
                (p.primary, p.surface_container_high),
                (p.error, p.surface),
                (p.on_secondary_container, p.secondary_container),
                (p.inverse_on_surface, p.inverse_surface),
                (p.on_surface_variant, p.surface_container_highest),
                (p.primary, p.surface_container_low),
            ];
            for (text, fill) in pairs {
                assert!(contrast(text, fill) >= 4.5, "{name}: {text:?} on {fill:?} {}", contrast(text, fill));
            }
            for selected in [false, true] {
                for hovered in [false, true] {
                    for pressed in [false, true] {
                        let (fill, text) = p.item_colors_pressed(selected, hovered, pressed, p.surface_container);
                        assert!(
                            contrast(text, fill) >= 4.5,
                            "{name} selected {selected} hovered {hovered} pressed {pressed}"
                        );
                    }
                }
            }
        }
        // Surface tone steps rise in dark mode and fall in light mode.
        assert!(luminance(DARK.surface) < luminance(DARK.surface_container_low));
        assert!(luminance(DARK.surface_container_low) < luminance(DARK.surface_container));
        assert!(luminance(DARK.surface_container) < luminance(DARK.surface_container_high));
        assert!(luminance(DARK.surface_container_high) < luminance(DARK.surface_container_highest));
        assert!(luminance(LIGHT.surface) > luminance(LIGHT.surface_container_low));
        assert!(luminance(LIGHT.surface_container_low) > luminance(LIGHT.surface_container));
        assert!(luminance(LIGHT.surface_container) > luminance(LIGHT.surface_container_high));
        assert!(luminance(LIGHT.surface_container_high) > luminance(LIGHT.surface_container_highest));
    }

    #[test]
    fn hover_and_selection_are_told_apart() {
        let rest = item_colors(false, false, SURFACE_CONTAINER).0;
        let hover = item_colors(false, true, SURFACE_CONTAINER).0;
        let selected = item_colors(true, false, SURFACE_CONTAINER).0;
        let both = item_colors(true, true, SURFACE_CONTAINER).0;
        let all = [rest, hover, selected, both];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(rest, SURFACE_CONTAINER);
        assert_eq!(selected, PRIMARY_CONTAINER);
    }

    #[test]
    fn pressed_is_a_stronger_layer_that_needs_the_ray() {
        for selected in [false, true] {
            let hover = item_colors_pressed(selected, true, false, SURFACE_CONTAINER);
            let pressed = item_colors_pressed(selected, true, true, SURFACE_CONTAINER);
            assert_ne!(hover.0, pressed.0);
            assert!(contrast(pressed.1, pressed.0) >= 4.5, "selected {selected}");
            assert_eq!(
                item_colors_pressed(selected, false, true, SURFACE_CONTAINER),
                item_colors(selected, false, SURFACE_CONTAINER)
            );
        }
        assert_eq!(item_colors_pressed(false, true, true, SURFACE_CONTAINER).0, mix(SURFACE_CONTAINER, ON_SURFACE, PRESSED));
    }

    #[test]
    fn grid_shapes_and_target_are_consistent() {
        assert!(SPACE.iter().all(|step| step % 4.0 == 0.0));
        assert!(SPACE.windows(2).all(|pair| pair[0] < pair[1]));
        assert!([SHAPE_XS, SHAPE_S, SHAPE_M, SHAPE_L, SHAPE_XL].iter().all(|r| r % 4.0 == 0.0));
        assert!(LABEL_MEDIUM.sp < LABEL_LARGE.sp && BODY_LARGE.sp < TITLE_LARGE.sp && TITLE_LARGE.sp < HEADLINE_SMALL.sp);
        let px_per_deg = PX_PER_DP / DP_DEG;
        assert!((28.0..=34.0).contains(&px_per_deg), "{px_per_deg} px/deg");
        let mm_at_one_metre = (0.001f32).atan().to_degrees();
        assert!((DP_DEG - mm_at_one_metre).abs() < 1e-3);
        assert!((2.7..2.8).contains(&MIN_TARGET_DEG), "{MIN_TARGET_DEG}");
    }
}
