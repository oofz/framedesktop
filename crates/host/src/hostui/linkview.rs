//! Connection details panel beside the settings column. Off by default;
//! the switch in the Connection card opens it and widens the window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FillRect, SelectObject, SetBkMode, SetTextColor, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC, HFONT, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::linktext::{self, Inputs, LinkState, View};
use super::paint::{aa_gfx, button_shape, drop_gfx, fill_round};
use super::{
    background_brush, child, font_handle, m3, px, rect, resize_to_client, type_font, widget, ReleaseCapture,
    SetCapture, FIELD_H, GAP, LABEL_H, MARGIN, PAD,
};
use crate::linkstats::HISTORY_SECONDS;

pub(crate) const ID_LINK_PANEL: i32 = 216;
const CLASS: &str = "FdLinkPanel";
const PANEL_CARD_W: i32 = 432;
const HEADER_H: i32 = 24;
const TILE_H: i32 = 68;
const CHART_H: i32 = 44;
const CELL_H: i32 = 20;
const BLOCK_GAP: i32 = 16;
const BUTTON_W: i32 = 140;
/// Grid rows held for each section, two values per row, so the panel keeps
/// one height when headset reports start arriving.
const GRID_ROWS: [i32; 4] = [4, 4, 1, 4];
/// The window timer ticks every 200 ms; this throttles repaints to 2.5 Hz.
const REPAINT_EVERY: Duration = Duration::from_millis(300);
const COPIED_FOR: Duration = Duration::from_millis(1_500);

static ENABLED: AtomicBool = AtomicBool::new(false);
/// Frames went out since the headset connected. Tells Quiet from Paired.
static STREAMED: AtomicBool = AtomicBool::new(false);
static VALUE_FONT: OnceLock<usize> = OnceLock::new();

struct Panel {
    column_w: i32,
    column_h: i32,
    streaming_mode: bool,
    pairing_code: String,
    painted: Option<Instant>,
    copied: Option<Instant>,
    button: RECT,
    pressed: bool,
    headset: RECT,
    headset_pressed: bool,
    desktop: Option<(usize, Option<(u32, u32)>)>,
}

static PANEL: Mutex<Panel> = Mutex::new(Panel {
    column_w: 0,
    column_h: 0,
    streaming_mode: true,
    pairing_code: String::new(),
    painted: None,
    copied: None,
    button: RECT { left: 0, top: 0, right: 0, bottom: 0 },
    pressed: false,
    headset: RECT { left: 0, top: 0, right: 0, bottom: 0 },
    headset_pressed: false,
    desktop: None,
});

fn panel() -> MutexGuard<'static, Panel> {
    PANEL.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// `column_w` and `column_h` are the settings client size without the panel.
pub(crate) fn install(parent: HWND, dpi: u32, column_w: i32, column_h: i32) {
    {
        let mut state = panel();
        state.column_w = column_w;
        state.column_h = column_h;
    }
    let _ = VALUE_FONT.set(type_font(dpi, m3::TITLE_LARGE).0 as usize);
    register_class();
    let body = font_handle(|fonts| fonts.body);
    let style = WINDOW_STYLE(WS_CHILD.0 | WS_CLIPSIBLINGS.0);
    let height = column_h.max(panel_height(dpi));
    let _ = widget(parent, CLASS, "", style, column_w, 0, panel_width(dpi), height, ID_LINK_PANEL, &body);
}

pub(crate) fn toggle(parent: HWND) {
    let on = !ENABLED.load(Ordering::Relaxed);
    ENABLED.store(on, Ordering::Relaxed);
    let dpi = unsafe { GetDpiForWindow(parent) }.max(96);
    let (column_w, column_h) = {
        let mut state = panel();
        state.painted = None;
        (state.column_w, state.column_h)
    };
    if let Some(view) = child(parent, ID_LINK_PANEL) {
        unsafe {
            let _ = ShowWindow(view, if on { SW_SHOW } else { SW_HIDE });
        }
        invalidate(view);
    }
    if on {
        resize_to_client(parent, dpi, column_w + panel_width(dpi), column_h.max(panel_height(dpi)));
    } else {
        resize_to_client(parent, dpi, column_w, column_h);
    }
    crate::devlog::action(format!("connection details {}", if on { "shown" } else { "hidden" }));
}

