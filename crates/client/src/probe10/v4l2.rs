//! `--probe-decode <clip.h265> [WxH] [FOURCC...]`, the decoder half. Needs
//! the decoder to itself: it opens its own instance of `/dev/video22`.
//! Feeds the clip's headers, lists the capture formats the decoder offers
//! then, with their layouts, and for each one (or each FOURCC named) decodes
//! the first picture into it, dumps it under /tmp/fd-probe, checks its luma
//! against the clip's ramp, and tries the Vulkan imports that format allows.

use std::ffi::CString;
use std::io;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use ash::vk;

use super::venus;
use super::vk::{modifier_name, show_layout, Gpu, MOD_LINEAR, MOD_QCOM_COMPRESSED};

const DEVICE: &str = "/dev/video22";
const DUMP_DIR: &str = "/tmp/fd-probe";

const VIDIOC_QUERYCAP: u64 = 2_154_321_408;
const VIDIOC_ENUM_FMT: u64 = (3 << 30) | (64 << 16) | (0x56 << 8) | 2;
const VIDIOC_G_FMT: u64 = 3_234_878_980;
const VIDIOC_S_FMT: u64 = 3_234_878_981;
const VIDIOC_TRY_FMT: u64 = (3 << 30) | (208 << 16) | (0x56 << 8) | 64;
const VIDIOC_REQBUFS: u64 = 3_222_558_216;
const VIDIOC_QUERYBUF: u64 = 3_227_014_665;
const VIDIOC_QBUF: u64 = 3_227_014_671;
const VIDIOC_DQBUF: u64 = 3_227_014_673;
const VIDIOC_STREAMON: u64 = 1_074_026_002;
const VIDIOC_STREAMOFF: u64 = 1_074_026_003;
const VIDIOC_SUBSCRIBE_EVENT: u64 = 1_075_861_082;
const VIDIOC_DQEVENT: u64 = 2_156_418_649;
const VIDIOC_G_CTRL: u64 = 3_221_771_803;
const VIDIOC_EXPBUF: u64 = 3_225_441_808;
const VIDIOC_G_SELECTION: u64 = (3 << 30) | (64 << 16) | (0x56 << 8) | 94;
const VIDIOC_DECODER_CMD: u64 = (3 << 30) | (72 << 16) | (0x56 << 8) | 96;

const CAPTURE: u32 = 9;
const OUTPUT: u32 = 10;
const MEMORY_MMAP: u32 = 1;
const FIELD_NONE: u32 = 1;
const EVENT_SOURCE_CHANGE: u32 = 5;
const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0927;
const SEL_TGT_COMPOSE: u32 = 0x0100;
const DEC_CMD_STOP: u32 = 1;
const FLAG_ERROR: u32 = 0x40;
const OUTPUT_BUFFERS: u32 = 4;
const OUTPUT_BYTES: u32 = 4 << 20;

