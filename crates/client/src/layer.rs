//! OpenXR composition layers. The desktop is a quad, or a cylinder when the runtime allows it.
//! An empty projection layer gives the runtime a scene.

mod pattern;
mod shaders;
mod sky;
mod sky_wgsl;
mod upload;
mod vkhelp;

use anyhow::{Context, Result};
use ash::vk::{self, Handle};
use openxr as xr;

use crate::devlog;
use crate::grab::{Quat, Vec3};

pub use pattern::{
    placeholder_image, placeholder_with, test_card, PLACEHOLDER_H, PLACEHOLDER_W,
};
pub(crate) use shaders::spirv;
pub use sky::SkyPush;
pub(crate) use vkhelp::memory_type;
use vkhelp::{host_buffer, pipeline};

/// The UI atlas (`ux::atlas`). Each staging half must hold it next to a 4K frame.
pub const UI_W: u32 = crate::ux::atlas::UI_W;
pub const UI_H: u32 = crate::ux::atlas::UI_H;
const UI_BYTES: usize = UI_W as usize * UI_H as usize * 4;
/// Cursor / aim-dot texture size.
pub const CURSOR_TEX: u32 = 128;

pub struct Gpu {
    pub instance: ash::Instance,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family: u32,
    instance_raw: *const std::ffi::c_void,
    physical_raw: *const std::ffi::c_void,
    device_raw: *const std::ffi::c_void,
    render_pass: vk::RenderPass,
    pipeline_layout_rgba: vk::PipelineLayout,
    pipeline_layout_nv12: vk::PipelineLayout,
    pipeline_rgba: vk::Pipeline,
    pipeline_nv12: vk::Pipeline,
    desc_layout_rgba: vk::DescriptorSetLayout,
    desc_layout_nv12: vk::DescriptorSetLayout,
    desc_pool: vk::DescriptorPool,
    set_rgba: vk::DescriptorSet,
    set_nv12: vk::DescriptorSet,
    set_ui: vk::DescriptorSet,
    set_cursor: vk::DescriptorSet,
    set_beam: vk::DescriptorSet,
    set_dot: vk::DescriptorSet,
    ui_image: vk::Image,
    ui_mem: vk::DeviceMemory,
    ui_view: vk::ImageView,
    ui_ready: bool,
    cursor_image: vk::Image,
    cursor_mem: vk::DeviceMemory,
    cursor_view: vk::ImageView,
    cursor_ready: bool,
    beam_image: vk::Image,
    beam_mem: vk::DeviceMemory,
    beam_view: vk::ImageView,
    beam_ready: bool,
    dot_image: vk::Image,
    dot_mem: vk::DeviceMemory,
    dot_view: vk::ImageView,
    dot_ready: bool,
    sampler: vk::Sampler,
    cmd_pool: vk::CommandPool,
    cmds: Vec<vk::CommandBuffer>,
    fences: Vec<vk::Fence>,
    staging: vk::Buffer,
    staging_mem: vk::DeviceMemory,
    staging_ptr: *mut u8,
    staging_cap: usize,
    /// Each command slot owns half of the staging buffer. Copies recorded in one
    /// command buffer must not share bytes, since they all execute at submit.
    staging_cursor: usize,
    staging_end: usize,
    rgba_image: vk::Image,
    rgba_mem: vk::DeviceMemory,
    rgba_view: vk::ImageView,
    rgba_size: (u32, u32),
    y_image: vk::Image,
    y_mem: vk::DeviceMemory,
    y_view: vk::ImageView,
    uv_image: vk::Image,
    uv_mem: vk::DeviceMemory,
    uv_view: vk::ImageView,
    nv12_size: (u32, u32),
    /// Eye-pass curved-mesh pipeline state (A2; see `meshgpu`/`meshpass`).
    mesh_pipeline_rgba: vk::Pipeline,
    mesh_pipeline_nv12: vk::Pipeline,
    mesh_vbuf: vk::Buffer,
    mesh_vmem: vk::DeviceMemory,
    mesh_ptr: *mut u8,
    mesh_region_floats: usize,
    mesh_vertex_count: u32,
    format: vk::Format,
    /// The swapchain encodes sRGB on write, so sampled colors must be linear.
    srgb: bool,
    /// Sharpen and gamma for the desktop shader. `1` gamma leaves the picture.
    picture: std::cell::Cell<[f32; 2]>,
    /// Game look pass. `None` if it failed to build; the desktop path never needs it.
    game: Option<crate::gamepass::GamePass>,
    /// Lazy-compiled sky-dome environment theme pipelines.
    sky: Option<sky::SkyPass>,
    look: std::cell::Cell<crate::gamelook::Look>,
    /// The blur targets were filled for this slot's frame.
    look_prepped: std::cell::Cell<bool>,
    /// Imports decoder capture buffers. `None` when the copy path is used.
    importer: Option<crate::dmabuf_import::Importer>,
    /// The capture buffer each command slot copies from, kept until its fence.
    slot_lease: [Option<crate::decode_dmabuf::Lease>; 2],
    frame_timing: std::cell::RefCell<FrameTiming>,
}

