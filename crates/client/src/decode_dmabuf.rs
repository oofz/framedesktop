//! Zero-copy decoded frames: the decoder's CAPTURE buffers go to Vulkan as
//! dma-buf fds instead of being copied on the CPU.
//!
//! Linear NV12 is imported as a buffer and copied into the sampled textures.
//! Qualcomm's compressed `Q08C` layout is the same byte count as Turnip's
//! compressed NV12, so that buffer is imported as an image and the GPU copies
//! it into the same textures. A decoded picture travels as a [`Lease`] on its
//! capture buffer. The renderer keeps a clone until the GPU fence of the frame
//! that read it has signalled; the decoder requeues the buffer only after the
//! last clone is dropped. Pure bookkeeping lives here so it is tested on any
//! platform.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// Capture buffers that can be out of the decoder at once: the newest
/// picture waiting for the renderer plus one per render slot in flight.
pub const LEASE_EXTRA: u32 = 3;

/// Capture buffers to request. Zero-copy keeps up to [`LEASE_EXTRA`] out of
/// the queue, so it asks for that many more than the copy path.
pub fn capture_count(min_buffers: u32, zero_copy: bool) -> u32 {
    let copy = (min_buffers + 2).clamp(6, 32);
    if zero_copy {
        (copy + LEASE_EXTRA).min(32)
    } else {
        copy
    }
}

/// Where the planes sit inside one capture buffer, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nv12Layout {
    pub stride: u32,
    pub rows: u32,
    pub y_offset: u64,
    pub uv_offset: u64,
    /// Bytes from the start of the buffer that the copy reads.
    pub span: u64,
}

/// V4L2 fourcc `Q08C`: 8-bit UBWC NV12, one buffer.
pub const PIX_Q08C: u32 = u32::from_le_bytes(*b"Q08C");

/// `DRM_FORMAT_MOD_QCOM_COMPRESSED` (`fourcc_mod_code(QCOM, 1)`).
pub const MOD_QCOM_COMPRESSED: u64 = (0x05 << 56) | 1;

/// Turnip's published compressed-NV12 sizes. The Q08C formula below has to
/// hit these exactly; they are the byte counts the 10-bit probe measured.
#[allow(dead_code)]
pub const TURNIP_Q08C_3440X1440: u64 = 7_557_120;
#[allow(dead_code)]
pub const TURNIP_Q08C_2112X8192: u64 = 26_935_296;

/// One memory plane of a compressed NV12 image, metadata then texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryPlane {
    pub offset: u64,
    pub size: u64,
    /// Bytes from one texel row to the next inside the data section.
    pub row_pitch: u64,
}

/// Q08C as Turnip's compressed NV12: two memory planes, luma then chroma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompressedNv12 {
    pub width: u32,
    pub height: u32,
    pub total: u64,
    pub luma: MemoryPlane,
    pub chroma: MemoryPlane,
}

/// Y meta, Y, UV meta, UV. The same regions the decoder probe prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Q08cRegion {
    pub offset: u64,
    pub pitch: u32,
    pub rows: u32,
    pub size: u64,
}

fn align_up(v: u32, a: u32) -> u32 {
    v.div_ceil(a) * a
}

fn pad_4k(n: u64) -> u64 {
    n.div_ceil(4096) * 4096
}

/// Qualcomm `msm_media_info.h` placement for 8-bit UBWC NV12.
///
/// Turnip reports the chroma memory plane at offset 0 for this modifier.
/// The planes here are the decoder's real offsets, which explicit imports use.
pub fn q08c_regions(width: u32, height: u32) -> Option<[Q08cRegion; 4]> {
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    let stride = align_up(width, 128);
    let y_rows = align_up(height, 32);
    let uv_rows = align_up(ch, 32);
    let y_meta = (align_up(width.div_ceil(32), 64), align_up(height.div_ceil(8), 16));
    let uv_meta = (align_up(cw.div_ceil(16), 64), align_up(ch.div_ceil(8), 16));
    let specs = [(y_meta.0, y_meta.1), (stride, y_rows), (uv_meta.0, uv_meta.1), (stride, uv_rows)];
    let mut at = 0u64;
    let mut out = [Q08cRegion { offset: 0, pitch: 0, rows: 0, size: 0 }; 4];
    for (region, (pitch, rows)) in out.iter_mut().zip(specs) {
        let size = pad_4k(u64::from(pitch) * u64::from(rows));
        *region = Q08cRegion { offset: at, pitch, rows, size };
        at += size;
    }
    Some(out)
}

