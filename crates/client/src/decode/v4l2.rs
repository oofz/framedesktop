//! V4L2 C ABI definitions, ioctl wrappers, buffer mmap/queue helpers, dma-buf
//! export, and compile-time kernel struct layout proofs for the Frame iris
//! decoder.

use std::io;
use std::sync::Arc;

use super::Nv12;
use crate::fourcc::PIX_HEVC;

pub(super) const IRIS_DECODER: &str = "/dev/video22";
pub(super) const PIX_NV12: u32 = 842_094_158;
/// VIDIOC_ENUM_FMT (`_IOWR('V', 2, struct v4l2_fmtdesc)`, 64 bytes).
pub(super) const VIDIOC_ENUM_FMT: u64 = (3 << 30) | (64 << 16) | (0x56 << 8) | 2;
/// VIDIOC_ENUM_FRAMESIZES (`_IOWR('V', 74, struct v4l2_frmsizeenum)`, 44 bytes).
pub(super) const VIDIOC_ENUM_FRAMESIZES: u64 = (3 << 30) | (44 << 16) | (0x56 << 8) | 74;

/// `_IOR('V', 0, struct v4l2_capability)`. `_IOWR` is 3_228_063_232 and
/// returns ENOTTY (errno 25) on `/dev/video22` and on `/dev/video-dec0`.
pub(super) const VIDIOC_QUERYCAP: u64 = 2_154_321_408;
pub(super) const VIDIOC_G_FMT: u64 = 3_234_878_980;
pub(super) const VIDIOC_S_FMT: u64 = 3_234_878_981;
pub(super) const VIDIOC_REQBUFS: u64 = 3_222_558_216;
pub(super) const VIDIOC_QUERYBUF: u64 = 3_227_014_665;
pub(super) const VIDIOC_QBUF: u64 = 3_227_014_671;
pub(super) const VIDIOC_DQBUF: u64 = 3_227_014_673;
pub(super) const VIDIOC_STREAMON: u64 = 1_074_026_002;
pub(super) const VIDIOC_STREAMOFF: u64 = 1_074_026_003;
pub(super) const VIDIOC_SUBSCRIBE_EVENT: u64 = 1_075_861_082;
pub(super) const VIDIOC_DQEVENT: u64 = 2_156_418_649;
pub(super) const VIDIOC_G_CTRL: u64 = 3_221_771_803;
/// `_IOWR('V', 16, struct v4l2_exportbuffer)`, 64 bytes.
pub(super) const VIDIOC_EXPBUF: u64 = 3_225_441_808;
pub(super) const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0927;
pub(super) const TYPE_CAPTURE: u32 = 1;
pub(super) const TYPE_OUTPUT: u32 = 2;
pub(super) const TYPE_CAPTURE_MPLANE: u32 = 9;
pub(super) const TYPE_OUTPUT_MPLANE: u32 = 10;
const MEMORY_MMAP: u32 = 1;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const CAP_M2M_MPLANE: u32 = 0x0000_4000;
const CAP_M2M: u32 = 0x0000_8000;
pub(super) const EVENT_SOURCE_CHANGE: u32 = 5;
const FIELD_NONE: u32 = 1;
pub(super) const FLAG_KEYFRAME: u32 = 0x0000_0008;
pub(super) const FLAG_ERROR: u32 = 0x0000_0040;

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
    /// `fmt` starts at byte 8. See `decode.rs` module comment.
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

