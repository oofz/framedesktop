//! DPI-scaled modal layout geometry and line wrapping for the standalone
//! headset installer overlay.

use super::StepView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl PxRect {
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    #[cfg(test)]
    pub fn contains(self, inner: PxRect) -> bool {
        inner.x >= self.x && inner.y >= self.y && inner.right() <= self.right() && inner.bottom() <= self.bottom()
    }
}

pub struct ModalMetrics {
    pub margin: i32,
    pub pad: i32,
    pub gap: i32,
    pub section: i32,
    pub button_h: i32,
    pub button_pad_x: i32,
    pub button_pad_y: i32,
    pub field_h: i32,
    pub field_pad: i32,
    pub pair_code_h: i32,
    pub title_line: i32,
    pub body_line: i32,
    pub label_line: i32,
    pub title_size: i32,
    pub body_size: i32,
    pub label_size: i32,
    pub slack: i32,
}

pub fn px(dpi: u32, dp: i32) -> i32 {
    dp * dpi as i32 / 96
}

pub fn metrics(dpi: u32) -> ModalMetrics {
    ModalMetrics {
        margin: px(dpi, 16),
        pad: px(dpi, 16),
        gap: px(dpi, 8),
        section: px(dpi, 12),
        button_h: px(dpi, 40),
        button_pad_x: px(dpi, 16),
        button_pad_y: px(dpi, 8),
        field_h: px(dpi, 48),
        field_pad: px(dpi, 8),
        pair_code_h: px(dpi, 56),
        title_line: px(dpi, 28),
        body_line: px(dpi, 20),
        label_line: px(dpi, 16),
        title_size: px(dpi, 22),
        body_size: px(dpi, 14),
        label_size: px(dpi, 12),
        slack: px(dpi, 8),
    }
}

/// Top of the settings column, just under the mode card. Mirrors the host window.
pub fn mode_card_bottom(dpi: u32) -> i32 {
    let m = metrics(dpi);
    m.margin + m.pad + m.label_line + m.gap + px(dpi, 48) + m.pad
}

pub struct ModalLayout {
    pub card: PxRect,
    pub step_count: PxRect,
    pub title: PxRect,
    pub body: PxRect,
    pub pair_code: Option<PxRect>,
    pub pair_hint: Option<PxRect>,
    pub field: Option<PxRect>,
    pub field_edit: Option<PxRect>,
    pub aux: Option<PxRect>,
    #[cfg(test)]
    pub aux_label: Option<PxRect>,
    pub verb: Option<PxRect>,
    #[cfg(test)]
    pub verb_label: Option<PxRect>,
    pub button: PxRect,
    #[cfg(test)]
    pub button_label: PxRect,
    pub cancel: Option<PxRect>,
    #[cfg(test)]
    pub cancel_label: Option<PxRect>,
}

