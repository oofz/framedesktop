//! OpenXR composition layers. The desktop is a quad, or a cylinder when the runtime allows it.
//! An empty projection layer gives the runtime a scene.

use std::ffi::CString;

use anyhow::{Context, Result};
use ash::vk::{self, Handle};
use openxr as xr;

use crate::devlog;
use crate::grab::{CylinderPose, Quat, Screen, Vec3};

/// The UI panel texture (menu bar + settings/keyboard regions).
pub const NOTICE_W: u32 = 1024;
pub const NOTICE_H: u32 = 640;
/// The UI atlas (`ux::atlas`). Each staging half must hold it next to a 4K frame.
pub const UI_W: u32 = crate::ux::atlas::UI_W;
pub const UI_H: u32 = crate::ux::atlas::UI_H;
const UI_BYTES: usize = UI_W as usize * UI_H as usize * 4;
/// Cursor / aim-dot texture size.
pub const CURSOR_TEX: u32 = 128;
/// 3440x1440 divided by 5, so the card keeps the desktop aspect on the quad.
pub const PLACEHOLDER_W: u32 = 688;
pub const PLACEHOLDER_H: u32 = 288;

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
    set_notice: vk::DescriptorSet,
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
    notice_image: vk::Image,
    notice_mem: vk::DeviceMemory,
    notice_view: vk::ImageView,
    notice_ready: bool,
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
    Notice,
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
    pub array: u32,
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
                set_notice: vk::DescriptorSet::null(),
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
                notice_image: vk::Image::null(),
                notice_mem: vk::DeviceMemory::null(),
                notice_view: vk::ImageView::null(),
                notice_ready: false,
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
            self.set_notice = sets[2];
            self.set_ui = sets[3];
            self.set_cursor = sets[4];
            self.set_beam = sets[5];
            self.set_dot = sets[6];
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
        Ok(Swap { handle, width, height, array, framebuffers, views })
    }

    pub fn cmd(&self, slot: usize) -> vk::CommandBuffer {
        self.cmds[slot]
    }

    pub fn fence(&self, slot: usize) -> vk::Fence {
        self.fences[slot]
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

    pub fn upload_rgba(&mut self, slot: usize, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
        self.ensure_rgba(width, height)?;
        self.copy_and_sample(slot, rgba, width, height, self.rgba_image, 1)?;
        self.write_rgba_set();
        Ok(())
    }

    pub fn upload_notice(&mut self, slot: usize, rgba: &[u8]) -> Result<()> {
        if !self.notice_ready {
            let (image, mem, view) = image(
                &self.instance,
                &self.device,
                self.physical(),
                NOTICE_W,
                NOTICE_H,
                self.rgba_format(),
                1,
            )?;
            self.notice_image = image;
            self.notice_mem = mem;
            self.notice_view = view;
            self.notice_ready = true;
        }
        self.copy_bytes(slot, rgba, self.notice_image, NOTICE_W, NOTICE_H, NOTICE_W, 4)?;
        self.write_notice_set();
        Ok(())
    }

    /// Upload the UI atlas (UI_W x UI_H RGBA).
    pub fn upload_ui(&mut self, slot: usize, rgba: &[u8]) -> Result<()> {
        if !self.ui_ready {
            let (image, mem, view) = image(
                &self.instance,
                &self.device,
                self.physical(),
                UI_W,
                UI_H,
                self.rgba_format(),
                1,
            )?;
            self.ui_image = image;
            self.ui_mem = mem;
            self.ui_view = view;
            self.ui_ready = true;
        }
        self.copy_bytes(slot, rgba, self.ui_image, UI_W, UI_H, UI_W, 4)?;
        self.write_tex_set(self.set_ui, self.ui_view);
        Ok(())
    }

    /// Upload the cursor texture (CURSOR_TEX x CURSOR_TEX RGBA).
    pub fn upload_cursor(&mut self, slot: usize, rgba: &[u8]) -> Result<()> {
        self.upload_marker(slot, rgba, 0)
    }

    pub fn upload_beam(&mut self, slot: usize, rgba: &[u8]) -> Result<()> {
        self.upload_marker(slot, rgba, 1)
    }

    pub fn upload_dot(&mut self, slot: usize, rgba: &[u8]) -> Result<()> {
        self.upload_marker(slot, rgba, 2)
    }

    fn upload_marker(&mut self, slot: usize, rgba: &[u8], which: u8) -> Result<()> {
        let ready = match which {
            1 => self.beam_ready,
            2 => self.dot_ready,
            _ => self.cursor_ready,
        };
        if !ready {
            let (image, mem, view) = image(
                &self.instance,
                &self.device,
                self.physical(),
                CURSOR_TEX,
                CURSOR_TEX,
                self.rgba_format(),
                1,
            )?;
            match which {
                1 => {
                    self.beam_image = image;
                    self.beam_mem = mem;
                    self.beam_view = view;
                    self.beam_ready = true;
                }
                2 => {
                    self.dot_image = image;
                    self.dot_mem = mem;
                    self.dot_view = view;
                    self.dot_ready = true;
                }
                _ => {
                    self.cursor_image = image;
                    self.cursor_mem = mem;
                    self.cursor_view = view;
                    self.cursor_ready = true;
                }
            }
        }
        let (image, view, set) = match which {
            1 => (self.beam_image, self.beam_view, self.set_beam),
            2 => (self.dot_image, self.dot_view, self.set_dot),
            _ => (self.cursor_image, self.cursor_view, self.set_cursor),
        };
        self.copy_bytes(slot, rgba, image, CURSOR_TEX, CURSOR_TEX, CURSOR_TEX, 4)?;
        self.write_tex_set(set, view);
        Ok(())
    }

    fn write_tex_set(&self, set: vk::DescriptorSet, view: vk::ImageView) {
        let image = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        };
        let samp = vk::DescriptorImageInfo {
            sampler: self.sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        };
        unsafe {
            self.device.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(std::slice::from_ref(&image)),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(std::slice::from_ref(&samp)),
                ],
                &[],
            );
        }
    }

    /// Upload one decoded picture: a GPU copy straight from the decoder's
    /// buffer when it came with a lease, else the CPU copy through staging.
    pub fn upload_frame(&mut self, slot: usize, frame: &crate::decode::Nv12) -> Result<()> {
        let started = crate::decode::thread_cpu_us();
        let mut zero_copy = false;
        if let (Some(lease), Some(importer)) = (frame.lease.as_ref(), self.importer.as_mut()) {
            let physical = vk::PhysicalDevice::from_raw(self.physical_raw as u64);
            match lease.kind() {
                crate::decode_dmabuf::BufferKind::Linear(layout) => match importer.buffer(&self.instance, &self.device, physical, lease) {
                    Ok(buffer) => {
                        self.upload_nv12_buffer(slot, frame.width, frame.height, buffer, layout)?;
                        self.slot_lease[slot] = Some(lease.clone());
                        zero_copy = true;
                    }
                    Err(err) => {
                        devlog::error(format!("dma-buf import failed, copying frames from now on: {err:#}"));
                        crate::decode_dmabuf::mark_import_failed();
                        if let Some(mut importer) = self.importer.take() {
                            unsafe {
                                let _ = self.device.device_wait_idle();
                            }
                            importer.destroy(&self.device);
                        }
                    }
                },
                crate::decode_dmabuf::BufferKind::Compressed(layout) => match importer.image(&self.instance, &self.device, physical, lease) {
                    Ok(image) => {
                        self.upload_compressed(slot, frame.width, frame.height, image, layout)?;
                        self.slot_lease[slot] = Some(lease.clone());
                        zero_copy = true;
                    }
                    Err(err) => {
                        devlog::error(format!("compressed dma-buf import failed, falling back to linear NV12: {err:#}"));
                        crate::decode_dmabuf::reject_compressed();
                    }
                },
            }
        }
        if !zero_copy {
            if frame.data.is_empty() {
                // A leased picture that could not be imported; the decoder copies the next one.
                return Ok(());
            }
            self.upload_nv12(slot, frame.width, frame.height, frame.stride, &frame.data)?;
        }
        let mut timing = self.frame_timing.borrow_mut();
        timing.zero_copy = zero_copy;
        timing.upload.add(crate::decode::thread_cpu_us().saturating_sub(started));
        timing.decoded_at[slot] = frame.decoded_at;
        Ok(())
    }

    /// Copy both planes from an imported decoder buffer into the sampled images.
    fn upload_nv12_buffer(&mut self, slot: usize, width: u32, height: u32, buffer: vk::Buffer, layout: crate::decode_dmabuf::Nv12Layout) -> Result<()> {
        self.ensure_nv12(width, height)?;
        let cmd = self.cmds[slot];
        let ownership = |src: u32, dst: u32, src_access: vk::AccessFlags, dst_access: vk::AccessFlags| {
            vk::BufferMemoryBarrier::default()
                .buffer(buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE)
                .src_queue_family_index(src)
                .dst_queue_family_index(dst)
                .src_access_mask(src_access)
                .dst_access_mask(dst_access)
        };
        unsafe {
            // The decoder wrote it outside Vulkan.
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[ownership(vk::QUEUE_FAMILY_FOREIGN_EXT, self.queue_family, vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_READ)],
                &[],
            );
        }
        let rows = layout.rows.min(height);
        self.record_copy(slot, buffer, layout.y_offset, self.y_image, width, rows, layout.stride);
        self.record_copy(slot, buffer, layout.uv_offset, self.uv_image, width / 2, rows / 2, layout.stride / 2);
        unsafe {
            // Hand it back before the decoder writes the next picture into it.
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[ownership(self.queue_family, vk::QUEUE_FAMILY_FOREIGN_EXT, vk::AccessFlags::TRANSFER_READ, vk::AccessFlags::empty())],
                &[],
            );
        }
        self.gen_mips(slot, self.y_image, width, height, crate::meshpass::MIP_LEVELS);
        self.gen_mips(slot, self.uv_image, width / 2, height / 2, crate::meshpass::MIP_LEVELS);
        self.write_nv12_set();
        Ok(())
    }

    /// Copy a compressed Q08C image into the sampled NV12 textures. The lease
    /// stays with this slot until `wait_reset` sees the GPU fence.
    fn upload_compressed(
        &mut self,
        slot: usize,
        width: u32,
        height: u32,
        src: vk::Image,
        layout: crate::decode_dmabuf::CompressedNv12,
    ) -> Result<()> {
        if layout.width < width || layout.height < height || width < 2 || height < 2 {
            anyhow::bail!("compressed NV12 {}x{} does not cover {width}x{height}", layout.width, layout.height);
        }
        self.ensure_nv12(width, height)?;
        let cmd = self.cmds[slot];
        let whole = vk::ImageAspectFlags::COLOR;
        let barrier = |image, aspect, old, new, src_q, dst_q, src_access, dst_access| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(old)
                .new_layout(new)
                .src_queue_family_index(src_q)
                .dst_queue_family_index(dst_q)
                .src_access_mask(src_access)
                .dst_access_mask(dst_access)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: aspect,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                })
        };
        let copy = |aspect, w, h| vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers { aspect_mask: aspect, mip_level: 0, base_array_layer: 0, layer_count: 1 },
            src_offset: vk::Offset3D::default(),
            dst_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            dst_offset: vk::Offset3D::default(),
            extent: vk::Extent3D { width: w, height: h, depth: 1 },
        };
        let y = self.y_image;
        let uv = self.uv_image;
        unsafe {
            // The decoder wrote the dma-buf outside Vulkan. GENERAL keeps those texels.
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[
                    barrier(
                        src,
                        whole,
                        vk::ImageLayout::GENERAL,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        vk::QUEUE_FAMILY_FOREIGN_EXT,
                        self.queue_family,
                        vk::AccessFlags::empty(),
                        vk::AccessFlags::TRANSFER_READ,
                    ),
                    barrier(
                        y,
                        whole,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::AccessFlags::empty(),
                        vk::AccessFlags::TRANSFER_WRITE,
                    ),
                    barrier(
                        uv,
                        whole,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::AccessFlags::empty(),
                        vk::AccessFlags::TRANSFER_WRITE,
                    ),
                ],
            );
            self.device.cmd_copy_image(
                cmd,
                src,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                y,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy(vk::ImageAspectFlags::PLANE_0, width, height)],
            );
            self.device.cmd_copy_image(
                cmd,
                src,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                uv,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy(vk::ImageAspectFlags::PLANE_1, width / 2, height / 2)],
            );
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[
                    barrier(
                        y,
                        whole,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::AccessFlags::TRANSFER_WRITE,
                        vk::AccessFlags::SHADER_READ,
                    ),
                    barrier(
                        uv,
                        whole,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::QUEUE_FAMILY_IGNORED,
                        vk::AccessFlags::TRANSFER_WRITE,
                        vk::AccessFlags::SHADER_READ,
                    ),
                    barrier(
                        src,
                        whole,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        vk::ImageLayout::GENERAL,
                        self.queue_family,
                        vk::QUEUE_FAMILY_FOREIGN_EXT,
                        vk::AccessFlags::TRANSFER_READ,
                        vk::AccessFlags::empty(),
                    ),
                ],
            );
        }
        self.gen_mips(slot, self.y_image, width, height, crate::meshpass::MIP_LEVELS);
        self.gen_mips(slot, self.uv_image, width / 2, height / 2, crate::meshpass::MIP_LEVELS);
        self.write_nv12_set();
        Ok(())
    }

    pub fn upload_nv12(&mut self, slot: usize, width: u32, height: u32, stride: u32, nv12: &[u8]) -> Result<()> {
        self.ensure_nv12(width, height)?;
        let y_bytes = (stride as usize) * (height as usize);
        let uv_bytes = y_bytes / 2;
        if nv12.len() < y_bytes + uv_bytes {
            anyhow::bail!("short nv12 frame");
        }
        self.copy_plane(slot, &nv12[..y_bytes], self.y_image, width, height, stride, 1)?;
        self.copy_plane(slot, &nv12[y_bytes..y_bytes + uv_bytes], self.uv_image, width / 2, height / 2, stride / 2, 2)?;
        // LOD 0 only. MIP_LEVELS is 1, so this does not build a chain.
        self.gen_mips(slot, self.y_image, width, height, crate::meshpass::MIP_LEVELS);
        self.gen_mips(slot, self.uv_image, width / 2, height / 2, crate::meshpass::MIP_LEVELS);
        self.write_nv12_set();
        Ok(())
    }

    /// Generate mip levels 1.. from level 0 of `image` in this slot's
    /// command buffer (level 0 arrives in SHADER_READ_ONLY from the
    /// upload copy and is returned to that layout).
    fn gen_mips(&self, slot: usize, image: vk::Image, width: u32, height: u32, levels: u32) {
        if levels <= 1 || width == 0 || height == 0 {
            return;
        }
        let cmd = self.cmds[slot];
        let barrier = |level: u32, old: vk::ImageLayout, new: vk::ImageLayout| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(old)
                .new_layout(new)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: level,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                })
        };
        unsafe {
            for level in 1..levels {
                let src_w = (width >> (level - 1)).max(1);
                let src_h = (height >> (level - 1)).max(1);
                let dst_w = (width >> level).max(1);
                let dst_h = (height >> level).max(1);
                let src_old = if level == 1 {
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                } else {
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL
                };
                self.device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[
                        barrier(level - 1, src_old, vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                            .src_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_WRITE)
                            .dst_access_mask(vk::AccessFlags::TRANSFER_READ),
                        barrier(level, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .src_access_mask(vk::AccessFlags::empty())
                            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE),
                    ],
                );
                self.device.cmd_blit_image(
                    cmd,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[vk::ImageBlit::default()
                        .src_subresource(vk::ImageSubresourceLayers {
                            aspect_mask: vk::ImageAspectFlags::COLOR,
                            mip_level: level - 1,
                            base_array_layer: 0,
                            layer_count: 1,
                        })
                        .src_offsets([
                            vk::Offset3D { x: 0, y: 0, z: 0 },
                            vk::Offset3D { x: src_w as i32, y: src_h as i32, z: 1 },
                        ])
                        .dst_subresource(vk::ImageSubresourceLayers {
                            aspect_mask: vk::ImageAspectFlags::COLOR,
                            mip_level: level,
                            base_array_layer: 0,
                            layer_count: 1,
                        })
                        .dst_offsets([
                            vk::Offset3D { x: 0, y: 0, z: 0 },
                            vk::Offset3D { x: dst_w as i32, y: dst_h as i32, z: 1 },
                        ])],
                    vk::Filter::LINEAR,
                );
                self.device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier(level - 1, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .src_access_mask(vk::AccessFlags::TRANSFER_READ)
                        .dst_access_mask(vk::AccessFlags::SHADER_READ)],
                );
            }
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(levels - 1, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ)],
            );
        }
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
            DrawKind::Notice => (self.pipeline_rgba, self.pipeline_layout_rgba, self.set_notice),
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

    /// Draw the uploaded panel mesh into one eye framebuffer, sampling
    /// the decoded desktop texture (NV12 or RGBA) directly. The clear
    /// colour is the environment backdrop (H8).
    pub fn draw_mesh(&self, slot: usize, framebuffer: vk::Framebuffer, width: u32, height: u32, nv12: bool, eye: usize, clear: [f32; 4]) {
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

    fn ensure_rgba(&mut self, width: u32, height: u32) -> Result<()> {
        if self.rgba_size == (width, height) && self.rgba_image != vk::Image::null() {
            return Ok(());
        }
        unsafe {
            if self.rgba_view != vk::ImageView::null() {
                // The other command slot may still sample the old image.
                let _ = self.device.device_wait_idle();
                self.device.destroy_image_view(self.rgba_view, None);
                self.device.destroy_image(self.rgba_image, None);
                self.device.free_memory(self.rgba_mem, None);
            }
        }
        let (image, mem, view) = image(&self.instance, &self.device, self.physical(), width, height, self.rgba_format(), 1)?;
        self.rgba_image = image;
        self.rgba_mem = mem;
        self.rgba_view = view;
        self.rgba_size = (width, height);
        Ok(())
    }

    fn ensure_nv12(&mut self, width: u32, height: u32) -> Result<()> {
        if self.nv12_size == (width, height) && self.y_image != vk::Image::null() {
            return Ok(());
        }
        unsafe {
            if self.y_view != vk::ImageView::null() {
                // The other command slot may still sample the old images.
                let _ = self.device.device_wait_idle();
                self.device.destroy_image_view(self.y_view, None);
                self.device.destroy_image_view(self.uv_view, None);
                self.device.destroy_image(self.y_image, None);
                self.device.destroy_image(self.uv_image, None);
                self.device.free_memory(self.y_mem, None);
                self.device.free_memory(self.uv_mem, None);
            }
        }
        let levels = crate::meshpass::MIP_LEVELS;
        let (y_image, y_mem, y_view) = image(&self.instance, &self.device, self.physical(), width, height, vk::Format::R8_UNORM, levels)?;
        let (uv_image, uv_mem, uv_view) =
            image(&self.instance, &self.device, self.physical(), width / 2, height / 2, vk::Format::R8G8_UNORM, levels)?;
        self.y_image = y_image;
        self.y_mem = y_mem;
        self.y_view = y_view;
        self.uv_image = uv_image;
        self.uv_mem = uv_mem;
        self.uv_view = uv_view;
        self.nv12_size = (width, height);
        Ok(())
    }

    fn physical(&self) -> vk::PhysicalDevice {
        vk::PhysicalDevice::from_raw(self.physical_raw as u64)
    }

    fn copy_and_sample(&mut self, slot: usize, src: &[u8], width: u32, height: u32, image: vk::Image, _bpp: u32) -> Result<()> {
        let tight = (width as usize) * (height as usize) * 4;
        self.copy_bytes(slot, &src[..tight.min(src.len())], image, width, height, width, 4)
    }

    fn copy_plane(&mut self, slot: usize, src: &[u8], image: vk::Image, width: u32, height: u32, stride: u32, bpp: u32) -> Result<()> {
        self.copy_bytes(slot, src, image, width, height, stride, bpp)
    }

    fn copy_bytes(&mut self, slot: usize, src: &[u8], image: vk::Image, width: u32, height: u32, stride: u32, bpp: u32) -> Result<()> {
        let offset = self.staging_cursor.next_multiple_of(256);
        if offset + src.len() > self.staging_end {
            anyhow::bail!("frame larger than the staging buffer");
        }
        self.staging_cursor = offset + src.len();
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), self.staging_ptr.add(offset), src.len());
        }
        self.record_copy(slot, self.staging, offset as u64, image, width, height, stride);
        let _ = bpp;
        Ok(())
    }

    /// Record a copy of `buffer` rows (`row_length` texels apart) into level 0 of `image`.
    fn record_copy(&self, slot: usize, buffer: vk::Buffer, offset: u64, image: vk::Image, width: u32, height: u32, row_length: u32) {
        unsafe {
            let cmd = self.cmds[slot];
            let barrier = |old, new| {
                vk::ImageMemoryBarrier::default()
                    .image(image)
                    .old_layout(old)
                    .new_layout(new)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
            };
            // The previous submit may still sample this image; wait for its fragment reads.
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .src_access_mask(vk::AccessFlags::empty())
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)],
            );
            self.device.cmd_copy_buffer_to_image(
                cmd,
                buffer,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[vk::BufferImageCopy {
                    buffer_offset: offset,
                    buffer_row_length: row_length,
                    buffer_image_height: height,
                    image_subresource: vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    },
                    image_offset: vk::Offset3D::default(),
                    image_extent: vk::Extent3D { width, height, depth: 1 },
                }],
            );
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ)],
            );
        }
    }

    fn write_rgba_set(&self) {
        let image = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: self.rgba_view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        };
        let samp = vk::DescriptorImageInfo {
            sampler: self.sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        };
        unsafe {
            self.device.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_rgba)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(std::slice::from_ref(&image)),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_rgba)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(std::slice::from_ref(&samp)),
                ],
                &[],
            );
        }
    }

    fn write_notice_set(&self) {
        let image = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: self.notice_view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        };
        let samp = vk::DescriptorImageInfo {
            sampler: self.sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        };
        unsafe {
            self.device.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_notice)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(std::slice::from_ref(&image)),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_notice)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(std::slice::from_ref(&samp)),
                ],
                &[],
            );
        }
    }

    fn write_nv12_set(&self) {
        let y = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: self.y_view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        };
        let uv = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: self.uv_view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        };
        let samp = vk::DescriptorImageInfo {
            sampler: self.sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        };
        unsafe {
            self.device.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_nv12)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(std::slice::from_ref(&y)),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_nv12)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(std::slice::from_ref(&uv)),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.set_nv12)
                        .dst_binding(2)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(std::slice::from_ref(&samp)),
                ],
                &[],
            );
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            if let Some(game) = self.game.take() {
                game.destroy(&self.device);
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
            if self.notice_ready {
                self.device.destroy_image_view(self.notice_view, None);
                self.device.destroy_image(self.notice_image, None);
                self.device.free_memory(self.notice_mem, None);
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

pub fn quad_size(screen: &Screen) -> xr::Extent2Df {
    xr::Extent2Df {
        width: screen.width,
        height: screen.height(),
    }
}

pub fn cylinder_parts(curve: &CylinderPose) -> (f32, f32, f32) {
    (curve.radius, curve.central_angle, curve.aspect)
}

fn pipeline(
    device: &ash::Device,
    render_pass: vk::RenderPass,
    _sampler: vk::Sampler,
    nv12: bool,
    srgb: bool,
) -> Result<(vk::DescriptorSetLayout, vk::PipelineLayout, vk::Pipeline)> {
    let bindings = if nv12 {
        vec![
            binding(0, vk::DescriptorType::SAMPLED_IMAGE),
            binding(1, vk::DescriptorType::SAMPLED_IMAGE),
            binding(2, vk::DescriptorType::SAMPLER),
        ]
    } else {
        vec![
            binding(0, vk::DescriptorType::SAMPLED_IMAGE),
            binding(1, vk::DescriptorType::SAMPLER),
        ]
    };
    let layout = unsafe {
        device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )
    }
    .context("set layout")?;
    let push = [vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::FRAGMENT)
        .offset(0)
        .size(8)];
    let layouts = [layout];
    let mut layout_info = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts);
    if nv12 {
        layout_info = layout_info.push_constant_ranges(&push);
    }
    let pipeline_layout = unsafe { device.create_pipeline_layout(&layout_info, None) }.context("pipeline layout")?;
    let wgsl = if nv12 { NV12_WGSL } else { RGBA_WGSL };
    let words = spirv(wgsl)?;
    let module = unsafe {
        device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
    }
    .context("shader")?;
    let vs_name = CString::new("vs").unwrap();
    let fs_name = CString::new(match (nv12, srgb) {
        (true, true) => "fs_nv12_srgb",
        (true, false) => "fs_nv12",
        (false, _) => "fs_rgba",
    })
    .unwrap();
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(module)
            .name(&vs_name),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(module)
            .name(&fs_name),
    ];
    let pipeline = unsafe {
        device.create_graphics_pipelines(
            vk::PipelineCache::null(),
            &[vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vk::PipelineVertexInputStateCreateInfo::default())
                .input_assembly_state(
                    &vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST),
                )
                .viewport_state(&vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1))
                .rasterization_state(
                    &vk::PipelineRasterizationStateCreateInfo::default()
                        .polygon_mode(vk::PolygonMode::FILL)
                        .cull_mode(vk::CullModeFlags::NONE)
                        .line_width(1.0),
                )
                .multisample_state(
                    &vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1),
                )
                .color_blend_state(&vk::PipelineColorBlendStateCreateInfo::default().attachments(&[
                    vk::PipelineColorBlendAttachmentState {
                        color_write_mask: vk::ColorComponentFlags::R
                            | vk::ColorComponentFlags::G
                            | vk::ColorComponentFlags::B
                            | vk::ColorComponentFlags::A,
                        ..Default::default()
                    },
                ]))
                .dynamic_state(
                    &vk::PipelineDynamicStateCreateInfo::default()
                        .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]),
                )
                .layout(pipeline_layout)
                .render_pass(render_pass)
                .subpass(0)],
            None,
        )
    }
        .map_err(|(_pipes, err)| anyhow::anyhow!("pipeline {err:?}"))?
    .into_iter()
    .next()
    .context("pipeline list")?;
    unsafe { device.destroy_shader_module(module, None) };
    Ok((layout, pipeline_layout, pipeline))
}