/// `--dev` per-second costs of getting a decoded picture to the GPU.
#[derive(Default)]
struct FrameTiming {
    /// When the picture each slot uploaded was decoded.
    decoded_at: [Option<std::time::Instant>; 2],
    upload: crate::decode_dmabuf::Tally,
    to_submit: crate::decode_dmabuf::Tally,
    zero_copy: bool,
    since: Option<std::time::Instant>,
}

#[derive(Clone, Copy, Debug)]
pub enum DrawKind {
    Clear,
    Rgba,
    Nv12,
    /// Menu/settings panel texture.
    Ui,
    /// Locally rendered PC cursor texture.
    Cursor,
    /// Aim beam. Its own image, so a cursor draw cannot sample it.
    Beam,
    /// Aim dot. Its own image, for the same reason.
    Dot,
}

pub struct Swap {
    pub handle: xr::Swapchain<xr::Vulkan>,
    pub width: u32,
    pub height: u32,
    pub framebuffers: Vec<vk::Framebuffer>,
    views: Vec<vk::ImageView>,
}

impl Gpu {
    pub fn new(xr_instance: &xr::Instance, system: xr::SystemId) -> Result<Self> {
        unsafe {
            let vk_entry = ash::Entry::load().context("libvulkan.so")?;
            let vk_version = vk::make_api_version(0, 1, 1, 0);
            let app = vk::ApplicationInfo::default().api_version(vk_version);
            let instance_raw = xr_instance
                .create_vulkan_instance(
                    system,
                    std::mem::transmute(vk_entry.static_fn().get_instance_proc_addr),
                    &vk::InstanceCreateInfo::default().application_info(&app) as *const _ as *const _,
                )
                .context("OpenXR Vulkan instance")?
                .map_err(vk::Result::from_raw)
                .context("Vulkan instance")?;
            let instance = ash::Instance::load(vk_entry.static_fn(), vk::Instance::from_raw(instance_raw as _));
            let physical_raw = xr_instance
                .vulkan_graphics_device(system, instance.handle().as_raw() as _)
                .context("Vulkan physical device")?;
            let physical = vk::PhysicalDevice::from_raw(physical_raw as _);
            let queue_family = instance
                .get_physical_device_queue_family_properties(physical)
                .into_iter()
                .enumerate()
                .find_map(|(index, info)| {
                    info.queue_flags.contains(vk::QueueFlags::GRAPHICS).then_some(index as u32)
                })
                .context("no graphics queue")?;
            let priorities = [1.0f32];
            let queue_info = vk::DeviceQueueCreateInfo::default()
                .queue_family_index(queue_family)
                .queue_priorities(&priorities);
            let mut features = vk::PhysicalDeviceFeatures::default();
            features.sampler_anisotropy = vk::TRUE;
            let available = instance.enumerate_device_extension_properties(physical).unwrap_or_default();
            let can_import = crate::dmabuf_import::supported(&available);
            let zero_copy = can_import && crate::decode_dmabuf::wanted_here();
            let compressed = zero_copy && crate::dmabuf_import::compressed_supported(&available);
            devlog::action(format!("dma-buf import extensions present={can_import} zero_copy={zero_copy} compressed={compressed}"));
            let mut extension_names: Vec<*const std::ffi::c_char> = Vec::new();
            if zero_copy {
                extension_names.extend(crate::dmabuf_import::EXTENSIONS.iter().map(|name| name.as_ptr()));
                if compressed {
                    extension_names.push(crate::dmabuf_import::COMPRESSED_EXTENSION.as_ptr());
                }
            }
            let device_info = vk::DeviceCreateInfo::default()
                .queue_create_infos(std::slice::from_ref(&queue_info))
                .enabled_extension_names(&extension_names)
                .enabled_features(&features);
            let device_raw = xr_instance
                .create_vulkan_device(
                    system,
                    std::mem::transmute(vk_entry.static_fn().get_instance_proc_addr),
                    physical_raw,
                    &device_info as *const _ as *const _,
                )
                .context("OpenXR Vulkan device")?
                .map_err(vk::Result::from_raw)
                .context("Vulkan device")?;
            let device = ash::Device::load(instance.fp_v1_0(), vk::Device::from_raw(device_raw as _));
            let queue = device.get_device_queue(queue_family, 0);
            let importer = zero_copy.then(|| crate::dmabuf_import::Importer::new(&instance, &device));
            crate::decode_dmabuf::set_importer_ready(zero_copy);
            crate::decode_dmabuf::set_compressed_ready(compressed);
            // Linear filtering reconstructs chroma instead of 2x2 blocks.
            // LOD stays 0 so the full-resolution mip is the only one used.
            // Anisotropy on that mip matches the SteamVR scene sampler.
            let max_aniso = instance
                .get_physical_device_properties(physical)
                .limits
                .max_sampler_anisotropy
                .clamp(1.0, crate::meshpass::MAX_ANISOTROPY);
            let mut sampler_info = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                .min_lod(0.0)
                .max_lod(crate::meshpass::MAX_LOD)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .anisotropy_enable(true)
                .max_anisotropy(max_aniso);
            let sampler = match device.create_sampler(&sampler_info, None) {
                Ok(sampler) => {
                    devlog::action(format!("desktop sampler anisotropy {max_aniso}"));
                    sampler
                }
                Err(_) => {
                    sampler_info.anisotropy_enable = vk::FALSE;
                    sampler_info.max_anisotropy = 1.0;
                    devlog::action("desktop sampler anisotropy 1");
                    device.create_sampler(&sampler_info, None).context("sampler")?
                }
            };
            let cmd_pool = device
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(queue_family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
                .context("command pool")?;
            let cmds = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(cmd_pool)
                        .command_buffer_count(2),
                )
                .context("command buffers")?;
            let fences = (0..2)
                .map(|_| {
                    device.create_fence(
                        &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                        None,
                    )
                })
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("fences")?;
            let staging_cap = 3840 * 2160 * 4 + 2 * UI_BYTES;
            let (staging, staging_mem, staging_ptr) = host_buffer(&instance, physical, &device, staging_cap)?;
            Ok(Self {
                instance,
                device,
                queue,
                queue_family,
                instance_raw,
                physical_raw,
                device_raw,
                render_pass: vk::RenderPass::null(),
                pipeline_layout_rgba: vk::PipelineLayout::null(),
                pipeline_layout_nv12: vk::PipelineLayout::null(),
                pipeline_rgba: vk::Pipeline::null(),
                pipeline_nv12: vk::Pipeline::null(),
                desc_layout_rgba: vk::DescriptorSetLayout::null(),
                desc_layout_nv12: vk::DescriptorSetLayout::null(),
                desc_pool: vk::DescriptorPool::null(),
                set_rgba: vk::DescriptorSet::null(),
                set_nv12: vk::DescriptorSet::null(),
                sampler,
                cmd_pool,
                cmds,
                fences,
                staging,
                staging_mem,
                staging_ptr,
                staging_cap,
                staging_cursor: 0,
                staging_end: staging_cap / 2,
                rgba_image: vk::Image::null(),
                rgba_mem: vk::DeviceMemory::null(),
                rgba_view: vk::ImageView::null(),
                rgba_size: (0, 0),
                y_image: vk::Image::null(),
                y_mem: vk::DeviceMemory::null(),
                y_view: vk::ImageView::null(),
                uv_image: vk::Image::null(),
                uv_mem: vk::DeviceMemory::null(),
                uv_view: vk::ImageView::null(),
                nv12_size: (0, 0),
                mesh_pipeline_rgba: vk::Pipeline::null(),
                mesh_pipeline_nv12: vk::Pipeline::null(),
                mesh_vbuf: vk::Buffer::null(),
                mesh_vmem: vk::DeviceMemory::null(),
                mesh_ptr: std::ptr::null_mut(),
                mesh_region_floats: 0,
                mesh_vertex_count: 0,
                set_ui: vk::DescriptorSet::null(),
                set_cursor: vk::DescriptorSet::null(),
                set_beam: vk::DescriptorSet::null(),
                set_dot: vk::DescriptorSet::null(),
                ui_image: vk::Image::null(),
                ui_mem: vk::DeviceMemory::null(),
                ui_view: vk::ImageView::null(),
                ui_ready: false,
                cursor_image: vk::Image::null(),
                cursor_mem: vk::DeviceMemory::null(),
                cursor_view: vk::ImageView::null(),
                cursor_ready: false,
                beam_image: vk::Image::null(),
                beam_mem: vk::DeviceMemory::null(),
                beam_view: vk::ImageView::null(),
                beam_ready: false,
                dot_image: vk::Image::null(),
                dot_mem: vk::DeviceMemory::null(),
                dot_view: vk::ImageView::null(),
                dot_ready: false,
                format: vk::Format::UNDEFINED,
                srgb: false,
                picture: std::cell::Cell::new([0.4, 1.0]),
                game: None,
                sky: None,
                look: std::cell::Cell::new(crate::gamelook::Look::default()),
                look_prepped: std::cell::Cell::new(false),
                importer,
                slot_lease: [None, None],
                frame_timing: std::cell::RefCell::new(FrameTiming::default()),
            })
        }
    }