pub fn wrap_lines(text: &str, max_width: i32, measure: impl Fn(&str) -> i32) -> Vec<String> {
    let mut lines = Vec::new();
    for raw_para in text.split('\n') {
        let para = raw_para.trim();
        if para.is_empty() {
            continue;
        }
        if measure(para) <= max_width {
            lines.push(para.to_string());
            continue;
        }
        let mut line = String::new();
        for word in para.split(' ') {
            if word.is_empty() {
                continue;
            }
            if line.is_empty() {
                line = word.to_string();
                continue;
            }
            let trial = format!("{line} {word}");
            if measure(&trial) <= max_width {
                line = trial;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

pub fn layout_modal(
    scrim_w: i32,
    _scrim_h: i32,
    m: &ModalMetrics,
    view: &StepView,
    measure: &dyn Fn(&str, i32) -> i32,
) -> ModalLayout {
    let card_x = m.margin;
    let card_w = (scrim_w - 2 * m.margin).max(0);
    let inner_x = card_x + m.pad;
    let inner_w = (card_w - 2 * m.pad).max(0);
    let wrap_w = (inner_w - m.slack).max(1);
    let mut y = m.section + m.pad;

    let step_count = PxRect { x: inner_x, y, w: inner_w, h: m.label_line };
    y = step_count.bottom() + m.gap;

    let title_n = wrap_lines(view.title, wrap_w, |text| measure(text, m.title_size)).len().max(1) as i32;
    let title = PxRect { x: inner_x, y, w: inner_w, h: title_n * m.title_line };
    y = title.bottom() + m.gap;

    let body_n = wrap_lines(&view.body, wrap_w, |text| measure(text, m.body_size)).len().max(1) as i32;
    let body = PxRect { x: inner_x, y, w: inner_w, h: body_n * m.body_line };
    y = body.bottom() + m.section;

    let mut pair_code = None;
    let mut pair_hint = None;
    if !view.pair_code.is_empty() {
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.pair_code_h };
        y = rect.bottom() + m.gap;
        pair_code = Some(rect);
        if let Some(hint) = view.pair_hint {
            let hint_n = wrap_lines(hint, wrap_w, |text| measure(text, m.label_size)).len().max(1) as i32;
            let hrect = PxRect { x: inner_x, y, w: inner_w, h: hint_n * m.label_line };
            y = hrect.bottom() + m.section;
            pair_hint = Some(hrect);
        }
    }

    let mut field = None;
    let mut field_edit = None;
    if view.field {
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.field_h };
        field_edit = Some(PxRect {
            x: rect.x + m.field_pad,
            y: rect.y + m.field_pad,
            w: (rect.w - 2 * m.field_pad).max(0),
            h: (rect.h - 2 * m.field_pad).max(0),
        });
        y = rect.bottom() + m.gap;
        field = Some(rect);
    }

    let mut aux = None;
    #[cfg(test)]
    let mut aux_label = None;
    let mut verb = None;
    #[cfg(test)]
    let mut verb_label = None;
    match (view.aux, view.verb) {
        (Some(_), Some(_)) => {
            let left_w = (inner_w - m.gap) / 2;
            let right_w = inner_w - m.gap - left_w;
            let left_rect = PxRect { x: inner_x, y, w: left_w, h: m.button_h };
            let right_rect = PxRect { x: inner_x + left_w + m.gap, y, w: right_w, h: m.button_h };
            #[cfg(test)]
            {
                aux_label = Some(inset_label(left_rect, m));
                verb_label = Some(inset_label(right_rect, m));
            }
            aux = Some(left_rect);
            verb = Some(right_rect);
            y = left_rect.bottom() + m.gap;
        }
        (Some(_), None) => {
            let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
            #[cfg(test)]
            {
                aux_label = Some(inset_label(rect, m));
            }
            aux = Some(rect);
            y = rect.bottom() + m.gap;
        }
        (None, Some(_)) => {
            let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
            #[cfg(test)]
            {
                verb_label = Some(inset_label(rect, m));
            }
            verb = Some(rect);
            y = rect.bottom() + m.gap;
        }
        (None, None) => {}
    }

    let button = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
    #[cfg(test)]
    let button_label = inset_label(button, m);
    y = button.bottom();

    let mut cancel = None;
    #[cfg(test)]
    let mut cancel_label = None;
    if view.cancel.is_some() {
        y += m.gap;
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
        #[cfg(test)]
        {
            cancel_label = Some(inset_label(rect, m));
        }
        cancel = Some(rect);
        y = rect.bottom();
    }

    y += m.pad;
    let card = PxRect { x: card_x, y: m.section, w: card_w, h: y - m.section };

    ModalLayout {
        card,
        step_count,
        title,
        body,
        pair_code,
        pair_hint,
        field,
        field_edit,
        aux,
        #[cfg(test)]
        aux_label,
        verb,
        #[cfg(test)]
        verb_label,
        button,
        #[cfg(test)]
        button_label,
        cancel,
        #[cfg(test)]
        cancel_label,
    }
}

#[cfg(test)]
fn inset_label(button: PxRect, m: &ModalMetrics) -> PxRect {
    PxRect {
        x: button.x + m.button_pad_x,
        y: button.y + m.button_pad_y,
        w: (button.w - 2 * m.button_pad_x).max(0),
        h: (button.h - 2 * m.button_pad_y).max(0),
    }
}

/// Width and height of the overlay on the standalone window, under the mode card.
#[cfg(test)]
pub(crate) fn standalone_scrim_px(dpi: u32) -> (i32, i32) {
    let p = |dp| px(dpi, dp);
    let margin = p(16);
    let pad = p(16);
    let label = p(16);
    let gap = p(8);
    let field = p(48);
    let row = p(8);
    let section = p(12);
    let width = margin + pad + p(320) + pad + margin;
    let mode_h = pad + label + gap + field + pad;
    let mut y = margin + mode_h + section;
    let connection_h = pad + label + gap + label + row + field + pad;
    y += connection_h + section;
    let picture_h = pad + label + gap + label + gap + field + pad + row + label + gap + field;
    y += picture_h + section;
    let display_h = pad + label + gap + label + gap + field + row + field + row + label + gap + field + pad;
    y += display_h + section;
    y += pad + field + pad + section;
    let client_h = y + margin;
    (width, client_h - (margin + mode_h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headsetinstall::{
        step_view, ClientPresence, InstallError, Operation, Step, NOTICE_ADDRESS,
        NOTICE_AUTH_FAILED, NOTICE_COPY, NOTICE_PAIR, NOTICE_PASSWORD, NOTICE_REFUSED,
        NOTICE_REMOVE, NOTICE_REMOVED, NOTICE_TRANSPORT, NOTICE_UNREACHABLE,
    };

    #[test]
    fn wrap_lines_preserves_paragraphs_and_splits_on_width() {
        let lines = wrap_lines("one two three\n\nfour five", 8, |s| s.len() as i32);
        assert_eq!(lines, vec!["one two", "three", "four", "five"]);
    }

    #[test]
    fn button_label_and_step_text_do_not_clip() {
        let face = crate::font::regular();
        let measure = |text: &str, size: i32| face.width(text, size as f32);
        let host_key_notice = InstallError::HostKeyChanged {
            host: "10.35.78.1".to_string(),
            expected: "SHA256:old".to_string(),
            actual: "SHA256:qVyDqo6Xp8APU0vs8kYOwQQWEiQ2uww3izHQpjkxEy0".to_string(),
        }
        .notice(Operation::Install);
        let notices: Vec<&str> = vec![
            "",
            NOTICE_ADDRESS,
            NOTICE_PASSWORD,
            NOTICE_PAIR,
            NOTICE_UNREACHABLE,
            NOTICE_REFUSED,
            NOTICE_AUTH_FAILED,
            NOTICE_COPY,
            NOTICE_REMOVE,
            NOTICE_TRANSPORT,
            NOTICE_REMOVED,
            host_key_notice.as_str(),
        ];
        for dpi in [96u32, 120, 144, 192] {
            let m = metrics(dpi);
            let (scrim_w, scrim_h) = standalone_scrim_px(dpi);
            assert!(m.pad > 0 && m.button_pad_x > 0 && m.button_pad_y > 0);
            assert!(m.button_h - 2 * m.button_pad_y >= m.body_line);
            for step in Step::ALL {
                for operation in [Operation::Install, Operation::Update, Operation::Remove] {
                    for presence in [ClientPresence::Absent, ClientPresence::Mismatch, ClientPresence::Compatible] {
                        for candidates in [0usize, 1, 2] {
                            for busy in [false, true] {
                                for pending_trust in [false, true] {
                                    for (pair_code, shortcut_in_steam, paired_waiting) in [
                                        ("", true, false),
                                        ("482915", true, false),
                                        ("482915", false, false),
                                        ("", false, false),
                                        ("", true, true),
                                    ] {
                                        for quick_update in [false, true] {
                                            for dismissible in [false, true] {
                                                for notice in &notices {
                                                    let view = step_view(
                                                        step,
                                                        operation,
                                                        presence,
                                                        candidates,
                                                        notice,
                                                        !notice.is_empty(),
                                                        pending_trust,
                                                        busy,
                                                        pair_code,
                                                        shortcut_in_steam,
                                                        paired_waiting,
                                                        quick_update,
                                                        dismissible,
                                                        "10.35.78.1",
                                                    );
                                                    let layout = layout_modal(scrim_w, scrim_h, &m, &view, &measure);
                                                    assert!(
                                                        layout.card.bottom() <= scrim_h,
                                                        "card spills at {dpi} dpi: {} / {}",
                                                        view.title,
                                                        view.body
                                                    );
                                                    assert!(layout.card.right() <= scrim_w);
                                                    assert!(layout.card.contains(layout.step_count));
                                                    assert!(layout.card.contains(layout.title));
                                                    assert!(layout.card.contains(layout.body));
                                                    assert!(layout.card.contains(layout.button));
                                                    assert!(layout.step_count.x >= layout.card.x + m.pad);
                                                    assert!(layout.title.x >= layout.card.x + m.pad);
                                                    assert!(layout.title.right() <= layout.card.right() - m.pad);
                                                    assert!(layout.body.right() <= layout.card.right() - m.pad);
                                                    assert!(layout.button.contains(layout.button_label));
                                                    assert!(layout.button_label.x >= layout.button.x + m.button_pad_x);
                                                    assert!(layout.button_label.right() <= layout.button.right() - m.button_pad_x);
                                                    assert!(layout.button_label.y >= layout.button.y + m.button_pad_y);
                                                    assert!(layout.button_label.bottom() <= layout.button.bottom() - m.button_pad_y);
                                                    assert!(layout.button_label.h >= m.body_line);
                                                    if let Some(code_rect) = layout.pair_code {
                                                        assert!(layout.card.contains(code_rect));
                                                    }
                                                    if let Some(hint_rect) = layout.pair_hint {
                                                        assert!(layout.card.contains(hint_rect));
                                                        let hint = view.pair_hint.unwrap();
                                                        assert!(!hint.contains('\u{2014}') && !hint.contains('\u{2013}'));
                                                        for line in wrap_lines(hint, (hint_rect.w - m.slack).max(1), |text| {
                                                            measure(text, m.label_size)
                                                        }) {
                                                            assert!(measure(&line, m.label_size) <= hint_rect.w, "{line}");
                                                        }
                                                    }
                                                    if let (Some(field), Some(edit)) = (layout.field, layout.field_edit) {
                                                        assert!(layout.card.contains(field));
                                                        assert!(field.contains(edit));
                                                        assert!(edit.x >= field.x + m.field_pad);
                                                        assert!(edit.right() <= field.right() - m.field_pad);
                                                    }
                                                    if let (Some(aux), Some(label)) = (layout.aux, layout.aux_label) {
                                                        assert!(layout.card.contains(aux));
                                                        assert!(aux.contains(label));
                                                        assert!(label.x >= aux.x + m.button_pad_x);
                                                        assert!(label.right() <= aux.right() - m.button_pad_x);
                                                    }
                                                    if let (Some(verb), Some(label)) = (layout.verb, layout.verb_label) {
                                                        assert!(layout.card.contains(verb));
                                                        assert!(verb.contains(label));
                                                        assert!(label.x >= verb.x + m.button_pad_x);
                                                        assert!(label.right() <= verb.right() - m.button_pad_x);
                                                    }
                                                    if let (Some(cancel), Some(label)) = (layout.cancel, layout.cancel_label) {
                                                        assert!(layout.card.contains(cancel));
                                                        assert!(cancel.contains(label));
                                                        assert!(label.x >= cancel.x + m.button_pad_x);
                                                        assert!(label.right() <= cancel.right() - m.button_pad_x);
                                                    }
                                                    let wrap_w = (layout.title.w - m.slack).max(1);
                                                    for line in wrap_lines(view.title, wrap_w, |text| measure(text, m.title_size)) {
                                                        assert!(measure(&line, m.title_size) <= layout.title.w, "{line}");
                                                    }
                                                    for line in wrap_lines(&view.body, (layout.body.w - m.slack).max(1), |text| {
                                                        measure(text, m.body_size)
                                                    }) {
                                                        assert!(measure(&line, m.body_size) <= layout.body.w, "{line}");
                                                    }
                                                    for line in wrap_lines(&view.step_count(), (layout.step_count.w - m.slack).max(1), |text| {
                                                        measure(text, m.label_size)
                                                    }) {
                                                        assert!(measure(&line, m.label_size) <= layout.step_count.w, "{line}");
                                                    }
                                                    assert!(measure(view.button, m.body_size) <= layout.button_label.w, "{}", view.button);
                                                    if let Some(aux) = view.aux {
                                                        assert!(measure(aux, m.body_size) <= layout.aux_label.unwrap().w, "{aux}");
                                                    }
                                                    if let Some(verb) = view.verb {
                                                        assert!(measure(verb, m.body_size) <= layout.verb_label.unwrap().w, "{verb}");
                                                    }
                                                    if let Some(cancel) = view.cancel {
                                                        assert!(measure(cancel, m.body_size) <= layout.cancel_label.unwrap().w, "{cancel}");
                                                    }
                                                    for text in [view.title, view.body.as_str(), view.button, view.step_count().as_str()] {
                                                        assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'), "{text}");
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
