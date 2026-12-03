//! Direct NVIDIA encoder, called through NVENCODE instead of the Media
//! Foundation wrapper. `encode.rs` keeps the desktop-to-NV12 conversion and
//! picks this backend or Media Foundation per session.

#[cfg(test)]
mod av1clip;
#[cfg(test)]
mod bench;
#[cfg(test)]
mod main10clip;
mod ffi;
mod rate;
pub mod recovery;
mod session;
#[cfg(test)]
pub mod speed;
mod still;

pub use recovery::Plan as RecoveryPlan;
pub use session::Session;
pub use still::encode_still;
#[cfg(test)]
pub use still::encode_frames;

/// Direct NVENC by default for H.264 and HEVC, where it measured both faster
/// and sharper than Media Foundation (HEVC once split over the engines with
/// two full passes). AV1 stays on Media Foundation. `--dev` with
/// FRAME_DESKTOP_NVENC=0 forces Media Foundation and =1 forces NVENC.
pub fn wanted(codec: u8) -> bool {
    use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};
    match crate::devknob::dev_knob("FRAME_DESKTOP_NVENC") {
        Some(value) => value != 0,
        None => codec == CODEC_H264 || codec == CODEC_HEVC,
    }
}