/// Window timer hook. Samples even while the panel is closed, so opening it
/// shows the last minute.
pub(crate) fn tick(parent: HWND, streaming_mode: bool, pairing_code: &str) {
    crate::linkstats::poll_summary(&crate::state::stats(), Instant::now());
    if !crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
        STREAMED.store(false, Ordering::Relaxed);
    } else if !STREAMED.load(Ordering::Relaxed) {
        let stats = crate::linkstats::snapshot();
        if linktext::current(&stats).is_some_and(|second| second.frames > 0) {
            STREAMED.store(true, Ordering::Relaxed);
        }
    }
    if !enabled() {
        return;
    }
    {
        let mut state = panel();
        state.streaming_mode = streaming_mode;
        if state.pairing_code != pairing_code {
            state.pairing_code = pairing_code.to_string();
        }
        if state.painted.is_some_and(|at| at.elapsed() < REPAINT_EVERY) {
            return;
        }
        state.painted = Some(Instant::now());
    }
    if let Some(view) = child(parent, ID_LINK_PANEL) {
        invalidate(view);
    }
}

fn inputs() -> Inputs {
    use crate::state;
    let (streaming_mode, pairing_code, desktop) = {
        let mut panel = panel();
        let index = state::MONITOR_INDEX.load(Ordering::Relaxed);
        if panel.desktop.map(|(cached, _)| cached) != Some(index) {
            let size = crate::capture::enumerate_monitors()
                .into_iter()
                .find(|monitor| monitor.index == index)
                .map(|monitor| (monitor.width, monitor.height));
            panel.desktop = Some((index, size));
        }
        (panel.streaming_mode, panel.pairing_code.clone(), panel.desktop.and_then(|(_, size)| size))
    };
    Inputs {
        streaming_mode,
        connected: state::CLIENT_CONNECTED.load(Ordering::Relaxed),
        pairing_code,
        streamed_before: STREAMED.load(Ordering::Relaxed),
        headset: state::client_addr(),
        local: crate::net::DEFAULT_BIND.to_string(),
        codec: super::codec_label(state::CODEC.load(Ordering::Relaxed)).to_string(),
        desktop,
        target_fps: state::TARGET_FPS.load(Ordering::Relaxed),
        headset_hz: state::HEADSET_HZ.load(Ordering::Relaxed),
        host_loss_permille: state::LOSS_PERMILLE.load(Ordering::Relaxed),
        parity: state::CLIENT_FEC_SAFE.load(Ordering::Relaxed),
        abr_bps: state::BITRATE_BPS.load(Ordering::Relaxed),
        cap_bps: state::BITRATE_CAP_BPS.load(Ordering::Relaxed),
        stats: crate::linkstats::snapshot(),
    }
}

fn copy_stats(hwnd: HWND) {
    let unix_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let text = linktext::report(&linktext::build(inputs()), unix_ms);
    if super::clipboard::copy_text(hwnd, &text) {
        panel().copied = Some(Instant::now());
        crate::devlog::action("connection stats copied");
    } else {
        crate::devlog::error("connection stats copy: clipboard unavailable");
    }
}

fn panel_width(dpi: u32) -> i32 {
    px(dpi, PANEL_CARD_W) + px(dpi, MARGIN)
}

fn panel_height(dpi: u32) -> i32 {
    layout(dpi, 0, &[]).card.bottom + px(dpi, MARGIN)
}

struct Layout {
    card: RECT,
    title: RECT,
    chip: RECT,
    hint: RECT,
    tiles: Vec<RECT>,
    charts: Vec<(RECT, RECT)>,
    sections: Vec<(RECT, Vec<RECT>)>,
    headset: RECT,
    button: RECT,
    note: RECT,
}

