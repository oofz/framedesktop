//! What a keyframe's parameter sets tell the decoder. The headset's decoder
//! sizes its capture buffer pool from the picture buffer the SPS asks for,
//! and an H.264 SPS that leaves it out asks for the level's maximum.

use std::fmt;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParamSets {
    pub codec: &'static str,
    pub level: u32,
    /// H.264 `max_num_ref_frames`.
    pub max_refs: Option<u32>,
    /// H.264 VUI `max_dec_frame_buffering`, or HEVC
    /// `sps_max_dec_pic_buffering_minus1 + 1`.
    pub dpb: Option<u32>,
    pub reorder: Option<u32>,
    /// H.264 PPS `entropy_coding_mode_flag`.
    pub cabac: Option<bool>,
}

impl fmt::Display for ParamSets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = |value: Option<u32>| value.map_or("unset".to_string(), |v| v.to_string());
        write!(f, "{} level={} refs={} dpb={} reorder={}", self.codec, self.level, show(self.max_refs), show(self.dpb), show(self.reorder))?;
        match self.cabac {
            Some(true) => write!(f, " entropy=cabac"),
            Some(false) => write!(f, " entropy=cavlc"),
            None => Ok(()),
        }
    }
}

/// The parameter sets in an Annex B access unit, `None` without an SPS.
pub fn read(data: &[u8]) -> Option<ParamSets> {
    let mut found: Option<ParamSets> = None;
    let mut cabac = None;
    for nal in nal_units(data) {
        let (Some(&first), second) = (nal.first(), nal.get(1).copied()) else { continue };
        if matches!(first, 0x40 | 0x42 | 0x44) && second == Some(1) {
            if first == 0x42 {
                found = found.or_else(|| hevc_sps(&mut Bits::new(&nal[2..])));
            }
        } else if first & 0x80 == 0 && first >> 5 != 0 {
            match first & 0x1f {
                7 => found = found.or_else(|| h264_sps(&mut Bits::new(&nal[1..]))),
                8 => cabac = cabac.or_else(|| h264_pps_cabac(&mut Bits::new(&nal[1..]))),
                _ => {}
            }
        }
    }
    found.map(|sets| ParamSets { cabac: if sets.codec == "h264" { cabac } else { None }, ..sets })
}

fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts.iter().skip(1).map(|&next| next - 3).chain(std::iter::once(data.len())).collect();
    starts.into_iter().zip(ends).map(move |(start, end)| {
        let mut end = end;
        while end > start && data[end - 1] == 0 {
            end -= 1;
        }
        &data[start..end]
    })
}

