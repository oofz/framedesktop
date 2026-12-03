//! PipeWire capture for one named mic node.
//!
//! Pulse's device string does not attach to `eq_source` or the raw ALSA
//! mic. Those nodes are not in `pactl list sources`. This opens
//! `libpipewire-0.3.so.0` the same way playback opens Pulse: dlopen, no
//! new crate. `node.dont-fallback` is set so a missing target returns an
//! error instead of silently recording the default source.
//!
//! The pod is mono s16 at 48 kHz. Buffers are mapped (`MAP_BUFFERS`) and
//! copied out as little-endian s16.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr, CString};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const STREAMING: i32 = 3;
    const AUTOCONNECT: i32 = 1 << 0;
    const MAP_BUFFERS: i32 = 1 << 2;

    type InitFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type LoopNew = unsafe extern "C" fn(*const c_void) -> *mut c_void;
    type LoopIterate = unsafe extern "C" fn(*mut c_void, i32) -> i32;
    type LoopDestroy = unsafe extern "C" fn(*mut c_void);
    type ContextNew = unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> *mut c_void;
    type ContextConnect = unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> *mut c_void;
    type ContextDestroy = unsafe extern "C" fn(*mut c_void);
    type CoreDisconnect = unsafe extern "C" fn(*mut c_void) -> i32;
    type PropsNew = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type PropsSet = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> i32;
    type StreamNew = unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *mut c_void,
        *const Events,
        *mut c_void,
    ) -> *mut c_void;
    type StreamConnect = unsafe extern "C" fn(
        *mut c_void,
        i32,
        u32,
        i32,
        *const *const c_void,
        u32,
    ) -> i32;
    type StreamDestroy = unsafe extern "C" fn(*mut c_void);
    type Dequeue = unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer;
    type QueueBuf = unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> i32;
    type StateCb = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char);
    type ProcCb = unsafe extern "C" fn(*mut c_void);

    #[repr(C)]
    struct Events {
        version: u32,
        destroy: *const c_void,
        state_changed: StateCb,
        control_info: *const c_void,
        io_changed: *const c_void,
        param_changed: *const c_void,
        add_buffer: *const c_void,
        remove_buffer: *const c_void,
        process: ProcCb,
        drained: *const c_void,
        command: *const c_void,
        trigger_done: *const c_void,
    }

    #[repr(C)]
    struct SpaChunk {
        offset: u32,
        size: u32,
        stride: i32,
        flags: i32,
    }

    #[repr(C)]
    struct SpaData {
        type_: u32,
        flags: u32,
        fd: i64,
        mapoffset: u32,
        maxsize: u32,
        data: *mut u8,
        chunk: *mut SpaChunk,
    }

    #[repr(C)]
    struct SpaBuffer {
        n_metas: u32,
        n_datas: u32,
        metas: *mut c_void,
        datas: *mut SpaData,
    }

    #[repr(C)]
    struct PwBuffer {
        buffer: *mut SpaBuffer,
        user_data: *mut c_void,
        size: u64,
        requested: u64,
        time: u64,
    }

    struct Api {
        init: InitFn,
        loop_new: LoopNew,
        loop_iterate: LoopIterate,
        loop_destroy: LoopDestroy,
        context_new: ContextNew,
        context_connect: ContextConnect,
        context_destroy: ContextDestroy,
        core_disconnect: CoreDisconnect,
        props_new: PropsNew,
        props_set: PropsSet,
        stream_new: StreamNew,
        stream_connect: StreamConnect,
        stream_destroy: StreamDestroy,
        dequeue: Dequeue,
        queue: QueueBuf,
    }

    struct Inner {
        api_loop: *mut c_void,
        context: *mut c_void,
        core: *mut c_void,
        stream: *mut c_void,
        state: i32,
        error: String,
        samples: VecDeque<i16>,
        pod: Vec<u8>,
        iterate: LoopIterate,
        dequeue: Dequeue,
        queue: QueueBuf,
        stream_destroy: StreamDestroy,
        core_disconnect: CoreDisconnect,
        context_destroy: ContextDestroy,
        loop_destroy: LoopDestroy,
    }

    pub struct PwCapture {
        inner: Box<Inner>,
    }

    unsafe impl Send for PwCapture {}

    static STARTED: AtomicBool = AtomicBool::new(false);

    fn api() -> Result<Api, String> {
        unsafe {
            let name = CString::new("libpipewire-0.3.so.0").map_err(|_| "pipewire name".to_string())?;
            let lib = libc::dlopen(name.as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return Err("libpipewire-0.3.so.0 not found".into());
            }
            let sym = |n: &str| {
                let c = CString::new(n).unwrap();
                libc::dlsym(lib, c.as_ptr())
            };
            let need = |n: &str| -> Result<*mut c_void, String> {
                let p = sym(n);
                if p.is_null() { Err(format!("missing {n}")) } else { Ok(p) }
            };
            Ok(Api {
                init: std::mem::transmute(need("pw_init")?),
                loop_new: std::mem::transmute(need("pw_loop_new")?),
                loop_iterate: std::mem::transmute(need("pw_loop_iterate")?),
                loop_destroy: std::mem::transmute(need("pw_loop_destroy")?),
                context_new: std::mem::transmute(need("pw_context_new")?),
                context_connect: std::mem::transmute(need("pw_context_connect")?),
                context_destroy: std::mem::transmute(need("pw_context_destroy")?),
                core_disconnect: std::mem::transmute(need("pw_core_disconnect")?),
                props_new: std::mem::transmute(need("pw_properties_new")?),
                props_set: std::mem::transmute(need("pw_properties_set")?),
                stream_new: std::mem::transmute(need("pw_stream_new_simple")?),
                stream_connect: std::mem::transmute(need("pw_stream_connect")?),
                stream_destroy: std::mem::transmute(need("pw_stream_destroy")?),
                dequeue: std::mem::transmute(need("pw_stream_dequeue_buffer")?),
                queue: std::mem::transmute(need("pw_stream_queue_buffer")?),
            })
        }
    }

    fn prop(key: u32, typ: u32, word: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(24);
        v.extend_from_slice(&key.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&4u32.to_le_bytes());
        v.extend_from_slice(&typ.to_le_bytes());
        v.extend_from_slice(&word.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v
    }

    /// Mono s16le 48 kHz EnumFormat. Same layout that streamed the default source.
    fn format_pod() -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0x40003u32.to_le_bytes()); // SPA_TYPE_OBJECT_Format
        body.extend_from_slice(&3u32.to_le_bytes()); // SPA_PARAM_EnumFormat
        body.extend(prop(1, 3, 1)); // mediaType audio, Id
        body.extend(prop(2, 3, 1)); // mediaSubtype raw, Id
        body.extend(prop(0x10001, 3, 0x103)); // AUDIO_format S16_LE
        body.extend(prop(0x10003, 4, 48_000)); // AUDIO_rate Int
        body.extend(prop(0x10004, 4, 1)); // AUDIO_channels Int
        let mut pod = Vec::with_capacity(8 + body.len());
        pod.extend_from_slice(&(body.len() as u32).to_le_bytes());
        pod.extend_from_slice(&15u32.to_le_bytes()); // SPA_TYPE_Object
        pod.extend(body);
        pod
    }

    unsafe extern "C" fn on_state(data: *mut c_void, _old: i32, new: i32, err: *const c_char) {
        if data.is_null() {
            return;
        }
        let inner = &mut *(data as *mut Inner);
        inner.state = new;
        if !err.is_null() {
            inner.error = CStr::from_ptr(err).to_string_lossy().into_owned();
        }
    }

    unsafe extern "C" fn on_process(data: *mut c_void) {
        if data.is_null() {
            return;
        }
        let inner = &mut *(data as *mut Inner);
        if inner.stream.is_null() {
            return;
        }
        let buf = (inner.dequeue)(inner.stream);
        if buf.is_null() {
            return;
        }
        let spa = (*buf).buffer;
        if !spa.is_null() && (*spa).n_datas >= 1 && !(*spa).datas.is_null() {
            let data = &*(*spa).datas;
            if !data.chunk.is_null() && !data.data.is_null() {
                let chunk = &*data.chunk;
                // SPA_CHUNK_FLAG_EMPTY is bit 1. Skip a silent marker.
                if chunk.size >= 2 && (chunk.flags & 2) == 0 {
                    let n = (chunk.size / 2) as usize;
                    let ptr = data.data.add(chunk.offset as usize);
                    let bytes = std::slice::from_raw_parts(ptr, n * 2);
                    for frame in bytes.chunks_exact(2) {
                        inner.samples.push_back(i16::from_le_bytes([frame[0], frame[1]]));
                    }
                    while inner.samples.len() > 480 * 4 {
                        inner.samples.pop_front();
                    }
                }
            }
        }
        (inner.queue)(inner.stream, buf);
    }

    pub fn open(node: &str) -> Result<PwCapture, String> {
        let api = api()?;
        unsafe {
            if !STARTED.swap(true, Ordering::SeqCst) {
                (api.init)(std::ptr::null_mut(), std::ptr::null_mut());
            }
            let loop_ = (api.loop_new)(std::ptr::null());
            if loop_.is_null() {
                return Err("pw_loop_new failed".into());
            }
            let context = (api.context_new)(loop_, std::ptr::null(), 0);
            if context.is_null() {
                (api.loop_destroy)(loop_);
                return Err("pw_context_new failed".into());
            }
            let core = (api.context_connect)(context, std::ptr::null(), 0);
            if core.is_null() {
                (api.context_destroy)(context);
                (api.loop_destroy)(loop_);
                return Err("pw_context_connect failed".into());
            }
            let props = (api.props_new)(std::ptr::null());
            if props.is_null() {
                (api.core_disconnect)(core);
                (api.context_destroy)(context);
                (api.loop_destroy)(loop_);
                return Err("pw_properties_new failed".into());
            }
            let set = |k: &str, v: &str| {
                let ck = CString::new(k).unwrap();
                let cv = CString::new(v).unwrap();
                (api.props_set)(props, ck.as_ptr(), cv.as_ptr());
            };
            set("media.type", "Audio");
            set("media.category", "Capture");
            set("media.role", "Communication");
            set("node.name", "framedesktop-mic");
            set("node.latency", "480/48000");
            set("node.dont-fallback", "true");
            set("target.object", node);

            let mut inner = Box::new(Inner {
                api_loop: loop_,
                context,
                core,
                stream: std::ptr::null_mut(),
                state: 0,
                error: String::new(),
                samples: VecDeque::new(),
                pod: format_pod(),
                iterate: api.loop_iterate,
                dequeue: api.dequeue,
                queue: api.queue,
                stream_destroy: api.stream_destroy,
                core_disconnect: api.core_disconnect,
                context_destroy: api.context_destroy,
                loop_destroy: api.loop_destroy,
            });
            let events = Events {
                version: 2,
                destroy: std::ptr::null(),
                state_changed: on_state,
                control_info: std::ptr::null(),
                io_changed: std::ptr::null(),
                param_changed: std::ptr::null(),
                add_buffer: std::ptr::null(),
                remove_buffer: std::ptr::null(),
                process: on_process,
                drained: std::ptr::null(),
                command: std::ptr::null(),
                trigger_done: std::ptr::null(),
            };
            let data = inner.as_mut() as *mut Inner as *mut c_void;
            let stream_name = CString::new("Microphone").unwrap();
            let stream = (api.stream_new)(loop_, stream_name.as_ptr(), props, &events, data);
            if stream.is_null() {
                drop(PwCapture { inner });
                return Err("pw_stream_new_simple failed".into());
            }
            inner.stream = stream;
            let pod_ptr = inner.pod.as_ptr() as *const c_void;
            let params = [pod_ptr];
            let rc = (api.stream_connect)(
                stream,
                0,
                0xffff_ffff,
                AUTOCONNECT | MAP_BUFFERS,
                params.as_ptr(),
                1,
            );
            if rc != 0 {
                drop(PwCapture { inner });
                return Err(format!("pw_stream_connect {rc}"));
            }
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(400) {
                (inner.iterate)(inner.api_loop, 40);
                if inner.state == STREAMING {
                    return Ok(PwCapture { inner });
                }
                if inner.state < 0 {
                    break;
                }
            }
            let err = if inner.error.is_empty() {
                format!("state {}", inner.state)
            } else {
                inner.error.clone()
            };
            drop(PwCapture { inner });
            Err(err)
        }
    }

    impl PwCapture {
        pub fn read(&mut self, dst: &mut [u8]) -> bool {
            let need = dst.len() / 2;
            let start = Instant::now();
            while self.inner.samples.len() < need {
                if self.inner.state < 0 {
                    return false;
                }
                if start.elapsed() > Duration::from_millis(200) {
                    return false;
                }
                unsafe { (self.inner.iterate)(self.inner.api_loop, 20); }
            }
            for i in 0..need {
                let s = self.inner.samples.pop_front().unwrap_or(0);
                dst[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
            }
            true
        }
    }

    impl Drop for PwCapture {
        fn drop(&mut self) {
            unsafe {
                let inner = &mut *self.inner;
                if !inner.stream.is_null() {
                    (inner.stream_destroy)(inner.stream);
                    inner.stream = std::ptr::null_mut();
                }
                if !inner.core.is_null() {
                    (inner.core_disconnect)(inner.core);
                    inner.core = std::ptr::null_mut();
                }
                if !inner.context.is_null() {
                    (inner.context_destroy)(inner.context);
                    inner.context = std::ptr::null_mut();
                }
                if !inner.api_loop.is_null() {
                    (inner.loop_destroy)(inner.api_loop);
                    inner.api_loop = std::ptr::null_mut();
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{open, PwCapture};

#[cfg(not(target_os = "linux"))]
pub struct PwCapture;

#[cfg(not(target_os = "linux"))]
pub fn open(_node: &str) -> Result<PwCapture, String> {
    Err("pipewire capture is built for the headset".into())
}

#[cfg(not(target_os = "linux"))]
impl PwCapture {
    pub fn read(&mut self, _dst: &mut [u8]) -> bool {
        false
    }
}
