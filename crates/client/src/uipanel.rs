//! Raster for the in-headset UI texture. Each surface owns a region of
//! the texture (`ux::atlas`) and has its own renderer under `ux`. Empty
//! pixels stay transparent so the compositor shows the rounded shapes,
//! and they carry the surface colour so filtering does not darken edges.

use crate::settings::ClientSettings;
use crate::streamstats::Strip;
use crate::ui::UiModel;
use crate::ux::atlas::{self, UI_H, UI_W};
use crate::ux::canvas::Canvas;
use crate::ux::m3;
use crate::ux::paint::{Painter, Region};
use crate::ux::{chrome, keyboard, picker, sheet, statsstrip};

pub use crate::ux::chrome::ToolIcons;
pub use crate::ux::keyboard::KeyboardView;
pub use crate::ux::picker::{PickerView, PICKER_AUTO_JOIN};

/// One rectangle inside the UI texture, in pixels. `y` grows down.
pub type TexRect = Region;

pub fn sheet_tex_rect() -> TexRect {
    atlas::sheet()
}

pub fn icon_tex_rect() -> TexRect {
    atlas::tools()
}

pub fn bar_tex_rect() -> TexRect {
    atlas::bar()
}

pub fn picker_tex_rect() -> TexRect {
    atlas::picker()
}

pub fn keyboard_tex_rect() -> TexRect {
    atlas::keyboard()
}

pub fn stats_tex_rect() -> TexRect {
    atlas::stats()
}

/// Everything the UI texture shows outside the picker.
#[derive(Clone, Copy, Debug)]
pub struct UiFrame<'a> {
    pub model: &'a UiModel,
    pub settings: &'a ClientSettings,
    /// Numbers for the strip under the screen. Drawn only while `show_stats` is on.
    pub strip: &'a Strip,
    /// The keyboard under the screen, when open. It replaces the sheet.
    pub keyboard: Option<KeyboardView>,
    pub vr_label: &'a str,
    pub tools: ToolIcons,
    pub bar_alpha: f32,
    pub icon_alpha: f32,
}

/// Fades below this are not drawn; the layers are not submitted either.
const VISIBLE: f32 = 0.02;

fn quantize(alpha: f32) -> u8 {
    (alpha.clamp(0.0, 1.0) * 64.0).round() as u8
}

impl UiFrame<'_> {
    /// Changes exactly when the rendered texture would.
    pub fn stamp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{:?}", self.model).hash(&mut h);
        (self.settings.preset, self.settings.show_stats, self.settings.light_mode, self.settings.theme).hash(&mut h);
        if self.settings.show_stats {
            self.strip.text().hash(&mut h);
        }
        (self.keyboard, self.vr_label, self.tools).hash(&mut h);
        (quantize(self.bar_alpha), quantize(self.icon_alpha)).hash(&mut h);
        h.finish()
    }
}

fn blank(pal: m3::Palette) -> Vec<u8> {
    let mut px = vec![0u8; UI_W as usize * UI_H as usize * 4];
    Canvas::new(&mut px, UI_W as usize, UI_H as usize).clear(pal.surface, 0);
    px
}

fn fade(canvas: &mut Canvas, region: Region, alpha: f32) {
    canvas.fade(region.x, region.y, region.w, region.h, alpha);
}

