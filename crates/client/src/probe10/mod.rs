//! Dev-only probes for 10-bit HEVC on the Frame, run over SSH from /tmp:
//! `--probe-vk` lists what Turnip can import (no decoder needed), and
//! `--probe-decode <clip.h265> [WxH] [FOURCC...]` asks the iris decoder which
//! capture formats a stream gets and tries each one through Vulkan. Both print
//! to stdout and change nothing.

mod v4l2;
mod venus;
mod vk;

/// Runs a probe when the first argument names one.
pub fn from_args() -> Option<anyhow::Result<()>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--probe-vk") => Some(vk::report()),
        Some("--probe-decode") => Some(match args.get(1) {
            Some(path) => v4l2::run(path, &args[2..]),
            None => Err(anyhow::anyhow!("usage: --probe-decode <clip.h265> [WxH] [FOURCC...]")),
        }),
        _ => None,
    }
}
