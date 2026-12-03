//! Decoder input memory and what the picture says when the decoder cannot open.

use std::io;

/// Compressed input buffers. Eight of 8 MiB each (64 MiB) left the iris
/// driver unable to allocate its own buffers at STREAMON (errno 12) once the
/// headset's video memory was short; the stream only needs a few in flight.
pub const INPUT_BUFFERS: u32 = 6;
pub const INPUT_BUFFERS_LOW: u32 = 3;

/// One input buffer holds a whole access unit: a 3440x1440 keyframe is
/// 0.3 to 1.3 MB at 144 Mbit/s, so 4 MiB leaves room for the Sharp preset.
pub fn input_buffer_bytes(width: u32, height: u32) -> u32 {
    const MIB: u64 = 1024 * 1024;
    (u64::from(width) * u64::from(height) * 3 / 4).clamp(4 * MIB, 8 * MIB) as u32
}

pub const DECODER_OK: u8 = 0;
pub const DECODER_NO_MEMORY: u8 = 1;
pub const DECODER_FAILED: u8 = 2;

/// Why the decoder could not open. The V4L2 calls keep the errno's kind, and
/// ENOMEM is `OutOfMemory` on Linux.
pub fn fault_of(err: &io::Error) -> u8 {
    if err.kind() == io::ErrorKind::OutOfMemory {
        DECODER_NO_MEMORY
    } else {
        DECODER_FAILED
    }
}

/// Placeholder headline and supporting lines for a fault, at most 32
/// characters each so they fit the notice.
pub fn fault_lines(fault: u8) -> &'static [&'static str] {
    match fault {
        DECODER_NO_MEMORY => &["No video", "The decoder ran out of memory", "Restart the headset"],
        DECODER_FAILED => &["No video", "The decoder did not open"],
        _ => &["No video", "Waiting for the first frame"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_input_memory_stays_bounded_and_out_of_memory_is_shown() {
        const MIB: u64 = 1024 * 1024;
        let desktop = u64::from(input_buffer_bytes(3440, 1440));
        assert!(desktop >= 2 * MIB, "a 1.3 MB keyframe must fit");
        assert!(desktop * u64::from(INPUT_BUFFERS) <= 24 * MIB, "{desktop} x {INPUT_BUFFERS}");
        assert!(u64::from(input_buffer_bytes(8192, 4352)) * u64::from(INPUT_BUFFERS) <= 48 * MIB);
        assert!(INPUT_BUFFERS_LOW < INPUT_BUFFERS);

        let streamon = io::Error::new(io::ErrorKind::OutOfMemory, "VIDIOC_STREAMON: errno 12 (Cannot allocate memory)");
        assert_eq!(fault_of(&streamon), DECODER_NO_MEMORY);
        assert_eq!(fault_of(&io::Error::new(io::ErrorKind::InvalidInput, "VIDIOC_S_FMT: errno 22")), DECODER_FAILED);

        for fault in [DECODER_OK, DECODER_NO_MEMORY, DECODER_FAILED] {
            let lines = fault_lines(fault);
            assert_eq!(lines[0], "No video");
            assert!(lines.iter().all(|line| line.len() <= 32), "{lines:?}");
        }
        assert!(fault_lines(DECODER_NO_MEMORY).contains(&"Restart the headset"));
    }
}
