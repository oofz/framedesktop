//! Material 3 settings sheet layout and raster shared by both the standalone
//! headset client and the SteamVR scene so both surfaces render identically.

use super::icons::{self, Icon};
use super::m3;
use super::paint::Painter;
use super::widgets::{self, Segments, Slider};

pub const SHEET_DP_W: f32 = 520.0;
/// Left and right edge of the grouped row cards.
pub const CARD_X: f32 = 12.0;
/// Row labels start here; trailing controls and values end the same distance from the right.
pub const CONTENT_X: f32 = 28.0;
pub const TOP_BAR_DP: f32 = 56.0;
pub const HEADER_DP: f32 = 28.0;
pub const ROW_DP: f32 = 48.0;
pub const RESET_ROW_DP: f32 = 56.0;
pub const BOTTOM_DP: f32 = 8.0;
pub const THEME_CARD_DP: f32 = 56.0;

/// Number of sky-dome environment themes (`0` is Default dark).
pub const THEME_COUNT: u8 = 10;

/// Display name of environment theme `theme` (`0..THEME_COUNT`).
pub fn theme_name(theme: u8) -> &'static str {
    match theme {
        1 => "Sunrise",
        2 => "Matrix",
        3 => "Cyberpunk",
        4 => "Forest night",
        5 => "Deep space",
        6 => "Deep sea",
        7 => "Sky lanterns",
        8 => "Cloud sea",
        9 => "Zen garden",
        _ => "Default dark",
    }
}

/// Swatch preview colour of environment theme `theme` (`0..THEME_COUNT`).
pub fn theme_swatch_rgb(theme: u8) -> m3::Rgb {
    match theme {
        1 => [232, 184, 109],
        2 => [27, 138, 74],
        3 => [255, 79, 163],
        4 => [26, 35, 126],
        5 => [76, 124, 206],
        6 => [20, 152, 168],
        7 => [236, 158, 56],
        8 => [168, 152, 214],
        9 => [166, 178, 158],
        _ => [20, 18, 24],
    }
}

/// Slider tracks span these fractions of the sheet width.
pub const TRACK_SPAN: (f32, f32) = (0.30, 0.78);
/// Segmented buttons span these fractions of the sheet width.
pub const SEGMENT_SPAN: (f32, f32) = (0.30, 0.945);

/// Horizontal band, dp from the top of the sheet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub top: f32,
    pub height: f32,
}

impl Band {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }

    pub fn center(&self) -> f32 {
        self.top + self.height * 0.5
    }

    pub fn distance(&self, dp: f32) -> f32 {
        if dp < self.top {
            self.top - dp
        } else if dp > self.bottom() {
            dp - self.bottom()
        } else {
            0.0
        }
    }
}

/// Total height of a settings sheet in dp given the row count in each section.
pub const fn sheet_height_dp(section_row_counts: &[usize]) -> f32 {
    let mut rows = 0usize;
    let mut i = 0;
    while i < section_row_counts.len() {
        rows += section_row_counts[i];
        i += 1;
    }
    TOP_BAR_DP + section_row_counts.len() as f32 * HEADER_DP + rows as f32 * ROW_DP + RESET_ROW_DP + BOTTOM_DP
}

pub fn back_band() -> Band {
    Band { top: 0.0, height: TOP_BAR_DP }
}

pub fn reset_band(total_h: f32) -> Band {
    Band { top: total_h - BOTTOM_DP - RESET_ROW_DP, height: RESET_ROW_DP }
}

pub fn header_band(section_row_counts: &[usize], index: usize) -> Band {
    let mut top = TOP_BAR_DP;
    for &count in section_row_counts.iter().take(index) {
        top += HEADER_DP + count as f32 * ROW_DP;
    }
    Band { top, height: HEADER_DP }
}

pub fn section_row_band(section_row_counts: &[usize], section: usize, row: usize) -> Band {
    let header = header_band(section_row_counts, section);
    Band { top: header.bottom() + row as f32 * ROW_DP, height: ROW_DP }
}

/// Right-aligned action pill inside the top app bar (x, y, w, h) in dp.
pub fn top_action_rect() -> (f32, f32, f32, f32) {
    let w = 116.0;
    let h = 40.0;
    (SHEET_DP_W - 16.0 - w, (TOP_BAR_DP - h) * 0.5, w, h)
}

pub fn point_in_top_action(x_dp: f32, y_dp: f32) -> bool {
    let (rx, ry, rw, rh) = top_action_rect();
    x_dp >= rx - 4.0 && x_dp <= rx + rw + 4.0 && y_dp >= ry - 4.0 && y_dp <= ry + rh + 4.0
}