#[repr(C)]
struct Format {
    type_: u32,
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
struct Plane {
    bytesused: u32,
    length: u32,
    m: u64,
    data_offset: u32,
    reserved: [u32; 11],
}

#[repr(C)]
struct Buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    _pad: u32,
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

const _: () = assert!(std::mem::size_of::<PixMp>() == 192);
const _: () = assert!(std::mem::size_of::<Format>() == 208);
const _: () = assert!(std::mem::size_of::<Plane>() == 64);
const _: () = assert!(std::mem::size_of::<Buffer>() == 88);

fn zeroed<T>() -> T {
    // SAFETY: only the plain-integer V4L2 structs above.
    unsafe { std::mem::zeroed() }
}

fn ioctl<T>(fd: i32, request: u64, arg: &mut T) -> io::Result<()> {
    loop {
        if unsafe { libc::ioctl(fd, request as libc::Ioctl, arg as *mut T) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINTR) {
            return Err(err);
        }
    }
}

fn four(value: u32) -> String {
    value.to_le_bytes().iter().map(|b| if b.is_ascii_graphic() { *b as char } else { '.' }).collect()
}

fn pix(name: &str) -> u32 {
    let mut bytes = [b' '; 4];
    for (slot, byte) in bytes.iter_mut().zip(name.bytes()) {
        *slot = byte;
    }
    u32::from_le_bytes(bytes)
}

fn read_mp(fmt: &Format) -> PixMp {
    unsafe { std::ptr::read_unaligned(fmt.raw.as_ptr().cast::<PixMp>()) }
}

fn describe(mp: &PixMp) -> String {
    let planes: Vec<String> = (0..usize::from(mp.num_planes.min(8)))
        .map(|i| {
            let p = mp.plane_fmt[i];
            let (bpl, size) = (p.bytesperline, p.sizeimage);
            format!("[{i}: bpl={bpl} size={size}]")
        })
        .collect();
    let (w, h, pf, cs) = (mp.width, mp.height, mp.pixelformat, mp.colorspace);
    format!(
        "{} {w}x{h} planes={} {} colorspace={cs} ycbcr_enc={} quant={} xfer={}",
        four(pf),
        mp.num_planes,
        planes.join(""),
        mp.ycbcr_enc,
        mp.quantization,
        mp.xfer_func
    )
}

struct Mapped {
    ptr: *mut u8,
    len: usize,
}

struct Session {
    fd: i32,
    output: Vec<Mapped>,
    capture: Vec<Vec<Mapped>>,
    exports: Vec<Vec<i32>>,
    out_streaming: bool,
    cap_streaming: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            for (on, type_) in [(self.cap_streaming, CAPTURE), (self.out_streaming, OUTPUT)] {
                if on {
                    let mut t = type_;
                    let _ = ioctl(self.fd, VIDIOC_STREAMOFF, &mut t);
                }
            }
            for map in self.output.iter().chain(self.capture.iter().flatten()) {
                libc::munmap(map.ptr.cast(), map.len);
            }
            for fd in self.exports.iter().flatten() {
                libc::close(*fd);
            }
            libc::close(self.fd);
        }
    }
}

impl Session {
    fn open() -> Result<Self> {
        let path = CString::new(DEVICE)?;
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if fd < 0 {
            bail!("open {DEVICE}: {}", io::Error::last_os_error());
        }
        let session = Self { fd, output: Vec::new(), capture: Vec::new(), exports: Vec::new(), out_streaming: false, cap_streaming: false };
        let mut cap = [0u8; 104];
        ioctl(fd, VIDIOC_QUERYCAP, &mut cap).context("VIDIOC_QUERYCAP")?;
        let text = |range: std::ops::Range<usize>| String::from_utf8_lossy(&cap[range]).trim_end_matches('\0').to_string();
        println!("decoder {DEVICE} driver={} card={}", text(0..16), text(16..48));
        let mut sub = [0u32; 8];
        sub[0] = EVENT_SOURCE_CHANGE;
        ioctl(fd, VIDIOC_SUBSCRIBE_EVENT, &mut sub).context("VIDIOC_SUBSCRIBE_EVENT")?;
        Ok(session)
    }

    fn formats(&self, type_: u32) -> Vec<(u32, u32, String)> {
        let mut out = Vec::new();
        for index in 0..64u32 {
            let mut desc = [0u8; 64];
            desc[0..4].copy_from_slice(&index.to_le_bytes());
            desc[4..8].copy_from_slice(&type_.to_le_bytes());
            if ioctl(self.fd, VIDIOC_ENUM_FMT, &mut desc).is_err() {
                break;
            }
            let flags = u32::from_le_bytes(desc[8..12].try_into().unwrap());
            let name = String::from_utf8_lossy(&desc[12..44]).trim_end_matches('\0').to_string();
            out.push((u32::from_le_bytes(desc[44..48].try_into().unwrap()), flags, name));
        }
        out
    }

    fn fmt(&self, request: u64, type_: u32, mp: Option<PixMp>) -> io::Result<PixMp> {
        let mut fmt = Format { type_, _pad: 0, raw: [0; 200] };
        if let Some(mp) = mp {
            unsafe { std::ptr::write_unaligned(fmt.raw.as_mut_ptr().cast::<PixMp>(), mp) };
        }
        ioctl(self.fd, request, &mut fmt)?;
        Ok(read_mp(&fmt))
    }