/// The two Vulkan memory planes for `q08c_regions`: each one starts at its
/// metadata and covers the metadata plus the texels.
pub fn q08c_layout(width: u32, height: u32) -> Option<CompressedNv12> {
    let regions = q08c_regions(width, height)?;
    let luma = MemoryPlane {
        offset: regions[0].offset,
        size: regions[0].size + regions[1].size,
        row_pitch: u64::from(regions[1].pitch),
    };
    let chroma = MemoryPlane {
        offset: regions[2].offset,
        size: regions[2].size + regions[3].size,
        row_pitch: u64::from(regions[3].pitch),
    };
    Some(CompressedNv12 { width, height, total: luma.size + chroma.size, luma, chroma })
}

/// A reported length of 0 means the driver did not say. Any other length has
/// to be the compressed layout's byte count.
pub fn compressed_bytes_match(layout: CompressedNv12, reported: u64) -> bool {
    reported == 0 || reported == layout.total
}

/// Keep the driver's Q08C buffer when it is the Turnip compressed-NV12 size
/// and the renderer can import that modifier. Anything else stays on the
/// linear NV12 path (GPU copy of a linear buffer, or the CPU copy).
pub fn matching_q08c(fourcc: u32, width: u32, height: u32, sizeimage: u32, planes: u32, compressed_ready: bool) -> Option<CompressedNv12> {
    if !compressed_ready || fourcc != PIX_Q08C || planes != 1 {
        return None;
    }
    let layout = q08c_layout(width, height)?;
    compressed_bytes_match(layout, u64::from(sizeimage)).then_some(layout)
}

/// How a capture buffer is handed to the renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Linear(Nv12Layout),
    Compressed(CompressedNv12),
}

/// Layout of a single-plane NV12 buffer (chroma after `buf_height` luma rows),
/// the rows the picture shows, the same as the CPU copy reads.
pub fn nv12_layout(stride: u32, buf_height: u32, display_w: u32, display_h: u32) -> Nv12Layout {
    let stride = stride.max(display_w).max(2);
    let buf_height = buf_height.max(display_h).max(2);
    let rows = (display_h.max(2) & !1).min(buf_height);
    let uv_offset = u64::from(stride) * u64::from(buf_height);
    Nv12Layout {
        stride,
        rows,
        y_offset: 0,
        uv_offset,
        span: uv_offset + u64::from(stride) * u64::from(rows / 2),
    }
}

/// A capture buffer the decoder has handed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Release {
    pub generation: u64,
    pub index: u32,
}

struct LeaseInner {
    release: Release,
    fd: i32,
    kind: BufferKind,
    /// Keeps `fd` open while any clone exists.
    _keep: Arc<dyn Any + Send + Sync>,
    back: Sender<Release>,
}

impl Drop for LeaseInner {
    fn drop(&mut self) {
        let _ = self.back.send(self.release);
    }
}

/// One decoded picture still inside its capture buffer.
#[derive(Clone)]
pub struct Lease(Arc<LeaseInner>);

impl Lease {
    pub fn new(release: Release, fd: i32, kind: BufferKind, keep: Arc<dyn Any + Send + Sync>, back: Sender<Release>) -> Self {
        Self(Arc::new(LeaseInner { release, fd, kind, _keep: keep, back }))
    }

    pub fn generation(&self) -> u64 {
        self.0.release.generation
    }

    pub fn index(&self) -> u32 {
        self.0.release.index
    }

    /// The exported dma-buf. Valid while this lease lives; importers dup it.
    pub fn fd(&self) -> i32 {
        self.0.fd
    }

    pub fn kind(&self) -> BufferKind {
        self.0.kind
    }
}

/// Which capture buffers of the current set are out with a lease.
#[derive(Debug, Default)]
pub struct Held {
    generation: u64,
    out: Vec<bool>,
}