fn binding(index: u32, ty: vk::DescriptorType) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(index)
        .descriptor_type(ty)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::FRAGMENT)
}

pub(crate) fn spirv(wgsl: &str) -> Result<Vec<u32>> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|err| anyhow::anyhow!("wgsl {err}"))?;
    let caps = naga::valid::Capabilities::default() | naga::valid::Capabilities::PUSH_CONSTANT;
    let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps);
    let info = validator.validate(&module).map_err(|err| anyhow::anyhow!("naga {err}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
        .map_err(|err| anyhow::anyhow!("spirv {err}"))
}

fn host_buffer(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    device: &ash::Device,
    size: usize,
) -> Result<(vk::Buffer, vk::DeviceMemory, *mut u8)> {
    unsafe {
        let buffer = device
            .create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size as u64)
                    .usage(vk::BufferUsageFlags::TRANSFER_SRC),
                None,
            )
            .context("staging buffer")?;
        let req = device.get_buffer_memory_requirements(buffer);
        let mem_type = memory_type(instance, physical, req.memory_type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)?;
        let memory = device
            .allocate_memory(
                &vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mem_type),
                None,
            )
            .context("staging memory")?;
        device.bind_buffer_memory(buffer, memory, 0).context("bind staging")?;
        let ptr = device.map_memory(memory, 0, size as u64, vk::MemoryMapFlags::empty()).context("map staging")?;
        Ok((buffer, memory, ptr as *mut u8))
    }
}

