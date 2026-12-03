//! Software AV1 for a headset whose hardware decoder has no `AV01`. The
//! system libdav1d is opened at run time, so the binary has no link
//! dependency and AV1 is simply not offered when the library is missing.
//!
//! Only dav1d 1.x (soname 6 or 7) is accepted. `Dav1dSettings` and
//! `Dav1dPicture` are kept in oversized zeroed buffers and only their leading
//! fields are touched, which have the same offsets in every 1.x release:
//! settings `n_threads` at 0 and `max_frame_delay` at 4; picture `data[3]` at
//! 16, `stride[2]` at 40, then `w`, `h`, `layout`, `bpc` at 56, 60, 64, 68.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::av1soft;
use crate::decode::Nv12;

const LIBRARIES: [&str; 3] = ["libdav1d.so.7", "libdav1d.so.6", "libdav1d.so"];
const SETTINGS_WORDS: usize = 128;
const PICTURE_WORDS: usize = 128;
const LAYOUT_I420: c_int = 1;
/// Frame threading adds a frame of latency per thread, so one frame in flight.
const MAX_FRAME_DELAY: c_int = 1;
/// Leaves cores for the compositor and the render loop.
const THREADS: c_int = 4;
const SELF_TEST_ROUNDS: usize = 6;

#[repr(C)]
struct Data {
    data: *const u8,
    sz: usize,
    reference: *mut c_void,
    /// `Dav1dDataProps`: three i64, a size_t, and a two-pointer user data.
    props: [u64; 6],
}

struct Lib {
    version: String,
    default_settings: unsafe extern "C" fn(*mut c_void),
    open: unsafe extern "C" fn(*mut *mut c_void, *const c_void) -> c_int,
    data_create: unsafe extern "C" fn(*mut Data, usize) -> *mut u8,
    data_unref: unsafe extern "C" fn(*mut Data),
    send_data: unsafe extern "C" fn(*mut c_void, *mut Data) -> c_int,
    get_picture: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    picture_unref: unsafe extern "C" fn(*mut c_void),
    close: unsafe extern "C" fn(*mut *mut c_void),
}

fn library() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(load).as_ref()
}

fn load() -> Option<Lib> {
    unsafe {
        let (name, handle) = LIBRARIES.iter().find_map(|name| {
            let c = CString::new(*name).ok()?;
            let handle = libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            (!handle.is_null()).then_some((*name, handle))
        })?;
        let sym = |symbol: &str| -> Option<*mut c_void> {
            let c = CString::new(symbol).ok()?;
            let found = libc::dlsym(handle, c.as_ptr());
            (!found.is_null()).then_some(found)
        };
        let version_fn: unsafe extern "C" fn() -> *const c_char = std::mem::transmute(sym("dav1d_version")?);
        let version = CStr::from_ptr(version_fn()).to_string_lossy().into_owned();
        let major: u32 = version.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(0);
        if major < 1 {
            crate::devlog::error(format!("av1 software: {name} is dav1d {version}, need 1.x"));
            return None;
        }
        let lib = Lib {
            version: format!("{name} {version}"),
            default_settings: std::mem::transmute(sym("dav1d_default_settings")?),
            open: std::mem::transmute(sym("dav1d_open")?),
            data_create: std::mem::transmute(sym("dav1d_data_create")?),
            data_unref: std::mem::transmute(sym("dav1d_data_unref")?),
            send_data: std::mem::transmute(sym("dav1d_send_data")?),
            get_picture: std::mem::transmute(sym("dav1d_get_picture")?),
            picture_unref: std::mem::transmute(sym("dav1d_picture_unref")?),
            close: std::mem::transmute(sym("dav1d_close")?),
        };
        Some(lib)
    }
}

/// What the start-up check found: the library, and the decode rate it
/// reached on the clip, for the hello.
#[derive(Clone, Debug)]
pub struct SelfTest {
    pub library: String,
    pub megapixels: u16,
    pub ms_per_frame: f32,
}

/// Decodes the embedded clip and checks every frame. `None` when the
/// library is missing or any frame is wrong; the result is kept.
pub fn self_test() -> Option<SelfTest> {
    static RESULT: OnceLock<Option<SelfTest>> = OnceLock::new();
    RESULT
        .get_or_init(|| {
            let Some(lib) = library() else {
                crate::devlog::action("av1 software: libdav1d not found, AV1 not offered");
                return None;
            };
            match run_self_test(lib) {
                Ok(result) => {
                    crate::devlog::action(format!(
                        "av1 software: {} self-test ok, {:.2} ms a {}x{} frame, {} Mpixel/s",
                        result.library,
                        result.ms_per_frame,
                        av1soft::SELF_TEST_W,
                        av1soft::SELF_TEST_H,
                        result.megapixels
                    ));
                    Some(result)
                }
                Err(err) => {
                    crate::devlog::error(format!("av1 software: {} self-test failed: {err}, AV1 not offered", lib.version));
                    None
                }
            }
        })
        .clone()
}

