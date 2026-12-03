//! Decoder capture layouts from the `msm_media_info.h` formulas Qualcomm's
//! video drivers use. For TP10 UBWC (Q10C) they give vrlink's logged
//! 2112x8192 capture exactly: 34,799,616 bytes, 2816 bytes a line.

#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub name: &'static str,
    pub offset: u64,
    pub pitch: u32,
    pub rows: u32,
    pub size: u64,
}

fn align(v: u32, a: u32) -> u32 {
    v.div_ceil(a) * a
}

/// Y meta, Y, UV meta, UV, each padded to 4 KiB, for the two UBWC formats.
/// Q08C is the client's import layout (`decode_dmabuf::q08c_regions`).
pub fn ubwc(fourcc: &str, w: u32, h: u32) -> Option<Vec<Plane>> {
    if fourcc == "Q08C" {
        let regions = crate::decode_dmabuf::q08c_regions(w, h)?;
        let names = ["y_meta", "y", "uv_meta", "uv"];
        return Some(
            regions
                .into_iter()
                .zip(names)
                .map(|(region, name)| Plane { name, offset: region.offset, pitch: region.pitch, rows: region.rows, size: region.size })
                .collect(),
        );
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (stride, y_rows, uv_rows, y_meta, uv_meta) = match fourcc {
        "Q10C" => (align(align(w, 192) * 4 / 3, 256), align(h, 16), align(ch, 16), (align(w.div_ceil(48), 64), align(h.div_ceil(4), 16)), (align(cw.div_ceil(24), 64), align(ch.div_ceil(4), 16))),
        _ => return None,
    };
    let mut at = 0u64;
    let mut out = Vec::new();
    for (name, pitch, rows) in [("y_meta", y_meta.0, y_meta.1), ("y", stride, y_rows), ("uv_meta", uv_meta.0, uv_meta.1), ("uv", stride, uv_rows)] {
        let size = (u64::from(pitch) * u64::from(rows)).div_ceil(4096) * 4096;
        out.push(Plane { name, offset: at, pitch, rows, size });
        at += size;
    }
    Some(out)
}

pub fn describe(fourcc: &str, w: u32, h: u32) -> String {
    match ubwc(fourcc, w, h) {
        Some(planes) => {
            let total: u64 = planes.iter().map(|p| p.size).sum();
            let parts: Vec<String> = planes.iter().map(|p| format!("{} off={} pitch={} rows={} size={}", p.name, p.offset, p.pitch, p.rows, p.size)).collect();
            format!("{} total={total}", parts.join(" | "))
        }
        None => "no formula".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tp10_matches_the_capture_vrlink_logs() {
        let planes = ubwc("Q10C", 2112, 8192).unwrap();
        assert_eq!(planes[1].pitch, 2816);
        assert_eq!(planes.iter().map(|p| p.size).sum::<u64>(), 34_799_616);
        assert_eq!(planes[1].offset, 131_072);
    }

    #[test]
    fn q08c_uses_the_same_layout_the_client_imports() {
        let planes = ubwc("Q08C", 3440, 1440).unwrap();
        let layout = crate::decode_dmabuf::q08c_layout(3440, 1440).unwrap();
        assert_eq!(planes.iter().map(|p| p.size).sum::<u64>(), layout.total);
        assert_eq!(layout.total, crate::decode_dmabuf::TURNIP_Q08C_3440X1440);
    }
}