fn image(
    instance: &ash::Instance,
    device: &ash::Device,
    physical: vk::PhysicalDevice,
    width: u32,
    height: u32,
    format: vk::Format,
    mip_levels: u32,
) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView)> {
    let mip_levels = mip_levels.max(1);
    unsafe {
        let image = device
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D { width, height, depth: 1 })
                    .mip_levels(mip_levels)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED)
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )
            .context("image")?;
        let req = device.get_image_memory_requirements(image);
        let mem_type = memory_type(instance, physical, req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        let memory = device
            .allocate_memory(
                &vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mem_type),
                None,
            )
            .context("image memory")?;
        device.bind_image_memory(image, memory, 0).context("bind image")?;
        let view = device
            .create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(format)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: mip_levels,
                        base_array_layer: 0,
                        layer_count: 1,
                    }),
                None,
            )
            .context("image view")?;
        Ok((image, memory, view))
    }
}

pub(crate) fn memory_type(instance: &ash::Instance, physical: vk::PhysicalDevice, bits: u32, flags: vk::MemoryPropertyFlags) -> Result<u32> {
    let props = unsafe { instance.get_physical_device_memory_properties(physical) };
    for index in 0..props.memory_type_count {
        if bits & (1 << index) != 0 && props.memory_types[index as usize].property_flags.contains(flags) {
            return Ok(index);
        }
    }
    anyhow::bail!("no memory type")
}