/// Band of theme card `index` on the Themes page, in dp from the top.
pub fn theme_card_band(index: usize) -> Band {
    Band { top: TOP_BAR_DP + HEADER_DP + index as f32 * THEME_CARD_DP, height: THEME_CARD_DP }
}

/// Position along the slider track for a point `frac` across the sheet.
pub fn track_position(frac: f32, margin: f32) -> Option<f32> {
    let (left, right) = TRACK_SPAN;
    (frac >= left - margin && frac <= right + margin).then(|| ((frac - left) / (right - left)).clamp(0.0, 1.0))
}

/// Same, clamped, for a drag that already owns the slider.
pub fn track_position_clamped(frac: f32) -> f32 {
    let (left, right) = TRACK_SPAN;
    ((frac - left) / (right - left)).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionState {
    pub selected: bool,
    pub hovered: bool,
    pub pressed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopAction<'a> {
    pub label: &'a str,
    pub swatch: m3::Rgb,
    pub hovered: bool,
    pub pressed: bool,
    pub active: bool,
}

pub enum RowControl<'a> {
    Slider { t: f32, stops: usize, value: String, dragging: bool },
    Switch { on: bool },
    Segments { labels: &'a [&'a str], selected: usize, hovered: Option<usize>, pressed: bool, dot: Option<usize> },
}

pub struct RowItem<'a> {
    pub label: &'a str,
    pub selected: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub control: RowControl<'a>,
}

pub struct SectionView<'a> {
    pub title: &'a str,
    pub rows: Vec<RowItem<'a>>,
}

pub struct SheetView<'a> {
    pub title: &'a str,
    pub back: ActionState,
    pub top_action: Option<TopAction<'a>>,
    pub sections: Vec<SectionView<'a>>,
    pub reset: ActionState,
}

pub struct ThemeCard<'a> {
    pub label: &'a str,
    pub swatch: m3::Rgb,
    pub active: bool,
    pub selected: bool,
    pub hovered: bool,
    pub pressed: bool,
}

pub struct ThemesView<'a> {
    pub back: ActionState,
    pub cards: Vec<ThemeCard<'a>>,
}

/// Inner padded selection border for switch rows, keeping clear of both
/// the label text and the trailing Material 3 switch.
pub fn switch_selection_rect(band: Band) -> (f32, f32, f32, f32) {
    let pad = framedesktop_protocol::screen::SELECTION_PAD;
    (CARD_X + pad, band.top + pad * 0.5, SHEET_DP_W - CARD_X * 2.0 - pad * 2.0, band.height - pad)
}

fn draw_top_bar(p: &mut Painter, title: &str, back: ActionState, action: Option<TopAction<'_>>) {
    let pal = p.palette;
    let cy = back_band().center();
    let (fill, content) = pal.item_colors_pressed(back.selected, back.hovered, back.pressed, pal.surface);
    if back.selected || back.hovered {
        p.circle(28.0, cy, 20.0, fill);
    }
    icons::draw(p, Icon::Back, 16.0, cy - 12.0, 24.0, if back.selected { content } else { pal.on_surface });
    p.text_mid(60.0, cy, m3::TITLE_LARGE, title, pal.on_surface);

    if let Some(chip) = action {
        let (rx, ry, rw, rh) = top_action_rect();
        let (base, text_rgb) = if chip.active {
            (pal.primary_container, pal.on_primary_container)
        } else {
            (pal.secondary_container, pal.on_secondary_container)
        };
        let layer = match (chip.hovered, chip.pressed) {
            (true, true) => m3::PRESSED,
            (true, false) => m3::HOVER,
            _ => 0.0,
        };
        p.round_rect(rx, ry, rw, rh, rh * 0.5, m3::mix(base, text_rgb, layer), 1.0);
        let sw_cx = rx + 18.0;
        let sw_cy = ry + rh * 0.5;
        p.circle(sw_cx, sw_cy, 7.0, chip.swatch);
        p.ring(sw_cx, sw_cy, 7.0, 1.5, pal.outline);
        p.text_mid(rx + 32.0, sw_cy, m3::LABEL_LARGE, chip.label, text_rgb);
    }
}