fn h264_sps(b: &mut Bits) -> Option<ParamSets> {
    let profile = b.bits(8)?;
    b.skip(8)?;
    let level = b.bits(8)?;
    b.ue()?;
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        let chroma = b.ue()?;
        if chroma == 3 {
            b.skip(1)?;
        }
        b.ue()?;
        b.ue()?;
        b.skip(1)?;
        if b.flag()? {
            for list in 0..if chroma == 3 { 12 } else { 8 } {
                if b.flag()? {
                    skip_scaling_list(b, if list < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    b.ue()?;
    match b.ue()? {
        0 => {
            b.ue()?;
        }
        1 => {
            b.skip(1)?;
            b.se()?;
            b.se()?;
            for _ in 0..b.ue()?.min(255) {
                b.se()?;
            }
        }
        _ => {}
    }
    let max_refs = b.ue()?;
    b.skip(1)?;
    b.ue()?;
    b.ue()?;
    if !b.flag()? {
        b.skip(1)?;
    }
    b.skip(1)?;
    if b.flag()? {
        for _ in 0..4 {
            b.ue()?;
        }
    }
    let mut sets = ParamSets { codec: "h264", level, max_refs: Some(max_refs), ..Default::default() };
    if b.flag()? {
        if b.flag()? && b.bits(8)? == 255 {
            b.skip(32)?;
        }
        if b.flag()? {
            b.skip(1)?;
        }
        if b.flag()? {
            b.skip(4)?;
            if b.flag()? {
                b.skip(24)?;
            }
        }
        if b.flag()? {
            b.ue()?;
            b.ue()?;
        }
        if b.flag()? {
            b.skip(65)?;
        }
        let nal_hrd = b.flag()?;
        if nal_hrd {
            skip_hrd(b)?;
        }
        let vcl_hrd = b.flag()?;
        if vcl_hrd {
            skip_hrd(b)?;
        }
        if nal_hrd || vcl_hrd {
            b.skip(1)?;
        }
        b.skip(1)?;
        if b.flag()? {
            b.skip(1)?;
            for _ in 0..4 {
                b.ue()?;
            }
            sets.reorder = Some(b.ue()?);
            sets.dpb = Some(b.ue()?);
        }
    }
    Some(sets)
}

fn skip_scaling_list(b: &mut Bits, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            next = (last + b.se()? + 256).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

fn skip_hrd(b: &mut Bits) -> Option<()> {
    let count = b.ue()?.min(31);
    b.skip(8)?;
    for _ in 0..=count {
        b.ue()?;
        b.ue()?;
        b.skip(1)?;
    }
    b.skip(20)
}

fn h264_pps_cabac(b: &mut Bits) -> Option<bool> {
    b.ue()?;
    b.ue()?;
    b.flag()
}

fn hevc_sps(b: &mut Bits) -> Option<ParamSets> {
    b.skip(4)?;
    let sub_layers = b.bits(3)? as usize;
    b.skip(1)?;
    b.skip(2 + 1 + 5 + 32 + 48)?;
    let level = b.bits(8)?;
    let mut present = [(false, false); 8];
    for layer in present.iter_mut().take(sub_layers) {
        *layer = (b.flag()?, b.flag()?);
    }
    if sub_layers > 0 {
        b.skip(2 * (8 - sub_layers))?;
    }
    for &(profile, level) in present.iter().take(sub_layers) {
        if profile {
            b.skip(88)?;
        }
        if level {
            b.skip(8)?;
        }
    }
    b.ue()?;
    if b.ue()? == 3 {
        b.skip(1)?;
    }
    b.ue()?;
    b.ue()?;
    if b.flag()? {
        for _ in 0..4 {
            b.ue()?;
        }
    }
    b.ue()?;
    b.ue()?;
    b.ue()?;
    let first = if b.flag()? { 0 } else { sub_layers };
    let mut sets = ParamSets { codec: "hevc", level, ..Default::default() };
    for _ in first..=sub_layers {
        sets.dpb = Some(b.ue()? + 1);
        sets.reorder = Some(b.ue()?);
        b.ue()?;
    }
    Some(sets)
}

/// RBSP bits with the emulation prevention bytes removed.
struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    fn new(payload: &[u8]) -> Self {
        let mut data = Vec::with_capacity(payload.len());
        let mut zeros = 0;
        for &byte in payload {
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            data.push(byte);
        }
        Self { data, pos: 0 }
    }

    fn flag(&mut self) -> Option<bool> {
        let byte = *self.data.get(self.pos / 8)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(bit == 1)
    }

    fn bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            value = value << 1 | u32::from(self.flag()?);
        }
        Some(value)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.pos += count;
        (self.pos <= self.data.len() * 8).then_some(())
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u64 << zeros) - 1 + u64::from(self.bits(zeros)?)) as u32)
    }

    fn se(&mut self) -> Option<i32> {
        let code = i64::from(self.ue()?);
        Some(if code % 2 == 1 { ((code + 1) / 2) as i32 } else { (-code / 2) as i32 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Writer {
        bits: Vec<bool>,
    }

    impl Writer {
        fn u(&mut self, count: u32, value: u64) -> &mut Self {
            for shift in (0..count).rev() {
                self.bits.push(value >> shift & 1 == 1);
            }
            self
        }

        fn ue(&mut self, value: u32) -> &mut Self {
            let code = u64::from(value) + 1;
            let width = 64 - code.leading_zeros();
            self.u(width - 1, 0).u(width, code)
        }

        /// Stop bit, byte alignment, and emulation prevention, as an Annex B unit.
        fn unit(&mut self, header: &[u8]) -> Vec<u8> {
            self.bits.push(true);
            while self.bits.len() % 8 != 0 {
                self.bits.push(false);
            }
            let mut out = vec![0, 0, 0, 1];
            out.extend_from_slice(header);
            let mut zeros = 0;
            for chunk in self.bits.chunks(8) {
                let byte = chunk.iter().fold(0u8, |acc, &bit| acc << 1 | u8::from(bit));
                if zeros >= 2 && byte <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                zeros = if byte == 0 { zeros + 1 } else { 0 };
                out.push(byte);
            }
            out
        }
    }

    fn h264_sps(restrict: bool) -> Vec<u8> {
        let mut w = Writer::default();
        w.u(8, 100).u(8, 0).u(8, 60).ue(0).ue(1).ue(0).ue(0).u(1, 0).u(1, 0);
        w.ue(0).ue(2).ue(3).u(1, 0).ue(214).ue(89).u(1, 1).u(1, 1).u(1, 0);
        // VUI: full-range BT.709 signal and timing, then the restriction.
        w.u(1, 1).u(1, 0).u(1, 0).u(1, 1).u(3, 5).u(1, 1).u(1, 1).u(24, 0x01_01_01);
        w.u(1, 0).u(1, 1).u(32, 1).u(32, 288).u(1, 1).u(1, 0).u(1, 0).u(1, 0);
        w.u(1, u64::from(restrict));
        if restrict {
            w.u(1, 1).ue(2).ue(1).ue(16).ue(16).ue(0).ue(3);
        }
        w.unit(&[0x67])
    }

    #[test]
    fn reads_the_h264_picture_buffer_and_entropy_coder() {
        let mut stream = h264_sps(true);
        stream.extend(Writer::default().ue(0).ue(0).u(1, 0).unit(&[0x68]));
        stream.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84]);
        let sets = read(&stream).expect("sps");
        assert_eq!(sets, ParamSets { codec: "h264", level: 60, max_refs: Some(3), dpb: Some(3), reorder: Some(0), cabac: Some(false) });
        assert_eq!(sets.to_string(), "h264 level=60 refs=3 dpb=3 reorder=0 entropy=cavlc");

        let unrestricted = read(&h264_sps(false)).expect("sps");
        assert_eq!((unrestricted.max_refs, unrestricted.dpb, unrestricted.cabac), (Some(3), None, None));
    }

    #[test]
    fn reads_the_hevc_picture_buffer() {
        let mut w = Writer::default();
        w.u(4, 0).u(3, 0).u(1, 1).u(2, 0).u(1, 0).u(5, 1).u(32, 0x6000_0000).u(4, 0b1001).u(44, 0).u(8, 156);
        w.ue(0).ue(1).ue(3440).ue(1440).u(1, 0).ue(0).ue(0).ue(4).u(1, 1).ue(4).ue(0).ue(0);
        let mut stream = Writer::default().u(16, 0x0c01).unit(&[0x40, 0x01]);
        stream.extend(w.unit(&[0x42, 0x01]));
        let sets = read(&stream).expect("sps");
        assert_eq!(sets, ParamSets { codec: "hevc", level: 156, dpb: Some(5), reorder: Some(0), ..Default::default() });
        assert!(stream.windows(3).any(|w| w == [0, 0, 3]), "the test stream exercises emulation prevention");
    }

    #[test]
    fn ignores_streams_without_a_sequence_header() {
        assert_eq!(read(&[0, 0, 0, 1, 0x41, 0x9a, 0x02]), None);
        assert_eq!(read(&[]), None);
    }
}
