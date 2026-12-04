//! Texture uploads, staging copies, DMA-BUF zero-copy NV12/Q08C import, mip
//! generation, and descriptor set updates for `Gpu`.

use anyhow::Result;
use ash::vk::{self, Handle};

use super::vkhelp::image;
use super::{Gpu, CURSOR_TEX, UI_H, UI_W};
use crate::devlog;

impl Gpu {
    pub fn upload_rgba(&mut self, slot: usize, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
        self.ensure_rgba(width, height)?;
        self.copy_and_sample(slot, rgba, width, height, self.rgba_image, 1)?;
        self.write_rgba_set();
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
                crate::decode_dmabuf::BufferKind::Linear(layout) => {
                    match importer.buffer(&self.instance, &self.device, physical, lease) {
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
                    }
                }
                crate::decode_dmabuf::BufferKind::Compressed(layout) => {
                    match importer.image(&self.instance, &self.device, physical, lease) {
                        Ok(image) => {
                            self.upload_compressed(slot, frame.width, frame.height, image, layout)?;
                            self.slot_lease[slot] = Some(lease.clone());
                            zero_copy = true;
                        }
                        Err(err) => {
                            devlog::error(format!(
                                "compressed dma-buf import failed, falling back to linear NV12: {err:#}"
                            ));
                            crate::decode_dmabuf::reject_compressed();
                        }
                    }
                }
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
    fn upload_nv12_buffer(
        &mut self,
        slot: usize,
        width: u32,
        height: u32,
        buffer: vk::Buffer,
        layout: crate::decode_dmabuf::Nv12Layout,
    ) -> Result<()> {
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
                &[ownership(
                    vk::QUEUE_FAMILY_FOREIGN_EXT,
                    self.queue_family,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::TRANSFER_READ,
                )],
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
                &[ownership(
                    self.queue_family,
                    vk::QUEUE_FAMILY_FOREIGN_EXT,
                    vk::AccessFlags::TRANSFER_READ,
                    vk::AccessFlags::empty(),
                )],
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
            src_subresource: vk::ImageSubresourceLayers {
                aspect_mask: aspect,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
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
                    &[barrier(
                        level - 1,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    )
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
                &[barrier(
                    levels - 1,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ)],
            );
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
        let (image, mem, view) = image(
            &self.instance,
            &self.device,
            self.physical(),
            width,
            height,
            self.rgba_format(),
            1,
        )?;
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
        let (y_image, y_mem, y_view) = image(
            &self.instance,
            &self.device,
            self.physical(),
            width,
            height,
            vk::Format::R8_UNORM,
            levels,
        )?;
        let (uv_image, uv_mem, uv_view) = image(
            &self.instance,
            &self.device,
            self.physical(),
            width / 2,
            height / 2,
            vk::Format::R8G8_UNORM,
            levels,
        )?;
        self.y_image = y_image;
        self.y_mem = y_mem;
        self.y_view = y_view;
        self.uv_image = uv_image;
        self.uv_mem = uv_mem;
        self.uv_view = uv_view;
        self.nv12_size = (width, height);
        Ok(())
    }

    fn copy_and_sample(
        &mut self,
        slot: usize,
        src: &[u8],
        width: u32,
        height: u32,
        image: vk::Image,
        _bpp: u32,
    ) -> Result<()> {
        let tight = (width as usize) * (height as usize) * 4;
        self.copy_bytes(slot, &src[..tight.min(src.len())], image, width, height, width, 4)
    }

    fn copy_plane(
        &mut self,
        slot: usize,
        src: &[u8],
        image: vk::Image,
        width: u32,
        height: u32,
        stride: u32,
        bpp: u32,
    ) -> Result<()> {
        self.copy_bytes(slot, src, image, width, height, stride, bpp)
    }

    fn copy_bytes(
        &mut self,
        slot: usize,
        src: &[u8],
        image: vk::Image,
        width: u32,
        height: u32,
        stride: u32,
        bpp: u32,
    ) -> Result<()> {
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
    fn record_copy(
        &self,
        slot: usize,
        buffer: vk::Buffer,
        offset: u64,
        image: vk::Image,
        width: u32,
        height: u32,
        row_length: u32,
    ) {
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
                &[barrier(
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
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