pub fn test_card(width: u32, height: u32) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let mut rgba = vec![255u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let o = (y * width + x) * 4;
            let band = (x * 8 / width).min(7);
            let colors = [
                [255, 255, 255],
                [255, 255, 0],
                [0, 255, 255],
                [0, 255, 0],
                [255, 0, 255],
                [255, 0, 0],
                [0, 0, 255],
                [0, 0, 0],
            ];
            if y < height / 8 {
                rgba[o] = colors[band][0];
                rgba[o + 1] = colors[band][1];
                rgba[o + 2] = colors[band][2];
            } else if x % 16 == 0 || y % 16 == 0 {
                rgba[o] = 0;
                rgba[o + 1] = 0;
                rgba[o + 2] = 0;
            } else if (x / 32 + y / 32) % 2 == 0 && y > height / 2 {
                rgba[o] = 20;
                rgba[o + 1] = 20;
                rgba[o + 2] = 20;
            }
        }
    }
    stamp(&mut rgba, width, height, width / 10, height / 3, "FRAME DESKTOP", [0, 0, 0]);
    rgba
}

pub fn notice_image() -> Vec<u8> {
    crate::ux::notice::render(NOTICE_W as usize, NOTICE_H as usize, &["Curve unavailable"])
}

/// Shown on the quad until the first decoded picture, so a visible panel and missing video look different.
pub fn placeholder_image() -> Vec<u8> {
    placeholder_with(crate::decodefault::fault_lines(crate::decodefault::DECODER_OK))
}

