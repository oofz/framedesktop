//! `--decode-file`: decodes a raw Annex-B HEVC dump on the iris decoder
//! without OpenXR, and writes the first decoded picture to
//! `~/framedesktop-frame.nv12`. `dev` builds only: the picture is screen
//! content.

use anyhow::{bail, Context};
use std::time::{Duration, Instant};

use crate::decode::{access_units, Decoder, Nv12};
use crate::devlog;

pub fn run(path: &str) -> anyhow::Result<()> {
    let data = std::fs::read(path).with_context(|| format!("read {path}"))?;
    let units = access_units(&data);
    let keys = units.iter().filter(|unit| unit.2).count();
    devlog::action(format!(
        "decode-file {path} bytes={} access_units={} keyframes={keys}",
        data.len(),
        units.len()
    ));
    let Some(first) = units.iter().position(|unit| unit.2) else {
        bail!("decode-file: no keyframe in {path}");
    };
    let mut decoder = Decoder::open(0, 0).context("decoder open")?;
    let mut first_frame: Option<Nv12> = None;
    let mut keep = |frame: Option<Nv12>| {
        if first_frame.is_none() {
            first_frame = frame;
        }
    };
    for &(start, end, keyframe) in &units[first..] {
        keep(decoder.push(&data[start..end], keyframe).context("decode-file push")?);
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(4));
            keep(decoder.service().context("decode-file service")?);
        }
    }
    let drain = Instant::now();
    while drain.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(5));
        keep(decoder.service().context("decode-file service")?);
    }
    let decoded = decoder.frames_out();
    devlog::action(format!("decode-file decoded={decoded} of {}", units.len() - first));
    if let Some(frame) = first_frame {
        let (min, max, mean) = frame.luma_stats();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
        let out = std::path::Path::new(&home).join("framedesktop-frame.nv12");
        std::fs::write(&out, &frame.data).with_context(|| format!("write {}", out.display()))?;
        devlog::action(format!(
            "decode-file first frame {}x{} stride={} luma min={min} max={max} mean={mean} wrote {}",
            frame.width,
            frame.height,
            frame.stride,
            out.display()
        ));
    }
    if decoded == 0 {
        bail!("decode-file: no frame decoded");
    }
    Ok(())
}