impl Held {
    /// A new capture buffer set. Releases from older sets are ignored.
    pub fn reset(&mut self, generation: u64, count: usize) {
        self.generation = generation;
        self.out = vec![false; count];
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn lend(&mut self, index: u32) {
        if let Some(out) = self.out.get_mut(index as usize) {
            *out = true;
        }
    }

    /// True when the decoder should queue this buffer again now.
    pub fn release(&mut self, release: Release) -> bool {
        if release.generation != self.generation {
            return false;
        }
        match self.out.get_mut(release.index as usize) {
            Some(out) if *out => {
                *out = false;
                true
            }
            _ => false,
        }
    }

    pub fn out_count(&self) -> usize {
        self.out.iter().filter(|out| **out).count()
    }
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// A capture buffer set id unique across decoder instances, so an importer
/// never mistakes a new set's buffer for a cached import of an old one.
pub fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

static IMPORTER_READY: AtomicBool = AtomicBool::new(false);
static IMPORT_FAILED: AtomicBool = AtomicBool::new(false);
static COMPRESSED_READY: AtomicBool = AtomicBool::new(false);
static COMPRESSED_REJECTED: AtomicBool = AtomicBool::new(false);

/// The renderer enabled dma-buf import. Decoders opened without a renderer
/// (`--decode-file`) keep the copy path.
pub fn set_importer_ready(ready: bool) {
    IMPORTER_READY.store(ready, Ordering::Relaxed);
}

/// An import failed at run time: every decoder goes back to copying.
pub fn mark_import_failed() {
    IMPORT_FAILED.store(true, Ordering::Relaxed);
}

pub fn import_failed() -> bool {
    IMPORT_FAILED.load(Ordering::Relaxed)
}

/// Decoders should hand out leases.
pub fn active() -> bool {
    IMPORTER_READY.load(Ordering::Relaxed) && !import_failed()
}

/// The device can import `DRM_FORMAT_MOD_QCOM_COMPRESSED`. A failed compressed
/// import clears this for the rest of the process; linear import stays up.
pub fn set_compressed_ready(ready: bool) {
    COMPRESSED_READY.store(ready, Ordering::Relaxed);
}

pub fn reject_compressed() {
    COMPRESSED_REJECTED.store(true, Ordering::Relaxed);
}

pub fn compressed_ready() -> bool {
    COMPRESSED_READY.load(Ordering::Relaxed) && !COMPRESSED_REJECTED.load(Ordering::Relaxed)
}

/// A/B knob. `FRAME_DESKTOP_ZERO_COPY=0` (or `off`) forces the copy path in a
/// `dev` build; `zero_copy=0` in `~/.config/framedesktop/decode` does in any
/// build. The env wins.
pub fn wanted(env: Option<&str>, file: Option<&str>) -> bool {
    if let Some(value) = env {
        return !off(value);
    }
    let Some(text) = file else {
        return true;
    };
    !text.lines().filter_map(|line| line.trim().split_once('=')).any(|(key, value)| key.trim() == "zero_copy" && off(value))
}

fn off(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no" | "copy")
}

/// The knob as this process sees it.
pub fn wanted_here() -> bool {
    let env = crate::devknob::dev_env("FRAME_DESKTOP_ZERO_COPY");
    let file = std::env::var_os("HOME")
        .map(|home| std::path::Path::new(&home).join(".config/framedesktop/decode"))
        .and_then(|path| std::fs::read_to_string(path).ok());
    wanted(env.as_deref(), file.as_deref())
}

/// Count, sum, and max of one per-frame cost, in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub count: u64,
    pub sum_us: u64,
    pub max_us: u64,
}

impl Tally {
    pub fn add(&mut self, us: u64) {
        self.count += 1;
        self.sum_us += us;
        self.max_us = self.max_us.max(us);
    }

    pub fn avg_us(&self) -> u64 {
        self.sum_us / self.count.max(1)
    }