/// Headline and supporting lines, drawn by `ux::notice`.
pub fn placeholder_with(lines: &[&str]) -> Vec<u8> {
    crate::ux::notice::render(PLACEHOLDER_W as usize, PLACEHOLDER_H as usize, lines)
}

/// One line of the UI panel texture.
pub struct PanelLine {
    pub text: String,
    pub selected: bool,
    /// Slider fill fraction 0..1, drawn as a bar under the text.
    pub slider: Option<f32>,
}

/// Render the menu/settings/stats/keyboard panel into an RGBA image.
/// The panel texture is NOTICE_W x NOTICE_H; lines are laid out top-down.
pub fn text_panel(lines: &[PanelLine], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![0u8; w * h * 4];
    for (i, px) in rgba.chunks_mut(4).enumerate() {
        let y = i / w.max(1);
        let shade = 16 + (y * 10 / h.max(1)) as u8;
        px.copy_from_slice(&[shade, shade + 2, shade + 10, 235]);
    }
    let line_h = 56usize;
    for (index, line) in lines.iter().enumerate() {
        let y0 = 18 + index * line_h;
        if y0 + 40 > h {
            break;
        }
        if line.selected {
            for y in y0.saturating_sub(6)..(y0 + 42).min(h) {
                for x in 12..w.saturating_sub(12) {
                    let o = (y * w + x) * 4;
                    rgba[o] = 46;
                    rgba[o + 1] = 76;
                    rgba[o + 2] = 128;
                    rgba[o + 3] = 245;
                }
            }
        }
        stamp_scaled(&mut rgba, w, h, 28, y0, &line.text.to_uppercase(), [235, 238, 245], 4);
        if let Some(fill) = line.slider {
            let track_y = y0 + 36;
            let track_w = w.saturating_sub(56);
            for x in 28..28 + track_w {
                let o = (track_y * w + x) * 4;
                if o + 3 < rgba.len() {
                    rgba[o..o + 3].copy_from_slice(&[70, 76, 92]);
                }
            }
            let filled = (track_w as f32 * fill.clamp(0.0, 1.0)) as usize;
            for x in 28..28 + filled {
                let o = (track_y * w + x) * 4;
                if o + 3 < rgba.len() {
                    rgba[o..o + 3].copy_from_slice(&[90, 170, 255]);
                }
            }
        }
    }
    rgba
}

