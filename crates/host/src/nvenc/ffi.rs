//! The part of NVIDIA's NVENCODE API 12.2 this host calls, loaded from
//! `nvEncodeAPI64.dll` at runtime. Layouts follow `nvEncodeAPI.h` 12.2; the
//! size checks at the bottom stop the build if a field drifts. Structs are
//! built zeroed, which the API treats as "unset" for every field.

use std::ffi::c_void;
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use windows::core::{s, w, GUID};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub type Status = i32;
pub const SUCCESS: Status = 0;

pub const API_MAJOR: u32 = 12;
pub const API_MINOR: u32 = 2;
pub const API_VERSION: u32 = API_MAJOR | (API_MINOR << 24);

const fn struct_version(ver: u32) -> u32 {
    API_VERSION | (ver << 16) | (0x7 << 28)
}

pub const FUNCTION_LIST_VER: u32 = struct_version(2);
pub const OPEN_SESSION_VER: u32 = struct_version(1);
pub const CAPS_PARAM_VER: u32 = struct_version(1);
pub const PRESET_CONFIG_VER: u32 = struct_version(5) | (1 << 31);
pub const CONFIG_VER: u32 = struct_version(9) | (1 << 31);
pub const RC_PARAMS_VER: u32 = struct_version(1);
pub const INITIALIZE_PARAMS_VER: u32 = struct_version(7) | (1 << 31);
pub const RECONFIGURE_PARAMS_VER: u32 = struct_version(2) | (1 << 31);
pub const CREATE_BITSTREAM_VER: u32 = struct_version(1);
pub const REGISTER_RESOURCE_VER: u32 = struct_version(5);
pub const MAP_INPUT_VER: u32 = struct_version(4);
pub const PIC_PARAMS_VER: u32 = struct_version(7) | (1 << 31);
pub const LOCK_BITSTREAM_VER: u32 = struct_version(2) | (1 << 31);
pub const EVENT_PARAMS_VER: u32 = struct_version(2);

pub const INFINITE_GOP: u32 = 0xffff_ffff;
pub const DEVICE_TYPE_DIRECTX: u32 = 0;
pub const RESOURCE_TYPE_DIRECTX: u32 = 0;
pub const BUFFER_FORMAT_NV12: u32 = 0x1;
/// Word-ordered A8R8G8B8, which is `DXGI_FORMAT_B8G8R8A8_UNORM` in memory.
#[cfg(test)]
pub const BUFFER_FORMAT_ARGB: u32 = 0x0100_0000;
/// P010: 16-bit samples with the value in the top 10 bits.
#[cfg(test)]
pub const BUFFER_FORMAT_P010: u32 = 0x0001_0000;
pub const INPUT_IMAGE: u32 = 0;
pub const PIC_STRUCT_FRAME: u32 = 1;
pub const PIC_TYPE_I: u32 = 2;
pub const PIC_TYPE_IDR: u32 = 3;
pub const PIC_FLAG_FORCEIDR: u32 = 0x2;
pub const PIC_FLAG_OUTPUT_SPSPPS: u32 = 0x4;
/// `NV_ENC_LOCK_BITSTREAM::getRCStats` (bit 2): also report intra/inter block counts.
pub const LOCK_GET_RC_STATS: u32 = 1 << 2;
pub const RC_CBR: u32 = 2;
pub const TUNING_LOW_LATENCY: u32 = 2;
pub const TUNING_ULTRA_LOW_LATENCY: u32 = 3;
pub const CAPS_ASYNC_ENCODE_SUPPORT: u32 = 30;
pub const CAPS_WIDTH_MAX: u32 = 16;
pub const CAPS_NUM_ENCODER_ENGINES: u32 = 49;

/// Bits of `RcParams::flags`.
pub const RC_ENABLE_AQ: u32 = 1 << 3;
pub const RC_ZERO_REORDER_DELAY: u32 = 1 << 9;

