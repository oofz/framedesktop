//! Vulkan half of the 10-bit probe: what Turnip offers for YUV and the
//! 32-bit alias formats under each DRM modifier, the layout it computes for
//! them, and whether a decoder dma-buf imported that way reads back right.

use std::ffi::{c_char, CStr};

use anyhow::{anyhow, bail, Context, Result};
use ash::vk;

pub const MOD_LINEAR: u64 = 0;
/// `fourcc_mod_code(QCOM, 1)`, UBWC.
pub const MOD_QCOM_COMPRESSED: u64 = (0x05 << 56) | 1;

pub fn modifier_name(modifier: u64) -> String {
    match modifier {
        MOD_LINEAR => "LINEAR".into(),
        MOD_QCOM_COMPRESSED => "QCOM_COMPRESSED".into(),
        m if m >> 56 == 0x05 => format!("QCOM_{}", m & 0xff),
        m => format!("{m:#018x}"),
    }
}

pub const FORMATS: [(vk::Format, &str); 12] = [
    (vk::Format::G8_B8R8_2PLANE_420_UNORM, "NV12"),
    (vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16, "P010"),
    (vk::Format::G16_B16R16_2PLANE_420_UNORM, "P016"),
    (vk::Format::R8_UNORM, "R8"),
    (vk::Format::R8G8_UNORM, "RG8"),
    (vk::Format::R10X6_UNORM_PACK16, "R10X6"),
    (vk::Format::R10X6G10X6_UNORM_2PACK16, "RG10X6"),
    (vk::Format::R16_UNORM, "R16"),
    (vk::Format::R16G16_UNORM, "RG16"),
    (vk::Format::A2B10G10R10_UNORM_PACK32, "A2B10G10R10"),
    (vk::Format::R32_UINT, "R32UI"),
    (vk::Format::R8G8B8A8_UNORM, "RGBA8"),
];

pub fn format_name(format: vk::Format) -> &'static str {
    FORMATS.iter().find(|(f, _)| *f == format).map_or("?", |(_, name)| name)
}

fn is_yuv(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::G8_B8R8_2PLANE_420_UNORM | vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16 | vk::Format::G16_B16R16_2PLANE_420_UNORM
    )
}

fn features(flags: vk::FormatFeatureFlags2) -> String {
    use vk::FormatFeatureFlags2 as F;
    let names = [
        (F::SAMPLED_IMAGE, "sampled"),
        (F::SAMPLED_IMAGE_FILTER_LINEAR, "linear"),
        (F::STORAGE_IMAGE, "storage"),
        (F::COLOR_ATTACHMENT, "color"),
        (F::TRANSFER_SRC, "xfer_src"),
        (F::TRANSFER_DST, "xfer_dst"),
        (F::MIDPOINT_CHROMA_SAMPLES, "midpoint"),
        (F::COSITED_CHROMA_SAMPLES, "cosited"),
        (F::SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER, "ycbcr_linear"),
        (F::SAMPLED_IMAGE_YCBCR_CONVERSION_SEPARATE_RECONSTRUCTION_FILTER, "ycbcr_separate"),
        (F::DISJOINT, "disjoint"),
    ];
    let out: Vec<&str> = names.iter().filter(|(bit, _)| flags.contains(*bit)).map(|(_, name)| *name).collect();
    if out.is_empty() { "none".into() } else { out.join(",") }
}

pub struct Gpu {
    _entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    device: ash::Device,
    queue: vk::Queue,
    family: u32,
    fd_ext: ash::khr::external_memory_fd::Device,
}