/// Aim-dot texture: a soft white-cyan disc on transparency.
pub fn dot_image(size: u32) -> Vec<u8> {
    let s = size as usize;
    let mut rgba = vec![0u8; s * s * 4];
    let centre = s as f32 / 2.0;
    for y in 0..s {
        for x in 0..s {
            let d = ((x as f32 - centre).powi(2) + (y as f32 - centre).powi(2)).sqrt();
            let o = (y * s + x) * 4;
            if d < centre * 0.42 {
                rgba[o..o + 4].copy_from_slice(&[120, 230, 255, 255]);
            } else if d < centre * 0.6 {
                rgba[o..o + 4].copy_from_slice(&[40, 90, 120, 160]);
            }
        }
    }
    rgba
}

/// Draw 5x7 bitmap text scaled 4x. Shared by the test card and the UI panel.
pub fn stamp(rgba: &mut [u8], width: usize, height: usize, x0: usize, y0: usize, text: &str, color: [u8; 3]) {
    stamp_scaled(rgba, width, height, x0, y0, text, color, 4);
}

/// Draw 5x7 bitmap text at an arbitrary integer scale.
pub fn stamp_scaled(rgba: &mut [u8], width: usize, height: usize, x0: usize, y0: usize, text: &str, color: [u8; 3], scale: usize) {
    let scale = scale.max(1);
    for (i, ch) in text.chars().enumerate() {
        let glyph = glyph(ch);
        for row in 0..7 {
            for col in 0..5 {
                if glyph[row] & (1 << (4 - col)) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let x = x0 + i * (7 * scale) + col * scale + sx;
                        let y = y0 + row * scale + sy;
                        if x < width && y < height {
                            let o = (y * width + x) * 4;
                            rgba[o..o + 3].copy_from_slice(&color);
                            rgba[o + 3] = 255;
                        }
                    }
                }
            }
        }
    }
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b11100, 0b10010, 0b10001, 0b10001, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10001, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b01110, 0b10000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110],
        '6' => [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01110, 0b00001, 0b00001, 0b01110],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