pub const CODEC_H264_GUID: GUID = GUID::from_values(0x6bc82762, 0x4e63, 0x4ca4, [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf]);
pub const CODEC_HEVC_GUID: GUID = GUID::from_values(0x790cdc88, 0x4522, 0x4d7b, [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03]);
pub const CODEC_AV1_GUID: GUID = GUID::from_values(0x0a352289, 0x0aa7, 0x4759, [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54]);
pub const H264_PROFILE_HIGH_GUID: GUID = GUID::from_values(0xe7cbc309, 0x4f7a, 0x4b89, [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10]);
pub const HEVC_PROFILE_MAIN_GUID: GUID = GUID::from_values(0xb514c39a, 0xb55b, 0x40fa, [0x87, 0x8f, 0xf1, 0x25, 0x3b, 0x4d, 0xfd, 0xec]);
#[cfg(test)]
pub const HEVC_PROFILE_MAIN10_GUID: GUID = GUID::from_values(0xfa4d2b6c, 0x3a5b, 0x411a, [0x80, 0x18, 0x0a, 0x3f, 0x5e, 0x3c, 0x9b, 0xe5]);
pub const AV1_PROFILE_MAIN_GUID: GUID = GUID::from_values(0x5f2a39f5, 0xf14e, 0x4f95, [0x9a, 0x9e, 0xb7, 0x6d, 0x56, 0x8f, 0xcf, 0x97]);

/// P1 (fastest) to P7 (best quality).
pub const PRESETS: [GUID; 7] = [
    GUID::from_values(0xfc0a8d3e, 0x45f8, 0x4cf8, [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf]),
    GUID::from_values(0xf581cfb8, 0x88d6, 0x4381, [0x93, 0xf0, 0xdf, 0x13, 0xf9, 0xc2, 0x7d, 0xab]),
    GUID::from_values(0x36850110, 0x3a07, 0x441f, [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6]),
    GUID::from_values(0x90a7b826, 0xdf06, 0x4862, [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81]),
    GUID::from_values(0x21c6e6b4, 0x297a, 0x4cba, [0x99, 0x8f, 0xb6, 0xcb, 0xde, 0x72, 0xad, 0xe3]),
    GUID::from_values(0x8e75c279, 0x6299, 0x4ab6, [0x83, 0x02, 0x0b, 0x21, 0x5a, 0x33, 0x5c, 0xf5]),
    GUID::from_values(0x84848c12, 0x6f71, 0x4c13, [0x93, 0x1b, 0x53, 0xe2, 0x83, 0xf5, 0x79, 0x74]),
];

pub fn status_name(status: Status) -> &'static str {
    const NAMES: [&str; 27] = [
        "success",
        "no encode device",
        "unsupported device",
        "invalid encoder device",
        "invalid device",
        "device not exist",
        "invalid ptr",
        "invalid event",
        "invalid param",
        "invalid call",
        "out of memory",
        "encoder not initialized",
        "unsupported param",
        "lock busy",
        "not enough buffer",
        "invalid version",
        "map failed",
        "need more input",
        "encoder busy",
        "event not registered",
        "generic",
        "incompatible client key",
        "unimplemented",
        "resource register failed",
        "resource not registered",
        "resource not mapped",
        "need more output",
    ];
    usize::try_from(status).ok().and_then(|index| NAMES.get(index)).copied().unwrap_or("unknown")
}

