//! Read the Pulse server's default sink name about once a second.
//!
//! Playback opens with a null device. This watch only calls
//! `pa_context_get_server_info`. It does not set the default, and it does
//! not name a sink. The playback thread compares the name and opens again
//! itself when the name changes.

use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const PA_CONTEXT_READY: c_int = 4;
const PA_CONTEXT_FAILED: c_int = 5;
const PA_CONTEXT_TERMINATED: c_int = 6;
const PA_OPERATION_RUNNING: c_int = 0;
/// Do not start a Pulse server, and do not block if none is running.
const CONNECT_FLAGS: c_int = 1 | 2;
const POLL_EVERY: Duration = Duration::from_secs(1);
const STEP_WAIT: Duration = Duration::from_millis(400);

type MainloopNew = unsafe extern "C" fn() -> *mut c_void;
type MainloopFree = unsafe extern "C" fn(*mut c_void);
type MainloopApi = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type MainloopIterate = unsafe extern "C" fn(*mut c_void, c_int, *mut c_int) -> c_int;
type ContextNew = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type ContextUnref = unsafe extern "C" fn(*mut c_void);
type ContextConnect =
    unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *const c_void) -> c_int;
type ContextDisconnect = unsafe extern "C" fn(*mut c_void);
type ContextState = unsafe extern "C" fn(*const c_void) -> c_int;
type ServerInfoCb = unsafe extern "C" fn(*mut c_void, *const ServerInfo, *mut c_void);
type GetServerInfo = unsafe extern "C" fn(*mut c_void, ServerInfoCb, *mut c_void) -> *mut c_void;
type OpState = unsafe extern "C" fn(*const c_void) -> c_int;
type OpUnref = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

/// Prefix of `pa_server_info`. Only `default_sink_name` is read.
#[repr(C)]
struct ServerInfo {
    user_name: *const c_char,
    host_name: *const c_char,
    server_version: *const c_char,
    server_name: *const c_char,
    sample_spec: PaSampleSpec,
    default_sink_name: *const c_char,
}

const _: () = assert!(std::mem::offset_of!(ServerInfo, default_sink_name) == 48);

struct Api {
    mainloop_new: MainloopNew,
    mainloop_free: MainloopFree,
    mainloop_get_api: MainloopApi,
    iterate: MainloopIterate,
    context_new: ContextNew,
    context_unref: ContextUnref,
    context_connect: ContextConnect,
    context_disconnect: ContextDisconnect,
    context_state: ContextState,
    get_server_info: GetServerInfo,
    op_state: OpState,
    op_unref: OpUnref,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(load_api).as_ref()
}

fn load_api() -> Option<Api> {
    unsafe {
        let lib_name = CString::new("libpulse.so.0").ok()?;
        let lib = libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let sym = |name: &str| -> Option<*mut c_void> {
            let c = CString::new(name).ok()?;
            let found = libc::dlsym(lib, c.as_ptr());
            if found.is_null() {
                None
            } else {
                Some(found)
            }
        };
        Some(Api {
            mainloop_new: std::mem::transmute(sym("pa_mainloop_new")?),
            mainloop_free: std::mem::transmute(sym("pa_mainloop_free")?),
            mainloop_get_api: std::mem::transmute(sym("pa_mainloop_get_api")?),
            iterate: std::mem::transmute(sym("pa_mainloop_iterate")?),
            context_new: std::mem::transmute(sym("pa_context_new")?),
            context_unref: std::mem::transmute(sym("pa_context_unref")?),
            context_connect: std::mem::transmute(sym("pa_context_connect")?),
            context_disconnect: std::mem::transmute(sym("pa_context_disconnect")?),
            context_state: std::mem::transmute(sym("pa_context_get_state")?),
            get_server_info: std::mem::transmute(sym("pa_context_get_server_info")?),
            op_state: std::mem::transmute(sym("pa_operation_get_state")?),
            op_unref: std::mem::transmute(sym("pa_operation_unref")?),
        })
    }
}

unsafe fn copy_c_name(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let len = libc::strnlen(ptr, 256);
    if len == 0 || len >= 256 {
        return None;
    }
    let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len);
    std::str::from_utf8(bytes).ok().map(str::to_string)
}

unsafe extern "C" fn on_server_info(
    _context: *mut c_void,
    info: *const ServerInfo,
    userdata: *mut c_void,
) {
    if info.is_null() || userdata.is_null() {
        return;
    }
    let slot = &mut *(userdata.cast::<Option<String>>());
    if let Some(name) = copy_c_name((*info).default_sink_name) {
        *slot = Some(name);
    }
}

