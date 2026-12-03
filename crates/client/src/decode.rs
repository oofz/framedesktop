//! HEVC decode on the Frame iris V4L2 decoder (`/dev/video22`).
//!
//! The node name is `qcom-iris-decoder` (driver `iris_driver`, card
//! `iris_decoder`). It is memory-to-memory multiplanar. `/dev/video-dec0`
//! is only a symlink to that node. `VIDIOC_QUERYCAP` on this kernel is
//! `_IOR('V', 0, struct v4l2_capability)`. The read-write encoding returns
//! ENOTTY on the iris decoder itself, so a failed QUERYCAP means try the next
//! decoder node. `v4l2_format` is 208 bytes: `type` at 0, 4 bytes of padding,
//! then the fmt union at offset 8. The union is 8-byte aligned because it
//! contains `v4l2_window` pointers. Writing `v4l2_pix_format_mplane` at
//! offset 4 makes iris keep its default 320x240 H264 and the readback shows
//! fourcc `....` with height 320.

use std::io;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::decode_dmabuf::{capture_count, matching_q08c, nv12_layout, BufferKind, Held, Lease, Release};
use crate::decodefault::{input_buffer_bytes, INPUT_BUFFERS, INPUT_BUFFERS_LOW};
use crate::fourcc::{PIX_AV1, PIX_H264, PIX_HEVC};

const IRIS_DECODER: &str = "/dev/video22";
const PIX_NV12: u32 = 842_094_158;
/// VIDIOC_ENUM_FMT (`_IOWR('V', 2, struct v4l2_fmtdesc)`, 64 bytes).
const VIDIOC_ENUM_FMT: u64 = (3 << 30) | (64 << 16) | (0x56 << 8) | 2;
/// VIDIOC_ENUM_FRAMESIZES (`_IOWR('V', 74, struct v4l2_frmsizeenum)`, 44 bytes).
const VIDIOC_ENUM_FRAMESIZES: u64 = (3 << 30) | (44 << 16) | (0x56 << 8) | 74;

/// Coded formats this client can play, as protocol codec ids.
///
/// The hardware list is read from the iris decoder once. HEVC and H.264 are
/// always offered. AV1 is offered when the driver lists the `AV01` fourcc,
/// or else when libdav1d loads and decodes the self-test clip correctly.
/// VP9 is a decoder format the desktop stream does not use.
pub fn capability_codecs() -> Vec<u8> {
    static CACHED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut codecs = hardware_codecs();
            if !codecs.contains(&framedesktop_protocol::CODEC_AV1) && crate::decode_dav1d::self_test().is_some() {
                codecs.push(framedesktop_protocol::CODEC_AV1);
            }
            codecs
        })
        .clone()
}

fn hardware_codecs() -> Vec<u8> {
    static CACHED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    CACHED.get_or_init(probe_capability_codecs).clone()
}

/// Megapixels a second the software AV1 decoder reached on its self-test,
/// 0 when AV1 is decoded in hardware or not at all.
pub fn soft_av1_megapixels() -> u16 {
    if hardware_codecs().contains(&framedesktop_protocol::CODEC_AV1) {
        return 0;
    }
    crate::decode_dav1d::self_test().map(|result| result.megapixels.max(1)).unwrap_or(0)
}

/// Map driver fourccs onto the codecs the menu and the host may select.
pub fn codecs_from_fourccs(pix: &[u32]) -> Vec<u8> {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
    let mut out = Vec::new();
    if pix.contains(&PIX_HEVC) {
        out.push(CODEC_HEVC);
    }
    if pix.contains(&PIX_H264) {
        out.push(CODEC_H264);
    }
    if pix.contains(&PIX_AV1) {
        out.push(CODEC_AV1);
    }
    if out.is_empty() {
        out.push(CODEC_HEVC);
        out.push(CODEC_H264);
    }
    out
}

fn probe_capability_codecs() -> Vec<u8> {
    let fallback = codecs_from_fourccs(&[PIX_HEVC, PIX_H264]);
    let Ok((fd, mplane)) = open_decoder() else {
        return fallback;
    };
    let mut pix = Vec::new();
    let type_ = if mplane { TYPE_OUTPUT_MPLANE } else { TYPE_OUTPUT };
    for index in 0..32u32 {
        let mut desc = [0u8; 64];
        desc[0..4].copy_from_slice(&index.to_le_bytes());
        desc[4..8].copy_from_slice(&type_.to_le_bytes());
        if xioctl(fd, VIDIOC_ENUM_FMT, "VIDIOC_ENUM_FMT", &mut desc).is_err() {
            break;
        }
        let four = u32::from_le_bytes(desc[44..48].try_into().unwrap_or([0; 4]));
        pix.push(four);
    }
    unsafe { libc::close(fd) };
    let found = codecs_from_fourccs(&pix);
    if found.is_empty() { fallback } else { found }
}

/// Slider index of a codec id inside [`capability_codecs`].
pub fn codec_slider_index(codec: u8) -> f32 {
    capability_codecs().iter().position(|item| *item == codec).unwrap_or(0) as f32
}

/// Codec id for a slider position on [`capability_codecs`].
pub fn codec_from_slider(index: f32) -> u8 {
    let list = capability_codecs();
    if list.is_empty() {
        return framedesktop_protocol::CODEC_HEVC;
    }
    let max = (list.len() - 1) as f32;
    let slot = if index.is_finite() { index.round().clamp(0.0, max) as usize } else { 0 };
    list[slot]
}

