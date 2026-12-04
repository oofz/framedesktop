//! HEVC/H.264/AV1 decode on the Frame iris V4L2 decoder (`/dev/video22`), with
//! software libdav1d fallback for AV1.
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

mod caps;
mod hevc;
mod v4l2;

use std::io;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::decode_dmabuf::{capture_count, matching_q08c, nv12_layout, BufferKind, Held, Lease, Release};
use crate::decodefault::{input_buffer_bytes, INPUT_BUFFERS, INPUT_BUFFERS_LOW};

pub use caps::{
    capability_codecs, codec_from_slider, codec_slider_index, soft_av1_megapixels,
};
#[cfg(feature = "dev")]
pub use hevc::access_units;
pub use hevc::nal_types;
pub use v4l2::thread_cpu_us;

use caps::{hardware_codecs, probe_formats};
use hevc::hevc_sps_size;
use v4l2::{
    dequeue, empty_queue, export_capture, format_garbage, fourcc, get_format, hex_bytes, log_format,
    min_capture_buffers, open_decoder, pack_nv12, queue_buffer, release_slots, request_and_map, request_buffers,
    set_coded_format, set_raw_format, size_ready, stream, stride_sane, unusable_format, xioctl, ExportedFd,
    FormatInfo, Slot, V4l2Event, V4l2EventSubscription, EVENT_SOURCE_CHANGE, FLAG_ERROR, FLAG_KEYFRAME, PIX_NV12,
    TYPE_CAPTURE, TYPE_CAPTURE_MPLANE, TYPE_OUTPUT, TYPE_OUTPUT_MPLANE, VIDIOC_DQEVENT, VIDIOC_REQBUFS,
    VIDIOC_STREAMOFF, VIDIOC_STREAMON, VIDIOC_SUBSCRIBE_EVENT,
};

enum Dequeued {
    Empty,
    Skipped,
    Frame(Nv12),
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
        let mut sub = V4l2EventSubscription { type_: EVENT_SOURCE_CHANGE, id: 0, flags: 0, reserved: [0; 5] };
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
            dec.start_output(width, height)?;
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
                crate::devlog::error(format!(
                    "decoder out of memory with {INPUT_BUFFERS} input buffers, retrying with {INPUT_BUFFERS_LOW}: {err}"
                ));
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
                crate::devlog::error(format!(
                    "decoder out of memory with the zero-copy capture set, copying frames: {err}"
                ));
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
            crate::devlog::action(format!(
                "decoder capture reallocated with {} buffers still lent",
                self.held.out_count()
            ));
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
        let mut compressed =
            matching_q08c(got.pixelformat, got.width, got.height, got.sizeimage, got.planes, compressed_ready);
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
            compressed =
                matching_q08c(got.pixelformat, got.width, got.height, got.sizeimage, got.planes, compressed_ready);
        }
        log_format("capture", &got);
        if compressed.is_none()
            && (format_garbage(&got) || got.pixelformat == 0 || !stride_sane(got.width, got.bytesperline))
        {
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
        let mut zero_copy = lend
            && crate::decode_dmabuf::active()
            && (!self.mplane || planes == 1)
            && (compressed.is_some() || linear_nv12);
        let count = capture_count(min, zero_copy);
        crate::devlog::action(format!(
            "decoder min capture buffers {min} requesting {count} zero_copy={zero_copy} compressed={}",
            compressed.is_some()
        ));
        if let Some(layout) = compressed {
            crate::devlog::action(format!(
                "decoder capture compressed Q08C {}x{} bytes={}",
                layout.width, layout.height, layout.total
            ));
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
            match dequeue(
                self.fd,
                self.output_type,
                self.mplane,
                self.output.first().map(|slot| slot.planes.len()).unwrap_or(1),
            ) {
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
                    BufferKind::Compressed(layout) => (
                        self.display_h.max(2) & !1,
                        u32::try_from(layout.luma.row_pitch).unwrap_or(self.stride),
                    ),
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