fn layout(dpi: u32, chip_w: i32, cells: &[usize]) -> Layout {
    let p = |value: i32| px(dpi, value);
    let x = p(PAD);
    let w = p(PANEL_CARD_W) - 2 * p(PAD);
    let top = p(MARGIN);
    let mut y = top + p(PAD);
    let title = rect(x, y, w - chip_w - p(GAP), p(HEADER_H));
    let chip = rect(x + w - chip_w, y, chip_w, p(HEADER_H));
    y += p(HEADER_H) + p(4);
    let hint = rect(x, y, w, p(LABEL_H));
    y += p(LABEL_H) + p(BLOCK_GAP);

    let tile_w = (w - 3 * p(GAP)) / 4;
    let tiles = (0..4).map(|index| rect(x + index * (tile_w + p(GAP)), y, tile_w, p(TILE_H))).collect();
    y += p(TILE_H) + p(BLOCK_GAP);

    let chart_gap = p(12);
    let chart_w = (w - 2 * chart_gap) / 3;
    let charts = (0..3)
        .map(|index| {
            let left = x + index * (chart_w + chart_gap);
            (rect(left, y, chart_w, p(LABEL_H)), rect(left, y + p(LABEL_H) + p(4), chart_w, p(CHART_H)))
        })
        .collect();
    y += p(LABEL_H) + p(4) + p(CHART_H) + p(BLOCK_GAP);

    let column_gap = p(BLOCK_GAP);
    let column_w = (w - column_gap) / 2;
    let mut sections = Vec::new();
    for (index, reserve) in GRID_ROWS.iter().enumerate() {
        let heading = rect(x, y, w, p(LABEL_H));
        y += p(LABEL_H) + p(4);
        let count = cells.get(index).copied().unwrap_or(0).min(*reserve as usize * 2) as i32;
        let grid = (0..count)
            .map(|cell| rect(x + (cell % 2) * (column_w + column_gap), y + (cell / 2) * p(CELL_H), column_w, p(CELL_H)))
            .collect();
        y += reserve * p(CELL_H);
        if index + 1 < GRID_ROWS.len() {
            y += p(12);
        }
        sections.push((heading, grid));
    }
    y += p(BLOCK_GAP);
    let headset = rect(x, y, w, p(FIELD_H));
    y += p(FIELD_H) + p(8);
    let button = rect(x, y, p(BUTTON_W), p(FIELD_H));
    let note = rect(x + p(BUTTON_W) + p(GAP), y, w - p(BUTTON_W) - p(GAP), p(FIELD_H));
    y += p(FIELD_H) + p(PAD);
    Layout { card: RECT { left: 0, top, right: p(PANEL_CARD_W), bottom: y }, title, chip, hint, tiles, charts, sections, headset, button, note }
}

fn chip_colors(pal: m3::Palette, state: LinkState) -> (u32, u32) {
    match state {
        LinkState::Streaming => (pal.success, pal.on_success),
        LinkState::Paired => (pal.primary, pal.on_primary),
        LinkState::Quiet => (pal.warning, pal.on_warning),
        LinkState::Waiting | LinkState::SteamVr => (pal.outline_variant, pal.on_surface),
    }
}

