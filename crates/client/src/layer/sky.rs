//! Lazy-compiled Vulkan sky-dome pipeline cache for the standalone OpenXR client.

use std::ffi::CString;

use anyhow::{Context, Result};
use ash::vk;

use crate::devlog;
use crate::grab::{Quat, Vec3};

use super::shaders::spirv;
use super::sky_wgsl::{sky_wgsl, SKY_SHADER_COUNT};

/// 64-byte push constant payload matching `SkyPush` in `sky_wgsl.rs`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SkyPush {
    pub right: [f32; 4],
    pub up: [f32; 4],
    pub fwd: [f32; 4],
    pub params: [f32; 4],
}

impl SkyPush {
    /// Build ray-space camera basis + asymmetric OpenXR FOV tangents for one eye.
    pub fn from_eye(eye_quat: Quat, fov: (f32, f32, f32, f32), time_s: f32, srgb_swap: bool) -> Self {
        let right = eye_quat.rotate(Vec3::new(1.0, 0.0, 0.0));
        let up = eye_quat.rotate(Vec3::new(0.0, 1.0, 0.0));
        let fwd = eye_quat.rotate(Vec3::new(0.0, 0.0, -1.0));
        Self {
            right: [right.x, right.y, right.z, fov.0.tan()],
            up: [up.x, up.y, up.z, fov.1.tan()],
            fwd: [fwd.x, fwd.y, fwd.z, fov.3.tan()],
            params: [fov.2.tan(), time_s, if srgb_swap { 1.0 } else { 0.0 }, 0.0],
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self) as *const u8,
                std::mem::size_of::<Self>(),
            )
        }
    }
}

#[derive(Clone, Copy)]
enum SlotState {
    Unbuilt,
    Ready(vk::Pipeline),
    Failed,
}

pub(super) struct SkyPass {
    layout: vk::PipelineLayout,
    slots: [SlotState; SKY_SHADER_COUNT],
}

impl SkyPass {
    pub(super) fn new(device: &ash::Device) -> Result<Self> {
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(std::mem::size_of::<SkyPush>() as u32)];
        let layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push),
                None,
            )
        }
        .context("sky pipeline layout")?;
        Ok(Self {
            layout,
            slots: [SlotState::Unbuilt; SKY_SHADER_COUNT],
        })
    }

    /// Lazily compile and cache the graphics pipeline for `theme` (`1..=SKY_SHADER_COUNT`).
    pub(super) fn pipeline_for(
        &mut self,
        device: &ash::Device,
        render_pass: vk::RenderPass,
        theme: u8,
    ) -> Option<vk::Pipeline> {
        let idx = (theme as usize).checked_sub(1)?;
        if idx >= SKY_SHADER_COUNT {
            return None;
        }
        match self.slots[idx] {
            SlotState::Ready(pipe) => Some(pipe),
            SlotState::Failed => None,
            SlotState::Unbuilt => match build_sky_pipeline(device, render_pass, self.layout, theme) {
                Ok(pipe) => {
                    devlog::action(format!("compiled standalone sky theme {theme}"));
                    self.slots[idx] = SlotState::Ready(pipe);
                    Some(pipe)
                }
                Err(err) => {
                    devlog::error(format!("standalone sky theme {theme} failed: {err:#}"));
                    self.slots[idx] = SlotState::Failed;
                    None
                }
            },
        }
    }

    /// Record the fullscreen sky-dome triangle inside an already-begun render pass.
    pub(super) fn record_in_pass(
        &mut self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        render_pass: vk::RenderPass,
        width: u32,
        height: u32,
        theme: u8,
        push: &SkyPush,
    ) {
        let Some(pipe) = self.pipeline_for(device, render_pass, theme) else {
            return;
        };
        unsafe {
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
            device.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                push.as_bytes(),
            );
            device.cmd_set_viewport(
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
            device.cmd_set_scissor(
                cmd,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D { width, height },
                }],
            );
            device.cmd_draw(cmd, 3, 1, 0, 0);
        }
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        unsafe {
            for slot in &mut self.slots {
                if let SlotState::Ready(pipe) = *slot {
                    device.destroy_pipeline(pipe, None);
                }
                *slot = SlotState::Unbuilt;
            }
            if self.layout != vk::PipelineLayout::null() {
                device.destroy_pipeline_layout(self.layout, None);
                self.layout = vk::PipelineLayout::null();
            }
        }
    }
}

fn build_sky_pipeline(
    device: &ash::Device,
    render_pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    theme: u8,
) -> Result<vk::Pipeline> {
    let wgsl = sky_wgsl(theme).context("unknown sky theme")?;
    let words = spirv(&wgsl)?;
    let module = unsafe {
        device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
    }
    .context("sky shader module")?;
    let vs_name = CString::new("vs_sky").unwrap();
    let fs_name = CString::new("fs_sky").unwrap();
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
                .viewport_state(
                    &vk::PipelineViewportStateCreateInfo::default()
                        .viewport_count(1)
                        .scissor_count(1),
                )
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
                .layout(layout)
                .render_pass(render_pass)
                .subpass(0)],
            None,
        )
    }
    .map_err(|(_pipes, err)| anyhow::anyhow!("sky pipeline {err:?}"))?
    .into_iter()
    .next()
    .context("sky pipeline list")?;
    unsafe { device.destroy_shader_module(module, None) };
    Ok(pipeline)
}
