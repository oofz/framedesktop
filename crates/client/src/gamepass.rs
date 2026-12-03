#![cfg(target_os = "linux")]
//! Vulkan side of the game look (G1): the small blur targets, the prep
//! passes that fill them, the composite pipelines, and GPU timing.
//!
//! Prep, once per frame before the first desktop draw:
//! NV12 -> quarter (luma box + bloom bright pass) -> eighth A (downsample)
//! -> eighth B (blur) -> eighth A (blur). The composite samples A once.

use std::cell::Cell;
use std::ffi::CString;
use std::time::Instant;

use anyhow::{Context, Result};
use ash::vk;

use crate::devlog;
use crate::gamelook::{Look, LOOK_BYTES};

/// Half float, so the clarity base does not band.
const TARGET_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
/// Timestamp pairs per command slot: prep, then up to three desktop draws.
const PAIRS: u32 = 4;
const QUERIES_PER_SLOT: u32 = PAIRS * 2;

struct Target {
    image: vk::Image,
    mem: vk::DeviceMemory,
    view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    width: u32,
    height: u32,
}

#[derive(Clone, Copy)]
struct Tally {
    on_frames: u32,
    on_prep_ms: f64,
    on_draw_ms: f64,
    off_frames: u32,
    off_draw_ms: f64,
    since: Instant,
}

struct Timer {
    pool: vk::QueryPool,
    period_ns: f64,
    mask: u64,
    written: [Cell<u32>; 2],
    draws: [Cell<u32>; 2],
    look_on: [Cell<bool>; 2],
    tally: Cell<Tally>,
}

pub struct GamePass {
    sampler: vk::Sampler,
    small_pass: vk::RenderPass,
    src_layout: vk::DescriptorSetLayout,
    desc_pool: vk::DescriptorPool,
    set_quarter: vk::DescriptorSet,
    set_a: vk::DescriptorSet,
    set_b: vk::DescriptorSet,
    prefilter_layout: vk::PipelineLayout,
    blur_layout: vk::PipelineLayout,
    composite_layout: vk::PipelineLayout,
    prefilter: vk::Pipeline,
    down: vk::Pipeline,
    blur: vk::Pipeline,
    composite_quad: vk::Pipeline,
    composite_mesh: vk::Pipeline,
    quarter: Option<Target>,
    eighth_a: Option<Target>,
    eighth_b: Option<Target>,
    size: (u32, u32),
    timer: Option<Timer>,
}

