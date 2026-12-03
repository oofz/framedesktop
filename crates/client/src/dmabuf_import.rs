//! Vulkan side of zero-copy frames. Linear NV12 is imported once as a
//! transfer-source `VkBuffer` over its dma-buf. Compressed Q08C is imported
//! once as a `G8_B8R8_2PLANE_420_UNORM` image under
//! `DRM_FORMAT_MOD_QCOM_COMPRESSED`, and the GPU copies both planes into the
//! sampled NV12 textures. Needs VK_KHR_external_memory_fd,
//! VK_EXT_external_memory_dma_buf, and VK_EXT_queue_family_foreign. The
//! compressed path also needs VK_EXT_image_drm_format_modifier (Turnip on the
//! Adreno 750 has all four).

use std::collections::HashMap;
use std::ffi::CStr;

use anyhow::{bail, Context, Result};
use ash::vk;

use crate::decode_dmabuf::{BufferKind, Lease, MOD_QCOM_COMPRESSED};

/// Device extensions the linear import needs.
pub const EXTENSIONS: [&CStr; 3] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::queue_family_foreign::NAME,
];

/// Extra device extension for the compressed Q08C import.
pub const COMPRESSED_EXTENSION: &CStr = ash::ext::image_drm_format_modifier::NAME;

fn has_extension(available: &[vk::ExtensionProperties], want: &CStr) -> bool {
    available.iter().any(|have| have.extension_name_as_c_str().is_ok_and(|name| name == want))
}

/// True when `available` (from vkEnumerateDeviceExtensionProperties) has every linear-import extension.
pub fn supported(available: &[vk::ExtensionProperties]) -> bool {
    EXTENSIONS.iter().all(|want| has_extension(available, want))
}

/// Linear import plus the DRM modifier extension the compressed image needs.
pub fn compressed_supported(available: &[vk::ExtensionProperties]) -> bool {
    supported(available) && has_extension(available, COMPRESSED_EXTENSION)
}

enum Resident {
    Buffer { buffer: vk::Buffer, memory: vk::DeviceMemory },
    Image { image: vk::Image, memory: vk::DeviceMemory },
}

pub struct Importer {
    fd_ext: ash::khr::external_memory_fd::Device,
    generation: u64,
    cache: HashMap<u32, Resident>,
}

impl Importer {
    pub fn new(instance: &ash::Instance, device: &ash::Device) -> Self {
        Self { fd_ext: ash::khr::external_memory_fd::Device::new(instance, device), generation: 0, cache: HashMap::new() }
    }

    /// Drop the previous buffer set once the GPU is idle.
    fn begin_set(&mut self, device: &ash::Device, lease: &Lease) {
        if lease.generation() != self.generation {
            if !self.cache.is_empty() {
                unsafe {
                    let _ = device.device_wait_idle();
                }
                self.destroy(device);
            }
            self.generation = lease.generation();
        }
    }

    /// The imported linear buffer for this lease, importing it on first use.
    pub fn buffer(&mut self, instance: &ash::Instance, device: &ash::Device, physical: vk::PhysicalDevice, lease: &Lease) -> Result<vk::Buffer> {
        let BufferKind::Linear(layout) = lease.kind() else {
            bail!("linear import of a compressed picture");
        };
        self.begin_set(device, lease);
        if let Some(existing) = self.cache.get(&lease.index()) {
            return match existing {
                Resident::Buffer { buffer, .. } => Ok(*buffer),
                Resident::Image { .. } => bail!("buffer index already imported as an image"),
            };
        }
        let resident = self.import_buffer(instance, device, physical, lease, layout.span)?;
        let buffer = match &resident {
            Resident::Buffer { buffer, .. } => *buffer,
            Resident::Image { .. } => bail!("linear import stored an image"),
        };
        crate::devlog::action(format!(
            "dma-buf import set={} buffer={} bytes={} stride={}",
            lease.generation(),
            lease.index(),
            layout.span,
            layout.stride
        ));
        self.cache.insert(lease.index(), resident);
        Ok(buffer)
    }