impl Gpu {
    pub fn open() -> Result<Self> {
        let entry = unsafe { ash::Entry::load() }.context("load Vulkan")?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) }.context("instance")?;
        let physical = *unsafe { instance.enumerate_physical_devices() }?.first().context("no GPU")?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let name = props.device_name_as_c_str().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        println!("vk device {name} api {}.{}.{}", vk::api_version_major(props.api_version), vk::api_version_minor(props.api_version), vk::api_version_patch(props.api_version));
        let family = unsafe { instance.get_physical_device_queue_family_properties(physical) }
            .iter()
            .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .context("no graphics queue")? as u32;
        let wanted: [&CStr; 4] = [
            ash::ext::image_drm_format_modifier::NAME,
            ash::khr::external_memory_fd::NAME,
            ash::ext::external_memory_dma_buf::NAME,
            ash::ext::queue_family_foreign::NAME,
        ];
        let available = unsafe { instance.enumerate_device_extension_properties(physical) }?;
        for want in wanted {
            let have = available.iter().any(|e| e.extension_name_as_c_str().is_ok_and(|n| n == want));
            println!("vk extension {} {}", want.to_string_lossy(), if have { "yes" } else { "MISSING" });
            if !have {
                bail!("missing {}", want.to_string_lossy());
            }
        }
        let names: Vec<*const c_char> = wanted.iter().map(|n| n.as_ptr()).collect();
        let priority = [1.0f32];
        let queue_info = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&priority)];
        let mut v11 = vk::PhysicalDeviceVulkan11Features::default().sampler_ycbcr_conversion(true);
        let device = unsafe {
            instance.create_device(
                physical,
                &vk::DeviceCreateInfo::default().queue_create_infos(&queue_info).enabled_extension_names(&names).push_next(&mut v11),
                None,
            )
        }
        .context("device")?;
        let queue = unsafe { device.get_device_queue(family, 0) };
        let fd_ext = ash::khr::external_memory_fd::Device::new(&instance, &device);
        Ok(Self { _entry: entry, instance, physical, device, queue, family, fd_ext })
    }

    pub fn modifiers(&self, format: vk::Format) -> Vec<vk::DrmFormatModifierProperties2EXT> {
        unsafe {
            let mut list = vk::DrmFormatModifierPropertiesList2EXT::default();
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            self.instance.get_physical_device_format_properties2(self.physical, format, &mut props);
            let count = list.drm_format_modifier_count as usize;
            let mut out = vec![vk::DrmFormatModifierProperties2EXT::default(); count];
            let mut list = vk::DrmFormatModifierPropertiesList2EXT::default().drm_format_modifier_properties(&mut out);
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            self.instance.get_physical_device_format_properties2(self.physical, format, &mut props);
            out
        }
    }

    /// Max extent and whether a dma-buf import is allowed, for sampled + transfer-source use.
    fn importable(&self, format: vk::Format, modifier: u64) -> Result<(vk::Extent3D, bool)> {
        let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default().drm_format_modifier(modifier).sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
            .push_next(&mut drm)
            .push_next(&mut external);
        let mut external_props = vk::ExternalImageFormatProperties::default();
        let mut out = vk::ImageFormatProperties2::default().push_next(&mut external_props);
        unsafe { self.instance.get_physical_device_image_format_properties2(self.physical, &info, &mut out) }.map_err(|e| anyhow!("{e}"))?;
        let extent = out.image_format_properties.max_extent;
        let import = external_props.external_memory_properties.external_memory_features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE);
        Ok((extent, import))
    }

    fn image_info<'a>(format: vk::Format, width: u32, height: u32) -> vk::ImageCreateInfo<'a> {
        vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
    }

    /// The layout Turnip picks for `format` under `modifier` at this size:
    /// one entry per memory plane, plus the image's memory size.
    pub fn layout(&self, format: vk::Format, modifier: u64, planes: u32, width: u32, height: u32) -> Result<(Vec<vk::SubresourceLayout>, u64)> {
        let list = [modifier];
        let mut modifiers = vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(&list);
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = Self::image_info(format, width, height).push_next(&mut modifiers).push_next(&mut external);
        unsafe {
            let image = self.device.create_image(&info, None).map_err(|e| anyhow!("create image: {e}"))?;
            let mut out = Vec::new();
            for plane in 0..planes {
                let aspect = memory_plane(plane);
                out.push(self.device.get_image_subresource_layout(image, vk::ImageSubresource { aspect_mask: aspect, mip_level: 0, array_layer: 0 }));
            }
            let size = self.device.get_image_memory_requirements(image).size;
            self.device.destroy_image(image, None);
            Ok((out, size))
        }
    }

    pub fn ycbcr_conversion(&self, format: vk::Format) -> Result<()> {
        let info = vk::SamplerYcbcrConversionCreateInfo::default()
            .format(format)
            .ycbcr_model(vk::SamplerYcbcrModelConversion::YCBCR_709)
            .ycbcr_range(vk::SamplerYcbcrRange::ITU_FULL)
            .x_chroma_offset(vk::ChromaLocation::MIDPOINT)
            .y_chroma_offset(vk::ChromaLocation::MIDPOINT)
            .chroma_filter(vk::Filter::LINEAR);
        unsafe {
            let conversion = self.device.create_sampler_ycbcr_conversion(&info, None).map_err(|e| anyhow!("{e}"))?;
            self.device.destroy_sampler_ycbcr_conversion(conversion, None);
        }
        Ok(())
    }

    /// Imports `fd` (whole dma-buf of `fd_bytes`) as `format` under
    /// `modifier` with explicit `planes`, the image bound at `bind_offset`,
    /// then copies each `(aspect, width, height, texel_bytes)` out to the CPU.
    #[allow(clippy::too_many_arguments)]
    pub fn import_and_read(
        &self,
        fd: i32,
        fd_bytes: u64,
        format: vk::Format,
        modifier: u64,
        width: u32,
        height: u32,
        planes: &[vk::SubresourceLayout],
        bind_offset: u64,
        reads: &[(vk::ImageAspectFlags, u32, u32, u32)],
    ) -> Result<Vec<Vec<u8>>> {
        let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default().drm_format_modifier(modifier).plane_layouts(planes);
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle);
        let info = Self::image_info(format, width, height).push_next(&mut explicit).push_next(&mut external);
        let d = &self.device;
        unsafe {
            let image = d.create_image(&info, None).map_err(|e| anyhow!("create image with explicit layout: {e}"))?;
            let mut cleanup = Cleanup { device: d, image, memory: vk::DeviceMemory::null(), buffer: vk::Buffer::null(), host: vk::DeviceMemory::null(), pool: vk::CommandPool::null(), fence: vk::Fence::null() };
            let needs = d.get_image_memory_requirements(image);
            if bind_offset + needs.size > fd_bytes {
                bail!("image needs {} bytes at offset {bind_offset}, the dma-buf has {fd_bytes}", needs.size);
            }
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            self.fd_ext.get_memory_fd_properties(handle, fd, &mut fd_props).map_err(|e| anyhow!("fd properties: {e}"))?;
            let bits = needs.memory_type_bits & fd_props.memory_type_bits;
            let type_index = (0..32).find(|i| bits & (1 << i) != 0).ok_or_else(|| anyhow!("no memory type (image {:#x}, fd {:#x})", needs.memory_type_bits, fd_props.memory_type_bits))?;
            let dup = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0);
            if dup < 0 {
                bail!("dup dma-buf: {}", std::io::Error::last_os_error());
            }
            let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(handle).fd(dup);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let mut alloc = vk::MemoryAllocateInfo::default().allocation_size(if bind_offset == 0 { needs.size } else { fd_bytes }).memory_type_index(type_index).push_next(&mut import);
            if bind_offset == 0 {
                alloc = alloc.push_next(&mut dedicated);
            }
            cleanup.memory = match d.allocate_memory(&alloc, None) {
                Ok(memory) => memory,
                Err(e) => {
                    libc::close(dup);
                    bail!("import dma-buf: {e}");
                }
            };
            d.bind_image_memory(image, cleanup.memory, bind_offset).map_err(|e| anyhow!("bind: {e}"))?;

            let total: u64 = reads.iter().map(|r| u64::from(r.1) * u64::from(r.2) * u64::from(r.3)).sum();
            cleanup.buffer = d.create_buffer(&vk::BufferCreateInfo::default().size(total).usage(vk::BufferUsageFlags::TRANSFER_DST), None)?;
            let buf_needs = d.get_buffer_memory_requirements(cleanup.buffer);
            let mem_props = self.instance.get_physical_device_memory_properties(self.physical);
            let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let host_type = (0..mem_props.memory_type_count)
                .find(|i| buf_needs.memory_type_bits & (1 << i) != 0 && mem_props.memory_types[*i as usize].property_flags.contains(want))
                .context("no host-visible memory")?;
            cleanup.host = d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(buf_needs.size).memory_type_index(host_type), None)?;
            d.bind_buffer_memory(cleanup.buffer, cleanup.host, 0)?;

            cleanup.pool = d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(self.family), None)?;
            let cmd = d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(cleanup.pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1))?[0];
            d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            let whole = vk::ImageAspectFlags::COLOR;
            let acquire = vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .dst_queue_family_index(self.family)
                .image(image)
                .subresource_range(vk::ImageSubresourceRange { aspect_mask: whole, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1 });
            d.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[acquire]);
            let mut at = 0u64;
            let mut regions = Vec::new();
            for &(aspect, w, h, bytes) in reads {
                regions.push(
                    vk::BufferImageCopy::default()
                        .buffer_offset(at)
                        .image_subresource(vk::ImageSubresourceLayers { aspect_mask: aspect, mip_level: 0, base_array_layer: 0, layer_count: 1 })
                        .image_extent(vk::Extent3D { width: w, height: h, depth: 1 }),
                );
                at += u64::from(w) * u64::from(h) * u64::from(bytes);
            }
            d.cmd_copy_image_to_buffer(cmd, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, cleanup.buffer, &regions);
            d.end_command_buffer(cmd)?;
            cleanup.fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let cmds = [cmd];
            d.queue_submit(self.queue, &[vk::SubmitInfo::default().command_buffers(&cmds)], cleanup.fence)?;
            d.wait_for_fences(&[cleanup.fence], true, 5_000_000_000).map_err(|e| anyhow!("copy out: {e}"))?;
            let ptr = d.map_memory(cleanup.host, 0, total, vk::MemoryMapFlags::empty())? as *const u8;
            let mut out = Vec::new();
            let mut at = 0usize;
            for &(_, w, h, bytes) in reads {
                let n = (w * h * bytes) as usize;
                out.push(std::slice::from_raw_parts(ptr.add(at), n).to_vec());
                at += n;
            }
            d.unmap_memory(cleanup.host);
            Ok(out)
        }
    }
}

