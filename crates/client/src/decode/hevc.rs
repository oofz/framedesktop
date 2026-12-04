//! Pure HEVC Annex-B NAL unit parsing, access-unit framing, RBSP de-emulation,
//! and SPS coded-dimension extraction.

/// HEVC NAL unit types of an Annex-B buffer, in order.
pub fn nal_types(data: &[u8]) -> Vec<u8> {
    nal_units(data).into_iter().map(|(_, header, _)| (data[header] >> 1) & 0x3f).collect()
}

/// `(start code offset, NAL header offset, end)` for each NAL unit.
fn nal_units(data: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut units: Vec<(usize, usize, usize)> = Vec::new();
    let mut index = 0;
    while index + 3 <= data.len() {
        let start = if data[index..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[index..].starts_with(&[0, 0, 1]) {
            3
        } else {
            index += 1;
            continue;
        };
        if let Some(last) = units.last_mut() {
            last.2 = index;
        }
        if index + start < data.len() {
            units.push((index, index + start, data.len()));
        }
        index += start;
    }
    units
}

/// Splits an Annex-B HEVC stream into access units: `(start, end, has IRAP)`.
#[cfg_attr(not(feature = "dev"), allow(dead_code))]
pub fn access_units(data: &[u8]) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    let mut current: Option<(usize, bool, bool)> = None;
    for (start, header, _) in nal_units(data) {
        let nal = (data[header] >> 1) & 0x3f;
        let vcl = nal < 32;
        let first_slice = vcl && data.get(header + 2).is_some_and(|byte| byte & 0x80 != 0);
        let prefix = matches!(nal, 32..=35 | 39 | 41..=44 | 48..=55);
        if let Some((au_start, has_vcl, irap)) = current {
            if has_vcl && (prefix || first_slice) {
                out.push((au_start, start, irap));
                current = None;
            }
        }
        let entry = current.get_or_insert((start, false, false));
        entry.1 |= vcl;
        entry.2 |= (16..=21).contains(&nal);
    }
    if let Some((au_start, _, irap)) = current {
        out.push((au_start, data.len(), irap));
    }
    out
}

pub(crate) fn hevc_sps_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut index = 0;
    while index + 4 < data.len() {
        let start = if data[index..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[index..].starts_with(&[0, 0, 1]) {
            3
        } else {
            index += 1;
            continue;
        };
        let header = index + start;
        if header >= data.len() {
            break;
        }
        let nal_type = (data[header] >> 1) & 0x3f;
        let next = next_start(data, header + 2);
        if nal_type == 33 {
            let raw = rbsp(&data[header + 2..next]);
            if let Some(size) = sps_dimensions(&raw) {
                return Some(size);
            }
        }
        index = next;
    }
    None
}

fn next_start(data: &[u8], from: usize) -> usize {
    let mut index = from;
    while index + 3 < data.len() {
        if data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1 {
            return index;
        }
        if index + 4 <= data.len() && data[index..index + 4] == [0, 0, 0, 1] {
            return index;
        }
        index += 1;
    }
    data.len()
}

fn rbsp(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0u8;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros.saturating_add(1) } else { 0 };
    }
    out
}

fn sps_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    let mut bits = Bits { data: raw, pos: 0 };
    let _ = bits.u(4)?;
    let max_sub = bits.u(3)?;
    let _ = bits.u(1)?;
    profile_tier_level(&mut bits, true, max_sub)?;
    let _ = bits.ue()?;
    let chroma = bits.ue()?;
    if chroma == 3 {
        let _ = bits.u(1)?;
    }
    let mut width = bits.ue()?;
    let mut height = bits.ue()?;
    if bits.u(1)? == 1 {
        let (sub_w, sub_h) = match chroma {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let left = bits.ue()?;
        let right = bits.ue()?;
        let top = bits.ue()?;
        let bottom = bits.ue()?;
        width = width.saturating_sub(left.saturating_add(right).saturating_mul(sub_w));
        height = height.saturating_sub(top.saturating_add(bottom).saturating_mul(sub_h));
    }
    if (2..8192).contains(&width) && (2..8192).contains(&height) {
        Some((width, height))
    } else {
        None
    }
}

fn profile_tier_level(bits: &mut Bits<'_>, present: bool, max_sub: u32) -> Option<()> {
    if present {
        general_profile(bits)?;
    }
    let _ = bits.u(8)?;
    if max_sub > 8 {
        return None;
    }
    let mut sub_profile = [false; 8];
    let mut sub_level = [false; 8];
    for i in 0..max_sub as usize {
        sub_profile[i] = bits.u(1)? != 0;
        sub_level[i] = bits.u(1)? != 0;
    }
    if max_sub > 0 {
        for _ in max_sub..8 {
            let _ = bits.u(2)?;
        }
    }
    for i in 0..max_sub as usize {
        if sub_profile[i] {
            general_profile(bits)?;
        }
        if sub_level[i] {
            let _ = bits.u(8)?;
        }
    }
    Some(())
}

