//! Host window card layout construction and settings-sheet toggling.

use std::sync::atomic::Ordering;
use std::sync::Mutex;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, ShowWindow, BS_OWNERDRAW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOW, WS_TABSTOP,
};

use crate::control::ControlHub;

use super::paint::{apply_window_frame, subclass_settings};
use super::widgets::{owner_button, slider, tonal_button};
use super::{
    bits, child, combo, fill_choices, install_material_font, installoverlay, linktext, linkview, m3,
    paircode, px, rect, redraw, refresh, remember_fonts, resize_to_client, type_font, widget,
    FIELD_H, FIELD_W, GAP, ID_ADD_SCREEN, ID_AUDIO, ID_CHECK_UPDATE, ID_ENCODER, ID_FPS,
    ID_HEADSET_APP, ID_LIGHT_MODE, ID_LINK_DEBUG, ID_MODE_SCENE, ID_MODE_STREAM, ID_MONITOR,
    ID_QUALITY, ID_REMOVE_SCREEN, ID_SETTINGS, ID_STARTUP, ID_STATUS, ID_UPDATE, LABEL_H, LAYOUT,
    Layout, MARGIN, MODEL, PAD, QUALITY_NAMES, ROW, SECTION, SETTINGS_SHEET_OPEN, SS_CENTERIMAGE,
    STARTUP_ON,
};

#[derive(Clone)]
struct SheetGeom {
    dpi: u32,
    width: i32,
    closed_h: i32,
    open_h: i32,
    closed_update_h: i32,
    open_update_h: i32,
    btn_x: i32,
    closed_btn_y: i32,
    open_btn_y: i32,
    closed_update_y: i32,
    open_update_y: i32,
    main_layout: Layout,
    sheet_layout: Layout,
}