fn run_self_test(lib: &'static Lib) -> io::Result<SelfTest> {
    let units = av1soft::clip_units(av1soft::SELF_TEST_CLIP);
    if units.len() != av1soft::SELF_TEST_FRAMES {
        return Err(io::Error::other("self-test clip is damaged"));
    }
    let mut timed = Duration::ZERO;
    let mut timed_frames = 0u64;
    for round in 0..SELF_TEST_ROUNDS {
        let mut decoder = Dav1dDecoder::with_lib(lib)?;
        let mut frames = Vec::new();
        let started = Instant::now();
        for unit in &units {
            frames.extend(decoder.decode(unit)?);
        }
        frames.extend(decoder.drain()?);
        let spent = started.elapsed();
        if frames.len() != units.len() {
            return Err(io::Error::other(format!("{} of {} frames came out", frames.len(), units.len())));
        }
        for (index, frame) in frames.iter().enumerate() {
            if (frame.width, frame.height) != (av1soft::SELF_TEST_W, av1soft::SELF_TEST_H) {
                return Err(io::Error::other(format!("frame {index} is {}x{}", frame.width, frame.height)));
            }
            let misses = av1soft::checker_misses(&frame.data, frame.stride as usize, index as u32, 24);
            if misses > 0 {
                return Err(io::Error::other(format!("frame {index} checker has {misses} wrong cells")));
            }
        }
        // The first round pays for thread start-up.
        if round > 0 {
            timed += spent;
            timed_frames += frames.len() as u64;
        }
    }
    let pixels = timed_frames * u64::from(av1soft::SELF_TEST_W * av1soft::SELF_TEST_H);
    Ok(SelfTest {
        library: lib.version.clone(),
        megapixels: av1soft::megapixels_per_second(pixels, timed),
        ms_per_frame: (timed.as_secs_f64() * 1000.0 / timed_frames.max(1) as f64) as f32,
    })
}

pub struct Dav1dDecoder {
    lib: &'static Lib,
    context: *mut c_void,
    frames_out: u64,
    queued: u64,
    decode_time: Duration,
    decode_max: Duration,
    decode_count: u32,
}

// The decode thread owns it alone.
unsafe impl Send for Dav1dDecoder {}