#[repr(C, packed)]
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
pub(super) struct V4l2RequestBuffers {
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
pub(super) struct V4l2EventSubscription {
    pub(super) type_: u32,
    pub(super) id: u32,
    pub(super) flags: u32,
    pub(super) reserved: [u32; 5],
}

#[repr(C)]
pub(super) struct V4l2Event {
    pub(super) type_: u32,
    pub(super) rest: [u8; 132],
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
pub(super) struct ExportedFd(pub(super) i32);

impl Drop for ExportedFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

pub(super) struct PlaneMap {
    pub(super) ptr: *mut u8,
    pub(super) len: usize,
    offset: u32,
}

pub(super) struct Slot {
    pub(super) planes: Vec<PlaneMap>,
}

#[derive(Clone)]
pub(super) struct FormatInfo {
    pub(super) pixelformat: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bytesperline: u32,
    pub(super) sizeimage: u32,
    pub(super) planes: u32,
    pub(super) raw: [u8; 208],
}

pub(super) fn open_decoder() -> io::Result<(i32, bool)> {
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
    let c_path =
        std::ffi::CString::new(path).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "device path"))?;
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

pub(super) fn set_coded_format(
    fd: i32,
    type_: u32,
    mplane: bool,
    pix: u32,
    width: u32,
    height: u32,
    sizeimage: u32,
) -> io::Result<FormatInfo> {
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

pub(super) fn set_raw_format(
    fd: i32,
    type_: u32,
    mplane: bool,
    pix: u32,
    width: u32,
    height: u32,
    planes: u32,
) -> io::Result<FormatInfo> {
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
    V4l2Format { type_, _pad: 0, raw: [0; 200] }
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

pub(super) fn get_format(fd: i32, type_: u32, mplane: bool) -> io::Result<FormatInfo> {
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

pub(super) fn log_format(which: &str, fmt: &FormatInfo) {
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

pub(super) fn size_ready(width: u32, height: u32, coded_w: u32, coded_h: u32) -> bool {
    width >= 16 && height >= 16 && width + 128 >= coded_w && height + 128 >= coded_h
}

pub(super) fn format_garbage(fmt: &FormatInfo) -> bool {
    fmt.width > 16_384 || fmt.height > 16_384 || fmt.bytesperline > 16_384
}

pub(super) fn stride_sane(width: u32, stride: u32) -> bool {
    width >= 16 && stride >= width && stride <= width.saturating_mul(4) && stride <= 16_384
}

pub(super) fn unusable_format(ioctl: &str, fmt: &FormatInfo) -> io::Error {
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

pub(super) fn request_and_map(fd: i32, type_: u32, mplane: bool, planes: u32, count: u32) -> io::Result<Vec<Slot>> {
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
pub(super) fn queue_buffer(
    fd: i32,
    type_: u32,
    mplane: bool,
    index: u32,
    slot: &Slot,
    bytesused: u32,
    flags: u32,
    timestamp_us: u64,
) -> io::Result<()> {
    let mut kernel_planes = [zero_plane(); 8];
    let mut buf = buffer(
        type_,
        index,
        if mplane {
            slot.planes.len() as u32
        } else {
            slot.planes.first().map(|plane| plane.len as u32).unwrap_or(0)
        },
    );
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

pub(super) fn dequeue(fd: i32, type_: u32, mplane: bool, planes: usize) -> io::Result<(u32, u32, Vec<u32>)> {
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

pub(super) fn pack_nv12(
    slot: &Slot,
    plane_bytes: &[u32],
    stride: u32,
    buf_height: u32,
    display_w: u32,
    display_h: u32,
) -> Nv12 {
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

pub(super) fn release_slots(slots: &mut Vec<Slot>) {
    for slot in slots.drain(..) {
        for plane in slot.planes {
            unsafe { libc::munmap(plane.ptr.cast(), plane.len) };
        }
    }
}

pub(super) fn request_buffers(type_: u32, count: u32) -> V4l2RequestBuffers {
    V4l2RequestBuffers { count, type_, memory: MEMORY_MMAP, capabilities: 0, flags: 0, reserved: [0; 3] }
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
pub(super) fn min_capture_buffers(fd: i32) -> u32 {
    let mut control = V4l2Control { id: CID_MIN_BUFFERS_FOR_CAPTURE, value: 0 };
    match xioctl(fd, VIDIOC_G_CTRL, "VIDIOC_G_CTRL", &mut control) {
        Ok(()) => control.value.max(0) as u32,
        Err(err) => {
            crate::devlog::action(format!("decoder min capture buffers unknown: {err}"));
            0
        }
    }
}

/// Every capture buffer as a dma-buf, or an error when any of them cannot be exported.
pub(super) fn export_capture(fd: i32, type_: u32, count: usize) -> io::Result<Vec<Arc<ExportedFd>>> {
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

pub(super) fn stream(fd: i32, request: u64, name: &'static str, type_: u32) -> io::Result<()> {
    let mut kind = type_ as i32;
    xioctl(fd, request, name, &mut kind)
}

pub(super) fn xioctl<T>(fd: i32, request: u64, name: &'static str, arg: &mut T) -> io::Result<()> {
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

pub(super) fn empty_queue(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::WouldBlock || err.kind() == io::ErrorKind::NotFound
}

pub(super) fn fourcc(value: u32) -> String {
    let mut text = String::with_capacity(15);
    for byte in value.to_le_bytes() {
        text.push(if byte.is_ascii_graphic() { byte as char } else { '.' });
    }
    text.push_str(&format!("/0x{value:08x}"));
    text
}

pub(super) fn hex_bytes(bytes: &[u8]) -> String {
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
    V4l2Plane { bytesused: 0, length: 0, m: 0, data_offset: 0, reserved: [0; 11] }
}

fn read_mp(fmt: &V4l2Format) -> PixMp {
    unsafe { std::ptr::read_unaligned(fmt.raw.as_ptr().cast::<PixMp>()) }
}

fn read_pix(fmt: &V4l2Format) -> Pix {
    unsafe { std::ptr::read_unaligned(fmt.raw.as_ptr().cast::<Pix>()) }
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