struct Cleanup<'a> {
    device: &'a ash::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    buffer: vk::Buffer,
    host: vk::DeviceMemory,
    pool: vk::CommandPool,
    fence: vk::Fence,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        unsafe {
            let d = self.device;
            let _ = d.device_wait_idle();
            if self.fence != vk::Fence::null() {
                d.destroy_fence(self.fence, None);
            }
            if self.pool != vk::CommandPool::null() {
                d.destroy_command_pool(self.pool, None);
            }
            if self.buffer != vk::Buffer::null() {
                d.destroy_buffer(self.buffer, None);
            }
            if self.host != vk::DeviceMemory::null() {
                d.free_memory(self.host, None);
            }
            d.destroy_image(self.image, None);
            if self.memory != vk::DeviceMemory::null() {
                d.free_memory(self.memory, None);
            }
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

impl Gpu {
    /// Checks `import_and_read` without the decoder: a P010 ramp written by
    /// the CPU into memory Vulkan exports as a dma-buf, imported back as
    /// linear P010.
    fn selftest(&self) -> Result<()> {
        let (w, h) = (3440u32, 1440u32);
        let format = vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16;
        let (layout, size) = self.layout(format, MOD_LINEAR, 2, w, h)?;
        let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let d = &self.device;
        unsafe {
            let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handle);
            let buffer = d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_SRC).push_next(&mut external), None)?;
            let needs = d.get_buffer_memory_requirements(buffer);
            let props = self.instance.get_physical_device_memory_properties(self.physical);
            let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let type_index = (0..props.memory_type_count).find(|i| needs.memory_type_bits & (1 << i) != 0 && props.memory_types[*i as usize].property_flags.contains(want));
            let Some(type_index) = type_index else {
                d.destroy_buffer(buffer, None);
                bail!("no host-visible exportable memory");
            };
            let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(handle);
            let memory = d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(type_index).push_next(&mut export), None)?;
            d.destroy_buffer(buffer, None);
            let ptr = d.map_memory(memory, 0, needs.size, vk::MemoryMapFlags::empty())? as *mut u8;
            for y in 0..h {
                let row = ptr.add((layout[0].offset + u64::from(y) * layout[0].row_pitch) as usize).cast::<u16>();
                for x in 0..w {
                    row.add(x as usize).write_unaligned((super::v4l2::expected(x, w) << 6) as u16);
                }
            }
            for y in 0..h / 2 {
                let row = ptr.add((layout[1].offset + u64::from(y) * layout[1].row_pitch) as usize).cast::<u16>();
                for x in 0..w {
                    row.add(x as usize).write_unaligned(512 << 6);
                }
            }
            d.unmap_memory(memory);
            let fd = self.fd_ext.get_memory_fd(&vk::MemoryGetFdInfoKHR::default().memory(memory).handle_type(handle));
            let result = match fd {
                Ok(fd) => {
                    let read = self.import_and_read(fd, needs.size, format, MOD_LINEAR, w, h, &layout, 0, &[(vk::ImageAspectFlags::PLANE_0, w, h, 2)]);
                    libc::close(fd);
                    read.map(|out| {
                        let data = &out[0];
                        super::v4l2::check("selftest P010 LINEAR via exported dma-buf", w, h, |x, y| {
                            let at = ((y * w + x) * 2) as usize;
                            u32::from(u16::from_le_bytes([data[at], data[at + 1]])) >> 6
                        });
                    })
                }
                Err(e) => Err(anyhow!("export dma-buf: {e}")),
            };
            d.free_memory(memory, None);
            result
        }
    }
}