pub fn render_sheet(p: &mut Painter, view: &SheetView<'_>) {
    let pal = p.palette;
    let w = SHEET_DP_W;
    p.round_rect(0.0, 0.0, w, p.height(), m3::SHAPE_XL, pal.surface, 1.0);
    draw_top_bar(p, view.title, view.back, view.top_action);

    let counts: Vec<usize> = view.sections.iter().map(|s| s.rows.len()).collect();
    let mut bubble: Option<(f32, f32, String)> = None;

    for (sec_i, section) in view.sections.iter().enumerate() {
        let header = header_band(&counts, sec_i);
        widgets::section_header(p, CONTENT_X, header.bottom() - 9.0, section.title);
        let row_count = section.rows.len();
        for (row_i, row) in section.rows.iter().enumerate() {
            let band = section_row_band(&counts, sec_i, row_i);
            let (fill, content) = pal.item_colors_pressed(row.selected, row.hovered, row.pressed, pal.surface_container);
            widgets::list_row(p, CARD_X, band.top, w - CARD_X * 2.0, band.height, row_i == 0, row_i + 1 == row_count, fill);
            let cy = band.center();
            p.text_mid(CONTENT_X, cy, m3::BODY_LARGE, row.label, content);
            match &row.control {
                RowControl::Slider { t, stops, value, dragging } => {
                    let (x0, x1) = (TRACK_SPAN.0 * w, TRACK_SPAN.1 * w);
                    let slider = Slider { t: *t, stops: *stops, dragging: *dragging, on_selected: row.selected };
                    widgets::slider(p, x0, x1, cy, &slider);
                    let value_rgb = if row.selected { content } else { pal.on_surface_variant };
                    widgets::value_label(p, w - CONTENT_X, cy, m3::LABEL_LARGE, value, value_rgb);
                    if *dragging {
                        bubble = Some((widgets::slider_handle_x(x0, x1, *t), cy - 22.0, value.clone()));
                    }
                }
                RowControl::Switch { on } => {
                    widgets::switch(p, w - CONTENT_X, cy, *on, row.hovered, row.pressed);
                    if row.selected {
                        let (sx, sy, sw, sh) = switch_selection_rect(band);
                        p.outline(sx, sy, sw, sh, m3::SHAPE_M, 2.0, pal.primary);
                    }
                }
                RowControl::Segments { labels, selected, hovered, pressed, dot } => {
                    let (x0, x1) = (SEGMENT_SPAN.0 * w, SEGMENT_SPAN.1 * w);
                    let segments = Segments {
                        labels,
                        selected: *selected,
                        hovered: *hovered,
                        pressed: *pressed,
                        dot: *dot,
                    };
                    widgets::segmented(p, x0, cy, x1 - x0, &segments, fill);
                }
            }
        }
    }

    let reset = reset_band(p.height());
    let (fill, content) = if view.reset.selected {
        pal.item_colors_pressed(true, view.reset.hovered, view.reset.pressed, pal.secondary_container)
    } else {
        let layer = match (view.reset.hovered, view.reset.pressed) {
            (true, true) => m3::PRESSED,
            (true, false) => m3::HOVER,
            _ => 0.0,
        };
        (m3::mix(pal.secondary_container, pal.on_secondary_container, layer), pal.on_secondary_container)
    };
    widgets::tonal_button(p, w * 0.5, reset.center(), Some(Icon::Tool(icons::ToolGlyph::Reset)), "Reset layout", fill, content);

    if let Some((x, bottom, value)) = bubble {
        widgets::value_indicator(p, x, bottom, &value);
    }
}