/// Step-0 probe: log every coded and raw format plus frame sizes on both
/// queues. Best effort; failures are logged, never fatal.
pub fn probe_formats(fd: i32, mplane: bool) {
    let (output_type, capture_type) = if mplane {
        (TYPE_OUTPUT_MPLANE, TYPE_CAPTURE_MPLANE)
    } else {
        (TYPE_OUTPUT, TYPE_CAPTURE)
    };
    for (which, type_) in [("coded", output_type), ("raw", capture_type)] {
        for index in 0..32u32 {
            // struct v4l2_fmtdesc: index, type, flags, description[32], pixelformat, mbus_code, reserved[3]
            let mut desc = [0u8; 64];
            desc[0..4].copy_from_slice(&index.to_le_bytes());
            desc[4..8].copy_from_slice(&type_.to_le_bytes());
            if xioctl(fd, VIDIOC_ENUM_FMT, "VIDIOC_ENUM_FMT", &mut desc).is_err() {
                break;
            }
            let pix = u32::from_le_bytes(desc[44..48].try_into().unwrap_or([0; 4]));
            let name_bytes: Vec<u8> = desc[12..44].iter().copied().take_while(|b| *b != 0).collect();
            let name = String::from_utf8_lossy(&name_bytes);
            crate::devlog::action(format!("iris {which} format {} {name}", fourcc(pix)));
            // Frame sizes for this format (discrete/stepwise summary, first entries).
            for size_index in 0..8u32 {
                // struct v4l2_frmsizeenum: index, pixel_format, type, union(24), reserved[2]
                let mut size = [0u8; 44];
                size[0..4].copy_from_slice(&size_index.to_le_bytes());
                size[4..8].copy_from_slice(&pix.to_le_bytes());
                if xioctl(fd, VIDIOC_ENUM_FRAMESIZES, "VIDIOC_ENUM_FRAMESIZES", &mut size).is_err() {
                    break;
                }
                let kind = u32::from_le_bytes(size[8..12].try_into().unwrap_or([0; 4]));
                if kind == 1 {
                    let w = u32::from_le_bytes(size[12..16].try_into().unwrap_or([0; 4]));
                    let h = u32::from_le_bytes(size[16..20].try_into().unwrap_or([0; 4]));
                    crate::devlog::action(format!("iris {which} size {} {}x{}", fourcc(pix), w, h));
                } else {
                    let max_w = u32::from_le_bytes(size[16..20].try_into().unwrap_or([0; 4]));
                    let max_h = u32::from_le_bytes(size[28..32].try_into().unwrap_or([0; 4]));
                    crate::devlog::action(format!("iris {which} size {} up to {}x{}", fourcc(pix), max_w, max_h));
                    break;
                }
            }
        }
    }
}
/// `_IOR('V', 0, struct v4l2_capability)`. `_IOWR` is 3_228_063_232 and
/// returns ENOTTY (errno 25) on `/dev/video22` and on `/dev/video-dec0`.
const VIDIOC_QUERYCAP: u64 = 2_154_321_408;
const VIDIOC_G_FMT: u64 = 3_234_878_980;
const VIDIOC_S_FMT: u64 = 3_234_878_981;
const VIDIOC_REQBUFS: u64 = 3_222_558_216;
const VIDIOC_QUERYBUF: u64 = 3_227_014_665;
const VIDIOC_QBUF: u64 = 3_227_014_671;
const VIDIOC_DQBUF: u64 = 3_227_014_673;
const VIDIOC_STREAMON: u64 = 1_074_026_002;
const VIDIOC_STREAMOFF: u64 = 1_074_026_003;
const VIDIOC_SUBSCRIBE_EVENT: u64 = 1_075_861_082;
const VIDIOC_DQEVENT: u64 = 2_156_418_649;
const VIDIOC_G_CTRL: u64 = 3_221_771_803;
/// `_IOWR('V', 16, struct v4l2_exportbuffer)`, 64 bytes.
const VIDIOC_EXPBUF: u64 = 3_225_441_808;
const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0927;
const TYPE_CAPTURE: u32 = 1;
const TYPE_OUTPUT: u32 = 2;
const TYPE_CAPTURE_MPLANE: u32 = 9;
const TYPE_OUTPUT_MPLANE: u32 = 10;
const MEMORY_MMAP: u32 = 1;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const CAP_M2M_MPLANE: u32 = 0x0000_4000;
const CAP_M2M: u32 = 0x0000_8000;
const EVENT_SOURCE_CHANGE: u32 = 5;
const FIELD_NONE: u32 = 1;
const FLAG_KEYFRAME: u32 = 0x0000_0008;
const FLAG_ERROR: u32 = 0x0000_0040;

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct V4l2Format {
    type_: u32,
    /// `fmt` starts at byte 8. See the module comment.
    _pad: u32,
    raw: [u8; 200],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct PlanePix {
    sizeimage: u32,
    bytesperline: u32,
    reserved: [u16; 6],
}

/// `v4l2_pix_format_mplane` from this headset's videodev2.h (192 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct PixMp {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    colorspace: u32,
    plane_fmt: [PlanePix; 8],
    num_planes: u8,
    flags: u8,
    ycbcr_enc: u8,
    quantization: u8,
    xfer_func: u8,
    reserved: [u8; 7],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pix {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
struct V4l2RequestBuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2Plane {
    bytesused: u32,
    length: u32,
    m: u64,
    data_offset: u32,
    reserved: [u32; 11],
}

#[repr(C)]
struct V4l2Buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    _pad: u32,
    /// `struct timeval`: seconds, microseconds.
    timestamp: [i64; 2],
    timecode: [u8; 16],
    sequence: u32,
    memory: u32,
    m: u64,
    length: u32,
    reserved2: u32,
    request_fd: u32,
    _end: u32,
}

#[repr(C)]
struct V4l2EventSubscription {
    type_: u32,
    id: u32,
    flags: u32,
    reserved: [u32; 5],
}

#[repr(C)]
struct V4l2Event {
    type_: u32,
    rest: [u8; 132],
}

#[repr(C)]
struct V4l2Control {
    id: u32,
    value: i32,
}

#[repr(C)]
struct V4l2ExportBuffer {
    type_: u32,
    index: u32,
    plane: u32,
    flags: u32,
    fd: i32,
    reserved: [u32; 11],
}

/// A capture buffer exported as a dma-buf. Closed when the last lease and
/// the decoder have let go of it.
struct ExportedFd(i32);

impl Drop for ExportedFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

enum Dequeued {
    Empty,
    Skipped,
    Frame(Nv12),
}

struct PlaneMap {
    ptr: *mut u8,
    len: usize,
    offset: u32,
}

struct Slot {
    planes: Vec<PlaneMap>,
}

#[derive(Clone)]
pub struct Nv12 {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub data: Vec<u8>,
    /// Set by the decode thread so the renderer uploads each picture once.
    pub seq: u64,
    /// The picture still in the decoder's capture buffer. `data` is then
    /// empty, except on the first picture of a buffer set.
    pub lease: Option<Lease>,
    pub decoded_at: Option<Instant>,
}

impl Nv12 {
    pub fn owned(width: u32, height: u32, stride: u32, data: Vec<u8>) -> Self {
        Self { width, height, stride, data, seq: 0, lease: None, decoded_at: Some(Instant::now()) }
    }

    /// Luma min, max, and mean over a sparse grid. A black frame reads 16/16/16.
    pub fn luma_stats(&self) -> (u8, u8, u32) {
        let (mut min, mut max, mut sum, mut count) = (255u8, 0u8, 0u64, 0u64);
        for y in (0..self.height as usize).step_by(8) {
            for x in (0..self.width as usize).step_by(8) {
                let Some(&value) = self.data.get(y * self.stride as usize + x) else {
                    continue;
                };
                min = min.min(value);
                max = max.max(value);
                sum += u64::from(value);
                count += 1;
            }
        }
        (min, max, (sum / count.max(1)) as u32)
    }
}

/// The iris hardware decoder, or libdav1d for AV1 when the hardware has none.
pub enum Decoder {
    V4l2(V4l2Decoder),
    Soft(crate::decode_dav1d::Dav1dDecoder),
}

impl Decoder {
    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    pub fn open(width: u32, height: u32) -> io::Result<Self> {
        Self::open_codec(width, height, framedesktop_protocol::CODEC_HEVC)
    }

    pub fn open_codec(width: u32, height: u32, codec: u8) -> io::Result<Self> {
        if codec == framedesktop_protocol::CODEC_AV1 && !hardware_codecs().contains(&codec) {
            return crate::decode_dav1d::Dav1dDecoder::open().map(Self::Soft);
        }
        V4l2Decoder::open_codec(width, height, codec).map(Self::V4l2)
    }

    pub fn codec(&self) -> u8 {
        match self {
            Self::V4l2(decoder) => decoder.codec,
            Self::Soft(_) => framedesktop_protocol::CODEC_AV1,
        }
    }

    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    pub fn frames_out(&self) -> u64 {
        match self {
            Self::V4l2(decoder) => decoder.frames_out(),
            Self::Soft(decoder) => decoder.frames_out(),
        }
    }

    pub fn in_flight(&self) -> u64 {
        match self {
            Self::V4l2(decoder) => decoder.in_flight(),
            Self::Soft(decoder) => decoder.in_flight(),
        }
    }

    pub fn push(&mut self, data: &[u8], keyframe: bool) -> io::Result<Option<Nv12>> {
        match self {
            Self::V4l2(decoder) => decoder.push(data, keyframe),
            Self::Soft(decoder) => decoder.push(data),
        }
    }

    pub fn service(&mut self) -> io::Result<Option<Nv12>> {
        match self {
            Self::V4l2(decoder) => decoder.service(),
            Self::Soft(decoder) => decoder.service(),
        }
    }
}

pub struct V4l2Decoder {
    fd: i32,
    /// Coded pixel format selected from the negotiated codec (S4).
    pix: u32,
    pub codec: u8,
    mplane: bool,
    output_type: u32,
    capture_type: u32,
    output: Vec<Slot>,
    capture: Vec<Slot>,
    free_output: Vec<u32>,
    coded_w: u32,
    coded_h: u32,
    width: u32,
    height: u32,
    stride: u32,
    display_w: u32,
    display_h: u32,
    output_streaming: bool,
    capture_streaming: bool,
    queued_once: bool,
    logged_key: bool,
    queued: u64,
    frames_out: u64,
    skipped_out: u64,
    /// Capture buffers go out as leases instead of being copied.
    zero_copy: bool,
    /// Set when this capture queue is compressed Q08C. None is linear NV12.
    compressed: Option<crate::decode_dmabuf::CompressedNv12>,
    exports: Vec<Arc<ExportedFd>>,
    held: Held,
    release_tx: Sender<Release>,
    release_rx: Receiver<Release>,
    /// The next picture also carries a CPU copy for the first-frame luma log.
    copy_next: bool,
}

impl V4l2Decoder {
    pub fn open_codec(width: u32, height: u32, codec: u8) -> io::Result<Self> {
        let pix = crate::fourcc::codec_pix(codec).ok_or_else(|| {
            let message = format!("unknown codec id {codec}, refusing to open the decoder");
            crate::devlog::error(&message);
            io::Error::new(io::ErrorKind::InvalidInput, message)
        })?;
        // QUERYCAP has to succeed before any format or bitstream queue.
        let (fd, mplane) = open_decoder()?;
        probe_formats(fd, mplane);
        let (output_type, capture_type) = if mplane {
            (TYPE_OUTPUT_MPLANE, TYPE_CAPTURE_MPLANE)
        } else {
            (TYPE_OUTPUT, TYPE_CAPTURE)
        };
        crate::devlog::action(format!(
            "decoder queue {}",
            if mplane { "multiplanar" } else { "single-planar" }
        ));
        let (release_tx, release_rx) = channel();
        let mut sub = V4l2EventSubscription {
            type_: EVENT_SOURCE_CHANGE,
            id: 0,
            flags: 0,
            reserved: [0; 5],
        };
        if let Err(err) = xioctl(fd, VIDIOC_SUBSCRIBE_EVENT, "VIDIOC_SUBSCRIBE_EVENT", &mut sub) {
            unsafe { libc::close(fd) };
            return Err(err);
        }
        let mut dec = Self {
            fd,
            pix,
            codec,
            mplane,
            output_type,
            capture_type,
            output: Vec::new(),
            capture: Vec::new(),
            free_output: Vec::new(),
            coded_w: width,
            coded_h: height,
            width,
            height,
            stride: width,
            display_w: width,
            display_h: height,
            output_streaming: false,
            capture_streaming: false,
            queued_once: false,
            logged_key: false,
            queued: 0,
            frames_out: 0,
            skipped_out: 0,
            zero_copy: false,
            compressed: None,
            exports: Vec::new(),
            held: Held::default(),
            release_tx,
            release_rx,
            copy_next: false,
        };
        if width >= 2 && height >= 2 {
            if let Err(err) = dec.start_output(width, height) {
                return Err(err);
            }
        }
        Ok(dec)
    }

    /// Pictures dequeued from the capture queue so far, including ones `service` replaced with a newer one.
    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    pub fn frames_out(&self) -> u64 {
        self.frames_out
    }

    /// Access units queued that have not come back out as a picture yet.
    pub fn in_flight(&self) -> u64 {
        self.queued.saturating_sub(self.frames_out + self.skipped_out)
    }

    /// Queues one access unit. The first one must be an IRAP with VPS/SPS/PPS.
    /// May block while every output buffer is still owned by the driver.
    pub fn push(&mut self, annex_b: &[u8], keyframe: bool) -> io::Result<Option<Nv12>> {
        if !self.output_streaming {
            let (width, height) = coded_size(self.coded_w, self.coded_h, annex_b);
            self.start_output(width, height)?;
        }
        let mut ready = self.wait_output_slot()?;
        self.queue_bitstream(annex_b, keyframe)?;
        if let Some(frame) = self.service()? {
            ready = Some(frame);
        }
        Ok(ready)
    }

    /// Handles decoder events and returns the newest decoded picture, without queueing bitstream.
    /// Call it while no new access unit arrives so the source change and the last pictures still come out.
    pub fn service(&mut self) -> io::Result<Option<Nv12>> {
        // VIDIOC_DQEVENT returns ENOENT when no event is queued. That is an
        // empty queue, not a failed decode.
        self.drain_events()?;
        self.requeue_released()?;
        self.fallback_if_compressed_rejected()?;
        if self.output_streaming && !self.capture_streaming {
            self.try_start_capture()?;
        }
        self.reclaim_output()?;
        if !self.capture_streaming {
            return Ok(None);
        }
        let mut newest = None;
        for _ in 0..self.capture.len().max(1) {
            match self.dequeue_frame()? {
                Dequeued::Empty => break,
                Dequeued::Skipped => {}
                Dequeued::Frame(frame) => newest = Some(frame),
            }
        }
        // Pictures replaced by a newer one in this burst gave their buffers back.
        self.requeue_released()?;
        Ok(newest)
    }

    /// A compressed import failed in the renderer. Switch this capture queue
    /// back to linear NV12, which is the path the CPU copy and the buffer
    /// import already handle.
    fn fallback_if_compressed_rejected(&mut self) -> io::Result<()> {
        if self.compressed.is_none() || crate::decode_dmabuf::compressed_ready() {
            return Ok(());
        }
        crate::devlog::action("compressed import rejected, falling back to linear NV12");
        self.compressed = None;
        if !self.capture_streaming {
            return Ok(());
        }
        let got = get_format(self.fd, self.capture_type, self.mplane)?;
        self.start_capture(got)
    }

    /// Queue capture buffers whose last lease was dropped (the renderer's
    /// fence for them has signalled and a newer picture replaced them).
    fn requeue_released(&mut self) -> io::Result<()> {
        while let Ok(release) = self.release_rx.try_recv() {
            if !self.capture_streaming || !self.held.release(release) {
                continue;
            }
            let index = release.index;
            if let Some(slot) = self.capture.get(index as usize) {
                queue_buffer(self.fd, self.capture_type, self.mplane, index, slot, 0, 0, 0)?;
            }
        }
        Ok(())
    }

    fn wait_output_slot(&mut self) -> io::Result<Option<Nv12>> {
        let started = Instant::now();
        let mut ready = None;
        loop {
            self.reclaim_output()?;
            if !self.free_output.is_empty() {
                return Ok(ready);
            }
            if let Some(frame) = self.service()? {
                ready = Some(frame);
            }
            if !self.free_output.is_empty() {
                return Ok(ready);
            }
            if started.elapsed() >= Duration::from_millis(500) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "VIDIOC_QBUF: errno 11 (no output buffer returned in 500 ms, capture streaming={})",
                        self.capture_streaming
                    ),
                ));
            }
            self.poll_ready(10)?;
        }
    }

    fn start_output(&mut self, width: u32, height: u32) -> io::Result<()> {
        self.coded_w = width;
        self.coded_h = height;
        match self.start_output_with(width, height, INPUT_BUFFERS) {
            Err(err) if err.kind() == io::ErrorKind::OutOfMemory => {
                crate::devlog::error(format!("decoder out of memory with {INPUT_BUFFERS} input buffers, retrying with {INPUT_BUFFERS_LOW}: {err}"));
                self.start_output_with(width, height, INPUT_BUFFERS_LOW)
            }
            other => other,
        }
    }

    fn start_output_with(&mut self, width: u32, height: u32, count: u32) -> io::Result<()> {
        release_slots(&mut self.output);
        let mut clear = request_buffers(self.output_type, 0);
        let _ = xioctl(self.fd, VIDIOC_REQBUFS, "VIDIOC_REQBUFS", &mut clear);
        let sizeimage = input_buffer_bytes(width, height);
        let got = set_coded_format(self.fd, self.output_type, self.mplane, self.pix, width, height, sizeimage)?;
        log_format("output", &got);
        if got.pixelformat != self.pix {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "VIDIOC_S_FMT: errno 0 (output fourcc {} is not {}) raw {}",
                    fourcc(got.pixelformat),
                    fourcc(self.pix),
                    hex_bytes(&got.raw)
                ),
            ));
        }
        self.output = request_and_map(self.fd, self.output_type, self.mplane, got.planes.max(1), count)?;
        self.free_output = (0..self.output.len() as u32).collect();
        stream(self.fd, VIDIOC_STREAMON, "VIDIOC_STREAMON", self.output_type)?;
        self.output_streaming = true;
        crate::devlog::action(format!("decoder output streaming {}x{}", self.coded_w, self.coded_h));
        Ok(())
    }

    fn queue_bitstream(&mut self, data: &[u8], keyframe: bool) -> io::Result<()> {
        let Some(index) = self.free_output.pop() else {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "VIDIOC_QBUF: errno 11 (no output buffer)",
            ));
        };
        let slot = &self.output[index as usize];
        let room = slot.planes.first().map(|plane| plane.len).unwrap_or(0);
        if data.len() > room {
            self.free_output.push(index);
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("VIDIOC_QBUF: errno 0 (bitstream {} exceeds buffer {room})", data.len()),
            ));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), slot.planes[0].ptr, data.len());
        }
        // A distinct timestamp per access unit; the driver copies it to the decoded picture.
        let timestamp_us = (self.queued + 1) * 16_667;
        if let Err(err) = queue_buffer(
            self.fd,
            self.output_type,
            self.mplane,
            index,
            slot,
            data.len() as u32,
            if keyframe { FLAG_KEYFRAME } else { 0 },
            timestamp_us,
        ) {
            self.free_output.push(index);
            return Err(err);
        }
        self.queued += 1;
        if !self.queued_once || (keyframe && !self.logged_key) {
            self.queued_once = true;
            self.logged_key |= keyframe;
            let nal: Vec<String> = nal_types(data).iter().map(|t| t.to_string()).collect();
            crate::devlog::action(format!(
                "decoder queued bitstream bytes={} keyframe={keyframe} nal={}",
                data.len(),
                nal.join(",")
            ));
        }
        Ok(())
    }

    fn try_start_capture(&mut self) -> io::Result<()> {
        let got = get_format(self.fd, self.capture_type, self.mplane)?;
        if format_garbage(&got) {
            return Err(unusable_format("VIDIOC_G_FMT", &got));
        }
        if !size_ready(got.width, got.height, self.coded_w, self.coded_h) {
            return Ok(());
        }
        self.start_capture(got)
    }

    /// Start the capture queue. Out of memory with the larger zero-copy set
    /// (at REQBUFS or STREAMON) retries once with the copy path's set.
    fn start_capture(&mut self, got: FormatInfo) -> io::Result<()> {
        let retry = got.clone();
        match self.start_capture_with(got, true) {
            Err(err) if err.kind() == io::ErrorKind::OutOfMemory && self.zero_copy => {
                crate::devlog::error(format!("decoder out of memory with the zero-copy capture set, copying frames: {err}"));
                self.zero_copy = false;
                self.start_capture_with(retry, false)
            }
            other => other,
        }
    }

    fn start_capture_with(&mut self, mut got: FormatInfo, lend: bool) -> io::Result<()> {
        if self.capture_streaming {
            let _ = stream(self.fd, VIDIOC_STREAMOFF, "VIDIOC_STREAMOFF", self.capture_type);
            self.capture_streaming = false;
        }
        // Leases still out keep their own reference; the kernel frees those buffers after the last one.
        if self.held.out_count() > 0 {
            crate::devlog::action(format!("decoder capture reallocated with {} buffers still lent", self.held.out_count()));
        }
        self.exports.clear();
        self.compressed = None;
        release_slots(&mut self.capture);
        let mut clear = request_buffers(self.capture_type, 0);
        let _ = xioctl(self.fd, VIDIOC_REQBUFS, "VIDIOC_REQBUFS", &mut clear);
        // Keep Q08C when its byte count is Turnip's compressed NV12. Any other
        // offer, including a Q08C buffer of a different size, asks for linear
        // NV12 and uses the existing copy.
        let compressed_ready = lend && crate::decode_dmabuf::compressed_ready() && crate::decode_dmabuf::active();
        let mut compressed = matching_q08c(got.pixelformat, got.width, got.height, got.sizeimage, got.planes, compressed_ready);
        if compressed.is_none() && (got.pixelformat != PIX_NV12 || !stride_sane(got.width, got.bytesperline)) {
            if format_garbage(&got) {
                return Err(unusable_format("VIDIOC_G_FMT", &got));
            }
            got = set_raw_format(
                self.fd,
                self.capture_type,
                self.mplane,
                PIX_NV12,
                got.width,
                got.height,
                got.planes.max(1),
            )?;
            compressed = matching_q08c(got.pixelformat, got.width, got.height, got.sizeimage, got.planes, compressed_ready);
        }
        log_format("capture", &got);
        if compressed.is_none() && (format_garbage(&got) || got.pixelformat == 0 || !stride_sane(got.width, got.bytesperline)) {
            return Err(unusable_format("VIDIOC_S_FMT", &got));
        }
        if compressed.is_none() && got.pixelformat == crate::decode_dmabuf::PIX_Q08C {
            crate::devlog::action(format!(
                "Q08C {}x{} sizeimage={} is not the compressed NV12 layout, copying",
                got.width, got.height, got.sizeimage
            ));
        }
        if !size_ready(got.width, got.height, self.coded_w, self.coded_h) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "VIDIOC_G_FMT: errno 0 (capture {}x{} is not coded {}x{})",
                    got.width, got.height, self.coded_w, self.coded_h
                ),
            ));
        }
        self.width = got.width;
        self.height = got.height;
        self.stride = if let Some(layout) = compressed {
            u32::try_from(layout.luma.row_pitch).unwrap_or(got.width.max(2))
        } else {
            got.bytesperline.max(got.width)
        };
        self.display_w = if self.coded_w >= 2 && self.coded_w <= got.width {
            self.coded_w & !1
        } else {
            got.width & !1
        };
        self.display_h = if self.coded_h >= 2 && self.coded_h <= got.height {
            self.coded_h & !1
        } else {
            got.height & !1
        };
        let min = min_capture_buffers(self.fd);
        let planes = got.planes.max(1);
        let linear_nv12 = got.pixelformat == PIX_NV12;
        let mut zero_copy = lend && crate::decode_dmabuf::active() && (!self.mplane || planes == 1) && (compressed.is_some() || linear_nv12);
        let count = capture_count(min, zero_copy);
        crate::devlog::action(format!(
            "decoder min capture buffers {min} requesting {count} zero_copy={zero_copy} compressed={}",
            compressed.is_some()
        ));
        if let Some(layout) = compressed {
            crate::devlog::action(format!("decoder capture compressed Q08C {}x{} bytes={}", layout.width, layout.height, layout.total));
        }
        self.zero_copy = zero_copy;
        self.compressed = compressed;
        self.capture = request_and_map(self.fd, self.capture_type, self.mplane, planes, count)?;
        if zero_copy {
            match export_capture(self.fd, self.capture_type, self.capture.len()) {
                Ok(exports) => self.exports = exports,
                Err(err) => {
                    if self.compressed.is_some() {
                        crate::devlog::error(format!("Q08C export failed, falling back to linear NV12: {err}"));
                        crate::decode_dmabuf::reject_compressed();
                        self.compressed = None;
                        self.zero_copy = false;
                        return self.start_capture_with(got, lend);
                    }
                    crate::devlog::error(format!("decoder capture export failed, copying frames: {err}"));
                    zero_copy = false;
                }
            }
        }
        self.zero_copy = zero_copy;
        self.held.reset(crate::decode_dmabuf::next_generation(), self.capture.len());
        self.copy_next = true;
        for index in 0..self.capture.len() as u32 {
            queue_buffer(
                self.fd,
                self.capture_type,
                self.mplane,
                index,
                &self.capture[index as usize],
                0,
                0,
                0,
            )?;
        }
        stream(self.fd, VIDIOC_STREAMON, "VIDIOC_STREAMON", self.capture_type)?;
        self.capture_streaming = true;
        crate::devlog::action(format!(
            "decoder capture streaming display {}x{} buffer {}x{} stride={}",
            self.display_w, self.display_h, self.width, self.height, self.stride
        ));
        Ok(())
    }

    fn reclaim_output(&mut self) -> io::Result<()> {
        if !self.output_streaming {
            return Ok(());
        }
        loop {
            match dequeue(self.fd, self.output_type, self.mplane, self.output.first().map(|slot| slot.planes.len()).unwrap_or(1)) {
                Ok((index, _, _)) => self.free_output.push(index),
                Err(err) if empty_queue(&err) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    fn dequeue_frame(&mut self) -> io::Result<Dequeued> {
        let planes = self.capture.first().map(|slot| slot.planes.len()).unwrap_or(1);
        let (index, flags, plane_bytes) = match dequeue(self.fd, self.capture_type, self.mplane, planes) {
            Ok(buf) => buf,
            Err(err) if empty_queue(&err) => return Ok(Dequeued::Empty),
            Err(err) => return Err(err),
        };
        let Some(slot) = self.capture.get(index as usize) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("VIDIOC_DQBUF: errno 0 (capture index {index} out of range)"),
            ));
        };
        let empty = plane_bytes.first().copied().unwrap_or(0) == 0;
        let frame = if flags & FLAG_ERROR != 0 || empty {
            self.skipped_out += 1;
            if self.skipped_out == 1 {
                crate::devlog::action(format!(
                    "decoder capture buffer skipped flags={flags:#x} bytesused={}",
                    plane_bytes.first().copied().unwrap_or(0)
                ));
            }
            Dequeued::Skipped
        } else {
            self.frames_out += 1;
            let started = thread_cpu_us();
            if self.zero_copy && crate::decode_dmabuf::import_failed() {
                self.zero_copy = false;
                crate::devlog::error("dma-buf import failed in the renderer, copying frames");
            }
            let export = if self.zero_copy { self.exports.get(index as usize).cloned() } else { None };
            if let Some(export) = export {
                let kind = if let Some(layout) = self.compressed {
                    BufferKind::Compressed(layout)
                } else {
                    BufferKind::Linear(nv12_layout(self.stride, self.height, self.display_w, self.display_h))
                };
                // Compressed bytes are not linear luma, so the first-frame sample stays on the linear path.
                let data = if matches!(kind, BufferKind::Linear(_)) && std::mem::take(&mut self.copy_next) {
                    pack_nv12(slot, &plane_bytes, self.stride, self.height, self.display_w, self.display_h).data
                } else {
                    Vec::new()
                };
                let (height, stride) = match kind {
                    BufferKind::Linear(layout) => (layout.rows, layout.stride),
                    BufferKind::Compressed(layout) => (self.display_h.max(2) & !1, u32::try_from(layout.luma.row_pitch).unwrap_or(self.stride)),
                };
                let fd = export.0;
                let release = Release { generation: self.held.generation(), index };
                let lease = Lease::new(release, fd, kind, export, self.release_tx.clone());
                self.held.lend(index);
                let frame = Nv12 {
                    width: self.display_w.max(2) & !1,
                    height,
                    stride,
                    data,
                    seq: 0,
                    lease: Some(lease),
                    decoded_at: Some(Instant::now()),
                };
                crate::decode_dmabuf::note_produce(thread_cpu_us().saturating_sub(started));
                // Requeued when the last lease drops (`requeue_released`).
                return Ok(Dequeued::Frame(frame));
            }
            let frame = pack_nv12(slot, &plane_bytes, self.stride, self.height, self.display_w, self.display_h);
            crate::decode_dmabuf::note_produce(thread_cpu_us().saturating_sub(started));
            Dequeued::Frame(frame)
        };
        queue_buffer(self.fd, self.capture_type, self.mplane, index, slot, 0, 0, 0)?;
        Ok(frame)
    }

    fn drain_events(&mut self) -> io::Result<()> {
        loop {
            let mut event = V4l2Event { type_: 0, rest: [0; 132] };
            match xioctl(self.fd, VIDIOC_DQEVENT, "VIDIOC_DQEVENT", &mut event) {
                Ok(()) => {
                    if event.type_ == EVENT_SOURCE_CHANGE {
                        let changes = u32::from_ne_bytes([event.rest[4], event.rest[5], event.rest[6], event.rest[7]]);
                        let got = get_format(self.fd, self.capture_type, self.mplane)?;
                        crate::devlog::action(format!(
                            "decoder source change {} {}x{} stride={} changes={changes:#x}",
                            fourcc(got.pixelformat),
                            got.width,
                            got.height,
                            got.bytesperline
                        ));
                        if format_garbage(&got) {
                            return Err(unusable_format("VIDIOC_G_FMT", &got));
                        }
                        if size_ready(got.width, got.height, self.coded_w, self.coded_h) {
                            self.start_capture(got)?;
                        }
                    }
                }
                Err(err) if empty_queue(&err) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    fn poll_ready(&self, timeout_ms: i32) -> io::Result<()> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN | libc::POLLOUT | libc::POLLPRI,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            let errno = err.raw_os_error().unwrap_or(0);
            return Err(io::Error::new(err.kind(), format!("poll: errno {errno} ({err})")));
        }
        Ok(())
    }
}