/// Render the full UI texture.
pub fn render(frame: &UiFrame) -> Vec<u8> {
    let pal = m3::palette(frame.settings.light_mode || frame.model.light_mode);
    let mut px = blank(pal);
    let mut canvas = Canvas::new(&mut px, UI_W as usize, UI_H as usize);
    let scale = m3::PX_PER_DP;
    if frame.keyboard.is_none() {
        if frame.icon_alpha > VISIBLE {
            chrome::render_tools(&mut Painter::with_palette(&mut canvas, atlas::tools(), scale, pal), frame.tools);
            fade(&mut canvas, atlas::tools(), frame.icon_alpha);
            if frame.icon_alpha < 0.98 {
                chrome::render_tools_hint(&mut Painter::with_palette(&mut canvas, atlas::tools(), scale, pal), 1.0 - frame.icon_alpha);
            }
        } else {
            chrome::render_tools_hint(&mut Painter::with_palette(&mut canvas, atlas::tools(), scale, pal), 1.0);
        }
    }
    if let Some(view) = &frame.keyboard {
        keyboard::render(&mut Painter::with_palette(&mut canvas, atlas::keyboard(), scale, pal), view);
    } else {
        let mut p = Painter::with_palette(&mut canvas, atlas::sheet(), scale, pal);
        if frame.model.settings_open {
            sheet::render_settings(&mut p, frame.model, frame.settings.show_stats);
        }
    }
    if frame.settings.show_stats {
        statsstrip::render(&mut Painter::with_palette(&mut canvas, atlas::stats(), scale, pal), frame.strip);
    }
    if frame.bar_alpha > VISIBLE {
        chrome::render_bar(&mut Painter::with_palette(&mut canvas, atlas::bar(), scale, pal), frame.model, frame.settings, frame.vr_label);
        fade(&mut canvas, atlas::bar(), frame.bar_alpha);
        if frame.bar_alpha < 0.98 {
            chrome::render_bar_hint(&mut Painter::with_palette(&mut canvas, atlas::bar(), scale, pal), 1.0 - frame.bar_alpha);
        }
    } else {
        chrome::render_bar_hint(&mut Painter::with_palette(&mut canvas, atlas::bar(), scale, pal), 1.0);
    }
    px
}

/// Picker frames redraw when this changes; the spinner turns at 30 steps a second.
pub fn picker_stamp(view: &PickerView) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (view.names, view.selected, view.phase, view.digits, view.hover, view.pressed, view.status, view.light_mode).hash(&mut h);
    let spinning = view.phase != 1 && (view.phase != 0 || view.names.is_empty());
    if spinning {
        ((view.spin * 30.0) as u64).hash(&mut h);
    }
    h.finish()
}