pub fn memory_plane(plane: u32) -> vk::ImageAspectFlags {
    [vk::ImageAspectFlags::MEMORY_PLANE_0_EXT, vk::ImageAspectFlags::MEMORY_PLANE_1_EXT, vk::ImageAspectFlags::MEMORY_PLANE_2_EXT, vk::ImageAspectFlags::MEMORY_PLANE_3_EXT][plane.min(3) as usize]
}

pub fn show_layout(planes: &[vk::SubresourceLayout], size: u64) -> String {
    let parts: Vec<String> = planes.iter().enumerate().map(|(i, p)| format!("p{i} off={} pitch={} size={}", p.offset, p.row_pitch, p.size)).collect();
    format!("{} mem={size}", parts.join(" | "))
}

/// Sizes the layout listing uses: the stream sizes for YUV, and the
/// TP10 luma and chroma planes of 3440x1440 and 2112x8192 seen as 32-bit
/// texels (three samples a texel, width aligned to 192 pixels).
fn sizes(format: vk::Format) -> Vec<(u32, u32)> {
    if is_yuv(format) {
        vec![(3440, 1440), (2112, 8192)]
    } else if matches!(format, vk::Format::A2B10G10R10_UNORM_PACK32 | vk::Format::R32_UINT | vk::Format::R8G8B8A8_UNORM) {
        vec![(1152, 1440), (1152, 720), (704, 8192), (704, 4096)]
    } else {
        vec![(3440, 1440), (1720, 720)]
    }
}