    pub fn init_format(&mut self, format: vk::Format) -> Result<()> {
        let srgb = matches!(format, vk::Format::R8G8B8A8_SRGB | vk::Format::B8G8R8A8_SRGB);
        unsafe {
            let render_pass = self
                .device
                .create_render_pass(
                    &vk::RenderPassCreateInfo::default()
                        .attachments(&[vk::AttachmentDescription {
                            format,
                            samples: vk::SampleCountFlags::TYPE_1,
                            load_op: vk::AttachmentLoadOp::CLEAR,
                            store_op: vk::AttachmentStoreOp::STORE,
                            stencil_load_op: vk::AttachmentLoadOp::DONT_CARE,
                            stencil_store_op: vk::AttachmentStoreOp::DONT_CARE,
                            initial_layout: vk::ImageLayout::UNDEFINED,
                            final_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                            ..Default::default()
                        }])
                        .subpasses(&[vk::SubpassDescription::default()
                            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
                            .color_attachments(&[vk::AttachmentReference {
                                attachment: 0,
                                layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                            }])]),
                    None,
                )
                .context("render pass")?;
            let (desc_layout_rgba, pipeline_layout_rgba, pipeline_rgba) =
                pipeline(&self.device, render_pass, self.sampler, false, srgb).context("rgba pipeline")?;
            let (desc_layout_nv12, pipeline_layout_nv12, pipeline_nv12) =
                pipeline(&self.device, render_pass, self.sampler, true, srgb).context("nv12 pipeline")?;
            let desc_pool = self
                .device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(8)
                        .pool_sizes(&[
                            vk::DescriptorPoolSize {
                                ty: vk::DescriptorType::SAMPLED_IMAGE,
                                descriptor_count: 16,
                            },
                            vk::DescriptorPoolSize {
                                ty: vk::DescriptorType::SAMPLER,
                                descriptor_count: 8,
                            },
                        ]),
                    None,
                )
                .context("descriptor pool")?;
            let sets = self
                .device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(desc_pool)
                        .set_layouts(&[
                            desc_layout_rgba,
                            desc_layout_nv12,
                            desc_layout_rgba,
                            desc_layout_rgba,
                            desc_layout_rgba,
                            desc_layout_rgba,
                        ]),
                )
                .context("descriptor sets")?;
            self.render_pass = render_pass;
            self.pipeline_layout_rgba = pipeline_layout_rgba;
            self.pipeline_layout_nv12 = pipeline_layout_nv12;
            self.pipeline_rgba = pipeline_rgba;
            self.pipeline_nv12 = pipeline_nv12;
            self.desc_layout_rgba = desc_layout_rgba;
            self.desc_layout_nv12 = desc_layout_nv12;
            self.desc_pool = desc_pool;
            self.set_rgba = sets[0];
            self.set_nv12 = sets[1];
            self.set_ui = sets[2];
            self.set_cursor = sets[3];
            self.set_beam = sets[4];
            self.set_dot = sets[5];
            // Eye-pass mesh pipelines + a persistently mapped vertex
            // buffer with one region per (command slot, eye) pair.
            self.mesh_pipeline_rgba = crate::meshgpu::create_mesh_pipeline(&self.device, render_pass, pipeline_layout_rgba, false, srgb).context("mesh rgba pipeline")?;
            self.mesh_pipeline_nv12 = crate::meshgpu::create_mesh_pipeline(&self.device, render_pass, pipeline_layout_nv12, true, srgb).context("mesh nv12 pipeline")?;
            {
                let verts_per_eye = crate::curve::EYE_MESH_SEGMENTS * crate::curve::EYE_MESH_ROWS * 6;
                self.mesh_region_floats = verts_per_eye * crate::meshgpu::VERTEX_FLOATS;
                let total_bytes = (self.mesh_region_floats * 4 * 4) as u64;
                let buffer = self
                    .device
                    .create_buffer(
                        &vk::BufferCreateInfo::default().size(total_bytes).usage(vk::BufferUsageFlags::VERTEX_BUFFER),
                        None,
                    )
                    .context("mesh vertex buffer")?;
                let req = self.device.get_buffer_memory_requirements(buffer);
                let mem_type = memory_type(&self.instance, self.physical(), req.memory_type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)?;
                let memory = self
                    .device
                    .allocate_memory(
                        &vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mem_type),
                        None,
                    )
                    .context("mesh vertex memory")?;
                self.device.bind_buffer_memory(buffer, memory, 0).context("bind mesh vertices")?;
                self.mesh_ptr = self.device.map_memory(memory, 0, total_bytes, vk::MemoryMapFlags::empty()).context("map mesh vertices")? as *mut u8;
                self.mesh_vbuf = buffer;
                self.mesh_vmem = memory;
            }
            self.game = crate::gamepass::GamePass::new(&self.instance, self.physical(), &self.device, self.queue_family, render_pass, desc_layout_nv12, srgb)
                .map_err(|err| devlog::error(format!("game look unavailable: {err:#}")))
                .ok();
            self.sky = sky::SkyPass::new(&self.device)
                .map_err(|err| devlog::error(format!("sky themes unavailable: {err:#}")))
                .ok();
            self.format = format;
            self.srgb = srgb;
        }
        Ok(())
    }

    pub fn session_info(&self) -> xr::vulkan::SessionCreateInfo {
        xr::vulkan::SessionCreateInfo {
            instance: self.instance_raw,
            physical_device: self.physical_raw,
            device: self.device_raw,
            queue_family_index: self.queue_family,
            queue_index: 0,
        }
    }

    /// Always one mip level: the headset's SteamVR runtime accepts
    /// `mipCount` above 1 but allocates each image for level 0 only, so
    /// writing or declaring more levels shows garbage (U12).
    pub fn make_swap(&self, session: &xr::Session<xr::Vulkan>, width: u32, height: u32, array: u32) -> Result<Swap> {
        let handle = session
            .create_swapchain(&xr::SwapchainCreateInfo {
                create_flags: xr::SwapchainCreateFlags::EMPTY,
                usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::SAMPLED,
                format: self.format.as_raw() as _,
                sample_count: 1,
                width,
                height,
                face_count: 1,
                array_size: array,
                mip_count: 1,
            })
            .map_err(|err| {
                crate::devlog::error(format!("xrCreateSwapchain failed: {err}"));
                anyhow::anyhow!("xrCreateSwapchain failed: {err}")
            })?;
        let images = handle.enumerate_images().context("swapchain images")?;
        let mut views = Vec::new();
        let mut framebuffers = Vec::new();
        for image in images {
            for layer in 0..array {
                let view = unsafe {
                    self.device.create_image_view(
                        &vk::ImageViewCreateInfo::default()
                            .image(vk::Image::from_raw(image))
                            .view_type(vk::ImageViewType::TYPE_2D)
                            .format(self.format)
                            .subresource_range(vk::ImageSubresourceRange {
                                aspect_mask: vk::ImageAspectFlags::COLOR,
                                base_mip_level: 0,
                                level_count: 1,
                                base_array_layer: layer,
                                layer_count: 1,
                            }),
                        None,
                    )
                }
                .context("swapchain view")?;
                let framebuffer = unsafe {
                    self.device.create_framebuffer(
                        &vk::FramebufferCreateInfo::default()
                            .render_pass(self.render_pass)
                            .attachments(&[view])
                            .width(width)
                            .height(height)
                            .layers(1),
                        None,
                    )
                }
                .context("framebuffer")?;
                views.push(view);
                framebuffers.push(framebuffer);
            }
        }
        Ok(Swap { handle, width, height, framebuffers, views })
    }

    pub fn wait_reset(&mut self, slot: usize) -> Result<()> {
        unsafe {
            self.device.wait_for_fences(&[self.fences[slot]], true, u64::MAX).context("fence")?;
            // This slot's GPU work is done: its capture buffer may go back to the decoder.
            self.slot_lease[slot] = None;
            self.device.reset_fences(&[self.fences[slot]]).context("reset fence")?;
            let half = self.staging_cap / 2;
            self.staging_cursor = slot * half;
            self.staging_end = self.staging_cursor + half;
            self.device
                .begin_command_buffer(
                    self.cmds[slot],
                    &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .context("begin cmd")?;
        }
        self.look_prepped.set(false);
        if let Some(game) = &self.game {
            game.begin_frame(&self.device, self.cmds[slot], slot);
        }
        Ok(())
    }

    /// Sharpen is `0..=1`. Gamma `1` leaves the desktop unchanged.
    pub fn set_picture(&self, sharpen: f32, gamma: f32) {
        let sharpen = if sharpen.is_finite() { sharpen.clamp(0.0, 1.0) } else { 0.4 };
        let gamma = if gamma.is_finite() { gamma.clamp(0.6, 1.8) } else { 1.0 };
        self.picture.set([sharpen, gamma]);
    }

    /// Game look for the next NV12 draws. Call after `set_picture` and the
    /// frame upload. A zero `mix` keeps the desktop pipelines.
    pub fn set_look(&mut self, look: crate::gamelook::Look) {
        let [sharpen, gamma] = self.picture.get();
        let mut look = crate::gamelook::Look { sharpen, gamma, ..look }.clamped();
        if look.mix > 0.0 {
            let (width, height) = self.nv12_size;
            let physical = self.physical();
            if let Some(game) = self.game.as_mut() {
                if let Err(err) = game.ensure_targets(&self.instance, physical, &self.device, width, height) {
                    devlog::error(format!("game look targets: {err:#}"));
                    look.mix = 0.0;
                }
            }
        }
        self.look.set(look);
    }

    /// Look pipeline for this NV12 draw, filling the blur targets first if
    /// this frame has not. Outside a render pass only.
    fn look_pipeline(&self, slot: usize, mesh: bool) -> Option<(vk::Pipeline, vk::PipelineLayout)> {
        let game = self.game.as_ref()?;
        let look = self.look.get();
        if look.mix <= 0.0 {
            return None;
        }
        if !self.look_prepped.get() {
            if !game.record_prep(&self.device, self.cmds[slot], slot, self.set_nv12, &look) {
                return None;
            }
            self.look_prepped.set(true);
        }
        Some(game.composite(mesh))
    }

    fn push_nv12(&self, cmd: vk::CommandBuffer, layout: vk::PipelineLayout, look_on: bool) {
        match (&self.game, look_on) {
            (Some(game), true) => game.bind_look(&self.device, cmd, &self.look.get()),
            _ => self.push_picture(cmd, layout),
        }
    }

    fn push_picture(&self, cmd: vk::CommandBuffer, layout: vk::PipelineLayout) {
        let picture = self.picture.get();
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&picture[0].to_le_bytes());
        bytes[4..].copy_from_slice(&picture[1].to_le_bytes());
        unsafe {
            self.device.cmd_push_constants(cmd, layout, vk::ShaderStageFlags::FRAGMENT, 0, &bytes);
        }
    }

    pub fn draw(&self, slot: usize, framebuffer: vk::Framebuffer, width: u32, height: u32, kind: DrawKind, clear: [f32; 4]) {
        let cmd = self.cmds[slot];
        let nv12 = matches!(kind, DrawKind::Nv12);
        let look = if nv12 { self.look_pipeline(slot, false) } else { None };
        let stamp = if nv12 { self.game.as_ref().and_then(|game| game.draw_begin(&self.device, cmd, slot, look.is_some())) } else { None };
        let (pipeline, layout, set) = match kind {
            DrawKind::Clear => (vk::Pipeline::null(), vk::PipelineLayout::null(), vk::DescriptorSet::null()),
            DrawKind::Rgba => (self.pipeline_rgba, self.pipeline_layout_rgba, self.set_rgba),
            DrawKind::Nv12 => {
                let (pipeline, layout) = look.unwrap_or((self.pipeline_nv12, self.pipeline_layout_nv12));
                (pipeline, layout, self.set_nv12)
            }
            DrawKind::Ui => (self.pipeline_rgba, self.pipeline_layout_rgba, self.set_ui),
            DrawKind::Cursor => (self.pipeline_rgba, self.pipeline_layout_rgba, self.set_cursor),
            DrawKind::Beam => (self.pipeline_rgba, self.pipeline_layout_rgba, self.set_beam),
            DrawKind::Dot => (self.pipeline_rgba, self.pipeline_layout_rgba, self.set_dot),
        };
        unsafe {
            self.device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.render_pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: vk::Extent2D { width, height },
                    })
                    .clear_values(&[vk::ClearValue {
                        color: vk::ClearColorValue { float32: clear },
                    }]),
                vk::SubpassContents::INLINE,
            );
            if pipeline != vk::Pipeline::null() {
                self.device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
                self.device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    layout,
                    0,
                    &[set],
                    &[],
                );
                if nv12 {
                    self.push_nv12(cmd, layout, look.is_some());
                }
                self.device.cmd_set_viewport(
                    cmd,
                    0,
                    &[vk::Viewport {
                        x: 0.0,
                        y: 0.0,
                        width: width as f32,
                        height: height as f32,
                        min_depth: 0.0,
                        max_depth: 1.0,
                    }],
                );
                self.device.cmd_set_scissor(
                    cmd,
                    0,
                    &[vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: vk::Extent2D { width, height },
                    }],
                );
                self.device.cmd_draw(cmd, 3, 1, 0, 0);
            }
            self.device.cmd_end_render_pass(cmd);
        }
        if let (Some(game), Some(pair)) = (&self.game, stamp) {
            game.draw_end(&self.device, cmd, slot, pair);
        }
    }

    /// Upload one eye's mesh vertices (`meshpass` clip-space layout)
    /// into that (slot, eye) region of the vertex buffer.
    pub fn upload_mesh(&mut self, slot: usize, eye: usize, verts: &[f32]) {
        if self.mesh_ptr.is_null() || verts.len() > self.mesh_region_floats {
            return;
        }
        let region = slot * 2 + eye.min(1);
        unsafe {
            std::ptr::copy_nonoverlapping(
                verts.as_ptr(),
                self.mesh_ptr.add(region * self.mesh_region_floats * 4) as *mut f32,
                verts.len(),
            );
        }
        self.mesh_vertex_count = (verts.len() / crate::meshgpu::VERTEX_FLOATS) as u32;
    }

    /// Draw an animated sky-dome theme (`theme > 0`) into one eye framebuffer.
    pub fn draw_sky(
        &mut self,
        slot: usize,
        framebuffer: vk::Framebuffer,
        width: u32,
        height: u32,
        theme: u8,
        eye_quat: Quat,
        fov: (f32, f32, f32, f32),
        time_s: f32,
        clear: [f32; 4],
    ) {
        let cmd = self.cmds[slot];
        let push = SkyPush::from_eye(eye_quat, fov, time_s, self.srgb);
        unsafe {
            self.device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.render_pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: vk::Extent2D { width, height },
                    })
                    .clear_values(&[vk::ClearValue {
                        color: vk::ClearColorValue { float32: clear },
                    }]),
                vk::SubpassContents::INLINE,
            );
        }
        if theme > 0 {
            if let Some(sky) = self.sky.as_mut() {
                sky.record_in_pass(&self.device, cmd, self.render_pass, width, height, theme, &push);
            }
        }
        unsafe {
            self.device.cmd_end_render_pass(cmd);
        }
    }

    /// Draw the uploaded panel mesh into one eye framebuffer, sampling
    /// the decoded desktop texture (NV12 or RGBA) directly. Optionally renders
    /// an active sky-dome theme behind the curved mesh in the same render pass.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mesh(
        &mut self,
        slot: usize,
        framebuffer: vk::Framebuffer,
        width: u32,
        height: u32,
        nv12: bool,
        eye: usize,
        clear: [f32; 4],
        sky_bg: Option<(u8, Quat, (f32, f32, f32, f32), f32)>,
    ) {
        if self.mesh_vertex_count == 0 || self.mesh_vbuf == vk::Buffer::null() {
            return;
        }
        let look = if nv12 { self.look_pipeline(slot, true) } else { None };
        let (pipeline, layout, set) = if nv12 {
            let (pipeline, layout) = look.unwrap_or((self.mesh_pipeline_nv12, self.pipeline_layout_nv12));
            (pipeline, layout, self.set_nv12)
        } else {
            (self.mesh_pipeline_rgba, self.pipeline_layout_rgba, self.set_rgba)
        };
        if pipeline == vk::Pipeline::null() {
            return;
        }
        let region = (slot * 2 + eye.min(1)) as u64;
        let offset = region * (self.mesh_region_floats * 4) as u64;
        let cmd = self.cmds[slot];
        let stamp = if nv12 { self.game.as_ref().and_then(|game| game.draw_begin(&self.device, cmd, slot, look.is_some())) } else { None };
        let sky_push = sky_bg.map(|(theme, q, fov, t)| (theme, SkyPush::from_eye(q, fov, t, self.srgb)));
        unsafe {
            self.device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.render_pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: vk::Extent2D { width, height },
                    })
                    .clear_values(&[vk::ClearValue {
                        color: vk::ClearColorValue { float32: clear },
                    }]),
                vk::SubpassContents::INLINE,
            );
        }
        if let Some((theme, push)) = sky_push.filter(|(t, _)| *t > 0) {
            if let Some(sky) = self.sky.as_mut() {
                sky.record_in_pass(&self.device, cmd, self.render_pass, width, height, theme, &push);
            }
        }
        unsafe {
            self.device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            self.device.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
            if nv12 {
                self.push_nv12(cmd, layout, look.is_some());
            }
            self.device.cmd_bind_vertex_buffers(cmd, 0, &[self.mesh_vbuf], &[offset]);
            self.device.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: width as f32,
                    height: height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            self.device.cmd_set_scissor(
                cmd,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D { width, height },
                }],
            );
            self.device.cmd_draw(cmd, self.mesh_vertex_count, 1, 0, 0);
            self.device.cmd_end_render_pass(cmd);
        }
        if let (Some(game), Some(pair)) = (&self.game, stamp) {
            game.draw_end(&self.device, cmd, slot, pair);
        }
    }

    pub fn finish(&self, slot: usize) -> Result<()> {
        unsafe {
            self.device.end_command_buffer(self.cmds[slot]).context("end cmd")?;
            self.device
                .queue_submit(
                    self.queue,
                    &[vk::SubmitInfo::default().command_buffers(&[self.cmds[slot]])],
                    self.fences[slot],
                )
                .context("queue submit")?;
        }
        let mut timing = self.frame_timing.borrow_mut();
        if let Some(decoded_at) = timing.decoded_at[slot].take() {
            timing.to_submit.add(decoded_at.elapsed().as_micros() as u64);
        }
        let now = std::time::Instant::now();
        let since = *timing.since.get_or_insert(now);
        if now.duration_since(since) >= std::time::Duration::from_secs(1) {
            if timing.upload.count > 0 {
                let produce = crate::decode_dmabuf::take_produce();
                devlog::action(crate::decode_dmabuf::summary_line(timing.zero_copy, &produce, &timing.upload, &timing.to_submit));
            }
            timing.upload = Default::default();
            timing.to_submit = Default::default();
            timing.since = Some(now);
        }
        Ok(())
    }

    pub fn destroy_swap_views(&self, swap: &Swap) {
        unsafe {
            for fb in &swap.framebuffers {
                self.device.destroy_framebuffer(*fb, None);
            }
            for view in &swap.views {
                self.device.destroy_image_view(*view, None);
            }
        }
    }

    fn rgba_format(&self) -> vk::Format {
        if self.srgb {
            vk::Format::R8G8B8A8_SRGB
        } else {
            vk::Format::R8G8B8A8_UNORM
        }
    }

    fn physical(&self) -> vk::PhysicalDevice {
        vk::PhysicalDevice::from_raw(self.physical_raw as u64)
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            if let Some(game) = self.game.take() {
                game.destroy(&self.device);
            }
            if let Some(mut sky) = self.sky.take() {
                sky.destroy(&self.device);
            }
            if let Some(mut importer) = self.importer.take() {
                importer.destroy(&self.device);
            }
            self.slot_lease = [None, None];
            self.device.destroy_buffer(self.staging, None);
            self.device.free_memory(self.staging_mem, None);
            if self.rgba_view != vk::ImageView::null() {
                self.device.destroy_image_view(self.rgba_view, None);
                self.device.destroy_image(self.rgba_image, None);
                self.device.free_memory(self.rgba_mem, None);
            }
            if self.y_view != vk::ImageView::null() {
                self.device.destroy_image_view(self.y_view, None);
                self.device.destroy_image_view(self.uv_view, None);
                self.device.destroy_image(self.y_image, None);
                self.device.destroy_image(self.uv_image, None);
                self.device.free_memory(self.y_mem, None);
                self.device.free_memory(self.uv_mem, None);
            }
            for fence in &self.fences {
                self.device.destroy_fence(*fence, None);
            }
            self.device.destroy_command_pool(self.cmd_pool, None);
            self.device.destroy_pipeline(self.pipeline_rgba, None);
            self.device.destroy_pipeline(self.pipeline_nv12, None);
            if self.mesh_pipeline_rgba != vk::Pipeline::null() {
                self.device.destroy_pipeline(self.mesh_pipeline_rgba, None);
                self.device.destroy_pipeline(self.mesh_pipeline_nv12, None);
            }
            if self.mesh_vbuf != vk::Buffer::null() {
                self.device.destroy_buffer(self.mesh_vbuf, None);
                self.device.free_memory(self.mesh_vmem, None);
            }
            self.device.destroy_pipeline_layout(self.pipeline_layout_rgba, None);
            self.device.destroy_pipeline_layout(self.pipeline_layout_nv12, None);
            self.device.destroy_descriptor_pool(self.desc_pool, None);
            self.device.destroy_descriptor_set_layout(self.desc_layout_rgba, None);
            self.device.destroy_descriptor_set_layout(self.desc_layout_nv12, None);
            self.device.destroy_sampler(self.sampler, None);
            self.device.destroy_render_pass(self.render_pass, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

pub fn pose_of(position: Vec3, orientation: Quat) -> xr::Posef {
    xr::Posef {
        orientation: xr::Quaternionf {
            x: orientation.x,
            y: orientation.y,
            z: orientation.z,
            w: orientation.w,
        },
        position: xr::Vector3f {
            x: position.x,
            y: position.y,
            z: position.z,
        },
    }
}