/// PC list, pairing, and rejoin, in the picker region.
pub fn render_picker(view: &PickerView) -> Vec<u8> {
    let pal = m3::palette(view.light_mode);
    let mut px = blank(pal);
    let mut canvas = Canvas::new(&mut px, UI_W as usize, UI_H as usize);
    picker::render(&mut Painter::with_palette(&mut canvas, atlas::picker(), m3::PX_PER_DP, pal), view);
    px
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Hit, LayoutTool, MenuItem, SettingsRow};
    use crate::ux::kblayout::{Target, ROWS};
    use crate::ux::kbstate::KeyboardState;
    use crate::ux::sheet_layout::{self as layout, SEGMENT_SPAN, SHEET_DP_W, TRACK_SPAN};

    const VR: &str = "Launch SteamVR";

    fn resting_strip() -> &'static crate::streamstats::Strip {
        static STRIP: std::sync::OnceLock<crate::streamstats::Strip> = std::sync::OnceLock::new();
        STRIP.get_or_init(crate::streamstats::Strip::default)
    }

    fn frame<'a>(model: &'a UiModel, settings: &'a ClientSettings) -> UiFrame<'a> {
        UiFrame {
            model,
            settings,
            strip: resting_strip(),
            keyboard: None,
            vr_label: VR,
            tools: ToolIcons::default(),
            bar_alpha: 1.0,
            icon_alpha: 1.0,
        }
    }

    fn pixel(image: &[u8], x: i32, y: i32) -> [u8; 3] {
        let o = (y as usize * UI_W as usize + x as usize) * 4;
        [image[o], image[o + 1], image[o + 2]]
    }

    /// Pixel at a dp point of a surface.
    fn at(image: &[u8], region: Region, x: f32, y: f32) -> [u8; 3] {
        pixel(image, region.x + (x * m3::PX_PER_DP) as i32, region.y + (y * m3::PX_PER_DP) as i32)
    }

    fn settings_model() -> UiModel {
        let mut model = UiModel::new();
        model.toggle_menu();
        model.open_settings();
        model
    }

    #[test]
    fn every_key_legend_fits_its_key_in_every_layer() {
        let mut px = vec![0u8; 64 * 64 * 4];
        let mut canvas = Canvas::new(&mut px, 64, 64);
        let p = Painter::new(&mut canvas, Region { x: 0, y: 0, w: 64, h: 64 }, m3::PX_PER_DP);
        let mut fn_on = KeyboardState::default();
        let fn_key = ROWS[4].iter().find(|k| k.label == "Fn").unwrap();
        fn_on.press(fn_key);
        for keys in ROWS {
            for key in keys {
                let room = key.units * crate::ux::kblayout::UNIT_DP - crate::ux::kblayout::KEY_GAP_DP - 10.0;
                for state in [KeyboardState::default(), fn_on] {
                    let text = state.legend(key);
                    let style = if text.chars().count() == 1 { m3::TITLE_LARGE } else { m3::LABEL_LARGE };
                    assert!(p.text_width(style, text) <= room, "{text} in {room} dp");
                }
            }
        }
    }

    #[test]
    fn the_keyboard_replaces_the_sheet_and_hides_the_tools() {
        let model = settings_model();
        let settings = ClientSettings::default();
        let open = UiFrame { keyboard: Some(KeyboardView::default()), ..frame(&model, &settings) };
        let image = render(&open);
        assert_eq!(at(&image, atlas::keyboard(), 4.0, 200.0), m3::SURFACE_CONTAINER, "keyboard card");
        let tools = atlas::tools();
        assert_eq!(image[((tools.y + 20) as usize * UI_W as usize + tools.x as usize + 100) * 4 + 3], 0, "tools hidden");
        assert_ne!(open.stamp(), frame(&model, &settings).stamp());
        let hovered = KeyboardView { hover: [Some(Target::Key { row: 2, col: 5 }), None], ..Default::default() };
        assert_ne!(open.stamp(), UiFrame { keyboard: Some(hovered), ..open }.stamp(), "hover redraws");
    }

    #[test]
    fn labels_tracks_and_values_keep_their_columns() {
        let mut px = vec![0u8; 64 * 64 * 4];
        let mut canvas = Canvas::new(&mut px, 64, 64);
        let p = Painter::new(&mut canvas, Region { x: 0, y: 0, w: 64, h: 64 }, m3::PX_PER_DP);
        let track_x = TRACK_SPAN.0 * SHEET_DP_W;
        for row in SettingsRow::SHEET {
            if !row.is_slider() {
                continue;
            }
            let label_end = layout::CONTENT_X + p.text_width(m3::BODY_LARGE, row.label());
            assert!(label_end + 12.0 <= track_x, "{row:?} label runs into its control");
        }
        let value_room = SHEET_DP_W - layout::CONTENT_X - TRACK_SPAN.1 * SHEET_DP_W - 12.0;
        for value in ["Balanced", "150°", "10.00 m", "-3.00 m", "100%", "H.264", "1.80"] {
            let w = crate::ux::widgets::value_width(&p, m3::LABEL_LARGE, value);
            assert!(w <= value_room, "{value} is {w} dp in {value_room}");
        }
        let segment_w = (SEGMENT_SPAN.1 - SEGMENT_SPAN.0) * SHEET_DP_W / 3.0;
        for mode in crate::gamelook::GameLookMode::ALL {
            let need = p.text_width(m3::LABEL_LARGE, mode.label()) + 26.0 + 12.0 + 16.0;
            assert!(need <= segment_w, "{} needs {need} dp", mode.label());
        }
    }

    #[test]
    fn game_look_row_marks_the_chosen_segment() {
        let mut model = settings_model();
        let settings = ClientSettings::default();
        let band = layout::row_band(SettingsRow::GameLook);
        let x0 = SEGMENT_SPAN.0 * SHEET_DP_W;
        let seg = (SEGMENT_SPAN.1 - SEGMENT_SPAN.0) * SHEET_DP_W / 3.0;
        for (index, value) in [0.0f32, 1.0, 2.0].into_iter().enumerate() {
            model.screen.game_look = value;
            let image = render(&frame(&model, &settings));
            for segment in 0..3 {
                let x = x0 + seg * segment as f32 + 6.0;
                let lit = at(&image, atlas::sheet(), x, band.center() + 12.0) == m3::SECONDARY_CONTAINER;
                assert_eq!(lit, segment == index, "value {value} segment {segment}");
            }
        }
    }

    #[test]
    fn slider_handle_sits_at_the_value() {
        let mut model = settings_model();
        let settings = ClientSettings::default();
        model.screen.sharpen = 0.5;
        let image = render(&frame(&model, &settings));
        let band = layout::row_band(SettingsRow::Sharpen);
        let mid = (TRACK_SPAN.0 + TRACK_SPAN.1) * 0.5 * SHEET_DP_W;
        assert_eq!(at(&image, atlas::sheet(), mid, band.center() - 15.0), m3::PRIMARY, "handle above the track");
        assert_eq!(at(&image, atlas::sheet(), mid - 20.0, band.center()), m3::PRIMARY, "active track");
        assert_eq!(at(&image, atlas::sheet(), mid + 20.0, band.center()), m3::SECONDARY_CONTAINER, "inactive track");
    }

    #[test]
    fn dragging_a_slider_shows_its_value_above_the_handle() {
        let mut model = settings_model();
        let settings = ClientSettings::default();
        model.hovered = Some(Hit::Settings { index: 0, row: SettingsRow::Size, slider_pos: Some(0.5) });
        let resting = render(&frame(&model, &settings));
        model.pressed = true;
        let dragging = render(&frame(&model, &settings));
        let band = layout::row_band(SettingsRow::Size);
        let t = model.screen.normalized_for(SettingsRow::Size).unwrap();
        let hx = TRACK_SPAN.0 * SHEET_DP_W + t * (TRACK_SPAN.1 - TRACK_SPAN.0) * SHEET_DP_W;
        let above = band.center() - 22.0 - 22.0;
        assert_eq!(at(&dragging, atlas::sheet(), hx - 18.0, above), m3::INVERSE_SURFACE);
        assert_ne!(at(&resting, atlas::sheet(), hx - 18.0, above), m3::INVERSE_SURFACE);
    }

    #[test]
    fn tool_icons_draw_rest_hover_pressed_and_active_apart() {
        let settings = ClientSettings::default();
        let model = UiModel::new();
        let fill_at = |image: &[u8], tool: LayoutTool| {
            let index = LayoutTool::ALL.iter().position(|each| *each == tool).unwrap();
            let (x, y) = chrome::indicator_origin(index, crate::ux::atlas::TOOLS_DP.0);
            at(image, atlas::tools(), x + 4.0, y + 16.0)
        };
        let shot = |tools| render(&UiFrame { tools, bar_alpha: 0.0, ..frame(&model, &settings) });
        let rest = chrome::TOOLS_REST;
        let hover = shot(ToolIcons::new(None, Some(LayoutTool::Height), false));
        assert_eq!(fill_at(&hover, LayoutTool::Distance), rest, "resting tool");
        assert_eq!(fill_at(&hover, LayoutTool::Height), m3::item_colors(false, true, rest).0, "hover layer");
        let pressed = shot(ToolIcons::new(None, Some(LayoutTool::Height), true));
        assert_eq!(fill_at(&pressed, LayoutTool::Height), m3::item_colors_pressed(false, true, true, rest).0);
        assert_ne!(fill_at(&pressed, LayoutTool::Height), fill_at(&hover, LayoutTool::Height), "pressed is stronger");
        let held = shot(ToolIcons::new(Some(LayoutTool::Move), Some(LayoutTool::Height), true));
        assert_eq!(fill_at(&held, LayoutTool::Move), m3::PRIMARY_CONTAINER, "held tool is active");
        assert_eq!(fill_at(&held, LayoutTool::Height), rest, "no hover while a tool is held");
    }

    #[test]
    fn hovered_and_selected_rows_are_drawn_differently() {
        let mut model = settings_model();
        let settings = ClientSettings::default();
        let rows = [SettingsRow::Size, SettingsRow::Curve];
        let probe = |image: &[u8], row: SettingsRow| at(image, atlas::sheet(), 20.0, layout::row_band(row).center());
        model.selected = SettingsRow::Size.sheet_index().unwrap();
        let plain = render(&frame(&model, &settings));
        assert_eq!(probe(&plain, rows[0]), m3::PRIMARY_CONTAINER, "selected row");
        assert_eq!(probe(&plain, rows[1]), sheet::ROW_REST, "resting row");
        model.hovered = Some(Hit::Settings { index: 1, row: rows[1], slider_pos: None });
        let hover = render(&frame(&model, &settings));
        assert_eq!(probe(&hover, rows[0]), m3::PRIMARY_CONTAINER, "selection stays");
        assert_eq!(probe(&hover, rows[1]), m3::item_colors(false, true, sheet::ROW_REST).0, "hover layer");
        model.pressed = true;
        let pressed = render(&frame(&model, &settings));
        assert_eq!(probe(&pressed, rows[0]), m3::PRIMARY_CONTAINER, "only the hovered row is pressed");
        assert_eq!(probe(&pressed, rows[1]), m3::item_colors_pressed(false, true, true, sheet::ROW_REST).0);
    }

    #[test]
    fn text_and_edges_are_antialiased() {
        let model = settings_model();
        let settings = ClientSettings::default();
        let image = render(&frame(&model, &settings));
        let sheet = atlas::sheet();
        let band = layout::row_band(SettingsRow::Distance);
        let y0 = sheet.y + (band.top * m3::PX_PER_DP) as i32;
        let y1 = sheet.y + (band.bottom() * m3::PX_PER_DP) as i32;
        let x1 = sheet.x + (TRACK_SPAN.0 * SHEET_DP_W * m3::PX_PER_DP) as i32;
        let mut shades = std::collections::BTreeSet::new();
        for y in y0..y1 {
            for x in sheet.x + 40..x1 {
                shades.insert(pixel(&image, x, y)[0]);
            }
        }
        assert!(shades.len() > 24, "label edges blend: {} shades", shades.len());
        let corner = |x: i32, y: i32| image[(y as usize * UI_W as usize + x as usize) * 4 + 3];
        let edge: Vec<u8> = (0..24).map(|d| corner(sheet.x + d, sheet.y + 14)).collect();
        assert!(edge.iter().any(|a| *a > 0 && *a < 255), "rounded corner coverage {edge:?}");
    }

    #[test]
    fn stamp_follows_what_is_drawn() {
        let mut model = settings_model();
        let settings = ClientSettings::default();
        let a = frame(&model, &settings).stamp();
        assert_eq!(a, frame(&model, &settings).stamp());
        model.screen.distance += 0.1;
        assert_ne!(a, frame(&model, &settings).stamp());
        let model = settings_model();
        let faded = UiFrame { bar_alpha: 0.5, ..frame(&model, &settings) };
        assert_ne!(a, faded.stamp());
    }

    fn view<'a>(names: &'a [String], phase: u8, digits: &'a str, status: &'a str) -> PickerView<'a> {
        PickerView {
            names,
            selected: names.len().saturating_sub(1),
            phase,
            digits,
            hover: [None; 2],
            pressed: [None; 2],
            status,
            spin: 0.3,
            light_mode: false,
        }
    }

    #[test]
    fn light_mode_switches_surface_and_stamp() {
        let mut model = settings_model();
        let dark = ClientSettings::default();
        let light = ClientSettings { light_mode: true, ..dark };
        model.light_mode = false;
        let dark_img = render(&frame(&model, &dark));
        model.light_mode = true;
        let light_img = render(&frame(&model, &light));
        assert_ne!(frame(&model, &dark).stamp(), frame(&model, &light).stamp());
        assert_eq!(at(&dark_img, atlas::sheet(), SHEET_DP_W * 0.5, 10.0), m3::DARK.surface);
        assert_eq!(at(&light_img, atlas::sheet(), SHEET_DP_W * 0.5, 10.0), m3::LIGHT.surface);
        assert_eq!(at(&light_img, atlas::bar(), 240.0, 4.0), m3::LIGHT.surface_container_high);
    }

    #[test]
    fn picker_failures_use_the_error_role() {
        assert!(picker::status_is_error("Code was not accepted"));
        assert!(picker::status_is_error("Could not store the secret: denied"));
        for calm in ["Select a PC", "Waiting for a PC", "Enter the code on the PC", "Connecting"] {
            assert!(!picker::status_is_error(calm), "{calm}");
        }
        let names = vec!["PC".to_string()];
        let image = render_picker(&view(&names, 1, "", "Code was not accepted"));
        let region = atlas::picker();
        let y0 = region.y + (136.0 * m3::PX_PER_DP) as i32;
        let y1 = region.y + (148.0 * m3::PX_PER_DP) as i32;
        let lit = (y0..y1).any(|y| (region.x..region.x + region.w).any(|x| pixel(&image, x, y) == m3::ERROR));
        assert!(lit, "error text not drawn in the error color");
    }

    #[test]
    fn pairing_code_outlines_only_the_digit_being_chosen() {
        let names = vec!["PC".to_string()];
        let image = render_picker(&view(&names, 1, "12", "Enter the code on the PC"));
        let w = crate::ux::atlas::PICKER_DP.0;
        let ring = |index: usize| at(&image, atlas::picker(), picker::code_cell_x(index, w) + 20.0, picker::CELLS_TOP + 0.6);
        assert_eq!(ring(2), m3::PRIMARY);
        for index in [0, 1, 3, 4, 5] {
            assert_ne!(ring(index), m3::PRIMARY, "cell {index}");
        }
        let last = picker::code_cell_x(picker::CODE_DIGITS - 1, w) + picker::CELL_DP.0;
        assert!(picker::code_cell_x(0, w) >= 24.0 && last <= w - 24.0, "cells leave the card");
    }

    #[test]
    fn pairing_numpad_renders_keys_and_hover_outline() {
        let names = vec!["PC".to_string()];
        let hovered = picker::PickerTarget::Pad(picker::PadKey::Digit(5));
        let rest_view = view(&names, 1, "12", "Enter the code on the PC");
        let hover_view = PickerView { hover: [None, Some(hovered)], ..view(&names, 1, "12", "Enter the code on the PC") };
        assert_ne!(picker_stamp(&rest_view), picker_stamp(&hover_view));
        let image = render_picker(&hover_view);
        let w = crate::ux::atlas::PICKER_DP.0;
        // Key 5 (row 1, col 1) is outlined in primary when hovered.
        let (kx, ky, kw, _) = picker::pad_key_rect(1, 1, w);
        assert_eq!(at(&image, atlas::picker(), kx + kw * 0.5, ky + 0.6), m3::PRIMARY);
        // Key 1 (row 0, col 0) is not hovered so has no primary border.
        let (k1x, k1y, k1w, _) = picker::pad_key_rect(0, 0, w);
        assert_ne!(at(&image, atlas::picker(), k1x + k1w * 0.5, k1y + 0.6), m3::PRIMARY);
    }

    #[test]
    fn picker_rows_fit_the_card_and_the_selected_pc_is_on_screen() {
        let names: Vec<String> = (0..5).map(|i| format!("PC {i}")).collect();
        let bottom = picker::LIST_TOP + picker::PICKER_ROWS as f32 * picker::ROW_DP + 44.0;
        assert!(bottom <= picker::COMPACT_CARD_H - 8.0, "rows and hint run past the card");
        let image = render_picker(&view(&names, 0, "", "Select a PC"));
        let last_row = picker::LIST_TOP + 2.0 * picker::ROW_DP + picker::ROW_DP * 0.5;
        assert_eq!(at(&image, atlas::picker(), 34.0, last_row), m3::PRIMARY_CONTAINER);
        assert_eq!(picker::first_visible(5, 4), 2);
    }

    #[test]
    fn render_produces_the_full_texture_with_the_bar() {
        let model = UiModel::new();
        let settings = ClientSettings::default();
        let image = render(&frame(&model, &settings));
        assert_eq!(image.len(), (UI_W * UI_H * 4) as usize);
        assert_eq!(at(&image, atlas::bar(), 240.0, 4.0), m3::SURFACE_CONTAINER_HIGH);
        let hidden = render(&UiFrame { bar_alpha: 0.0, icon_alpha: 0.0, ..frame(&model, &settings) });
        let bar = atlas::bar();
        let tools = atlas::tools();
        // Outer bar region stays transparent at rest, while the centered
        // reveal handle pill renders softly translucent for both top and bottom.
        assert_eq!(hidden[((bar.y + 10) as usize * UI_W as usize + bar.x as usize + 200) * 4 + 3], 0);
        let bar_hint_a = hidden[((bar.y as f32 + 18.0 * m3::PX_PER_DP) as usize * UI_W as usize + (bar.x as f32 + 240.0 * m3::PX_PER_DP) as usize) * 4 + 3];
        assert!(bar_hint_a > 40 && bar_hint_a < 190, "subtle translucent bar hint alpha={bar_hint_a}");
        let tools_hint_a = hidden[((tools.y as f32 + (atlas::TOOLS_DP.1 - 18.0) * m3::PX_PER_DP) as usize * UI_W as usize + (tools.x as f32 + 220.0 * m3::PX_PER_DP) as usize) * 4 + 3];
        assert!(tools_hint_a > 40 && tools_hint_a < 190, "subtle translucent tools hint alpha={tools_hint_a}");
        let _ = MenuItem::ALL;
    }

    /// Writes the panel textures as PNGs into `target/ui-snapshots` for review.
    /// `cargo test -p framedesktop-client -- --ignored dump_panel_pngs`
    #[test]
    #[ignore]
    fn dump_panel_pngs() {
        let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-snapshots");
        std::fs::create_dir_all(&out).unwrap();
        let settings = ClientSettings::default();
        let crop = |image: &[u8], regions: &[Region]| -> (usize, usize, Vec<u8>) {
            let w = regions.iter().map(|r| r.w).max().unwrap() as usize;
            let h: usize = regions.iter().map(|r| r.h as usize + 24).sum::<usize>() - 24;
            let mut px = vec![0u8; w * h * 4];
            let mut y = 0usize;
            for region in regions {
                for row in 0..region.h as usize {
                    let src = ((region.y as usize + row) * UI_W as usize + region.x as usize) * 4;
                    let dst = ((y + row) * w + (w - region.w as usize) / 2) * 4;
                    px[dst..dst + region.w as usize * 4].copy_from_slice(&image[src..src + region.w as usize * 4]);
                }
                y += region.h as usize + 24;
            }
            (w, h, px)
        };
        let save = |name: &str, (w, h, px): (usize, usize, Vec<u8>)| write_png_sized(&out.join(name), w, h, &px);
        let mut model = settings_model();
        model.move_selection(2);
        model.hovered = Some(Hit::Settings { index: 5, row: SettingsRow::from_sheet(5), slider_pos: None });
        model.game_detected = true;
        let full = [atlas::tools(), atlas::sheet(), atlas::bar()];
        save("client-b-menu.png", crop(&render(&frame(&model, &settings)), &full));
        model.pressed = true;
        save("client-b-menu-pressed.png", crop(&render(&frame(&model, &settings)), &full));
        model.hovered = Some(Hit::Settings { index: 0, row: SettingsRow::Size, slider_pos: Some(0.4) });
        model.selected = 0;
        save("client-b-menu-drag.png", crop(&render(&frame(&model, &settings)), &[atlas::sheet()]));
        let idle = UiModel::new();
        let tool_states = [
            ToolIcons::new(None, Some(LayoutTool::Height), false),
            ToolIcons::new(None, Some(LayoutTool::Reset), true),
            ToolIcons::new(Some(LayoutTool::Move), Some(LayoutTool::Move), true),
        ];
        let mut strip = Vec::new();
        let tools = atlas::tools();
        for tools_state in tool_states {
            let image = render(&UiFrame { tools: tools_state, bar_alpha: 0.0, ..frame(&idle, &settings) });
            strip.extend_from_slice(&crop(&image, &[tools]).2);
        }
        save("client-tools.png", (tools.w as usize, tools.h as usize * 3, strip));
        let mut bar = UiModel::new();
        bar.toggle_menu();
        bar.hovered = Some(Hit::Bar { index: 3, item: MenuItem::LaunchSteamVr });
        let g = Target::Key { row: 2, col: 5 };
        let resting = KeyboardView { hover: [Some(g), None], ..Default::default() };
        let keys = UiFrame { keyboard: Some(resting), icon_alpha: 0.0, ..frame(&bar, &settings) };
        save("client-keyboard-and-bar.png", crop(&render(&keys), &[atlas::bar(), atlas::keyboard()]));
        let key = |label: &str| ROWS.iter().flat_map(|r| r.iter()).find(|k| k.label == label).unwrap();
        let mut shifted = KeyboardState::default();
        shifted.press(key("Shift"));
        shifted.release(key("Shift"));
        shifted.press(key("Ctrl"));
        let a = Target::Key { row: 2, col: 1 };
        let shift_view = KeyboardView { state: shifted, hover: [Some(a), None], pressed: [Some(a), Some(Target::Key { row: 4, col: 0 })] };
        save("client-keyboard-shift.png", crop(&render(&UiFrame { keyboard: Some(shift_view), bar_alpha: 0.0, icon_alpha: 0.0, ..frame(&idle, &settings) }), &[atlas::keyboard()]));
        let mut fn_caps = KeyboardState::default();
        fn_caps.press(key("Caps"));
        fn_caps.press(key("Fn"));
        fn_caps.release(key("Fn"));
        let fn_view = KeyboardView { state: fn_caps, hover: [Some(Target::Close), None], ..Default::default() };
        save("client-keyboard-fn.png", crop(&render(&UiFrame { keyboard: Some(fn_view), bar_alpha: 0.0, icon_alpha: 0.0, ..frame(&idle, &settings) }), &[atlas::keyboard()]));
        bar.pressed = true;
        let pressed = UiFrame { keyboard: Some(KeyboardView::default()), icon_alpha: 0.0, ..frame(&bar, &settings) };
        save("client-bar-pressed.png", crop(&render(&pressed), &[atlas::bar()]));
        let stats = ClientSettings { show_stats: true, ..settings };
        let mut track = crate::streamstats::Track::default();
        let local = crate::streamstats::Local {
            codec: framedesktop_protocol::CODEC_HEVC,
            decoded_fps: 90,
            decode_ms: 3.1,
            cap_mbps: Some(90),
        };
        let seed = "cmd=stats;game=0;frames_sent=0 bytes=0 nacks=0 client_lost=0 client_decoded=0 decode_ms_max=3.1 cap=90000000 capture_us=3100";
        track.observe(true, seed, 0, local);
        let next = seed.replace("frames_sent=0", "frames_sent=90").replace("bytes=0", "bytes=11250000").replace("client_decoded=0", "client_decoded=90");
        let strip = track.observe(true, &next, 1_000, local);
        let stats_frame = UiFrame { strip: &strip, icon_alpha: 0.0, ..frame(&idle, &stats) };
        save("client-stats.png", crop(&render(&stats_frame), &[atlas::stats()]));
        let names = vec!["Gaming PC".to_string(), "Studio PC".to_string()];
        let picker = [atlas::picker()];
        let pick = |v: PickerView| crop(&render_picker(&v), &picker);
        save("client-picker.png", pick(PickerView { selected: 0, hover: [None, Some(picker::PickerTarget::Host(1))], ..view(&names, 0, "", "Select a PC") }));
        save("client-picker-empty.png", pick(view(&[], 0, "", "Waiting for a PC")));
        save("client-pairing.png", pick(PickerView { hover: [None, Some(picker::PickerTarget::Pad(picker::PadKey::Digit(5)))], ..view(&names, 1, "381", "Enter the code on the PC") }));
        save("client-pairing-error.png", pick(view(&names, 1, "", "Code was not accepted")));
        save("client-autojoin.png", pick(view(&names, PICKER_AUTO_JOIN, "", "Connecting to Gaming PC")));
        let (w, h) = (688usize, 288usize);
        for (name, fault) in [("client-no-video.png", crate::decodefault::DECODER_OK), ("client-decoder-error.png", crate::decodefault::DECODER_NO_MEMORY)] {
            let image = crate::ux::notice::render(w, h, crate::decodefault::fault_lines(fault));
            write_png_sized(&out.join(name), w, h, &image);
        }
    }

    /// Uncompressed PNG, transparent pixels laid on a neutral grey stand-in for the desktop.
    fn write_png_sized(path: &std::path::Path, w: usize, h: usize, rgba: &[u8]) {
        let backdrop = [0x3A, 0x3A, 0x3A];
        let mut raw = Vec::with_capacity((w * 3 + 1) * h);
        for row in rgba.chunks(w * 4) {
            raw.push(0);
            for px in row.chunks(4) {
                let a = px[3] as u32;
                for c in 0..3 {
                    raw.push(((px[c] as u32 * a + backdrop[c] * (255 - a) + 127) / 255) as u8);
                }
            }
        }
        let mut zlib = vec![0x78, 0x01];
        let blocks = raw.chunks(65_535).count();
        for (index, block) in raw.chunks(65_535).enumerate() {
            zlib.push((index + 1 == blocks) as u8);
            let len = block.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for byte in &raw {
            a = (a + *byte as u32) % 65_521;
            b = (b + a) % 65_521;
        }
        zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut header = Vec::new();
        header.extend_from_slice(&(w as u32).to_be_bytes());
        header.extend_from_slice(&(h as u32).to_be_bytes());
        header.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(&b"IHDR"[..], &header[..]), (b"IDAT", &zlib[..]), (b"IEND", &[][..])] {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let start = png.len();
            png.extend_from_slice(kind);
            png.extend_from_slice(data);
            let mut crc = !0u32;
            for byte in &png[start..] {
                crc ^= *byte as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            png.extend_from_slice(&(!crc).to_be_bytes());
        }
        std::fs::write(path, png).unwrap();
    }
}