const RGBA_WGSL: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@vertex
fn vs(@builtin(vertex_index) index: u32) -> VsOut {
  var pos = vec2<f32>(-1.0, -1.0);
  var uv = vec2<f32>(0.0, 0.0);
  if index == 1u {
    pos = vec2<f32>(3.0, -1.0);
    uv = vec2<f32>(2.0, 0.0);
  } else if index == 2u {
    pos = vec2<f32>(-1.0, 3.0);
    uv = vec2<f32>(0.0, 2.0);
  }
  var out: VsOut;
  out.pos = vec4<f32>(pos, 0.0, 1.0);
  // naga flips position.y for Vulkan NDC. Flip v so image row 0 stays at the top.
  out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
  return out;
}
@fragment
fn fs_rgba(in: VsOut) -> @location(0) vec4<f32> {
  return textureSample(tex, samp, in.uv);
}
"#;

const NV12_WGSL: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
struct Picture {
  sharpen: f32,
  gamma: f32,
}
var<push_constant> picture: Picture;
@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@vertex
fn vs(@builtin(vertex_index) index: u32) -> VsOut {
  var pos = vec2<f32>(-1.0, -1.0);
  var uv = vec2<f32>(0.0, 0.0);
  if index == 1u {
    pos = vec2<f32>(3.0, -1.0);
    uv = vec2<f32>(2.0, 0.0);
  } else if index == 2u {
    pos = vec2<f32>(-1.0, 3.0);
    uv = vec2<f32>(0.0, 2.0);
  }
  var out: VsOut;
  out.pos = vec4<f32>(pos, 0.0, 1.0);
  // naga flips position.y for Vulkan NDC. Flip v so image row 0 stays at the top.
  out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
  return out;
}
fn bt709(in: VsOut) -> vec3<f32> {
  // Full-range BT.709 end to end, with light contrast-adaptive sharpening
  // on luma (4-tap neighbourhood, 0.4 strength) to restore edge contrast
  // after chroma reconstruction. Chroma comes from the centre tap, which
  // the linear sampler reconstructs bilinearly.
  let dims = vec2<f32>(textureDimensions(y_tex));
  let texel = 1.0 / max(dims, vec2<f32>(1.0));
  let y = textureSample(y_tex, samp, in.uv).r;
  let y_l = textureSample(y_tex, samp, in.uv - vec2<f32>(texel.x, 0.0)).r;
  let y_r = textureSample(y_tex, samp, in.uv + vec2<f32>(texel.x, 0.0)).r;
  let y_u = textureSample(y_tex, samp, in.uv - vec2<f32>(0.0, texel.y)).r;
  let y_d = textureSample(y_tex, samp, in.uv + vec2<f32>(0.0, texel.y)).r;
  let avg = (y_l + y_r + y_u + y_d) * 0.25;
  // Overshoot stays until grade(), which is the one saturate. Clamping
  // luma here flattened bright edges before the colour matrix.
  let yy = max(y + (y - avg) * clamp(picture.sharpen, 0.0, 1.0), 0.0);
  let uvv = textureSample(uv_tex, samp, in.uv).rg;
  let u = uvv.r - 128.0 / 255.0;
  let v = uvv.g - 128.0 / 255.0;
  let r = yy + 1.5748 * v;
  let g = yy - 0.1873 * u - 0.4681 * v;
  let b = yy + 1.8556 * u;
  return vec3<f32>(r, g, b);
}
fn grade(rgb: vec3<f32>) -> vec3<f32> {
  let g = select(picture.gamma, 1.0, picture.gamma < 0.05);
  return clamp(pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / max(g, 0.05))), vec3<f32>(0.0), vec3<f32>(1.0));
}
@fragment
fn fs_nv12(in: VsOut) -> @location(0) vec4<f32> {
  return vec4<f32>(grade(bt709(in)), 1.0);
}
@fragment
fn fs_nv12_srgb(in: VsOut) -> @location(0) vec4<f32> {
  let c = grade(bt709(in));
  let lo = c / 12.92;
  let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
  return vec4<f32>(select(hi, lo, c <= vec3<f32>(0.04045)), 1.0);
}
"#;
