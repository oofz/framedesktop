//! Vulkan resource-creation helpers: pipelines, descriptor bindings, host
//! staging buffers, device-local sampled images, and memory type lookup.

use std::ffi::CString;

use anyhow::{Context, Result};
use ash::vk;

use super::shaders::{spirv, NV12_WGSL, RGBA_WGSL};

pub(super) fn pipeline(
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
                    &vk::PipelineInputAssemblyStateCreateInfo::default()
                        .topology(vk::PrimitiveTopology::TRIANGLE_LIST),
                )
                .viewport_state(&vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1))
                .rasterization_state(
                    &vk::PipelineRasterizationStateCreateInfo::default()
                        .polygon_mode(vk::PolygonMode::FILL)
                        .cull_mode(vk::CullModeFlags::NONE)
                        .line_width(1.0),
                )
                .multisample_state(
                    &vk::PipelineMultisampleStateCreateInfo::default()
                        .rasterization_samples(vk::SampleCountFlags::TYPE_1),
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

pub(super) fn host_buffer(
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
        let mem_type = memory_type(
            instance,
            physical,
            req.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
        let memory = device
            .allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(mem_type),
                None,
            )
            .context("staging memory")?;
        device.bind_buffer_memory(buffer, memory, 0).context("bind staging")?;
        let ptr = device
            .map_memory(memory, 0, size as u64, vk::MemoryMapFlags::empty())
            .context("map staging")?;
        Ok((buffer, memory, ptr as *mut u8))
    }
}

pub(super) fn image(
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
                    .usage(
                        vk::ImageUsageFlags::TRANSFER_DST
                            | vk::ImageUsageFlags::TRANSFER_SRC
                            | vk::ImageUsageFlags::SAMPLED,
                    )
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )
            .context("image")?;
        let req = device.get_image_memory_requirements(image);
        let mem_type = memory_type(instance, physical, req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        let memory = device
            .allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(mem_type),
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

pub(crate) fn memory_type(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    bits: u32,
    flags: vk::MemoryPropertyFlags,
) -> Result<u32> {
    let props = unsafe { instance.get_physical_device_memory_properties(physical) };
    for index in 0..props.memory_type_count {
        if bits & (1 << index) != 0 && props.memory_types[index as usize].property_flags.contains(flags) {
            return Ok(index);
        }
    }
    anyhow::bail!("no memory type")
}
