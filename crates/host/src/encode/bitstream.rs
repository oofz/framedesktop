//! HEVC Annex-B access-unit framing and NAL unit inspection.

pub(super) fn finish_access_unit(header: &[u8], data: &[u8], keyframe: bool) -> Vec<u8> {
    let annex = to_annex_b(data);
    if keyframe && !header.is_empty() && !has_parameter_set(&annex) {
        let mut out = to_annex_b(header);
        if !out.starts_with(&[0, 0, 0, 1]) && !out.starts_with(&[0, 0, 1]) {
            let mut wrapped = vec![0, 0, 0, 1];
            wrapped.extend_from_slice(&out);
            out = wrapped;
        }
        out.extend_from_slice(&annex);
        out
    } else {
        annex
    }
}

fn to_annex_b(data: &[u8]) -> Vec<u8> {
    if data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]) {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len() + 32);
    let mut index = 0;
    while index + 4 <= data.len() {
        let size = u32::from_be_bytes(data[index..index + 4].try_into().unwrap()) as usize;
        index += 4;
        if size == 0 || index + size > data.len() {
            return data.to_vec();
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[index..index + size]);
        index += size;
    }
    if out.is_empty() { data.to_vec() } else { out }
}

fn has_parameter_set(data: &[u8]) -> bool {
    nal_types(data).iter().any(|nal| matches!(nal, 32..=34))
}

/// HEVC NAL unit types of an Annex-B access unit, in order.
pub fn nal_types(data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        let start = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        if let Some(header) = data.get(i + start) {
            types.push((header >> 1) & 0x3f);
        }
        i += start + 1;
    }
    types
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_types_parses_three_and_four_byte_start_codes() {
        // VPS (32), SPS (33), PPS (34), IDR_W_RADL (19)
        let stream = [
            0, 0, 0, 1, 32 << 1, 1,
            0, 0, 1, 33 << 1, 1,
            0, 0, 0, 1, 34 << 1, 1,
            0, 0, 1, 19 << 1, 1,
        ];
        assert_eq!(nal_types(&stream), vec![32, 33, 34, 19]);
        assert!(has_parameter_set(&stream));
    }

    #[test]
    fn to_annex_b_converts_length_prefixed_and_guards_truncated_lengths() {
        // Two length-prefixed NALs: [0x40, 0x01] (len 2) and [0x26, 0x01, 0xAF] (len 3).
        let avcc = [0, 0, 0, 2, 0x40, 0x01, 0, 0, 0, 3, 0x26, 0x01, 0xAF];
        let annex = to_annex_b(&avcc);
        assert_eq!(annex, vec![0, 0, 0, 1, 0x40, 0x01, 0, 0, 0, 1, 0x26, 0x01, 0xAF]);
        assert_eq!(nal_types(&annex), vec![32, 19]);

        // Bad length falls back to returning the original slice untouched.
        let bad = [0, 0, 0, 99, 0x26, 0x01];
        assert_eq!(to_annex_b(&bad), bad);
    }

    #[test]
    fn finish_access_unit_prepends_parameter_sets_only_when_missing_on_keyframes() {
        let header = [0, 0, 0, 1, 32 << 1, 1, 0, 0, 0, 1, 33 << 1, 1];
        let idr = [0, 0, 0, 1, 19 << 1, 1, 0xAA];
        let p_frame = [0, 0, 0, 1, 1 << 1, 1, 0xBB];

        let with_hdr = finish_access_unit(&header, &idr, true);
        assert_eq!(nal_types(&with_hdr), vec![32, 33, 19]);

        // Already carrying SPS/VPS does not duplicate the header.
        let already = finish_access_unit(&header, &with_hdr, true);
        assert_eq!(already, with_hdr);

        // Non-keyframes never get parameter sets prepended.
        let non_key = finish_access_unit(&header, &p_frame, false);
        assert_eq!(non_key, p_frame);
    }
}