impl Drop for V4l2Decoder {
    fn drop(&mut self) {
        if self.output_streaming {
            let _ = stream(self.fd, VIDIOC_STREAMOFF, "VIDIOC_STREAMOFF", self.output_type);
        }
        if self.capture_streaming {
            let _ = stream(self.fd, VIDIOC_STREAMOFF, "VIDIOC_STREAMOFF", self.capture_type);
        }
        self.exports.clear();
        release_slots(&mut self.output);
        release_slots(&mut self.capture);
        unsafe { libc::close(self.fd) };
    }
}

#[derive(Clone)]
struct FormatInfo {
    pixelformat: u32,
    width: u32,
    height: u32,
    bytesperline: u32,
    sizeimage: u32,
    planes: u32,
    raw: [u8; 208],
}

fn open_decoder() -> io::Result<(i32, bool)> {
    let mut tried = Vec::new();
    let mut last = io::Error::new(
        io::ErrorKind::NotFound,
        "VIDIOC_QUERYCAP: errno 2 (no iris decoder node)",
    );
    for node in decoder_nodes() {
        let key = std::fs::canonicalize(&node)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| node.clone());
        if tried.iter().any(|prev| prev == &key) {
            continue;
        }
        tried.push(key);
        let fd = match open_path(&node) {
            Ok(fd) => fd,
            Err(err) => {
                let errno = err.raw_os_error().unwrap_or(0);
                crate::devlog::error(format!("V4L2 device open {node}: errno {errno} ({err})"));
                last = err;
                continue;
            }
        };
        match query_decoder(fd) {
            Ok(mplane) => {
                crate::devlog::action(format!("V4L2 device open {node}"));
                return Ok((fd, mplane));
            }
            Err(QueryFail::Enotty) => {
                crate::devlog::error(format!(
                    "VIDIOC_QUERYCAP {node}: errno 25 (ENOTTY, Inappropriate ioctl for device)"
                ));
                unsafe { libc::close(fd) };
                last = io::Error::new(
                    io::ErrorKind::Other,
                    format!("VIDIOC_QUERYCAP {node}: errno 25 (ENOTTY, Inappropriate ioctl for device)"),
                );
            }
            Err(QueryFail::Other(err)) => {
                crate::devlog::error(format!("VIDIOC_QUERYCAP {node}: {err}"));
                unsafe { libc::close(fd) };
                last = err;
            }
        }
    }
    Err(last)
}