/// `--probe-vk`.
pub fn report() -> Result<()> {
    let gpu = Gpu::open()?;
    for (format, name) in FORMATS {
        let mods = gpu.modifiers(format);
        println!("format {name} (VkFormat {}) modifiers={}", format.as_raw(), mods.len());
        if is_yuv(format) {
            match gpu.ycbcr_conversion(format) {
                Ok(()) => println!("  ycbcr conversion BT.709 full midpoint linear: created"),
                Err(e) => println!("  ycbcr conversion: FAILED {e}"),
            }
        }
        for m in &mods {
            let modifier = m.drm_format_modifier;
            let planes = m.drm_format_modifier_plane_count;
            let import = match gpu.importable(format, modifier) {
                Ok((extent, import)) => format!("max {}x{} dma-buf import {}", extent.width, extent.height, if import { "yes" } else { "no" }),
                Err(e) => format!("image format query: {e}"),
            };
            println!("  {} planes={planes} {import} features={}", modifier_name(modifier), features(m.drm_format_modifier_tiling_features));
            for (w, h) in sizes(format) {
                match gpu.layout(format, modifier, planes, w, h) {
                    Ok((layout, size)) => println!("    {w}x{h}: {}", show_layout(&layout, size)),
                    Err(e) => println!("    {w}x{h}: {e}"),
                }
            }
        }
    }
    for (fourcc, w, h) in [("Q08C", 3440, 1440), ("Q10C", 3440, 1440), ("Q10C", 2112, 8192)] {
        println!("decoder {fourcc} {w}x{h} (msm_media_info): {}", super::venus::describe(fourcc, w, h));
    }
    if let Err(err) = gpu.selftest() {
        println!("selftest FAILED {err:#}");
    }
    Ok(())
}