impl GamePass {
    /// `render_pass` and `nv12_layout` are the desktop's, so the composite
    /// draws where the desktop shader draws and reuses its NV12 set.
    pub fn new(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
        queue_family: u32,
        render_pass: vk::RenderPass,
        nv12_layout: vk::DescriptorSetLayout,
        srgb: bool,
    ) -> Result<Self> {
        unsafe {
            let sampler = device
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                        .max_lod(0.0)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                    None,
                )
                .context("game look sampler")?;
            let small_pass = small_render_pass(device)?;
            let bindings = [
                binding(0, vk::DescriptorType::SAMPLED_IMAGE),
                binding(1, vk::DescriptorType::SAMPLER),
            ];
            let src_layout = device
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .context("game look set layout")?;
            let desc_pool = device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default().max_sets(3).pool_sizes(&[
                        vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: 3 },
                        vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLER, descriptor_count: 3 },
                    ]),
                    None,
                )
                .context("game look descriptor pool")?;
            let sets = device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(desc_pool)
                        .set_layouts(&[src_layout, src_layout, src_layout]),
                )
                .context("game look descriptor sets")?;
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(LOOK_BYTES as u32)];
            let prefilter_layout = device
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default().set_layouts(&[nv12_layout]).push_constant_ranges(&push),
                    None,
                )
                .context("prefilter layout")?;
            let blur_layout = device
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[src_layout]), None)
                .context("blur layout")?;
            let composite_layout = device
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&[nv12_layout, src_layout])
                        .push_constant_ranges(&push),
                    None,
                )
                .context("composite layout")?;
            let look_fs = if srgb { "fs_look_srgb" } else { "fs_look" };
            let prefilter = pipeline(device, small_pass, prefilter_layout, &crate::gameshader::prefilter(), "fs_prefilter", false)?;
            let blur_src = crate::gameshader::blur();
            let down = pipeline(device, small_pass, blur_layout, &blur_src, "fs_down", false)?;
            let blur = pipeline(device, small_pass, blur_layout, &blur_src, "fs_blur", false)?;
            let composite_quad = pipeline(device, render_pass, composite_layout, &crate::gameshader::composite_quad(), look_fs, false)?;
            let composite_mesh = pipeline(device, render_pass, composite_layout, &crate::gameshader::composite_mesh(), look_fs, true)?;
            let timer = Timer::new(instance, physical, device, queue_family);
            devlog::action(format!("game look ready, gpu timing {}", if timer.is_some() { "on" } else { "unavailable" }));
            Ok(Self {
                sampler,
                small_pass,
                src_layout,
                desc_pool,
                set_quarter: sets[0],
                set_a: sets[1],
                set_b: sets[2],
                prefilter_layout,
                blur_layout,
                composite_layout,
                prefilter,
                down,
                blur,
                composite_quad,
                composite_mesh,
                quarter: None,
                eighth_a: None,
                eighth_b: None,
                size: (0, 0),
                timer,
            })
        }
    }

    /// Size the blur targets for a `width` x `height` stream.
    pub fn ensure_targets(&mut self, instance: &ash::Instance, physical: vk::PhysicalDevice, device: &ash::Device, width: u32, height: u32) -> Result<()> {
        if self.size == (width, height) && self.quarter.is_some() {
            return Ok(());
        }
        if width == 0 || height == 0 {
            return Ok(());
        }
        unsafe {
            if self.quarter.is_some() {
                // The other command slot may still sample the old targets.
                let _ = device.device_wait_idle();
            }
            for target in [self.quarter.take(), self.eighth_a.take(), self.eighth_b.take()].into_iter().flatten() {
                destroy_target(device, target);
            }
        }
        let quarter = target(instance, physical, device, self.small_pass, width.div_ceil(4), height.div_ceil(4))?;
        let eighth_a = target(instance, physical, device, self.small_pass, width.div_ceil(8), height.div_ceil(8))?;
        let eighth_b = target(instance, physical, device, self.small_pass, width.div_ceil(8), height.div_ceil(8))?;
        self.write_set(device, self.set_quarter, quarter.view);
        self.write_set(device, self.set_a, eighth_a.view);
        self.write_set(device, self.set_b, eighth_b.view);
        devlog::action(format!(
            "game look targets {}x{} and {}x{} for {width}x{height}",
            quarter.width, quarter.height, eighth_a.width, eighth_a.height
        ));
        self.quarter = Some(quarter);
        self.eighth_a = Some(eighth_a);
        self.eighth_b = Some(eighth_b);
        self.size = (width, height);
        Ok(())
    }

    /// Fold last use of this slot into the timing tally, log once a
    /// second, and reset its queries. The slot's fence must be signalled.
    pub fn begin_frame(&self, device: &ash::Device, cmd: vk::CommandBuffer, slot: usize) {
        let Some(timer) = &self.timer else {
            return;
        };
        timer.collect(device, slot);
        unsafe { device.cmd_reset_query_pool(cmd, timer.pool, slot as u32 * QUERIES_PER_SLOT, QUERIES_PER_SLOT) };
    }

    /// Record the four prep passes. Outside a render pass only. Returns
    /// false when there are no targets yet.
    pub fn record_prep(&self, device: &ash::Device, cmd: vk::CommandBuffer, slot: usize, nv12_set: vk::DescriptorSet, look: &Look) -> bool {
        let (Some(quarter), Some(a), Some(b)) = (&self.quarter, &self.eighth_a, &self.eighth_b) else {
            return false;
        };
        if let Some(timer) = &self.timer {
            timer.stamp(device, cmd, slot, 0, false);
        }
        let bytes = look.to_bytes();
        self.pass(device, cmd, quarter, self.prefilter, self.prefilter_layout, nv12_set, Some(&bytes));
        self.pass(device, cmd, a, self.down, self.blur_layout, self.set_quarter, None);
        self.pass(device, cmd, b, self.blur, self.blur_layout, self.set_a, None);
        self.pass(device, cmd, a, self.blur, self.blur_layout, self.set_b, None);
        if let Some(timer) = &self.timer {
            timer.stamp(device, cmd, slot, 0, true);
        }
        true
    }

    /// Composite pipeline and layout for the quad or the eye mesh.
    pub fn composite(&self, mesh: bool) -> (vk::Pipeline, vk::PipelineLayout) {
        (if mesh { self.composite_mesh } else { self.composite_quad }, self.composite_layout)
    }

    /// Bind the blur set and push the look. Set 0 is the caller's NV12 set.
    pub fn bind_look(&self, device: &ash::Device, cmd: vk::CommandBuffer, look: &Look) {
        unsafe {
            device.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.composite_layout, 1, &[self.set_a], &[]);
            device.cmd_push_constants(cmd, self.composite_layout, vk::ShaderStageFlags::FRAGMENT, 0, &look.to_bytes());
        }
    }

    /// Timestamp before a desktop draw. Outside a render pass only.
    pub fn draw_begin(&self, device: &ash::Device, cmd: vk::CommandBuffer, slot: usize, look_on: bool) -> Option<u32> {
        let timer = self.timer.as_ref()?;
        let pair = 1 + timer.draws[slot].get();
        if pair >= PAIRS {
            return None;
        }
        timer.draws[slot].set(pair);
        timer.look_on[slot].set(look_on);
        timer.stamp(device, cmd, slot, pair, false);
        Some(pair)
    }

    pub fn draw_end(&self, device: &ash::Device, cmd: vk::CommandBuffer, slot: usize, pair: u32) {
        if let Some(timer) = &self.timer {
            timer.stamp(device, cmd, slot, pair, true);
        }
    }

    pub fn destroy(mut self, device: &ash::Device) {
        unsafe {
            for target in [self.quarter.take(), self.eighth_a.take(), self.eighth_b.take()].into_iter().flatten() {
                destroy_target(device, target);
            }
            if let Some(timer) = &self.timer {
                device.destroy_query_pool(timer.pool, None);
            }
            for pipeline in [self.prefilter, self.down, self.blur, self.composite_quad, self.composite_mesh] {
                device.destroy_pipeline(pipeline, None);
            }
            for layout in [self.prefilter_layout, self.blur_layout, self.composite_layout] {
                device.destroy_pipeline_layout(layout, None);
            }
            device.destroy_descriptor_pool(self.desc_pool, None);
            device.destroy_descriptor_set_layout(self.src_layout, None);
            device.destroy_render_pass(self.small_pass, None);
            device.destroy_sampler(self.sampler, None);
        }
    }

    fn pass(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        target: &Target,
        pipeline: vk::Pipeline,
        layout: vk::PipelineLayout,
        set: vk::DescriptorSet,
        push: Option<&[u8; LOOK_BYTES]>,
    ) {
        let extent = vk::Extent2D { width: target.width, height: target.height };
        unsafe {
            device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.small_pass)
                    .framebuffer(target.framebuffer)
                    .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent }),
                vk::SubpassContents::INLINE,
            );
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
            if let Some(bytes) = push {
                device.cmd_push_constants(cmd, layout, vk::ShaderStageFlags::FRAGMENT, 0, bytes);
            }
            device.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: target.width as f32,
                    height: target.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            device.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
            device.cmd_draw(cmd, 3, 1, 0, 0);
            device.cmd_end_render_pass(cmd);
        }
    }

    fn write_set(&self, device: &ash::Device, set: vk::DescriptorSet, view: vk::ImageView) {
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
            device.update_descriptor_sets(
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
}

impl Timer {
    fn new(instance: &ash::Instance, physical: vk::PhysicalDevice, device: &ash::Device, queue_family: u32) -> Option<Self> {
        unsafe {
            let bits = instance
                .get_physical_device_queue_family_properties(physical)
                .get(queue_family as usize)?
                .timestamp_valid_bits;
            let period = instance.get_physical_device_properties(physical).limits.timestamp_period;
            if bits == 0 || !(period > 0.0) {
                return None;
            }
            let pool = device
                .create_query_pool(
                    &vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(QUERIES_PER_SLOT * 2),
                    None,
                )
                .ok()?;
            Some(Self {
                pool,
                period_ns: f64::from(period),
                mask: if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 },
                written: [Cell::new(0), Cell::new(0)],
                draws: [Cell::new(0), Cell::new(0)],
                look_on: [Cell::new(false), Cell::new(false)],
                tally: Cell::new(Tally {
                    on_frames: 0,
                    on_prep_ms: 0.0,
                    on_draw_ms: 0.0,
                    off_frames: 0,
                    off_draw_ms: 0.0,
                    since: Instant::now(),
                }),
            })
        }
    }

    fn stamp(&self, device: &ash::Device, cmd: vk::CommandBuffer, slot: usize, pair: u32, end: bool) {
        let query = slot as u32 * QUERIES_PER_SLOT + pair * 2 + u32::from(end);
        unsafe { device.cmd_write_timestamp(cmd, vk::PipelineStageFlags::BOTTOM_OF_PIPE, self.pool, query) };
        if end {
            self.written[slot].set(self.written[slot].get() | (1 << pair));
        }
    }

    fn pair_ms(&self, device: &ash::Device, slot: usize, pair: u32) -> Option<f64> {
        let mut ticks = [0u64; 2];
        let first = slot as u32 * QUERIES_PER_SLOT + pair * 2;
        unsafe {
            device
                .get_query_pool_results(self.pool, first, &mut ticks, vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT)
                .ok()?;
        }
        let delta = (ticks[1] & self.mask).wrapping_sub(ticks[0] & self.mask) & self.mask;
        Some(delta as f64 * self.period_ns / 1_000_000.0)
    }

    fn collect(&self, device: &ash::Device, slot: usize) {
        let written = self.written[slot].replace(0);
        let draws = self.draws[slot].replace(0);
        let look_on = self.look_on[slot].replace(false);
        let mut tally = self.tally.get();
        if written != 0 {
            let draw_ms: f64 = (1..=draws).filter(|pair| written & (1 << pair) != 0).filter_map(|pair| self.pair_ms(device, slot, pair)).sum();
            if look_on {
                tally.on_frames += 1;
                tally.on_draw_ms += draw_ms;
                if written & 1 != 0 {
                    tally.on_prep_ms += self.pair_ms(device, slot, 0).unwrap_or(0.0);
                }
            } else if draws > 0 {
                tally.off_frames += 1;
                tally.off_draw_ms += draw_ms;
            }
        }
        let elapsed = tally.since.elapsed().as_secs_f32();
        // Look-off seconds only log every ten, as the desktop baseline.
        if (tally.on_frames > 0 && elapsed >= 1.0) || elapsed >= 10.0 {
            if tally.on_frames > 0 {
                let n = f64::from(tally.on_frames);
                devlog::action(format!(
                    "game look gpu on {} frames prep {:.3} ms draw {:.3} ms total {:.3} ms",
                    tally.on_frames,
                    tally.on_prep_ms / n,
                    tally.on_draw_ms / n,
                    (tally.on_prep_ms + tally.on_draw_ms) / n
                ));
            }
            if tally.off_frames > 0 {
                devlog::action(format!(
                    "game look gpu off {} frames desktop draw {:.3} ms",
                    tally.off_frames,
                    tally.off_draw_ms / f64::from(tally.off_frames)
                ));
            }
            tally = Tally { on_frames: 0, on_prep_ms: 0.0, on_draw_ms: 0.0, off_frames: 0, off_draw_ms: 0.0, since: Instant::now() };
        }
        self.tally.set(tally);
    }
}