fn decoder_nodes() -> Vec<String> {
    let mut nodes = vec![IRIS_DECODER.to_string()];
    if let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") {
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path().join("name")) else {
                continue;
            };
            let name = text.trim().to_ascii_lowercase();
            if name.contains("iris") && name.contains("dec") {
                found.push(format!("/dev/{}", entry.file_name().to_string_lossy()));
            }
        }
        found.sort();
        nodes.extend(found);
    }
    nodes.push("/dev/video-dec0".to_string());
    nodes
}

fn open_path(path: &str) -> io::Result<i32> {
    let c_path = std::ffi::CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "device path"))?;
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(fd)
    }
}

enum QueryFail {
    Enotty,
    Other(io::Error),
}

fn query_decoder(fd: i32) -> Result<bool, QueryFail> {
    let mut cap = Capability {
        driver: [0; 16],
        card: [0; 32],
        bus_info: [0; 32],
        version: 0,
        capabilities: 0,
        device_caps: 0,
        reserved: [0; 3],
    };
    loop {
        let rc = unsafe { libc::ioctl(fd, VIDIOC_QUERYCAP as libc::Ioctl, &mut cap) };
        if rc == 0 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        let errno = err.raw_os_error().unwrap_or(0);
        if errno == 25 {
            return Err(QueryFail::Enotty);
        }
        return Err(QueryFail::Other(io::Error::new(
            err.kind(),
            format!("VIDIOC_QUERYCAP: errno {errno} ({err})"),
        )));
    }
    let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    };
    if caps & (CAP_M2M_MPLANE | CAP_M2M) == 0 {
        return Err(QueryFail::Other(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("VIDIOC_QUERYCAP: errno 0 (caps {caps:#x} are not M2M)"),
        )));
    }
    Ok(caps & CAP_M2M_MPLANE != 0)
}