    fn reqbufs(&self, type_: u32, count: u32) -> Result<u32> {
        let mut req = [0u32; 5];
        req[0] = count;
        req[1] = type_;
        req[2] = MEMORY_MMAP;
        ioctl(self.fd, VIDIOC_REQBUFS, &mut req).with_context(|| format!("VIDIOC_REQBUFS type {type_} count {count}"))?;
        Ok(req[0])
    }

    fn querybuf(&self, type_: u32, index: u32, planes: &mut [Plane]) -> Result<()> {
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.type_ = type_;
        buf.memory = MEMORY_MMAP;
        buf.m = planes.as_mut_ptr() as u64;
        buf.length = planes.len() as u32;
        ioctl(self.fd, VIDIOC_QUERYBUF, &mut buf).context("VIDIOC_QUERYBUF")
    }

    fn map(&self, plane: &Plane, prot: i32) -> Result<Mapped> {
        let len = plane.length as usize;
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, self.fd, (plane.m & 0xffff_ffff) as libc::off_t) };
        if ptr == libc::MAP_FAILED {
            bail!("mmap: {}", io::Error::last_os_error());
        }
        Ok(Mapped { ptr: ptr.cast(), len })
    }

    fn start_output(&mut self, width: u32, height: u32) -> Result<()> {
        let mut mp: PixMp = zeroed();
        mp.width = width;
        mp.height = height;
        mp.pixelformat = pix("HEVC");
        mp.field = FIELD_NONE;
        mp.num_planes = 1;
        mp.plane_fmt[0].sizeimage = OUTPUT_BYTES;
        let got = self.fmt(VIDIOC_S_FMT, OUTPUT, Some(mp)).context("VIDIOC_S_FMT output")?;
        println!("  output {}", describe(&got));
        let count = self.reqbufs(OUTPUT, OUTPUT_BUFFERS)?;
        for index in 0..count {
            let mut planes = [zeroed::<Plane>(); 1];
            self.querybuf(OUTPUT, index, &mut planes)?;
            let map = self.map(&planes[0], libc::PROT_READ | libc::PROT_WRITE)?;
            self.output.push(map);
        }
        let mut t = OUTPUT;
        ioctl(self.fd, VIDIOC_STREAMON, &mut t).context("VIDIOC_STREAMON output")?;
        self.out_streaming = true;
        Ok(())
    }

    fn queue_output(&self, index: u32, unit: &[u8]) -> Result<()> {
        let map = &self.output[index as usize];
        if unit.len() > map.len {
            bail!("access unit of {} bytes, output buffer {}", unit.len(), map.len);
        }
        unsafe { std::ptr::copy_nonoverlapping(unit.as_ptr(), map.ptr, unit.len()) };
        let mut planes = [zeroed::<Plane>(); 1];
        planes[0].bytesused = unit.len() as u32;
        planes[0].length = map.len as u32;
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.type_ = OUTPUT;
        buf.memory = MEMORY_MMAP;
        buf.field = FIELD_NONE;
        buf.timestamp = [0, i64::from(index) + 1];
        buf.m = planes.as_mut_ptr() as u64;
        buf.length = 1;
        ioctl(self.fd, VIDIOC_QBUF, &mut buf).context("VIDIOC_QBUF output")
    }

    /// One dequeued buffer: index, flags, and (bytesused, data_offset) per plane.
    fn dequeue(&self, type_: u32, planes: usize) -> Result<Option<(u32, u32, Vec<(u32, u32)>)>> {
        let mut slots = vec![zeroed::<Plane>(); planes.max(1)];
        let mut buf: Buffer = zeroed();
        buf.type_ = type_;
        buf.memory = MEMORY_MMAP;
        buf.m = slots.as_mut_ptr() as u64;
        buf.length = slots.len() as u32;
        match ioctl(self.fd, VIDIOC_DQBUF, &mut buf) {
            Ok(()) => Ok(Some((buf.index, buf.flags, slots.iter().map(|p| (p.bytesused, p.data_offset)).collect()))),
            Err(err) if err.raw_os_error() == Some(libc::EAGAIN) => Ok(None),
            Err(err) => Err(anyhow!("VIDIOC_DQBUF type {type_}: {err}")),
        }
    }

    fn queue_capture(&self, index: u32) -> Result<()> {
        let mut slots: Vec<Plane> = self.capture[index as usize].iter().map(|m| Plane { length: m.len as u32, ..zeroed() }).collect();
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.type_ = CAPTURE;
        buf.memory = MEMORY_MMAP;
        buf.m = slots.as_mut_ptr() as u64;
        buf.length = slots.len() as u32;
        ioctl(self.fd, VIDIOC_QBUF, &mut buf).context("VIDIOC_QBUF capture")
    }

    fn poll(&self, events: i16, ms: i32) -> i16 {
        let mut fds = libc::pollfd { fd: self.fd, events, revents: 0 };
        if unsafe { libc::poll(&mut fds, 1, ms) } > 0 { fds.revents } else { 0 }
    }

    /// Waits for SOURCE_CHANGE. True when it came.
    fn source_change(&self, within: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < within {
            if self.poll(libc::POLLPRI, 50) & libc::POLLPRI != 0 {
                let mut event = [0u8; 136];
                while ioctl(self.fd, VIDIOC_DQEVENT, &mut event).is_ok() {
                    let type_ = u32::from_le_bytes(event[0..4].try_into().unwrap());
                    let changes = u32::from_le_bytes(event[8..12].try_into().unwrap());
                    println!("  event type={type_} changes={changes:#x} after {} ms", start.elapsed().as_millis());
                    if type_ == EVENT_SOURCE_CHANGE {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn min_capture_buffers(&self) -> Option<u32> {
        let mut ctrl = [CID_MIN_BUFFERS_FOR_CAPTURE, 0];
        ioctl(self.fd, VIDIOC_G_CTRL, &mut ctrl).ok().map(|_| ctrl[1])
    }

    fn compose(&self) -> Option<[u32; 4]> {
        for type_ in [CAPTURE, 1] {
            let mut sel = [0u32; 16];
            sel[0] = type_;
            sel[1] = SEL_TGT_COMPOSE;
            if ioctl(self.fd, VIDIOC_G_SELECTION, &mut sel).is_ok() {
                return Some([sel[3], sel[4], sel[5], sel[6]]);
            }
        }
        None
    }

    fn start_capture(&mut self, count: u32, planes: usize) -> Result<u32> {
        let got = self.reqbufs(CAPTURE, count)?;
        for index in 0..got {
            let mut slots = vec![zeroed::<Plane>(); planes];
            self.querybuf(CAPTURE, index, &mut slots)?;
            let mut maps = Vec::new();
            let mut fds = Vec::new();
            for (plane, slot) in slots.iter().enumerate() {
                maps.push(self.map(slot, libc::PROT_READ)?);
                let mut export = [0u32; 16];
                export[0] = CAPTURE;
                export[1] = index;
                export[2] = plane as u32;
                export[3] = (libc::O_CLOEXEC | libc::O_RDWR) as u32;
                ioctl(self.fd, VIDIOC_EXPBUF, &mut export).context("VIDIOC_EXPBUF")?;
                fds.push(export[4] as i32);
            }
            self.capture.push(maps);
            self.exports.push(fds);
        }
        for index in 0..got {
            self.queue_capture(index)?;
        }
        let mut t = CAPTURE;
        ioctl(self.fd, VIDIOC_STREAMON, &mut t).context("VIDIOC_STREAMON capture")?;
        self.cap_streaming = true;
        Ok(got)
    }

    fn stop(&self) {
        let mut cmd = [0u32; 18];
        cmd[0] = DEC_CMD_STOP;
        if let Err(err) = ioctl(self.fd, VIDIOC_DECODER_CMD, &mut cmd) {
            println!("  VIDIOC_DECODER_CMD stop: {err}");
        }
    }
}

struct Clip {
    data: Vec<u8>,
    units: Vec<(usize, usize, bool)>,
    width: u32,
    height: u32,
}

impl Clip {
    fn unit(&self, index: usize) -> &[u8] {
        let (start, end, _) = self.units[index];
        &self.data[start..end]
    }
}

pub fn run(path: &str, rest: &[String]) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("read {path}"))?;
    let units = crate::decode::access_units(&data);
    let first = units.iter().position(|u| u.2).context("no keyframe in the clip")?;
    let (mut width, mut height) = (3440, 1440);
    let mut wanted = Vec::new();
    for arg in rest {
        match arg.split_once('x').map(|(w, h)| (w.parse(), h.parse())) {
            Some((Ok(w), Ok(h))) => (width, height) = (w, h),
            _ => wanted.push(arg.clone()),
        }
    }
    let clip = Clip { units: units[first..].to_vec(), data, width, height };
    println!("clip {path} bytes={} access_units={} coded {width}x{height}", clip.data.len(), clip.units.len());
    std::fs::create_dir_all(DUMP_DIR)?;

    let offered = headers(&clip)?;
    let gpu = match Gpu::open() {
        Ok(gpu) => Some(gpu),
        Err(err) => {
            println!("vulkan unavailable: {err:#}");
            None
        }
    };
    let names: Vec<String> = if wanted.is_empty() { offered.iter().map(|(p, _, _)| four(*p)).collect() } else { wanted };
    for name in names {
        println!("== decode into {name}");
        if let Err(err) = decode_into(&clip, &name, gpu.as_ref()) {
            println!("  FAILED {err:#}");
        }
    }
    Ok(())
}

/// The decoder's view after the clip's headers: what it offers on CAPTURE.
fn headers(clip: &Clip) -> Result<Vec<(u32, u32, String)>> {
    let mut s = Session::open()?;
    for (which, type_) in [("coded", OUTPUT), ("raw before headers", CAPTURE)] {
        let list: Vec<String> = s.formats(type_).iter().map(|(p, f, n)| format!("{} flags={f:#x} '{n}'", four(*p))).collect();
        println!("  {which}: {}", list.join("; "));
    }
    s.start_output(clip.width, clip.height)?;
    s.queue_output(0, clip.unit(0))?;
    let mut changed = s.source_change(Duration::from_secs(3));
    for index in 1..(s.output.len().min(clip.units.len())) {
        if changed {
            break;
        }
        s.queue_output(index as u32, clip.unit(index))?;
        changed = s.source_change(Duration::from_secs(1));
    }
    println!("  source change: {}", if changed { "yes" } else { "NO (reading the capture format anyway)" });
    match s.fmt(VIDIOC_G_FMT, CAPTURE, None) {
        Ok(cur) => println!("  capture now {}", describe(&cur)),
        Err(err) => println!("  VIDIOC_G_FMT capture: {err}"),
    }
    if let Some([l, t, w, h]) = s.compose() {
        println!("  compose {w}x{h} at {l},{t}");
    }
    println!("  min capture buffers {:?}", s.min_capture_buffers());
    let offered = s.formats(CAPTURE);
    for (p, flags, name) in &offered {
        let mut mp: PixMp = zeroed();
        mp.width = clip.width;
        mp.height = clip.height;
        mp.pixelformat = *p;
        mp.field = FIELD_NONE;
        let tried = match s.fmt(VIDIOC_TRY_FMT, CAPTURE, Some(mp)) {
            Ok(got) => describe(&got),
            Err(err) => format!("TRY_FMT {err}"),
        };
        println!("  offers {} flags={flags:#x} '{name}': {tried}", four(*p));
    }
    Ok(offered)
}

/// 10-bit luma of the clip's first picture at `x`: a full-range ramp.
pub(super) fn expected(x: u32, width: u32) -> u32 {
    ((x * 1023) / (width - 1).max(1)).min(1023)
}

/// Compares three rows of `sample` (10-bit) with the ramp.
pub(super) fn check(what: &str, width: u32, height: u32, sample: impl Fn(u32, u32) -> u32) {
    let (mut max, mut sum, mut near, mut n) = (0u32, 0u64, 0u32, 0u32);
    for y in [0, height / 2, height - 1] {
        for x in 0..width {
            let err = sample(x, y).abs_diff(expected(x, width));
            max = max.max(err);
            sum += u64::from(err);
            near += u32::from(err <= 8);
            n += 1;
        }
    }
    let mean = sum as f64 / f64::from(n.max(1));
    let share = f64::from(near) / f64::from(n.max(1));
    let verdict = if mean <= 3.0 && share >= 0.98 { "MATCH" } else { "MISMATCH" };
    println!("  {what}: luma vs ramp mean_err={mean:.2} max_err={max} within8={:.1}% {verdict}", share * 100.0);
}

fn expand8(v: u8) -> u32 {
    (u32::from(v) << 2) | (u32::from(v) >> 6)
}

fn decode_into(clip: &Clip, name: &str, gpu: Option<&Gpu>) -> Result<()> {
    let mut s = Session::open()?;
    s.start_output(clip.width, clip.height)?;
    s.queue_output(0, clip.unit(0))?;
    if !s.source_change(Duration::from_secs(3)) {
        println!("  no source change after the first access unit");
    }
    let mut mp = s.fmt(VIDIOC_G_FMT, CAPTURE, None).context("VIDIOC_G_FMT capture")?;
    mp.pixelformat = pix(name);
    let set = s.fmt(VIDIOC_S_FMT, CAPTURE, Some(mp)).context("VIDIOC_S_FMT capture")?;
    println!("  capture set {}", describe(&set));
    if { set.pixelformat } != pix(name) {
        bail!("the decoder kept {}", four(set.pixelformat));
    }
    let planes = usize::from(set.num_planes.clamp(1, 8));
    let min = s.min_capture_buffers().unwrap_or(4);
    let count = s.start_capture((min + 1).clamp(2, 32), planes)?;
    println!("  capture buffers {count} (min {min})");

    let start = Instant::now();
    let mut free: Vec<u32> = (1..s.output.len() as u32).rev().collect();
    let mut next = 1;
    let mut stopped = false;
    let picture = loop {
        if start.elapsed() > Duration::from_secs(5) {
            bail!("no picture within 5 s ({next} of {} access units queued)", clip.units.len());
        }
        while let Some((index, _, _)) = s.dequeue(OUTPUT, 1)? {
            free.push(index);
        }
        if next < clip.units.len() {
            if let Some(index) = free.pop() {
                s.queue_output(index, clip.unit(next))?;
                next += 1;
                continue;
            }
        } else if !stopped {
            s.stop();
            stopped = true;
        }
        if let Some((index, flags, used)) = s.dequeue(CAPTURE, planes)? {
            if used[0].0 > 0 && flags & FLAG_ERROR == 0 {
                break (index, flags, used);
            }
            println!("  capture {index} flags={flags:#x} bytesused={} skipped", used[0].0);
            s.queue_capture(index)?;
        }
        let _ = s.poll(libc::POLLIN | libc::POLLOUT | libc::POLLPRI, 20);
    };
    let (index, flags, used) = picture;
    println!("  first picture in buffer {index} flags={flags:#x} after {} ms, {next} access units queued", start.elapsed().as_millis());
    let maps = &s.capture[index as usize];
    for (plane, ((bytes, offset), map)) in used.iter().zip(maps).enumerate() {
        let path = format!("{DUMP_DIR}/{name}-{}x{}-p{plane}.raw", clip.width, clip.height);
        let data = unsafe { std::slice::from_raw_parts(map.ptr, (*bytes as usize).min(map.len)) };
        std::fs::write(&path, data)?;
        println!("  plane {plane}: bytesused={bytes} length={} data_offset={offset} -> {path}", map.len);
    }

    let fd = s.exports[index as usize][0];
    let fd_bytes = unsafe {
        let end = libc::lseek(fd, 0, libc::SEEK_END);
        libc::lseek(fd, 0, libc::SEEK_SET);
        end.max(0) as u64
    };
    let bpl = set.plane_fmt[0].bytesperline;
    let (w, h) = (clip.width, clip.height);
    let base = maps[0].ptr;
    match name {
        "NV12" | "P010" => {
            let wide = name == "P010";
            let sample = |x: u32, y: u32| unsafe {
                if wide {
                    u32::from(std::ptr::read_unaligned(base.add((y * bpl + x * 2) as usize).cast::<u16>())) >> 6
                } else {
                    expand8(*base.add((y * bpl + x) as usize))
                }
            };
            check(&format!("{name} on the CPU"), w, h, sample);
            let uv = chroma_offset(base, maps[0].len, bpl, h, wide);
            println!("  chroma at {uv:?} (first neutral row after luma)");
            if let (Some(gpu), Some(uv)) = (gpu, uv) {
                let format = if wide { vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16 } else { vk::Format::G8_B8R8_2PLANE_420_UNORM };
                let layout = [
                    vk::SubresourceLayout { offset: 0, size: u64::from(bpl) * u64::from(h), row_pitch: u64::from(bpl), ..Default::default() },
                    vk::SubresourceLayout { offset: uv, size: u64::from(bpl) * u64::from(h / 2), row_pitch: u64::from(bpl), ..Default::default() },
                ];
                import(gpu, fd, fd_bytes, format, MOD_LINEAR, w, h, Some(&layout), Read::Plane0(if wide { 2 } else { 1 }));
            }
        }
        "Q08C" | "Q10C" => {
            println!("  decoder layout (msm_media_info): {}", venus::describe(name, w, h));
            println!("  dma-buf {fd_bytes} bytes, bytesperline {bpl}");
            let Some(planes) = venus::ubwc(name, w, h) else { return Ok(()) };
            // Each plane starts at its metadata; the pitch is the data's.
            let at = |meta: usize, data: usize| vk::SubresourceLayout {
                offset: planes[meta].offset,
                size: planes[meta].size + planes[data].size,
                row_pitch: u64::from(planes[data].pitch),
                ..Default::default()
            };
            let (luma, chroma) = (at(0, 1), at(2, 3));
            if let Some(gpu) = gpu {
                if name == "Q08C" {
                    let format = vk::Format::G8_B8R8_2PLANE_420_UNORM;
                    import(gpu, fd, fd_bytes, format, MOD_QCOM_COMPRESSED, w, h, Some(&[luma, chroma]), Read::Plane0(1));
                    import(gpu, fd, fd_bytes, format, MOD_QCOM_COMPRESSED, w, h, None, Read::Plane0(1));
                } else {
                    import(gpu, fd, fd_bytes, vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16, MOD_QCOM_COMPRESSED, w, h, None, Read::Plane0(2));
                    let texels = w.div_ceil(192) * 64;
                    for format in [vk::Format::A2B10G10R10_UNORM_PACK32, vk::Format::R32_UINT, vk::Format::R8G8B8A8_UNORM] {
                        import(gpu, fd, fd_bytes, format, MOD_QCOM_COMPRESSED, texels, h, Some(&[luma]), Read::Tp10Luma(w));
                        import(gpu, fd, fd_bytes, format, MOD_QCOM_COMPRESSED, texels, h.div_ceil(2), Some(&[chroma]), Read::Tp10Chroma);
                    }
                    // Control: the same luma read as plain linear words, compression and all.
                    let raw = vk::SubresourceLayout { offset: planes[1].offset, size: planes[1].size, row_pitch: u64::from(planes[1].pitch), ..Default::default() };
                    import(gpu, fd, fd_bytes, vk::Format::A2B10G10R10_UNORM_PACK32, MOD_LINEAR, texels, h, Some(&[raw]), Read::Tp10Luma(w));
                }
            }
        }
        _ => println!("  no checks for {name}"),
    }
    Ok(())
}

/// Start of the chroma plane in a single-buffer linear picture: the first
/// row at or after `height` whose start is neutral chroma, which the clip's
/// top quarter is.
fn chroma_offset(base: *const u8, len: usize, bpl: u32, height: u32, wide: bool) -> Option<u64> {
    let rows = len as u32 / bpl.max(1);
    (height..rows).find_map(|row| {
        let at = (row * bpl) as usize;
        let neutral = (0..32).all(|i| unsafe {
            if wide {
                let v = u32::from(std::ptr::read_unaligned(base.add(at + i * 2).cast::<u16>())) >> 6;
                v.abs_diff(512) <= 6
            } else {
                u32::from(*base.add(at + i)).abs_diff(128) <= 2
            }
        });
        neutral.then_some(u64::from(row) * u64::from(bpl))
    })
}

#[derive(Clone, Copy)]
enum Read {
    /// Plane 0 of a 2-plane format, this many bytes a sample.
    Plane0(u32),
    /// A 32-bit alias of TP10 luma: three samples a texel, this many pixels wide.
    Tp10Luma(u32),
    /// The same for TP10 chroma, whose first rows the clip keeps neutral.
    Tp10Chroma,
}

/// Neutral-chroma check of the first alias row: every sample near 512.
fn check_neutral(what: &str, texels: u32, data: &[u8]) {
    let samples: Vec<u32> = (0..texels as usize)
        .flat_map(|t| {
            let word = u32::from_le_bytes(data[t * 4..t * 4 + 4].try_into().unwrap());
            (0..3).map(move |i| (word >> (10 * i)) & 0x3ff)
        })
        .take(3440)
        .collect();
    let mean = samples.iter().map(|s| f64::from(s.abs_diff(512))).sum::<f64>() / samples.len().max(1) as f64;
    println!("  {what}: chroma row 0 mean |s-512|={mean:.2} {}", if mean <= 4.0 { "MATCH" } else { "MISMATCH" });
}

/// One import attempt, printed. `layout` None takes Turnip's own layout for the size.
#[allow(clippy::too_many_arguments)]
fn import(gpu: &Gpu, fd: i32, fd_bytes: u64, format: vk::Format, modifier: u64, width: u32, height: u32, layout: Option<&[vk::SubresourceLayout]>, read: Read) {
    let what = format!("vk import {} {} {width}x{height}", super::vk::format_name(format), modifier_name(modifier));
    let Some(props) = gpu.modifiers(format).into_iter().find(|m| m.drm_format_modifier == modifier) else {
        println!("  {what}: modifier not offered for this format");
        return;
    };
    let planes = props.drm_format_modifier_plane_count;
    let explicit: Vec<vk::SubresourceLayout> = match layout {
        Some(given) => given.iter().take(planes as usize).copied().collect(),
        None => match gpu.layout(format, modifier, planes, width, height) {
            Ok((own, size)) => {
                println!("  {what}: Turnip layout {}", show_layout(&own, size));
                own
            }
            Err(err) => {
                println!("  {what}: no layout: {err:#}");
                return;
            }
        },
    };
    let (aspect, read_w, bytes) = match read {
        Read::Plane0(bytes) => (vk::ImageAspectFlags::PLANE_0, width, bytes),
        Read::Tp10Luma(_) | Read::Tp10Chroma => (vk::ImageAspectFlags::COLOR, width, 4),
    };
    match gpu.import_and_read(fd, fd_bytes, format, modifier, width, height, &explicit, 0, &[(aspect, read_w, height, bytes)]) {
        Ok(out) => {
            let data = &out[0];
            match read {
                Read::Plane0(2) => check(&what, width, height, |x, y| u32::from(u16::from_le_bytes([data[((y * width + x) * 2) as usize], data[((y * width + x) * 2 + 1) as usize]])) >> 6),
                Read::Plane0(_) => check(&what, width, height, |x, y| expand8(data[(y * width + x) as usize])),
                Read::Tp10Luma(pixels) => check(&what, pixels, height, |x, y| {
                    let at = ((y * width + x / 3) * 4) as usize;
                    let word = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                    (word >> (10 * (x % 3))) & 0x3ff
                }),
                Read::Tp10Chroma => check_neutral(&what, width, data),
            }
        }
        Err(err) => println!("  {what}: FAILED {err:#}"),
    }
}