fn small_render_pass(device: &ash::Device) -> Result<vk::RenderPass> {
    let dependencies = [
        vk::SubpassDependency {
            src_subpass: vk::SUBPASS_EXTERNAL,
            dst_subpass: 0,
            src_stage_mask: vk::PipelineStageFlags::FRAGMENT_SHADER,
            dst_stage_mask: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            src_access_mask: vk::AccessFlags::SHADER_READ,
            dst_access_mask: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            dependency_flags: vk::DependencyFlags::empty(),
        },
        vk::SubpassDependency {
            src_subpass: 0,
            dst_subpass: vk::SUBPASS_EXTERNAL,
            src_stage_mask: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            dst_stage_mask: vk::PipelineStageFlags::FRAGMENT_SHADER,
            src_access_mask: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            dst_access_mask: vk::AccessFlags::SHADER_READ,
            dependency_flags: vk::DependencyFlags::empty(),
        },
    ];
    unsafe {
        device
            .create_render_pass(
                &vk::RenderPassCreateInfo::default()
                    .attachments(&[vk::AttachmentDescription {
                        format: TARGET_FORMAT,
                        samples: vk::SampleCountFlags::TYPE_1,
                        load_op: vk::AttachmentLoadOp::DONT_CARE,
                        store_op: vk::AttachmentStoreOp::STORE,
                        stencil_load_op: vk::AttachmentLoadOp::DONT_CARE,
                        stencil_store_op: vk::AttachmentStoreOp::DONT_CARE,
                        initial_layout: vk::ImageLayout::UNDEFINED,
                        final_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        ..Default::default()
                    }])
                    .subpasses(&[vk::SubpassDescription::default()
                        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
                        .color_attachments(&[vk::AttachmentReference {
                            attachment: 0,
                            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                        }])])
                    .dependencies(&dependencies),
                None,
            )
            .context("game look render pass")
    }
}