fn set_coded_format(fd: i32, type_: u32, mplane: bool, pix: u32, width: u32, height: u32, sizeimage: u32) -> io::Result<FormatInfo> {
    if mplane {
        let mut mp = zero_mp();
        mp.width = width;
        mp.height = height;
        mp.pixelformat = pix;
        mp.field = FIELD_NONE;
        mp.num_planes = 1;
        mp.plane_fmt[0].sizeimage = sizeimage;
        mp.plane_fmt[0].bytesperline = 0;
        s_fmt_mp(fd, type_, mp)
    } else {
        let mut pixfmt = zero_pix();
        pixfmt.width = width;
        pixfmt.height = height;
        pixfmt.pixelformat = pix;
        pixfmt.field = FIELD_NONE;
        pixfmt.sizeimage = sizeimage;
        pixfmt.bytesperline = 0;
        s_fmt_pix(fd, type_, pixfmt)
    }
}

fn set_raw_format(fd: i32, type_: u32, mplane: bool, pix: u32, width: u32, height: u32, planes: u32) -> io::Result<FormatInfo> {
    if mplane {
        let mut mp = zero_mp();
        mp.width = width;
        mp.height = height;
        mp.pixelformat = pix;
        mp.field = FIELD_NONE;
        mp.num_planes = planes.clamp(1, 8) as u8;
        s_fmt_mp(fd, type_, mp)
    } else {
        let mut pixfmt = zero_pix();
        pixfmt.width = width;
        pixfmt.height = height;
        pixfmt.pixelformat = pix;
        pixfmt.field = FIELD_NONE;
        s_fmt_pix(fd, type_, pixfmt)
    }
}