    /// The imported compressed image for this lease. The caller copies it on
    /// the GPU; this does not sample it.
    pub fn image(&mut self, instance: &ash::Instance, device: &ash::Device, physical: vk::PhysicalDevice, lease: &Lease) -> Result<vk::Image> {
        let BufferKind::Compressed(layout) = lease.kind() else {
            bail!("compressed import of a linear picture");
        };
        self.begin_set(device, lease);
        if let Some(existing) = self.cache.get(&lease.index()) {
            return match existing {
                Resident::Image { image, .. } => Ok(*image),
                Resident::Buffer { .. } => bail!("buffer index already imported as a linear buffer"),
            };
        }
        let resident = self.import_image(instance, device, physical, lease, layout)?;
        let image = match &resident {
            Resident::Image { image, .. } => *image,
            Resident::Buffer { .. } => bail!("compressed import stored a buffer"),
        };
        crate::devlog::action(format!(
            "dma-buf import compressed set={} buffer={} bytes={} pitch={}",
            lease.generation(),
            lease.index(),
            layout.total,
            layout.luma.row_pitch
        ));
        self.cache.insert(lease.index(), resident);
        Ok(image)
    }

    fn import_buffer(&self, instance: &ash::Instance, device: &ash::Device, physical: vk::PhysicalDevice, lease: &Lease, span: u64) -> Result<Resident> {
        let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let dmabuf_bytes = unsafe {
            let end = libc::lseek(lease.fd(), 0, libc::SEEK_END);
            libc::lseek(lease.fd(), 0, libc::SEEK_SET);
            end
        };
        if dmabuf_bytes > 0 && span > dmabuf_bytes as u64 {
            bail!("dma-buf is {dmabuf_bytes} bytes, the picture needs {span}");
        }
        unsafe {
            let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handle);
            let buffer = device
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(span)
                        .usage(vk::BufferUsageFlags::TRANSFER_SRC)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .push_next(&mut external),
                    None,
                )
                .context("dma-buf buffer")?;
            let fail = |err: anyhow::Error| {
                device.destroy_buffer(buffer, None);
                err
            };
            let needs = device.get_buffer_memory_requirements(buffer);
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            self.fd_ext
                .get_memory_fd_properties(handle, lease.fd(), &mut fd_props)
                .context("vkGetMemoryFdPropertiesKHR")
                .map_err(fail)?;
            let types = instance.get_physical_device_memory_properties(physical).memory_type_count;
            let bits = needs.memory_type_bits & fd_props.memory_type_bits;
            let Some(type_index) = (0..types).find(|index| bits & (1 << index) != 0) else {
                return Err(fail(anyhow::anyhow!("no memory type for the dma-buf (buffer {:#x}, fd {:#x})", needs.memory_type_bits, fd_props.memory_type_bits)));
            };
            if dmabuf_bytes > 0 && needs.size > dmabuf_bytes as u64 {
                return Err(fail(anyhow::anyhow!("buffer needs {} bytes, the dma-buf has {dmabuf_bytes}", needs.size)));
            }
            // Vulkan owns the fd after a successful import, so it gets a copy.
            let fd = libc::fcntl(lease.fd(), libc::F_DUPFD_CLOEXEC, 0);
            if fd < 0 {
                return Err(fail(anyhow::anyhow!("dup dma-buf: {}", std::io::Error::last_os_error())));
            }
            let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(handle).fd(fd);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
            let memory = match device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(type_index)
                    .push_next(&mut import)
                    .push_next(&mut dedicated),
                None,
            ) {
                Ok(memory) => memory,
                Err(err) => {
                    libc::close(fd);
                    return Err(fail(anyhow::anyhow!("import dma-buf: {err}")));
                }
            };
            if let Err(err) = device.bind_buffer_memory(buffer, memory, 0) {
                device.free_memory(memory, None);
                return Err(fail(anyhow::anyhow!("bind dma-buf: {err}")));
            }
            Ok(Resident::Buffer { buffer, memory })
        }
    }

    fn import_image(
        &self,
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        lease: &Lease,
        layout: crate::decode_dmabuf::CompressedNv12,
    ) -> Result<Resident> {
        let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let dmabuf_bytes = unsafe {
            let end = libc::lseek(lease.fd(), 0, libc::SEEK_END);
            libc::lseek(lease.fd(), 0, libc::SEEK_SET);
            end
        };
        if dmabuf_bytes > 0 && !crate::decode_dmabuf::compressed_bytes_match(layout, dmabuf_bytes as u64) {
            bail!("dma-buf is {dmabuf_bytes} bytes, compressed NV12 needs {}", layout.total);
        }
        let planes = [
            vk::SubresourceLayout {
                offset: layout.luma.offset,
                size: layout.luma.size,
                row_pitch: layout.luma.row_pitch,
                array_pitch: 0,
                depth_pitch: 0,
            },
            vk::SubresourceLayout {
                offset: layout.chroma.offset,
                size: layout.chroma.size,
                row_pitch: layout.chroma.row_pitch,
                array_pitch: 0,
                depth_pitch: 0,
            },
        ];
        unsafe {
            let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
                .drm_format_modifier(MOD_QCOM_COMPRESSED)
                .plane_layouts(&planes);
            let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle);
            let image = device
                .create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(vk::Format::G8_B8R8_2PLANE_420_UNORM)
                        .extent(vk::Extent3D { width: layout.width, height: layout.height, depth: 1 })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                        .usage(vk::ImageUsageFlags::TRANSFER_SRC)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED)
                        .push_next(&mut explicit)
                        .push_next(&mut external),
                    None,
                )
                .context("compressed dma-buf image")?;
            let fail = |err: anyhow::Error| {
                device.destroy_image(image, None);
                err
            };
            let needs = device.get_image_memory_requirements(image);
            if dmabuf_bytes > 0 && needs.size > dmabuf_bytes as u64 {
                return Err(fail(anyhow::anyhow!("image needs {} bytes, the dma-buf has {dmabuf_bytes}", needs.size)));
            }
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            self.fd_ext
                .get_memory_fd_properties(handle, lease.fd(), &mut fd_props)
                .context("vkGetMemoryFdPropertiesKHR")
                .map_err(fail)?;
            let types = instance.get_physical_device_memory_properties(physical).memory_type_count;
            let bits = needs.memory_type_bits & fd_props.memory_type_bits;
            let Some(type_index) = (0..types).find(|index| bits & (1 << index) != 0) else {
                return Err(fail(anyhow::anyhow!(
                    "no memory type for the compressed dma-buf (image {:#x}, fd {:#x})",
                    needs.memory_type_bits,
                    fd_props.memory_type_bits
                )));
            };
            let fd = libc::fcntl(lease.fd(), libc::F_DUPFD_CLOEXEC, 0);
            if fd < 0 {
                return Err(fail(anyhow::anyhow!("dup dma-buf: {}", std::io::Error::last_os_error())));
            }
            let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(handle).fd(fd);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let memory = match device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(type_index)
                    .push_next(&mut import)
                    .push_next(&mut dedicated),
                None,
            ) {
                Ok(memory) => memory,
                Err(err) => {
                    libc::close(fd);
                    return Err(fail(anyhow::anyhow!("import compressed dma-buf: {err}")));
                }
            };
            if let Err(err) = device.bind_image_memory(image, memory, 0) {
                device.free_memory(memory, None);
                return Err(fail(anyhow::anyhow!("bind compressed dma-buf: {err}")));
            }
            Ok(Resident::Image { image, memory })
        }
    }

    /// Call only while the GPU no longer reads any imported buffer or image.
    pub fn destroy(&mut self, device: &ash::Device) {
        for (_, resident) in self.cache.drain() {
            unsafe {
                match resident {
                    Resident::Buffer { buffer, memory } => {
                        device.destroy_buffer(buffer, None);
                        device.free_memory(memory, None);
                    }
                    Resident::Image { image, memory } => {
                        device.destroy_image(image, None);
                        device.free_memory(memory, None);
                    }
                }
            }
        }
    }
}