fn paint(hwnd: HWND) {
    let view = linktext::build(inputs());
    let (copied, pressed, headset_pressed) = {
        let state = panel();
        (state.copied.is_some_and(|at| at.elapsed() < COPIED_FOR), state.pressed, state.headset_pressed)
    };
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let screen = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let (w, h) = (client.right.max(1), client.bottom.max(1));
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old_bitmap = SelectObject(dc, HGDIOBJ(bitmap.0));
        let _ = FillRect(dc, &client, background_brush());
        let dpi = GetDpiForWindow(hwnd).max(96);
        let label_font = font_handle(|fonts| fonts.label);
        let chip_w = measure(dc, view.state.label(), label_font) + px(dpi, 24);
        let cells: Vec<usize> = view.sections.iter().map(|section| section.rows.len()).collect();
        let layout = layout(dpi, chip_w, &cells);
        {
            let mut state = panel();
            state.button = layout.button;
            state.headset = layout.headset;
        }
        let pal = m3::current();
        shapes(dc, dpi, pal, &view, &layout, pressed, headset_pressed);
        words(dc, dpi, pal, &view, &layout, copied);
        let _ = BitBlt(screen, 0, 0, w, h, Some(dc), 0, 0, SRCCOPY);
        let _ = SelectObject(dc, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

fn shapes(dc: HDC, dpi: u32, pal: m3::Palette, view: &View, layout: &Layout, pressed: bool, headset_pressed: bool) {
    let Some(gfx) = aa_gfx(dc) else { return };
    let r = |area: &RECT, radius: i32, color: u32| fill_round(gfx, area.left, area.top, area.right, area.bottom, px(dpi, radius), color);
    r(&layout.card, super::RADIUS, pal.surface_container);
    r(&layout.chip, HEADER_H / 2, chip_colors(pal, view.state).0);
    for tile in &layout.tiles {
        r(tile, m3::SHAPE_M, pal.surface_container_high);
    }
    let scale = dpi as f32 / 96.0;
    for ((_, area), chart) in layout.charts.iter().zip(&view.charts) {
        r(area, m3::SHAPE_S, pal.surface_container_high);
        let inset = px(dpi, 6);
        let inner = RECT { left: area.left + inset, top: area.top + inset, right: area.right - inset, bottom: area.bottom - inset };
        let top = super::sparkline::ceiling(&chart.primary, &chart.reference);
        let reference = super::sparkline::points(&chart.reference, HISTORY_SECONDS, inner, top);
        super::sparkline::draw(gfx, &reference, scale, pal.outline);
        let primary = super::sparkline::points(&chart.primary, HISTORY_SECONDS, inner, top);
        super::sparkline::draw(gfx, &primary, 1.75 * scale, pal.primary);
    }
    let headset_on = crate::state::HEADSET_STATS.load(Ordering::Relaxed);
    let headset_fill = if headset_on { pal.primary_container } else { pal.secondary_container };
    let headset_ink = if headset_on { pal.on_primary_container } else { pal.on_secondary_container };
    let headset_state = if headset_pressed { m3::State::Pressed } else { m3::State::Rest };
    let headset_shape = button_shape(layout.headset, dpi);
    let headset_color = m3::state_layer(headset_fill, headset_ink, headset_state);
    fill_round(gfx, headset_shape.left, headset_shape.top, headset_shape.right, headset_shape.bottom, (headset_shape.bottom - headset_shape.top) / 2, headset_color);
    let shape = button_shape(layout.button, dpi);
    let state = if pressed { m3::State::Pressed } else { m3::State::Rest };
    let fill = m3::state_layer(pal.secondary_container, pal.on_secondary_container, state);
    fill_round(gfx, shape.left, shape.top, shape.right, shape.bottom, (shape.bottom - shape.top) / 2, fill);
    drop_gfx(gfx);
}

fn words(dc: HDC, dpi: u32, pal: m3::Palette, view: &View, layout: &Layout, copied: bool) {
    let title = font_handle(|fonts| fonts.title);
    let label = font_handle(|fonts| fonts.label);
    let body = font_handle(|fonts| fonts.body);
    let value = HFONT(VALUE_FONT.get().copied().unwrap_or(0) as *mut core::ffi::c_void);
    let left = DT_LEFT | DT_VCENTER;
    let right = DT_RIGHT | DT_VCENTER;
    unsafe {
        let _ = SetBkMode(dc, TRANSPARENT);
    }
    text(dc, layout.title, "Connection details", title, pal.on_surface, left);
    text(dc, layout.chip, view.state.label(), label, chip_colors(pal, view.state).1, DT_CENTER | DT_VCENTER);
    text(dc, layout.hint, &view.status, body, pal.on_surface_variant, left);

    let pad = px(dpi, 10);
    for (area, tile) in layout.tiles.iter().zip(&view.tiles) {
        let inner = RECT { left: area.left + pad, top: area.top + px(dpi, 6), right: area.right - pad, bottom: area.bottom - px(dpi, 6) };
        let line = px(dpi, LABEL_H);
        text(dc, RECT { bottom: inner.top + line, ..inner }, tile.label, label, pal.on_surface_variant, left);
        text(dc, RECT { top: inner.top + line, bottom: inner.bottom - line, ..inner }, &tile.value, value, pal.on_surface, left);
        text(dc, RECT { top: inner.bottom - line, ..inner }, &tile.detail, label, pal.on_surface_variant, left);
    }

    for ((caption, area), chart) in layout.charts.iter().zip(&view.charts) {
        text(dc, *caption, chart.label, label, pal.on_surface_variant, left);
        text(dc, *caption, &chart.latest, label, pal.on_surface, right);
        if chart.primary.len() < 2 {
            text(dc, *area, "Collecting", label, pal.on_surface_variant, DT_CENTER | DT_VCENTER);
        }
    }

    for ((heading, cells), section) in layout.sections.iter().zip(&view.sections) {
        text(dc, *heading, section.title, label, pal.primary, left);
        for (cell, row) in cells.iter().zip(&section.rows) {
            text(dc, *cell, row.label, label, pal.on_surface_variant, left);
            let used = measure(dc, row.label, label) + px(dpi, GAP);
            let value_area = RECT { left: cell.left + used, ..*cell };
            text(dc, value_area, &row.value, body, pal.on_surface, right);
        }
    }

    let headset = if crate::state::HEADSET_STATS.load(Ordering::Relaxed) { "Hide stats on headset" } else { "Show stats on headset" };
    let headset_ink = if crate::state::HEADSET_STATS.load(Ordering::Relaxed) { pal.on_primary_container } else { pal.on_secondary_container };
    text(dc, layout.headset, headset, body, headset_ink, DT_CENTER | DT_VCENTER);
    let caption = if copied { "Copied" } else { "Copy stats" };
    text(dc, layout.button, caption, body, pal.on_secondary_container, DT_CENTER | DT_VCENTER);
    let note = match view.age {
        Some(age) => format!("Updated {:.1} s ago", age.as_secs_f32()),
        None => "No samples yet".to_string(),
    };
    text(dc, layout.note, &note, label, pal.on_surface_variant, right);
}

fn text(dc: HDC, area: RECT, words: &str, font: HFONT, color: u32, flags: DRAW_TEXT_FORMAT) {
    if words.is_empty() {
        return;
    }
    unsafe {
        let _ = SetTextColor(dc, COLORREF(color));
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut wide: Vec<u16> = words.encode_utf16().collect();
        let mut area = area;
        let _ = DrawTextW(dc, &mut wide, &mut area, flags | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
        let _ = SelectObject(dc, old);
    }
}

fn measure(dc: HDC, words: &str, font: HFONT) -> i32 {
    if words.is_empty() {
        return 0;
    }
    unsafe {
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut wide: Vec<u16> = words.encode_utf16().collect();
        let mut area = RECT::default();
        let _ = DrawTextW(dc, &mut wide, &mut area, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        let _ = SelectObject(dc, old);
        area.right - area.left
    }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = super::InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}

fn on_rect(area: RECT, x: i32, y: i32) -> bool {
    x >= area.left && x < area.right && y >= area.top && y < area.bottom
}

fn on_button(x: i32, y: i32) -> bool {
    on_rect(panel().button, x, y)
}

fn on_headset(x: i32, y: i32) -> bool {
    on_rect(panel().headset, x, y)
}

fn register_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let name = crate::hostsys::wide(CLASS);
        let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let class = WNDCLASSW {
            lpfnWndProc: Some(panel_proc),
            hInstance: instance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let x = lparam.0 as i16 as i32;
    let y = (lparam.0 >> 16) as i16 as i32;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN if on_headset(x, y) => {
            panel().headset_pressed = true;
            let _ = SetCapture(hwnd);
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN if on_button(x, y) => {
            panel().pressed = true;
            let _ = SetCapture(hwnd);
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let was_headset = std::mem::replace(&mut panel().headset_pressed, false);
            let was_pressed = std::mem::replace(&mut panel().pressed, false);
            if was_headset && on_headset(x, y) {
                let on = crate::state::toggle_headset_stats();
                crate::devlog::action(format!("headset stats {}", if on { "on" } else { "off" }));
            }
            if was_pressed && on_button(x, y) {
                copy_stats(hwnd);
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::{layout, GRID_ROWS};

    #[test]
    fn the_panel_height_does_not_depend_on_how_many_rows_are_filled() {
        let empty = layout(96, 80, &[]);
        let full = layout(96, 80, &[8, 7, 2, 8]);
        assert_eq!(empty.card.bottom, full.card.bottom);
        assert_eq!(full.sections.len(), GRID_ROWS.len());
        assert_eq!(full.sections[1].1.len(), 7);
    }

    #[test]
    fn extra_rows_never_spill_into_the_next_section() {
        let crowded = layout(96, 80, &[20, 0, 0, 0]);
        assert_eq!(crowded.sections[0].1.len(), GRID_ROWS[0] as usize * 2);
        assert!(crowded.sections[0].1.last().unwrap().bottom <= crowded.sections[1].0.top);
    }

    #[test]
    fn the_headset_switch_sits_above_copy_stats() {
        let placed = layout(96, 80, &[]);
        assert!(placed.headset.bottom <= placed.button.top);
        assert!(placed.headset.right - placed.headset.left > placed.button.right - placed.button.left);
    }
}