fn blank_format(type_: u32) -> V4l2Format {
    V4l2Format {
        type_,
        _pad: 0,
        raw: [0; 200],
    }
}

fn s_fmt_mp(fd: i32, type_: u32, mp: PixMp) -> io::Result<FormatInfo> {
    let mut fmt = blank_format(type_);
    unsafe { std::ptr::write_unaligned(fmt.raw.as_mut_ptr().cast::<PixMp>(), mp) };
    xioctl(fd, VIDIOC_S_FMT, "VIDIOC_S_FMT", &mut fmt)?;
    Ok(info_from_mp(&fmt))
}

fn s_fmt_pix(fd: i32, type_: u32, pix: Pix) -> io::Result<FormatInfo> {
    let mut fmt = blank_format(type_);
    unsafe { std::ptr::write_unaligned(fmt.raw.as_mut_ptr().cast::<Pix>(), pix) };
    xioctl(fd, VIDIOC_S_FMT, "VIDIOC_S_FMT", &mut fmt)?;
    Ok(info_from_pix(&fmt))
}

fn get_format(fd: i32, type_: u32, mplane: bool) -> io::Result<FormatInfo> {
    let mut fmt = blank_format(type_);
    xioctl(fd, VIDIOC_G_FMT, "VIDIOC_G_FMT", &mut fmt)?;
    if mplane {
        Ok(info_from_mp(&fmt))
    } else {
        Ok(info_from_pix(&fmt))
    }
}

fn info_from_mp(fmt: &V4l2Format) -> FormatInfo {
    let mp = read_mp(fmt);
    let plane = mp.plane_fmt[0];
    FormatInfo {
        pixelformat: mp.pixelformat,
        width: mp.width,
        height: mp.height,
        bytesperline: plane.bytesperline,
        sizeimage: plane.sizeimage,
        planes: u32::from(mp.num_planes).clamp(1, 8),
        raw: format_bytes(fmt),
    }
}

fn info_from_pix(fmt: &V4l2Format) -> FormatInfo {
    let pix = read_pix(fmt);
    FormatInfo {
        pixelformat: pix.pixelformat,
        width: pix.width,
        height: pix.height,
        bytesperline: pix.bytesperline,
        sizeimage: pix.sizeimage,
        planes: 1,
        raw: format_bytes(fmt),
    }
}

fn log_format(which: &str, fmt: &FormatInfo) {
    crate::devlog::action(format!(
        "decoder {which} {} {}x{} stride={} planes={} sizeimage={}",
        fourcc(fmt.pixelformat),
        fmt.width,
        fmt.height,
        fmt.bytesperline,
        fmt.planes,
        fmt.sizeimage
    ));
}

fn size_ready(width: u32, height: u32, coded_w: u32, coded_h: u32) -> bool {
    width >= 16 && height >= 16 && width + 128 >= coded_w && height + 128 >= coded_h
}

fn format_garbage(fmt: &FormatInfo) -> bool {
    fmt.width > 16_384 || fmt.height > 16_384 || fmt.bytesperline > 16_384
}

fn stride_sane(width: u32, stride: u32) -> bool {
    width >= 16 && stride >= width && stride <= width.saturating_mul(4) && stride <= 16_384
}

fn unusable_format(ioctl: &str, fmt: &FormatInfo) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{ioctl}: errno 0 (capture {} {}x{} stride={} planes={} sizeimage={} is not usable) raw {}",
            fourcc(fmt.pixelformat),
            fmt.width,
            fmt.height,
            fmt.bytesperline,
            fmt.planes,
            fmt.sizeimage,
            hex_bytes(&fmt.raw)
        ),
    )
}

fn request_and_map(fd: i32, type_: u32, mplane: bool, planes: u32, count: u32) -> io::Result<Vec<Slot>> {
    let mut req = request_buffers(type_, count);
    xioctl(fd, VIDIOC_REQBUFS, "VIDIOC_REQBUFS", &mut req)?;
    let mut slots = Vec::new();
    for index in 0..req.count {
        match query_slot(fd, type_, mplane, planes, index) {
            Ok(slot) => slots.push(slot),
            Err(err) => {
                release_slots(&mut slots);
                return Err(err);
            }
        }
    }
    if slots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "VIDIOC_REQBUFS: errno 0 (driver allocated no buffers)",
        ));
    }
    Ok(slots)
}