static SHEET_GEOM: Mutex<Option<SheetGeom>> = Mutex::new(None);
static UPDATE_BTN_VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn install(hwnd: HWND, scene: bool, hub: &std::sync::Arc<ControlHub>) {
    if let Ok(mut model) = MODEL.lock() {
        model.scene = scene;
        model.overlay = crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
    }
    if let Ok(settings) = hub.settings.lock() {
        STARTUP_ON.store(settings.get("start_with_windows") == Some("1"), Ordering::Relaxed);
    }
    install_material_font();
    apply_window_frame(hwnd);
    subclass_settings(hwnd);
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let title_font = type_font(dpi, m3::TITLE_SMALL);
    let label_font = type_font(dpi, m3::LABEL_MEDIUM);
    let body_font = type_font(dpi, m3::BODY_MEDIUM);
    remember_fonts(&title_font, &label_font, &body_font);
    let margin = px(dpi, MARGIN);
    let pad = px(dpi, PAD);
    let field_w = px(dpi, FIELD_W);
    let card_w = pad + field_w + pad;
    let x = margin + pad;
    let label_h = px(dpi, LABEL_H);
    let gap = px(dpi, GAP);
    let field_h = px(dpi, FIELD_H);
    let row = px(dpi, ROW);
    let section = px(dpi, SECTION);
    let mut y = margin;
    let mut cards = Vec::new();
    let mut titles = Vec::new();
    let mut labels = Vec::new();

    let mode_h = pad + label_h + gap + field_h + pad;
    cards.push(rect(margin, y, card_w, mode_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Mode".to_string()));
    let mode_y = y + pad + label_h + gap;
    let half = (field_w - gap) / 2;
    tonal_button(hwnd, x, mode_y, half, field_h, ID_MODE_SCENE, "SteamVR", &body_font);
    tonal_button(hwnd, x + half + gap, mode_y, half, field_h, ID_MODE_STREAM, "Standalone", &body_font);
    y += mode_h + section;
    let sheet_y = y;

    let status_h = px(dpi, LABEL_H);
    // Scene and dashboard mode have no stream counters, so the details
    // switch and the side panel are left out instead of opening empty.
    let show_details = linktext::show_connection_details(
        scene || crate::state::OVERLAY_MODE.load(Ordering::Relaxed),
        false,
    );
    let connection_body = if show_details { status_h + row + field_h } else { status_h };
    let connection_h = pad + label_h + gap + connection_body + pad;
    cards.push(rect(margin, y, card_w, connection_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Connection".to_string()));
    widget(
        hwnd,
        "STATIC",
        "",
        bits(SS_CENTERIMAGE as u32),
        x,
        y + pad + label_h + gap,
        field_w,
        status_h,
        ID_STATUS,
        &body_font,
    );
    if show_details {
        let details_y = y + pad + label_h + gap + status_h + row;
        let details = widget(
            hwnd,
            "BUTTON",
            "",
            bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
            x,
            details_y,
            field_w,
            field_h,
            ID_LINK_DEBUG,
            &body_font,
        );
        if let Some(details) = details {
            owner_button(details);
        }
        paircode::install(hwnd, rect(x, y + pad + label_h + gap, field_w, status_h + row + field_h));
    }
    y += connection_h + section;

    // SteamVR carries its own picture. The encoder choice is the standalone stream.
    let show_encoder = !scene;
    let mut picture_h = pad + label_h + gap + label_h + gap + field_h + pad;
    if show_encoder {
        picture_h += row + label_h + gap + field_h;
    }
    cards.push(rect(margin, y, card_w, picture_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Picture".to_string()));
    let mut inner = y + pad + label_h + gap;
    labels.push((rect(x, inner, field_w, label_h), "Quality".to_string()));
    inner += label_h + gap;
    slider(hwnd, x, inner, field_w, field_h, ID_QUALITY, QUALITY_NAMES.len(), &body_font);
    if show_encoder {
        inner += field_h + row;
        labels.push((rect(x, inner, field_w, label_h), "Encoder".to_string()));
        inner += label_h + gap;
        combo(hwnd, x, inner, field_w, field_h, ID_ENCODER, &body_font);
    }
    y += picture_h + section;

    let display_h = pad
        + label_h
        + gap
        + label_h
        + gap
        + field_h
        + row
        + field_h
        + row
        + label_h
        + gap
        + field_h
        + pad;
    cards.push(rect(margin, y, card_w, display_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Display".to_string()));
    inner = y + pad + label_h + gap;
    labels.push((rect(x, inner, field_w, label_h), "Monitor".to_string()));
    inner += label_h + gap;
    combo(hwnd, x, inner, field_w, field_h, ID_MONITOR, &body_font);
    inner += field_h + row;
    tonal_button(hwnd, x, inner, half, field_h, ID_ADD_SCREEN, "Add screen", &body_font);
    tonal_button(hwnd, x + half + gap, inner, half, field_h, ID_REMOVE_SCREEN, "Remove screen", &body_font);
    inner += field_h + row;
    labels.push((rect(x, inner, field_w, label_h), "Audio route".to_string()));
    inner += label_h + gap;
    combo(hwnd, x, inner, field_w, field_h, ID_AUDIO, &body_font);
    y += display_h + section;

    let settings_h = pad + field_h + pad;
    let closed_btn_y = y + pad;
    cards.push(rect(margin, y, card_w, settings_h));
    tonal_button(hwnd, x, closed_btn_y, field_w, field_h, ID_SETTINGS, "Settings", &body_font);
    let closed_footer_y = y + settings_h + gap;
    let version_text = format!("v{}", crate::updater::current_version());
    labels.push((rect(x, closed_footer_y, field_w, label_h), version_text.clone()));
    let closed_h = closed_footer_y + label_h + margin;
    let closed_update_h = closed_footer_y + field_h + margin;

    tonal_button(hwnd, x, closed_footer_y, field_w, field_h, ID_UPDATE, "", &body_font);
    if let Some(btn) = child(hwnd, ID_UPDATE) {
        let _ = unsafe { ShowWindow(btn, SW_HIDE) };
    }

    let show_headset_btn = !scene && !crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
    let general_h = pad
        + label_h
        + gap
        + field_h
        + row
        + field_h
        + row
        + field_h
        + row
        + field_h
        + if show_headset_btn { row + field_h } else { 0 }
        + pad;
    let general_card = rect(margin, sheet_y, card_w, general_h);
    let general_title = (rect(x, sheet_y + pad, field_w, label_h), "General".to_string());
    let switch_y = sheet_y + pad + label_h + gap;
    let light = widget(
        hwnd,
        "BUTTON",
        "",
        bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
        x,
        switch_y,
        field_w,
        field_h,
        ID_LIGHT_MODE,
        &body_font,
    );
    if let Some(light) = light {
        owner_button(light);
        let _ = unsafe { ShowWindow(light, SW_HIDE) };
    }
    let switch = widget(
        hwnd,
        "BUTTON",
        "",
        bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
        x,
        switch_y + field_h + row,
        field_w,
        field_h,
        ID_STARTUP,
        &body_font,
    );
    if let Some(switch) = switch {
        owner_button(switch);
        let _ = unsafe { ShowWindow(switch, SW_HIDE) };
    }
    let fps = widget(
        hwnd,
        "BUTTON",
        "",
        bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
        x,
        switch_y + 2 * (field_h + row),
        field_w,
        field_h,
        ID_FPS,
        &body_font,
    );
    if let Some(fps) = fps {
        owner_button(fps);
        let _ = unsafe { ShowWindow(fps, SW_HIDE) };
    }
    tonal_button(
        hwnd,
        x,
        switch_y + 3 * (field_h + row),
        field_w,
        field_h,
        ID_CHECK_UPDATE,
        "Check for updates",
        &body_font,
    );
    if let Some(btn) = child(hwnd, ID_CHECK_UPDATE) {
        let _ = unsafe { ShowWindow(btn, SW_HIDE) };
    }
    if show_headset_btn {
        tonal_button(
            hwnd,
            x,
            switch_y + 4 * (field_h + row),
            field_w,
            field_h,
            ID_HEADSET_APP,
            "Headset app",
            &body_font,
        );
        if let Some(btn) = child(hwnd, ID_HEADSET_APP) {
            let _ = unsafe { ShowWindow(btn, SW_HIDE) };
        }
    }
    let open_card_y = sheet_y + general_h + section;
    let open_btn_y = open_card_y + pad;
    let open_footer_y = open_card_y + settings_h + gap;
    let open_h = open_footer_y + label_h + margin;
    let open_update_h = open_footer_y + field_h + margin;
    let main_layout = Layout { cards: cards.clone(), titles: titles.clone(), labels: labels.clone() };
    let sheet_layout = Layout {
        cards: vec![cards[0], general_card, rect(margin, open_card_y, card_w, settings_h)],
        titles: vec![titles[0].clone(), general_title],
        labels: vec![(rect(x, open_footer_y, field_w, label_h), version_text)],
    };
    SETTINGS_SHEET_OPEN.store(false, Ordering::Relaxed);
    UPDATE_BTN_VISIBLE.store(false, Ordering::Relaxed);
    if let Ok(mut geom) = SHEET_GEOM.lock() {
        *geom = Some(SheetGeom {
            dpi,
            width: margin + card_w + margin,
            closed_h,
            open_h,
            closed_update_h,
            open_update_h,
            btn_x: x,
            closed_btn_y,
            open_btn_y,
            closed_update_y: closed_footer_y,
            open_update_y: open_footer_y,
            main_layout: main_layout.clone(),
            sheet_layout,
        });
    }
    y = closed_h - margin;

    if let Ok(mut layout) = LAYOUT.lock() {
        *layout = main_layout;
    }
    fill_choices(hwnd);
    if let Ok(mut model) = MODEL.lock() {
        model.scene = scene;
        model.overlay = crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
        model.shown_light_mode = Some(crate::state::LIGHT_MODE.load(Ordering::Relaxed));
        model.ready = true;
    }
    if show_details {
        linkview::install(hwnd, dpi, margin + card_w + margin, y + margin);
    }
    refresh(hwnd, hub);
    resize_to_client(hwnd, dpi, margin + card_w + margin, y + margin);
    redraw::invalidate_all(hwnd);
    installoverlay::open_if_needed(hwnd, scene, hub);
}

pub(crate) fn apply_sheet_visibility(hwnd: HWND) {
    let open = SETTINGS_SHEET_OPEN.load(Ordering::Relaxed);
    let pairing = paircode::active();
    let set = |id: i32, visible: bool| {
        if let Some(ctrl) = child(hwnd, id) {
            unsafe {
                let _ = ShowWindow(ctrl, if visible { SW_SHOW } else { SW_HIDE });
            }
        }
    };
    for id in [ID_MODE_SCENE, ID_MODE_STREAM, ID_SETTINGS] {
        set(id, true);
    }
    for id in [ID_ENCODER, ID_MONITOR, ID_QUALITY, ID_AUDIO, ID_ADD_SCREEN, ID_REMOVE_SCREEN] {
        set(id, !open);
    }
    for id in [ID_STATUS, ID_LINK_DEBUG] {
        set(id, !open && !pairing);
    }
    set(paircode::ID_PAIR_CODE, !open && pairing);
    for id in [ID_LIGHT_MODE, ID_STARTUP, ID_FPS, ID_CHECK_UPDATE, ID_HEADSET_APP] {
        set(id, open);
    }
    set(ID_UPDATE, UPDATE_BTN_VISIBLE.load(Ordering::Relaxed));
}

pub(crate) fn sync_update_footer(hwnd: HWND, visible: bool) {
    let prev = UPDATE_BTN_VISIBLE.swap(visible, Ordering::Relaxed);
    if prev == visible {
        return;
    }
    let open = SETTINGS_SHEET_OPEN.load(Ordering::Relaxed);
    let geom = SHEET_GEOM.lock().ok().and_then(|guard| guard.clone());
    let Some(geom) = geom else {
        return;
    };
    if let Some(btn) = child(hwnd, ID_UPDATE) {
        unsafe {
            let _ = SetWindowPos(
                btn,
                None,
                geom.btn_x,
                if open { geom.open_update_y } else { geom.closed_update_y },
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(btn, if visible { SW_SHOW } else { SW_HIDE });
        }
    }
    let height = match (open, visible) {
        (true, true) => geom.open_update_h,
        (true, false) => geom.open_h,
        (false, true) => geom.closed_update_h,
        (false, false) => geom.closed_h,
    };
    resize_to_client(hwnd, geom.dpi, geom.width, height);
    redraw::invalidate_all(hwnd);
}

pub fn open_headset_app(hwnd: HWND, hub: &std::sync::Arc<ControlHub>) {
    if SETTINGS_SHEET_OPEN.load(Ordering::Relaxed) {
        toggle_settings_sheet(hwnd);
    }
    installoverlay::open_manual(hwnd, hub);
}

pub fn on_update_click(hwnd: HWND, hub: &std::sync::Arc<ControlHub>) {
    if crate::updater::snapshot().button_label().is_some() {
        crate::updater::start_install();
    } else if crate::state::headset_update_available() {
        open_headset_app(hwnd, hub);
    }
}

pub(crate) fn toggle_settings_sheet(hwnd: HWND) {
    let open = !SETTINGS_SHEET_OPEN.load(Ordering::Relaxed);
    SETTINGS_SHEET_OPEN.store(open, Ordering::Relaxed);
    if open && linkview::enabled() {
        linkview::toggle(hwnd);
    }
    let geom = SHEET_GEOM.lock().ok().and_then(|guard| guard.clone());
    let Some(geom) = geom else {
        return;
    };
    if let Ok(mut layout) = LAYOUT.lock() {
        *layout = if open { geom.sheet_layout } else { geom.main_layout };
    }
    if let Some(btn) = child(hwnd, ID_SETTINGS) {
        unsafe {
            let _ = SetWindowPos(
                btn,
                None,
                geom.btn_x,
                if open { geom.open_btn_y } else { geom.closed_btn_y },
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    let update_visible = UPDATE_BTN_VISIBLE.load(Ordering::Relaxed);
    if let Some(btn) = child(hwnd, ID_UPDATE) {
        unsafe {
            let _ = SetWindowPos(
                btn,
                None,
                geom.btn_x,
                if open { geom.open_update_y } else { geom.closed_update_y },
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    apply_sheet_visibility(hwnd);
    let height = match (open, update_visible) {
        (true, true) => geom.open_update_h,
        (true, false) => geom.open_h,
        (false, true) => geom.closed_update_h,
        (false, false) => geom.closed_h,
    };
    resize_to_client(hwnd, geom.dpi, geom.width, height);
    redraw::invalidate_all(hwnd);
}