impl Dav1dDecoder {
    pub fn open() -> io::Result<Self> {
        let lib = library().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "libdav1d not found"))?;
        let decoder = Self::with_lib(lib)?;
        crate::devlog::action(format!("av1 software decoder open, {} threads {THREADS}", lib.version));
        Ok(decoder)
    }

    fn with_lib(lib: &'static Lib) -> io::Result<Self> {
        let mut settings = [0u64; SETTINGS_WORDS];
        let mut context = std::ptr::null_mut();
        let result = unsafe {
            (lib.default_settings)(settings.as_mut_ptr().cast());
            let ints = settings.as_mut_ptr().cast::<c_int>();
            *ints = THREADS;
            *ints.add(1) = MAX_FRAME_DELAY;
            (lib.open)(&mut context, settings.as_ptr().cast())
        };
        if result < 0 || context.is_null() {
            return Err(io::Error::from_raw_os_error(-result));
        }
        Ok(Self { lib, context, frames_out: 0, queued: 0, decode_time: Duration::ZERO, decode_max: Duration::ZERO, decode_count: 0 })
    }

    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    pub fn frames_out(&self) -> u64 {
        self.frames_out
    }

    pub fn in_flight(&self) -> u64 {
        self.queued.saturating_sub(self.frames_out)
    }

    /// Queues one temporal unit and returns the newest picture ready.
    pub fn push(&mut self, unit: &[u8]) -> io::Result<Option<Nv12>> {
        let started = Instant::now();
        let newest = self.decode(unit)?.pop();
        if newest.is_some() {
            self.note_time(started.elapsed(), newest.as_ref().map(|f| (f.width, f.height)).unwrap_or_default());
        }
        Ok(newest)
    }

    pub fn service(&mut self) -> io::Result<Option<Nv12>> {
        Ok(self.drain()?.pop())
    }

    fn decode(&mut self, unit: &[u8]) -> io::Result<Vec<Nv12>> {
        if av1soft::obu_types(unit).is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "av1 unit is not low-overhead OBUs"));
        }
        let mut data = Data { data: std::ptr::null(), sz: 0, reference: std::ptr::null_mut(), props: [0; 6] };
        let buffer = unsafe { (self.lib.data_create)(&mut data, unit.len()) };
        if buffer.is_null() {
            return Err(io::Error::other("dav1d_data_create failed"));
        }
        unsafe { std::ptr::copy_nonoverlapping(unit.as_ptr(), buffer, unit.len()) };
        self.queued += 1;
        let mut pictures = Vec::new();
        let mut empty_polls = 0u32;
        loop {
            let result = unsafe { (self.lib.send_data)(self.context, &mut data) };
            if result == 0 && data.sz == 0 {
                break;
            }
            if result == 0 || result == -libc::EAGAIN {
                // The decoder holds a picture that must come out first.
                match self.next_picture()? {
                    Some(picture) => pictures.push(picture),
                    None => {
                        empty_polls += 1;
                        if empty_polls > 2000 {
                            unsafe { (self.lib.data_unref)(&mut data) };
                            return Err(io::Error::other("dav1d kept refusing data with no picture coming out"));
                        }
                        std::thread::yield_now();
                    }
                }
                continue;
            }
            unsafe { (self.lib.data_unref)(&mut data) };
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("dav1d_send_data {result}")));
        }
        pictures.extend(self.drain()?);
        Ok(pictures)
    }

    fn drain(&mut self) -> io::Result<Vec<Nv12>> {
        let mut pictures = Vec::new();
        while let Some(picture) = self.next_picture()? {
            pictures.push(picture);
        }
        Ok(pictures)
    }

    fn next_picture(&mut self) -> io::Result<Option<Nv12>> {
        let mut picture = [0u64; PICTURE_WORDS];
        let result = unsafe { (self.lib.get_picture)(self.context, picture.as_mut_ptr().cast()) };
        if result == -libc::EAGAIN {
            return Ok(None);
        }
        if result < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("dav1d_get_picture {result}")));
        }
        let converted = unsafe { to_nv12(picture.as_ptr().cast()) };
        unsafe { (self.lib.picture_unref)(picture.as_mut_ptr().cast()) };
        self.frames_out += 1;
        converted.map(Some)
    }

    fn note_time(&mut self, spent: Duration, size: (u32, u32)) {
        self.decode_time += spent;
        self.decode_max = self.decode_max.max(spent);
        self.decode_count += 1;
        if self.decode_count == 240 {
            let average = self.decode_time.as_secs_f64() * 1000.0 / f64::from(self.decode_count);
            crate::devlog::action(format!(
                "av1 software decode {}x{} avg {average:.2} ms max {:.2} ms over {} frames, sustains {:.0} fps",
                size.0,
                size.1,
                self.decode_max.as_secs_f64() * 1000.0,
                self.decode_count,
                1000.0 / average.max(0.01)
            ));
            self.decode_time = Duration::ZERO;
            self.decode_max = Duration::ZERO;
            self.decode_count = 0;
        }
    }
}

unsafe fn to_nv12(picture: *const u8) -> io::Result<Nv12> {
    let planes = picture.add(16).cast::<*const u8>();
    let strides = picture.add(40).cast::<isize>();
    let ints = picture.add(56).cast::<c_int>();
    let (width, height, layout, bpc) = (*ints, *ints.add(1), *ints.add(2), *ints.add(3));
    if layout != LAYOUT_I420 || bpc != 8 || width <= 0 || height <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("av1 picture {width}x{height} layout {layout} bpc {bpc}, need 8-bit 4:2:0"),
        ));
    }
    let (y_stride, uv_stride) = (*strides, *strides.add(1));
    if y_stride <= 0 || uv_stride <= 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "negative av1 plane stride"));
    }
    let (y_stride, uv_stride) = (y_stride as usize, uv_stride as usize);
    let rows = height as usize;
    let chroma_rows = rows.div_ceil(2);
    let y = std::slice::from_raw_parts(*planes, y_stride * rows);
    let u = std::slice::from_raw_parts(*planes.add(1), uv_stride * chroma_rows);
    let v = std::slice::from_raw_parts(*planes.add(2), uv_stride * chroma_rows);
    let mut data = Vec::new();
    let (width, height, stride) = av1soft::i420_to_nv12(width as u32, height as u32, y, y_stride, u, v, uv_stride, &mut data)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "av1 picture planes too small"))?;
    Ok(Nv12::owned(width, height, stride, data))
}

impl Drop for Dav1dDecoder {
    fn drop(&mut self) {
        unsafe { (self.lib.close)(&mut self.context) };
    }
}