/// Profile space, tier, profile idc, 32 compatibility flags, 4 source flags,
/// 43 constraint bits, and one more flag: 88 bits whatever the profile.
fn general_profile(bits: &mut Bits<'_>) -> Option<()> {
    bits.skip(88)
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn skip(&mut self, bits: usize) -> Option<()> {
        if self.pos + bits > self.data.len() * 8 {
            return None;
        }
        self.pos += bits;
        Some(())
    }

    fn u(&mut self, bits: u32) -> Option<u32> {
        if bits > 32 {
            return None;
        }
        let mut value = 0u32;
        for _ in 0..bits {
            let byte = *self.data.get(self.pos / 8)?;
            let shift = 7 - (self.pos % 8);
            value = (value << 1) | u32::from((byte >> shift) & 1);
            self.pos += 1;
        }
        Some(value)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            Some(0)
        } else {
            Some(((1u32 << zeros) - 1).saturating_add(self.u(zeros)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_bits(out: &mut Vec<u8>, bit_pos: &mut usize, val: u32, count: u32) {
        for i in (0..count).rev() {
            if *bit_pos % 8 == 0 {
                out.push(0);
            }
            if (val >> i) & 1 != 0 {
                let idx = *bit_pos / 8;
                out[idx] |= 1 << (7 - (*bit_pos % 8));
            }
            *bit_pos += 1;
        }
    }

    fn push_ue(out: &mut Vec<u8>, bit_pos: &mut usize, val: u32) {
        let code = val + 1;
        let bits = 32 - code.leading_zeros();
        let zeros = bits - 1;
        push_bits(out, bit_pos, 0, zeros);
        push_bits(out, bit_pos, code, bits);
    }

    #[test]
    fn nal_types_and_access_units_split_irap_and_p_frames() {
        let stream = [
            // AU 0: VPS (32), SPS (33), IDR (19) with first_slice_segment_in_pic_flag=1
            0, 0, 0, 1, 32 << 1, 1, 0x00,
            0, 0, 0, 1, 33 << 1, 1, 0x00,
            0, 0, 1, 19 << 1, 1, 0x80,
            // AU 1: TRAIL_R (1) with first_slice_segment_in_pic_flag=1
            0, 0, 0, 1, 1 << 1, 1, 0x80,
        ];
        assert_eq!(nal_types(&stream), vec![32, 33, 19, 1]);
        let aus = access_units(&stream);
        assert_eq!(aus.len(), 2);
        assert!(aus[0].2);
        assert!(!aus[1].2);
        assert_eq!(aus[0].0, 0);
        assert_eq!(aus[0].1, aus[1].0);
        assert_eq!(aus[1].1, stream.len());
    }

    #[test]
    fn rbsp_removes_emulation_prevention_three_bytes() {
        assert_eq!(rbsp(&[0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x03, 0x00]), vec![0x00, 0x00, 0x01, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn hevc_sps_size_decodes_cropped_dimensions() {
        let mut raw = Vec::new();
        let mut bp = 0usize;
        push_bits(&mut raw, &mut bp, 0, 4); // vps_id
        push_bits(&mut raw, &mut bp, 0, 3); // max_sub_layers_minus1
        push_bits(&mut raw, &mut bp, 1, 1); // temporal_id_nesting
        push_bits(&mut raw, &mut bp, 0, 32);
        push_bits(&mut raw, &mut bp, 0, 32);
        push_bits(&mut raw, &mut bp, 0, 24); // general_profile (88 bits)
        push_bits(&mut raw, &mut bp, 120, 8); // general_level_idc
        push_ue(&mut raw, &mut bp, 0); // sps_id
        push_ue(&mut raw, &mut bp, 1); // chroma_format_idc = 4:2:0
        push_ue(&mut raw, &mut bp, 1920); // pic_width
        push_ue(&mut raw, &mut bp, 1088); // pic_height
        push_bits(&mut raw, &mut bp, 1, 1); // conformance_window_flag
        push_ue(&mut raw, &mut bp, 0); // left
        push_ue(&mut raw, &mut bp, 0); // right
        push_ue(&mut raw, &mut bp, 0); // top
        push_ue(&mut raw, &mut bp, 4); // bottom (4 * 2 = 8 -> 1080)

        let mut annex = vec![0, 0, 0, 1, 33 << 1, 1];
        annex.extend_from_slice(&raw);
        assert_eq!(hevc_sps_size(&annex), Some((1920, 1080)));
    }
}