    /// `avg/max` in milliseconds with one decimal, or `-` when empty.
    pub fn ms(&self) -> String {
        if self.count == 0 {
            return "-".into();
        }
        format!("{:.1}/{:.1}", self.avg_us() as f64 / 1000.0, self.max_us as f64 / 1000.0)
    }
}

/// Decode thread CPU time spent turning a dequeued buffer into a frame
/// (the copy, or building the lease). The renderer reads and clears it.
static PRODUCE_COUNT: AtomicU64 = AtomicU64::new(0);
static PRODUCE_SUM_US: AtomicU64 = AtomicU64::new(0);
static PRODUCE_MAX_US: AtomicU64 = AtomicU64::new(0);

pub fn note_produce(us: u64) {
    PRODUCE_COUNT.fetch_add(1, Ordering::Relaxed);
    PRODUCE_SUM_US.fetch_add(us, Ordering::Relaxed);
    PRODUCE_MAX_US.fetch_max(us, Ordering::Relaxed);
}

pub fn take_produce() -> Tally {
    Tally {
        count: PRODUCE_COUNT.swap(0, Ordering::Relaxed),
        sum_us: PRODUCE_SUM_US.swap(0, Ordering::Relaxed),
        max_us: PRODUCE_MAX_US.swap(0, Ordering::Relaxed),
    }
}

/// Per-second `--dev` line for the A/B log read.
pub fn summary_line(zero_copy: bool, produce: &Tally, upload: &Tally, to_submit: &Tally) -> String {
    format!(
        "frame path {} frames={} produce_cpu_ms={} upload_cpu_ms={} decode_to_submit_ms={}",
        if zero_copy { "zero-copy" } else { "copy" },
        upload.count,
        produce.ms(),
        upload.ms(),
        to_submit.ms()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn layout_matches_the_cpu_copy_at_the_ultrawide_size() {
        let layout = nv12_layout(3456, 1440, 3440, 1440);
        assert_eq!(layout.stride, 3456);
        assert_eq!(layout.rows, 1440);
        assert_eq!(layout.uv_offset, 3456 * 1440);
        assert_eq!(layout.span, 3456 * 1440 * 3 / 2);
        assert_eq!(layout.uv_offset % 4, 0, "copy offsets stay texel aligned");
        // An aligned buffer taller than the picture keeps chroma after all buffer rows.
        let tall = nv12_layout(1920, 1088, 1920, 1080);
        assert_eq!((tall.rows, tall.uv_offset, tall.span), (1080, 1920 * 1088, 1920 * 1088 + 1920 * 540));
        assert_eq!(nv12_layout(0, 0, 0, 0).stride, 2);
    }

    #[test]
    fn a_buffer_is_requeued_only_after_every_holder_lets_go() {
        let (tx, rx) = channel();
        let mut held = Held::default();
        let generation = next_generation();
        held.reset(generation, 8);
        let layout = nv12_layout(3456, 1440, 3440, 1440);
        held.lend(5);
        let lease = Lease::new(Release { generation, index: 5 }, 42, BufferKind::Linear(layout), Arc::new(()), tx.clone());
        let in_latest = lease.clone();
        let in_render_slot = lease.clone();
        drop(lease);
        drop(in_latest);
        assert!(rx.try_recv().is_err(), "the render slot still reads it");
        assert_eq!(held.out_count(), 1);
        drop(in_render_slot);
        let release = rx.try_recv().expect("released once the GPU fence passed");
        assert_eq!(release, Release { generation, index: 5 });
        assert!(held.release(release));
        assert!(!held.release(release), "never queued twice");
        assert_eq!(held.out_count(), 0);
    }

    #[test]
    fn releases_from_an_old_buffer_set_are_ignored() {
        let mut held = Held::default();
        let old = next_generation();
        held.reset(old, 6);
        held.lend(2);
        let new = next_generation();
        assert_ne!(old, new);
        held.reset(new, 9);
        assert!(!held.release(Release { generation: old, index: 2 }));
        assert!(!held.release(Release { generation: new, index: 2 }), "not lent in this set");
        assert!(!held.release(Release { generation: new, index: 40 }));
    }

    #[test]
    fn zero_copy_asks_for_the_lent_buffers_on_top() {
        assert_eq!(capture_count(4, false), 6);
        assert_eq!(capture_count(4, true), 9);
        assert_eq!(capture_count(0, true), 9, "an unknown minimum still leaves the copy path's six queued");
        assert_eq!(capture_count(40, true), 32);
    }

    #[test]
    fn knob_defaults_on_and_env_beats_the_file() {
        assert!(wanted(None, None));
        assert!(!wanted(Some("0"), None));
        assert!(!wanted(Some(" Off "), Some("zero_copy=1")));
        assert!(wanted(Some("1"), Some("zero_copy=0")));
        assert!(!wanted(None, Some("# a/b\nzero_copy = 0\n")));
        assert!(wanted(None, Some("zero_copy=1")));
        assert!(wanted(None, Some("other=0")));
    }

    #[test]
    fn tally_reports_average_and_worst() {
        let mut tally = Tally::default();
        assert_eq!(tally.ms(), "-");
        tally.add(1_200);
        tally.add(2_800);
        assert_eq!((tally.count, tally.avg_us(), tally.max_us), (2, 2_000, 2_800));
        assert_eq!(tally.ms(), "2.0/2.8");
        note_produce(300);
        note_produce(700);
        let produce = take_produce();
        assert_eq!((produce.count, produce.avg_us(), produce.max_us), (2, 500, 700));
        assert_eq!(take_produce().count, 0);
        assert_eq!(
            summary_line(true, &produce, &tally, &Tally::default()),
            "frame path zero-copy frames=2 produce_cpu_ms=0.5/0.7 upload_cpu_ms=2.0/2.8 decode_to_submit_ms=-"
        );
    }

    #[test]
    fn q08c_layout_matches_turnip_compressed_nv12() {
        let layout = q08c_layout(3440, 1440).expect("3440x1440");
        assert_eq!(layout.total, TURNIP_Q08C_3440X1440);
        assert_eq!(layout.luma.offset, 0);
        assert_eq!(layout.luma.row_pitch, 3456);
        assert_ne!(layout.chroma.offset, 0, "Turnip's own query puts chroma at 0; the decoder does not");
        assert_eq!(layout.chroma.offset, layout.luma.size);
        assert_eq!(layout.luma.size + layout.chroma.size, layout.total);
        assert_eq!(layout.chroma.row_pitch, layout.luma.row_pitch);
        let regions = q08c_regions(3440, 1440).unwrap();
        assert_eq!(regions[0].size + regions[1].size, layout.luma.size);
        assert_eq!(regions[2].offset, layout.chroma.offset);
        assert_eq!(regions[2].size + regions[3].size, layout.chroma.size);
        // The linear copy reads a different span, so it cannot describe this buffer.
        let linear = nv12_layout(3456, 1440, 3440, 1440);
        assert_ne!(linear.span, layout.total);
        let tall = q08c_layout(2112, 8192).expect("2112x8192");
        assert_eq!(tall.total, TURNIP_Q08C_2112X8192);
        assert!(q08c_layout(0, 1440).is_none());
    }

    #[test]
    fn compressed_import_falls_back_unless_the_bytes_match() {
        let ready = matching_q08c(PIX_Q08C, 3440, 1440, TURNIP_Q08C_3440X1440 as u32, 1, true).expect("matching offer");
        assert_eq!(ready.total, TURNIP_Q08C_3440X1440);
        assert!(compressed_bytes_match(ready, 0), "an unreported length still tries the import");
        assert!(compressed_bytes_match(ready, TURNIP_Q08C_3440X1440));
        let linear_span = nv12_layout(3456, 1440, 3440, 1440).span;
        assert!(!compressed_bytes_match(ready, linear_span), "the linear span is not this layout");
        assert!(matching_q08c(PIX_Q08C, 3440, 1440, linear_span as u32, 1, true).is_none(), "wrong sizeimage falls back");
        assert!(matching_q08c(PIX_Q08C, 3440, 1440, 0, 1, true).is_some(), "sizeimage 0 is checked again on the fd");
        assert!(matching_q08c(PIX_Q08C, 3440, 1440, TURNIP_Q08C_3440X1440 as u32, 1, false).is_none(), "no modifier support falls back");
        assert!(matching_q08c(PIX_Q08C, 3440, 1440, TURNIP_Q08C_3440X1440 as u32, 2, true).is_none(), "a second v4l2 plane falls back");
        let nv12 = u32::from_le_bytes(*b"NV12");
        assert!(matching_q08c(nv12, 3440, 1440, TURNIP_Q08C_3440X1440 as u32, 1, true).is_none(), "linear NV12 stays on the buffer import");
    }
}