fn target(instance: &ash::Instance, physical: vk::PhysicalDevice, device: &ash::Device, pass: vk::RenderPass, width: u32, height: u32) -> Result<Target> {
    let width = width.max(1);
    let height = height.max(1);
    unsafe {
        let image = device
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(TARGET_FORMAT)
                    .extent(vk::Extent3D { width, height, depth: 1 })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED)
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )
            .context("game look image")?;
        let req = device.get_image_memory_requirements(image);
        let mem_type = crate::layer::memory_type(instance, physical, req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        let mem = device
            .allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mem_type), None)
            .context("game look memory")?;
        device.bind_image_memory(image, mem, 0).context("bind game look image")?;
        let view = device
            .create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(TARGET_FORMAT)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    }),
                None,
            )
            .context("game look view")?;
        let framebuffer = device
            .create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(pass)
                    .attachments(&[view])
                    .width(width)
                    .height(height)
                    .layers(1),
                None,
            )
            .context("game look framebuffer")?;
        Ok(Target { image, mem, view, framebuffer, width, height })
    }
}

unsafe fn destroy_target(device: &ash::Device, target: Target) {
    device.destroy_framebuffer(target.framebuffer, None);
    device.destroy_image_view(target.view, None);
    device.destroy_image(target.image, None);
    device.free_memory(target.mem, None);
}