pub fn render_themes(p: &mut Painter, view: &ThemesView<'_>) {
    let pal = p.palette;
    let w = SHEET_DP_W;
    p.round_rect(0.0, 0.0, w, p.height(), m3::SHAPE_XL, pal.surface, 1.0);
    draw_top_bar(p, "Themes", view.back, None);
    let header = Band { top: TOP_BAR_DP, height: HEADER_DP };
    widgets::section_header(p, CONTENT_X, header.bottom() - 9.0, "Environment");

    let count = view.cards.len();
    for (index, card) in view.cards.iter().enumerate() {
        let band = theme_card_band(index);
        let highlighted = card.active || card.selected;
        let (fill, content) = pal.item_colors_pressed(highlighted, card.hovered, card.pressed, pal.surface_container);
        widgets::list_row(p, CARD_X, band.top, w - CARD_X * 2.0, band.height, index == 0, index + 1 == count, fill);
        let cy = band.center();
        let sw_x = CONTENT_X;
        let sw_s = 28.0;
        p.round_rect(sw_x, cy - sw_s * 0.5, sw_s, sw_s, m3::SHAPE_S, card.swatch, 1.0);
        p.outline(sw_x, cy - sw_s * 0.5, sw_s, sw_s, m3::SHAPE_S, 1.5, pal.outline);
        p.text_mid(sw_x + sw_s + 16.0, cy, m3::BODY_LARGE, card.label, content);
        if card.active {
            icons::draw(p, Icon::Check, w - CONTENT_X - 24.0, cy - 12.0, 24.0, content);
        }
        if card.selected {
            let (sx, sy, sw, sh) = switch_selection_rect(band);
            p.outline(sx, sy, sw, sh, m3::SHAPE_M, 2.0, pal.primary);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::canvas::Canvas;
    use super::super::paint::Region;

    fn sample(px: &[u8], w: usize, x_dp: f32, y_dp: f32) -> m3::Rgb {
        let x = (x_dp * m3::PX_PER_DP).round() as usize;
        let y = (y_dp * m3::PX_PER_DP).round() as usize;
        let o = (y * w + x) * 4;
        [px[o], px[o + 1], px[o + 2]]
    }

    #[test]
    fn switch_selection_border_clears_text_and_switch() {
        let band = section_row_band(&[2], 0, 0);
        let (sx, sy, sw, sh) = switch_selection_rect(band);
        // Border clears label start (CONTENT_X) and trailing switch right edge (SHEET_DP_W - CONTENT_X).
        assert!(sx + 2.0 < CONTENT_X, "border left edge clears text");
        assert!(sx + sw - 2.0 > SHEET_DP_W - CONTENT_X, "border right edge clears switch");
        // Border clears the 32 dp switch height vertically.
        let sw_top = band.center() - widgets::SWITCH_H * 0.5;
        let sw_bot = band.center() + widgets::SWITCH_H * 0.5;
        assert!(sy + 2.0 < sw_top, "border top clears switch");
        assert!(sy + sh - 2.0 > sw_bot, "border bottom clears switch");
    }

    #[test]
    fn sheet_renders_dark_and_light_palettes_and_transparent_corners() {
        let counts = [2usize, 2usize];
        let h_dp = sheet_height_dp(&counts);
        let w = (SHEET_DP_W * m3::PX_PER_DP).round() as usize;
        let h = (h_dp * m3::PX_PER_DP).round() as usize;
        for light in [false, true] {
            let pal = m3::palette(light);
            let mut px = vec![0u8; w * h * 4];
            let mut canvas = Canvas::new(&mut px, w, h);
            let mut p = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, m3::PX_PER_DP, pal);
            let view = SheetView {
                title: "Settings",
                back: ActionState::default(),
                top_action: Some(TopAction { label: "Themes", swatch: [0x20, 0x30, 0x40], hovered: false, pressed: false, active: false }),
                sections: vec![
                    SectionView {
                        title: "Screen",
                        rows: vec![
                            RowItem {
                                label: "Size",
                                selected: false,
                                hovered: false,
                                pressed: false,
                                control: RowControl::Slider { t: 0.5, stops: 0, value: "80°".into(), dragging: false },
                            },
                            RowItem {
                                label: "Curve",
                                selected: false,
                                hovered: false,
                                pressed: false,
                                control: RowControl::Slider { t: 0.45, stops: 0, value: "45%".into(), dragging: false },
                            },
                        ],
                    },
                    SectionView {
                        title: "General",
                        rows: vec![
                            RowItem {
                                label: "Light mode",
                                selected: true,
                                hovered: false,
                                pressed: false,
                                control: RowControl::Switch { on: light },
                            },
                            RowItem {
                                label: "Show frame rate",
                                selected: false,
                                hovered: false,
                                pressed: false,
                                control: RowControl::Switch { on: true },
                            },
                        ],
                    },
                ],
                reset: ActionState::default(),
            };
            render_sheet(&mut p, &view);
            // Outer corner is transparent (rounded SHAPE_XL).
            assert_eq!(px[3], 0, "rounded top-left corner must stay transparent");
            // Surface colour matches active dark/light palette.
            assert_eq!(sample(&px, w, SHEET_DP_W * 0.5, 10.0), pal.surface);
            // Selected row uses primary container.
            let selected_band = section_row_band(&counts, 1, 0);
            assert_eq!(sample(&px, w, 200.0, selected_band.center()), pal.primary_container);
        }
    }

    #[test]
    fn themes_page_renders_all_cards() {
        let h_dp = sheet_height_dp(&[5, 3, 3]);
        let w = (SHEET_DP_W * m3::PX_PER_DP).round() as usize;
        let h = (h_dp * m3::PX_PER_DP).round() as usize;
        let pal = m3::LIGHT;
        let mut px = vec![0u8; w * h * 4];
        let mut canvas = Canvas::new(&mut px, w, h);
        let mut p = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, m3::PX_PER_DP, pal);
        let view = ThemesView {
            back: ActionState::default(),
            cards: vec![
                ThemeCard { label: "Default dark", swatch: [18, 22, 32], active: true, selected: false, hovered: false, pressed: false },
                ThemeCard { label: "Sunrise", swatch: [215, 132, 74], active: false, selected: false, hovered: false, pressed: false },
            ],
        };
        render_themes(&mut p, &view);
        assert_eq!(sample(&px, w, 260.0, theme_card_band(0).center()), pal.primary_container);
        assert_eq!(sample(&px, w, 260.0, theme_card_band(1).center()), pal.surface_container);
    }
}