fn query_slot(fd: i32, type_: u32, mplane: bool, planes: u32, index: u32) -> io::Result<Slot> {
    let plane_count = if mplane { planes.clamp(1, 8) } else { 1 };
    let mut kernel_planes = [zero_plane(); 8];
    let mut buf = buffer(type_, index, if mplane { plane_count } else { 0 });
    if mplane {
        buf.m = kernel_planes.as_mut_ptr() as u64;
        buf.length = plane_count;
    }
    xioctl(fd, VIDIOC_QUERYBUF, "VIDIOC_QUERYBUF", &mut buf)?;
    let mut slot = Slot { planes: Vec::new() };
    if mplane {
        for plane in kernel_planes.iter().take(plane_count as usize) {
            let len = plane.length as usize;
            let offset = plane.m as u32;
            let ptr = map_plane(fd, len, offset)?;
            slot.planes.push(PlaneMap { ptr, len, offset });
        }
    } else {
        let len = buf.length as usize;
        let offset = buf.m as u32;
        let ptr = map_plane(fd, len, offset)?;
        slot.planes.push(PlaneMap { ptr, len, offset });
    }
    Ok(slot)
}

fn map_plane(fd: i32, len: usize, offset: u32) -> io::Result<*mut u8> {
    if len == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "VIDIOC_QUERYBUF: errno 0 (plane length 0)",
        ));
    }
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            offset as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        let err = io::Error::last_os_error();
        let errno = err.raw_os_error().unwrap_or(0);
        return Err(io::Error::new(err.kind(), format!("mmap: errno {errno} ({err})")));
    }
    Ok(ptr.cast())
}

#[allow(clippy::too_many_arguments)]
fn queue_buffer(fd: i32, type_: u32, mplane: bool, index: u32, slot: &Slot, bytesused: u32, flags: u32, timestamp_us: u64) -> io::Result<()> {
    let mut kernel_planes = [zero_plane(); 8];
    let mut buf = buffer(type_, index, if mplane { slot.planes.len() as u32 } else { slot.planes.first().map(|plane| plane.len as u32).unwrap_or(0) });
    buf.flags = flags;
    buf.timestamp = [(timestamp_us / 1_000_000) as i64, (timestamp_us % 1_000_000) as i64];
    if mplane {
        for (dst, src) in kernel_planes.iter_mut().zip(&slot.planes) {
            dst.bytesused = 0;
            dst.length = src.len as u32;
            dst.m = u64::from(src.offset);
            dst.data_offset = 0;
        }
        if let Some(plane) = kernel_planes.first_mut() {
            plane.bytesused = bytesused;
        }
        buf.m = kernel_planes.as_mut_ptr() as u64;
        buf.length = slot.planes.len() as u32;
    } else if let Some(plane) = slot.planes.first() {
        buf.bytesused = bytesused;
        buf.length = plane.len as u32;
        buf.m = u64::from(plane.offset);
    }
    xioctl(fd, VIDIOC_QBUF, "VIDIOC_QBUF", &mut buf)
}

fn dequeue(fd: i32, type_: u32, mplane: bool, planes: usize) -> io::Result<(u32, u32, Vec<u32>)> {
    let mut kernel_planes = [zero_plane(); 8];
    let mut buf = buffer(type_, 0, if mplane { planes as u32 } else { 0 });
    if mplane {
        buf.m = kernel_planes.as_mut_ptr() as u64;
        buf.length = planes as u32;
    }
    xioctl(fd, VIDIOC_DQBUF, "VIDIOC_DQBUF", &mut buf)?;
    let bytes = if mplane {
        kernel_planes.iter().take(planes).map(|plane| plane.bytesused).collect()
    } else {
        vec![buf.bytesused]
    };
    Ok((buf.index, buf.flags, bytes))
}

fn pack_nv12(slot: &Slot, plane_bytes: &[u32], stride: u32, buf_height: u32, display_w: u32, display_h: u32) -> Nv12 {
    let stride = stride.max(display_w).max(2) as usize;
    let buf_height = buf_height.max(display_h).max(2) as usize;
    let display_h = (display_h as usize).max(2) & !1;
    let display_w = display_w.max(2) & !1;
    let y_rows = display_h.min(buf_height);
    let uv_rows = y_rows / 2;
    let mut data = vec![0u8; stride * y_rows * 3 / 2];
    if slot.planes.len() >= 2 {
        copy_plane(&slot.planes[0], plane_bytes.first().copied().unwrap_or(0), stride, y_rows, &mut data);
        let uv_at = stride * y_rows;
        copy_plane(
            &slot.planes[1],
            plane_bytes.get(1).copied().unwrap_or(0),
            stride,
            uv_rows,
            &mut data[uv_at..],
        );
    } else if let Some(plane) = slot.planes.first() {
        let bytes = plane_bytes.first().copied().unwrap_or(0) as usize;
        let src_len = if bytes > 0 { bytes.min(plane.len) } else { plane.len };
        let y_bytes = stride * y_rows;
        let uv_bytes = stride * uv_rows;
        let uv_src = stride * buf_height;
        unsafe {
            if src_len >= y_bytes {
                std::ptr::copy_nonoverlapping(plane.ptr, data.as_mut_ptr(), y_bytes);
            }
            if uv_src + uv_bytes <= src_len.max(plane.len) && uv_src + uv_bytes <= plane.len {
                std::ptr::copy_nonoverlapping(plane.ptr.add(uv_src), data.as_mut_ptr().add(y_bytes), uv_bytes);
            }
        }
    }
    Nv12::owned(display_w, display_h as u32, stride as u32, data)
}

fn copy_plane(plane: &PlaneMap, bytesused: u32, stride: usize, rows: usize, dst: &mut [u8]) {
    let need = stride * rows;
    if dst.len() < need || plane.len < need {
        return;
    }
    let available = if bytesused > 0 { bytesused as usize } else { plane.len };
    if available < need {
        return;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(plane.ptr, dst.as_mut_ptr(), need);
    }
}

fn release_slots(slots: &mut Vec<Slot>) {
    for slot in slots.drain(..) {
        for plane in slot.planes {
            unsafe { libc::munmap(plane.ptr.cast(), plane.len) };
        }
    }
}

fn request_buffers(type_: u32, count: u32) -> V4l2RequestBuffers {
    V4l2RequestBuffers {
        count,
        type_,
        memory: MEMORY_MMAP,
        capabilities: 0,
        flags: 0,
        reserved: [0; 3],
    }
}

fn buffer(type_: u32, index: u32, length: u32) -> V4l2Buffer {
    V4l2Buffer {
        index,
        type_,
        bytesused: 0,
        flags: 0,
        field: FIELD_NONE,
        _pad: 0,
        timestamp: [0; 2],
        timecode: [0; 16],
        sequence: 0,
        memory: MEMORY_MMAP,
        m: 0,
        length,
        reserved2: 0,
        request_fd: 0,
        _end: 0,
    }
}

/// 0 when the driver does not report `V4L2_CID_MIN_BUFFERS_FOR_CAPTURE`.
fn min_capture_buffers(fd: i32) -> u32 {
    let mut control = V4l2Control {
        id: CID_MIN_BUFFERS_FOR_CAPTURE,
        value: 0,
    };
    match xioctl(fd, VIDIOC_G_CTRL, "VIDIOC_G_CTRL", &mut control) {
        Ok(()) => control.value.max(0) as u32,
        Err(err) => {
            crate::devlog::action(format!("decoder min capture buffers unknown: {err}"));
            0
        }
    }
}