fn binding(index: u32, ty: vk::DescriptorType) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(index)
        .descriptor_type(ty)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::FRAGMENT)
}

fn pipeline(device: &ash::Device, render_pass: vk::RenderPass, layout: vk::PipelineLayout, wgsl: &str, fs: &str, mesh: bool) -> Result<vk::Pipeline> {
    let words = crate::layer::spirv(wgsl).with_context(|| format!("game look shader {fs}"))?;
    let module = unsafe { device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None) }.context("game look module")?;
    let vs_name = CString::new("vs").unwrap();
    let fs_name = CString::new(fs).unwrap();
    let stages = [
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(module).name(&vs_name),
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(module).name(&fs_name),
    ];
    let vertex_bindings = [vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(crate::meshgpu::VERTEX_STRIDE)
        .input_rate(vk::VertexInputRate::VERTEX)];
    let vertex_attributes = [
        vk::VertexInputAttributeDescription::default().location(0).binding(0).format(vk::Format::R32G32B32A32_SFLOAT).offset(0),
        vk::VertexInputAttributeDescription::default().location(1).binding(0).format(vk::Format::R32G32_SFLOAT).offset(16),
    ];
    let vertex_input = if mesh {
        vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_bindings)
            .vertex_attribute_descriptions(&vertex_attributes)
    } else {
        vk::PipelineVertexInputStateCreateInfo::default()
    };
    let attachments = [vk::PipelineColorBlendAttachmentState {
        color_write_mask: vk::ColorComponentFlags::R | vk::ColorComponentFlags::G | vk::ColorComponentFlags::B | vk::ColorComponentFlags::A,
        ..Default::default()
    }];
    let result = unsafe {
        device.create_graphics_pipelines(
            vk::PipelineCache::null(),
            &[vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST))
                .viewport_state(&vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1))
                .rasterization_state(
                    &vk::PipelineRasterizationStateCreateInfo::default()
                        .polygon_mode(vk::PolygonMode::FILL)
                        .cull_mode(vk::CullModeFlags::NONE)
                        .line_width(1.0),
                )
                .multisample_state(&vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1))
                .color_blend_state(&vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments))
                .dynamic_state(&vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]))
                .layout(layout)
                .render_pass(render_pass)
                .subpass(0)],
            None,
        )
    };
    unsafe { device.destroy_shader_module(module, None) };
    result
        .map_err(|(_pipes, err)| anyhow::anyhow!("game look pipeline {fs}: {err:?}"))?
        .into_iter()
        .next()
        .context("game look pipeline list")
}