struct ServerLink {
    api: &'static Api,
    mainloop: *mut c_void,
    context: *mut c_void,
    /// Written by the server-info callback. Freed only after disconnect.
    slot: *mut Option<String>,
}

impl ServerLink {
    fn connect(api: &'static Api, stop: &AtomicBool) -> Option<Self> {
        let name = CString::new("FrameDesktop").ok()?;
        unsafe {
            let mainloop = (api.mainloop_new)();
            if mainloop.is_null() {
                return None;
            }
            let mainloop_api = (api.mainloop_get_api)(mainloop);
            let context = (api.context_new)(mainloop_api, name.as_ptr());
            if context.is_null() {
                (api.mainloop_free)(mainloop);
                return None;
            }
            let link = Self {
                api,
                mainloop,
                context,
                slot: Box::into_raw(Box::new(None)),
            };
            if (api.context_connect)(context, std::ptr::null(), CONNECT_FLAGS, std::ptr::null()) < 0
            {
                return None;
            }
            if !link.wait_ready(stop) {
                return None;
            }
            Some(link)
        }
    }

    fn wait_ready(&self, stop: &AtomicBool) -> bool {
        let deadline = Instant::now() + STEP_WAIT;
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            let state = unsafe { (self.api.context_state)(self.context) };
            if state == PA_CONTEXT_READY {
                return true;
            }
            if state == PA_CONTEXT_FAILED || state == PA_CONTEXT_TERMINATED {
                return false;
            }
            if !self.pump_once() {
                return false;
            }
        }
        false
    }

    fn poll_default_sink(&mut self, stop: &AtomicBool) -> Option<String> {
        if self.slot.is_null() {
            return None;
        }
        unsafe { *self.slot = None };
        let state = unsafe { (self.api.context_state)(self.context) };
        if state != PA_CONTEXT_READY {
            return None;
        }
        let op =
            unsafe { (self.api.get_server_info)(self.context, on_server_info, self.slot.cast()) };
        if op.is_null() {
            return None;
        }
        let deadline = Instant::now() + STEP_WAIT;
        let mut finished = false;
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let op_state = unsafe { (self.api.op_state)(op) };
            if op_state != PA_OPERATION_RUNNING {
                finished = true;
                break;
            }
            if !self.pump_once() {
                break;
            }
        }
        unsafe { (self.api.op_unref)(op) };
        if finished {
            unsafe { (*self.slot).take() }
        } else {
            None
        }
    }

    fn pump_once(&self) -> bool {
        let rc = unsafe { (self.api.iterate)(self.mainloop, 0, std::ptr::null_mut()) };
        if rc < 0 {
            return false;
        }
        if rc == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

impl Drop for ServerLink {
    fn drop(&mut self) {
        unsafe {
            if !self.context.is_null() {
                (self.api.context_disconnect)(self.context);
                (self.api.context_unref)(self.context);
                self.context = std::ptr::null_mut();
            }
            if !self.mainloop.is_null() {
                (self.api.mainloop_free)(self.mainloop);
                self.mainloop = std::ptr::null_mut();
            }
            if !self.slot.is_null() {
                drop(Box::from_raw(self.slot));
                self.slot = std::ptr::null_mut();
            }
        }
    }
}

fn publish(slot: &Mutex<String>, name: &str) {
    if name.is_empty() {
        return;
    }
    let mut guard = slot.lock().unwrap_or_else(|err| err.into_inner());
    if *guard != name {
        *guard = name.to_string();
    }
}

fn run(slot: std::sync::Arc<Mutex<String>>, stop: std::sync::Arc<AtomicBool>) {
    let Some(api) = api() else {
        crate::devlog::action("audio default sink watch unavailable");
        return;
    };
    let mut link: Option<ServerLink> = None;
    let mut logged_failure = false;
    while !stop.load(Ordering::Relaxed) {
        if link.is_none() {
            link = ServerLink::connect(api, &stop);
            if link.is_none() && !logged_failure {
                crate::devlog::action("audio default sink watch unavailable");
                logged_failure = true;
            }
        }
        if let Some(current) = link.as_mut() {
            match current.poll_default_sink(&stop) {
                Some(name) => {
                    logged_failure = false;
                    publish(&slot, &name);
                }
                None => link = None,
            }
        }
        let wake = Instant::now() + POLL_EVERY;
        while Instant::now() < wake {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Starts the once-a-second read. `slot` receives the latest non-empty name.
/// `stop` ends the thread.
pub fn start(slot: std::sync::Arc<Mutex<String>>, stop: std::sync::Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("audio-sink".into())
        .spawn(move || run(slot, stop))
        .ok();
}