/// Every capture buffer as a dma-buf, or an error when any of them cannot be exported.
fn export_capture(fd: i32, type_: u32, count: usize) -> io::Result<Vec<Arc<ExportedFd>>> {
    let mut out = Vec::with_capacity(count);
    for index in 0..count as u32 {
        let mut export = V4l2ExportBuffer {
            type_,
            index,
            plane: 0,
            flags: (libc::O_CLOEXEC | libc::O_RDWR) as u32,
            fd: -1,
            reserved: [0; 11],
        };
        xioctl(fd, VIDIOC_EXPBUF, "VIDIOC_EXPBUF", &mut export)?;
        out.push(Arc::new(ExportedFd(export.fd)));
    }
    Ok(out)
}

/// This thread's CPU time in microseconds.
pub fn thread_cpu_us() -> u64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1_000
}

fn stream(fd: i32, request: u64, name: &'static str, type_: u32) -> io::Result<()> {
    let mut kind = type_ as i32;
    xioctl(fd, request, name, &mut kind)
}

fn xioctl<T>(fd: i32, request: u64, name: &'static str, arg: &mut T) -> io::Result<()> {
    loop {
        let rc = unsafe { libc::ioctl(fd, request as libc::Ioctl, arg as *mut T) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        let errno = err.raw_os_error().unwrap_or(0);
        return Err(io::Error::new(err.kind(), format!("{name}: errno {errno} ({err})")));
    }
}

fn empty_queue(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::WouldBlock || err.kind() == io::ErrorKind::NotFound
}

fn fourcc(value: u32) -> String {
    let mut text = String::with_capacity(15);
    for byte in value.to_le_bytes() {
        text.push(if byte.is_ascii_graphic() { byte as char } else { '.' });
    }
    text.push_str(&format!("/0x{value:08x}"));
    text
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

fn format_bytes(fmt: &V4l2Format) -> [u8; 208] {
    let mut raw = [0u8; 208];
    unsafe {
        std::ptr::copy_nonoverlapping((fmt as *const V4l2Format).cast::<u8>(), raw.as_mut_ptr(), 208);
    }
    raw
}

fn zero_mp() -> PixMp {
    unsafe { std::mem::zeroed() }
}

fn zero_pix() -> Pix {
    unsafe { std::mem::zeroed() }
}

fn zero_plane() -> V4l2Plane {
    V4l2Plane {
        bytesused: 0,
        length: 0,
        m: 0,
        data_offset: 0,
        reserved: [0; 11],
    }
}

fn read_mp(fmt: &V4l2Format) -> PixMp {
    unsafe { std::ptr::read_unaligned(fmt.raw.as_ptr().cast::<PixMp>()) }
}

fn read_pix(fmt: &V4l2Format) -> Pix {
    unsafe { std::ptr::read_unaligned(fmt.raw.as_ptr().cast::<Pix>()) }
}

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

fn coded_size(width: u32, height: u32, annex_b: &[u8]) -> (u32, u32) {
    if width >= 2 && height >= 2 {
        return (width & !1, height & !1);
    }
    if let Some((parsed_w, parsed_h)) = hevc_sps_size(annex_b) {
        crate::devlog::action(format!("decoder sps size {parsed_w}x{parsed_h}"));
        return (parsed_w & !1, parsed_h & !1);
    }
    crate::devlog::action("decoder coded size 3440x1440");
    (3440, 1440)
}

fn hevc_sps_size(data: &[u8]) -> Option<(u32, u32)> {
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

const _: () = assert!(VIDIOC_QUERYCAP == (2u64 << 30) | (104u64 << 16) | (86u64 << 8));
const _: () = assert!(std::mem::size_of::<V4l2Format>() == 208);
const _: () = assert!(std::mem::offset_of!(V4l2Format, raw) == 8);
const _: () = assert!(std::mem::size_of::<PixMp>() == 192);
const _: () = assert!(std::mem::size_of::<PlanePix>() == 20);
const _: () = assert!(std::mem::size_of::<Pix>() == 48);
const _: () = assert!(std::mem::size_of::<Capability>() == 104);
const _: () = assert!(std::mem::size_of::<V4l2RequestBuffers>() == 20);
const _: () = assert!(std::mem::size_of::<V4l2Buffer>() == 88);
const _: () = assert!(std::mem::size_of::<V4l2Plane>() == 64);
const _: () = assert!(std::mem::size_of::<V4l2Event>() == 136);
const _: () = assert!(std::mem::size_of::<V4l2EventSubscription>() == 32);
const _: () = assert!(std::mem::size_of::<V4l2Control>() == 8);
const _: () = assert!(VIDIOC_G_CTRL == (3u64 << 30) | (8u64 << 16) | (86u64 << 8) | 27);
const _: () = assert!(VIDIOC_EXPBUF == (3u64 << 30) | (64u64 << 16) | (86u64 << 8) | 16);
const _: () = assert!(std::mem::size_of::<V4l2ExportBuffer>() == 64);
const _: () = assert!(std::mem::offset_of!(PixMp, width) == 0);
const _: () = assert!(std::mem::offset_of!(PixMp, height) == 4);
const _: () = assert!(std::mem::offset_of!(PixMp, pixelformat) == 8);
const _: () = assert!(std::mem::offset_of!(PixMp, field) == 12);
const _: () = assert!(std::mem::offset_of!(PixMp, colorspace) == 16);
const _: () = assert!(std::mem::offset_of!(PixMp, plane_fmt) == 20);
const _: () = assert!(std::mem::offset_of!(PlanePix, sizeimage) == 0);
const _: () = assert!(std::mem::offset_of!(PlanePix, bytesperline) == 4);
const _: () = assert!(std::mem::offset_of!(PixMp, num_planes) == 180);
const _: () = assert!(8 + std::mem::offset_of!(PixMp, pixelformat) == 16);
const _: () = assert!(8 + std::mem::offset_of!(PixMp, plane_fmt) + std::mem::offset_of!(PlanePix, sizeimage) == 28);
const _: () = assert!(8 + std::mem::offset_of!(PixMp, plane_fmt) + std::mem::offset_of!(PlanePix, bytesperline) == 32);
const _: () = assert!(8 + std::mem::offset_of!(PixMp, num_planes) == 188);
const _: () = assert!(std::mem::offset_of!(V4l2Buffer, field) == 16);
const _: () = assert!(std::mem::offset_of!(V4l2Buffer, timestamp) == 24);
const _: () = assert!(std::mem::offset_of!(V4l2Buffer, sequence) == 56);
const _: () = assert!(std::mem::offset_of!(V4l2Buffer, memory) == 60);
const _: () = assert!(std::mem::offset_of!(V4l2Buffer, m) == 64);
const _: () = assert!(std::mem::offset_of!(V4l2Buffer, length) == 72);
const _: () = assert!(std::mem::offset_of!(V4l2Plane, m) == 8);
const _: () = assert!(std::mem::offset_of!(V4l2Plane, data_offset) == 16);
const _: () = assert!(PIX_HEVC == u32::from_le_bytes([b'H', b'E', b'V', b'C']));
const _: () = assert!(PIX_NV12 == u32::from_le_bytes([b'N', b'V', b'1', b'2']));

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fourcc::PIX_VP9;
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};

    #[test]
    fn fourccs_offer_hevc_and_h264_and_av1_only_when_listed() {
        assert_eq!(codecs_from_fourccs(&[PIX_HEVC, PIX_H264, PIX_VP9]), vec![CODEC_HEVC, CODEC_H264]);
        assert_eq!(
            codecs_from_fourccs(&[PIX_H264, PIX_AV1, PIX_HEVC]),
            vec![CODEC_HEVC, CODEC_H264, CODEC_AV1]
        );
        assert_eq!(codec_from_slider(1.0), CODEC_H264);
        assert_eq!(codec_slider_index(CODEC_HEVC), 0.0);
    }
}