/// A zeroed API struct. Every struct here is plain data where all-zero is valid.
pub fn zeroed<T>() -> Box<T> {
    // SAFETY: only used for the repr(C) structs below, which hold integers,
    // GUIDs, and raw pointers; the all-zero pattern is valid for each.
    unsafe { Box::new(std::mem::zeroed()) }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Qp {
    pub inter_p: u32,
    pub inter_b: u32,
    pub intra: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RcParams {
    pub version: u32,
    pub rate_control_mode: u32,
    pub const_qp: Qp,
    pub average_bit_rate: u32,
    pub max_bit_rate: u32,
    pub vbv_buffer_size: u32,
    pub vbv_initial_delay: u32,
    pub flags: u32,
    pub min_qp: Qp,
    pub max_qp: Qp,
    pub initial_rc_qp: Qp,
    pub temporal_layer_idx_mask: u32,
    pub temporal_layer_qp: [u8; 8],
    pub target_quality: u8,
    pub target_quality_lsb: u8,
    pub lookahead_depth: u16,
    pub low_delay_key_frame_scale: u8,
    pub y_dc_qp_index_offset: i8,
    pub u_dc_qp_index_offset: i8,
    pub v_dc_qp_index_offset: i8,
    pub qp_map_mode: u32,
    pub multi_pass: u32,
    pub alpha_layer_bitrate_ratio: u32,
    pub cb_qp_index_offset: i8,
    pub cr_qp_index_offset: i8,
    pub reserved2: u16,
    pub lookahead_level: u32,
    pub reserved: [u32; 3],
}

/// `NV_ENC_CODEC_CONFIG`: the H.264, HEVC, or AV1 config, addressed by byte
/// offset (see `rate.rs`) instead of transcribing three large structs.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct CodecConfig {
    pub bytes: [u8; 1792],
}

impl CodecConfig {
    pub fn get(&self, offset: usize) -> u32 {
        u32::from_ne_bytes(self.bytes[offset..offset + 4].try_into().unwrap())
    }

    pub fn set(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Config {
    pub version: u32,
    pub profile_guid: GUID,
    pub gop_length: u32,
    pub frame_interval_p: i32,
    pub mono_chrome_encoding: u32,
    pub frame_field_mode: u32,
    pub mv_precision: u32,
    pub rc: RcParams,
    pub codec: CodecConfig,
    pub reserved: [u32; 278],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
pub struct PresetConfig {
    pub version: u32,
    pub reserved: u32,
    pub preset_cfg: Config,
    pub reserved1: [u32; 256],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct InitializeParams {
    pub version: u32,
    pub encode_guid: GUID,
    pub preset_guid: GUID,
    pub encode_width: u32,
    pub encode_height: u32,
    pub dar_width: u32,
    pub dar_height: u32,
    pub frame_rate_num: u32,
    pub frame_rate_den: u32,
    pub enable_encode_async: u32,
    pub enable_ptd: u32,
    pub flags: u32,
    pub priv_data_size: u32,
    pub reserved: u32,
    pub priv_data: *mut c_void,
    pub encode_config: *mut Config,
    pub max_encode_width: u32,
    pub max_encode_height: u32,
    pub max_me_hint_counts_per_block: [[u32; 4]; 2],
    pub tuning_info: u32,
    pub buffer_format: u32,
    pub num_state_buffers: u32,
    pub output_stats_level: u32,
    pub reserved1: [u32; 284],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
pub struct ReconfigureParams {
    pub version: u32,
    pub reserved: u32,
    pub reinit: InitializeParams,
    /// Bit 0 resets rate control, bit 1 forces an IDR.
    pub flags: u32,
    pub reserved2: u32,
}

#[repr(C)]
pub struct OpenSessionParams {
    pub version: u32,
    pub device_type: u32,
    pub device: *mut c_void,
    pub reserved: *mut c_void,
    pub api_version: u32,
    pub reserved1: [u32; 253],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
pub struct CapsParam {
    pub version: u32,
    pub caps_to_query: u32,
    pub reserved: [u32; 62],
}

#[repr(C)]
pub struct CreateBitstreamBuffer {
    pub version: u32,
    pub size: u32,
    pub memory_heap: u32,
    pub reserved: u32,
    pub bitstream_buffer: *mut c_void,
    pub bitstream_buffer_ptr: *mut c_void,
    pub reserved1: [u32; 58],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
pub struct RegisterResource {
    pub version: u32,
    pub resource_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub sub_resource_index: u32,
    pub resource_to_register: *mut c_void,
    pub registered_resource: *mut c_void,
    pub buffer_format: u32,
    pub buffer_usage: u32,
    pub input_fence_point: *mut c_void,
    pub chroma_offset: [u32; 2],
    pub reserved1: [u32; 246],
    pub reserved2: [*mut c_void; 61],
}

#[repr(C)]
pub struct MapInputResource {
    pub version: u32,
    pub sub_resource_index: u32,
    pub input_resource: *mut c_void,
    pub registered_resource: *mut c_void,
    pub mapped_resource: *mut c_void,
    pub mapped_buffer_fmt: u32,
    pub reserved1: [u32; 251],
    pub reserved2: [*mut c_void; 63],
}

/// `NV_ENC_CODEC_PIC_PARAMS`, left zero: picture type decision stays with the
/// encoder. Addressed by byte offset (see `recovery.rs`) for the few fields the
/// recovery path sets, as `CodecConfig` is.
#[repr(C, align(8))]
pub struct CodecPicParams {
    pub bytes: [u8; 1552],
}

impl CodecPicParams {
    pub fn set(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
    }

    #[cfg(test)]
    pub fn get(&self, offset: usize) -> u32 {
        u32::from_ne_bytes(self.bytes[offset..offset + 4].try_into().unwrap())
    }
}

/// `NV_ENC_PIC_PARAMS` up to the codec union. The fields after it are all
/// unused and zero, so they are one oversized zero block.
#[repr(C)]
pub struct PicParams {
    pub version: u32,
    pub input_width: u32,
    pub input_height: u32,
    pub input_pitch: u32,
    pub encode_pic_flags: u32,
    pub frame_idx: u32,
    pub input_time_stamp: u64,
    pub input_duration: u64,
    pub input_buffer: *mut c_void,
    pub output_bitstream: *mut c_void,
    pub completion_event: *mut c_void,
    pub buffer_fmt: u32,
    pub picture_struct: u32,
    pub picture_type: u32,
    pub codec_pic_params: CodecPicParams,
    pub tail: [u8; 2048],
}

#[repr(C)]
pub struct LockBitstream {
    pub version: u32,
    pub flags: u32,
    pub output_bitstream: *mut c_void,
    pub slice_offsets: *mut u32,
    pub frame_idx: u32,
    pub hw_encode_status: u32,
    pub num_slices: u32,
    pub bitstream_size_in_bytes: u32,
    pub output_time_stamp: u64,
    pub output_duration: u64,
    pub bitstream_buffer_ptr: *mut c_void,
    pub picture_type: u32,
    pub picture_struct: u32,
    pub frame_avg_qp: u32,
    pub frame_satd: u32,
    pub ltr_frame_idx: u32,
    pub ltr_frame_bitmap: u32,
    pub temporal_id: u32,
    pub intra_mb_count: u32,
    pub inter_mb_count: u32,
    pub average_mvx: i32,
    pub average_mvy: i32,
    pub alpha_layer_size_in_bytes: u32,
    pub output_stats_ptr_size: u32,
    pub reserved: u32,
    pub output_stats_ptr: *mut c_void,
    pub frame_idx_display: u32,
    pub reserved1: [u32; 219],
    pub reserved2: [*mut c_void; 63],
    pub reserved_internal: [u32; 8],
}

#[repr(C)]
pub struct EventParams {
    pub version: u32,
    pub reserved: u32,
    pub completion_event: *mut c_void,
    pub reserved1: [u32; 254],
    pub reserved2: [*mut c_void; 64],
}

type Encoder = *mut c_void;
type Unused = *const c_void;

/// `NV_ENCODE_API_FUNCTION_LIST`, in header order.
#[repr(C)]
pub struct FunctionList {
    pub version: u32,
    pub reserved: u32,
    pub open_encode_session: Unused,
    pub get_encode_guid_count: Unused,
    pub get_encode_profile_guid_count: Unused,
    pub get_encode_profile_guids: Unused,
    pub get_encode_guids: Unused,
    pub get_input_format_count: Unused,
    pub get_input_formats: Unused,
    pub get_encode_caps: Option<unsafe extern "system" fn(Encoder, GUID, *mut CapsParam, *mut i32) -> Status>,
    pub get_encode_preset_count: Unused,
    pub get_encode_preset_guids: Unused,
    pub get_encode_preset_config: Unused,
    pub initialize_encoder: Option<unsafe extern "system" fn(Encoder, *mut InitializeParams) -> Status>,
    pub create_input_buffer: Unused,
    pub destroy_input_buffer: Unused,
    pub create_bitstream_buffer: Option<unsafe extern "system" fn(Encoder, *mut CreateBitstreamBuffer) -> Status>,
    pub destroy_bitstream_buffer: Option<unsafe extern "system" fn(Encoder, *mut c_void) -> Status>,
    pub encode_picture: Option<unsafe extern "system" fn(Encoder, *mut PicParams) -> Status>,
    pub lock_bitstream: Option<unsafe extern "system" fn(Encoder, *mut LockBitstream) -> Status>,
    pub unlock_bitstream: Option<unsafe extern "system" fn(Encoder, *mut c_void) -> Status>,
    pub lock_input_buffer: Unused,
    pub unlock_input_buffer: Unused,
    pub get_encode_stats: Unused,
    pub get_sequence_params: Unused,
    pub register_async_event: Option<unsafe extern "system" fn(Encoder, *mut EventParams) -> Status>,
    pub unregister_async_event: Option<unsafe extern "system" fn(Encoder, *mut EventParams) -> Status>,
    pub map_input_resource: Option<unsafe extern "system" fn(Encoder, *mut MapInputResource) -> Status>,
    pub unmap_input_resource: Option<unsafe extern "system" fn(Encoder, *mut c_void) -> Status>,
    pub destroy_encoder: Option<unsafe extern "system" fn(Encoder) -> Status>,
    pub invalidate_ref_frames: Option<unsafe extern "system" fn(Encoder, u64) -> Status>,
    pub open_encode_session_ex: Option<unsafe extern "system" fn(*mut OpenSessionParams, *mut Encoder) -> Status>,
    pub register_resource: Option<unsafe extern "system" fn(Encoder, *mut RegisterResource) -> Status>,
    pub unregister_resource: Option<unsafe extern "system" fn(Encoder, *mut c_void) -> Status>,
    pub reconfigure_encoder: Option<unsafe extern "system" fn(Encoder, *mut ReconfigureParams) -> Status>,
    pub reserved1: Unused,
    pub create_mv_buffer: Unused,
    pub destroy_mv_buffer: Unused,
    pub run_motion_estimation_only: Unused,
    pub get_last_error_string: Option<unsafe extern "system" fn(Encoder) -> *const std::ffi::c_char>,
    pub set_io_cuda_streams: Unused,
    pub get_encode_preset_config_ex: Option<unsafe extern "system" fn(Encoder, GUID, GUID, u32, *mut PresetConfig) -> Status>,
    pub get_sequence_param_ex: Unused,
    pub restore_encoder_state: Unused,
    pub lookahead_picture: Unused,
    pub reserved2: [Unused; 275],
}

/// One session's function table. The DLL stays loaded for the process.
pub struct Api {
    pub list: Box<FunctionList>,
}

type CreateInstance = unsafe extern "system" fn(*mut FunctionList) -> Status;

/// A fresh function table per session: the Media Foundation encoders in this
/// process load the same DLL and register their own older API version with
/// it, after which a table fetched earlier fails to open with "invalid version".
pub fn api() -> Result<Api> {
    static CREATE: OnceLock<std::result::Result<usize, String>> = OnceLock::new();
    let create = CREATE
        .get_or_init(|| load().map(|create| create as usize).map_err(|err| format!("{err:#}")))
        .as_ref()
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    unsafe {
        let create: CreateInstance = std::mem::transmute(*create);
        let mut list = zeroed::<FunctionList>();
        list.version = FUNCTION_LIST_VER;
        let status = create(&mut *list);
        if status != SUCCESS {
            bail!("NvEncodeAPICreateInstance: {}", status_name(status));
        }
        Ok(Api { list })
    }
}

fn load() -> Result<CreateInstance> {
    type MaxVersion = unsafe extern "system" fn(*mut u32) -> Status;
    unsafe {
        let lib = LoadLibraryW(w!("nvEncodeAPI64.dll")).context("nvEncodeAPI64.dll not found")?;
        let max = GetProcAddress(lib, s!("NvEncodeAPIGetMaxSupportedVersion")).context("NvEncodeAPIGetMaxSupportedVersion")?;
        let max: MaxVersion = std::mem::transmute(max);
        let mut version = 0u32;
        let status = max(&mut version);
        if status != SUCCESS {
            bail!("driver version query failed: {}", status_name(status));
        }
        if version < ((API_MAJOR << 4) | API_MINOR) {
            bail!("driver supports NVENC API {}.{}, need {API_MAJOR}.{API_MINOR}", version >> 4, version & 0xf);
        }
        let create = GetProcAddress(lib, s!("NvEncodeAPICreateInstance")).context("NvEncodeAPICreateInstance")?;
        crate::devlog::action(format!("nvenc api loaded driver max {}.{}", version >> 4, version & 0xf));
        Ok(std::mem::transmute::<_, CreateInstance>(create))
    }
}

macro_rules! check_size {
    ($ty:ty, $size:expr) => {
        const _: () = assert!(std::mem::size_of::<$ty>() == $size);
    };
}

check_size!(RcParams, 128);
check_size!(Config, 3584);
check_size!(PresetConfig, 5128);
check_size!(InitializeParams, 1800);
check_size!(ReconfigureParams, 1816);
check_size!(OpenSessionParams, 1552);
check_size!(CapsParam, 256);
check_size!(CreateBitstreamBuffer, 776);
check_size!(RegisterResource, 1536);
check_size!(MapInputResource, 1544);
check_size!(LockBitstream, 1544);
check_size!(EventParams, 1544);
check_size!(FunctionList, 2552);
// The 12.2 struct is 3360 bytes; the rest of ours is zero padding.
const _: () = assert!(std::mem::size_of::<PicParams>() >= 3360);

const _: () = assert!(std::mem::offset_of!(Config, rc) == 40);
const _: () = assert!(std::mem::offset_of!(Config, codec) == 168);
const _: () = assert!(std::mem::offset_of!(InitializeParams, encode_config) == 88);
const _: () = assert!(std::mem::offset_of!(InitializeParams, tuning_info) == 136);
const _: () = assert!(std::mem::offset_of!(PicParams, codec_pic_params) == 80);
const _: () = assert!(std::mem::offset_of!(LockBitstream, bitstream_buffer_ptr) == 56);
const _: () = assert!(std::mem::offset_of!(LockBitstream, picture_type) == 64);
const _: () = assert!(std::mem::offset_of!(FunctionList, get_encode_preset_config_ex) == 8 + 39 * 8);
