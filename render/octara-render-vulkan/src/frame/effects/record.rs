use super::*;

impl Effects {
    pub(in crate::frame) fn record(
        &self,
        device: &Device,
        command: vk::CommandBuffer,
        graphics: &mut Graphics,
        output: &RenderTarget<'_>,
        plan: &Plan<'_>,
        push: FramePush,
    ) -> Result<Stats, VulkanError> {
        let mut recorder = Recorder {
            raw: &device.raw,
            command,
            graphics,
            output,
            effects: self,
            frame: plan.frame,
            mask: plan.mask,
            stats: Stats::default(),
        };
        for op in &plan.ops {
            match op {
                Op::Clear(layer, color) => recorder.clear(*layer, *color),
                Op::Draw(layer, range) => recorder.draw(*layer, range.clone(), push)?,
                Op::DisplayP3 { source, output } => recorder.display_p3(*source, *output, push)?,
                Op::Composite { into, source, opacity, clip } => recorder.composite(*into, *source, *opacity, *clip, push)?,
                Op::Blur { into, source, area, aperture, sigma, radius, tint, clip, style } => {
                    recorder.blur(*into, *source, *area, *aperture, *sigma, *radius, *tint, *clip, style, push)?;
                }
                Op::Custom { into, offscreen, destination, pass } => recorder.custom(*into, *offscreen, *destination, pass, push)?,
            }
        }
        Ok(recorder.stats)
    }
}

struct Recorder<'a> {
    raw: &'a ash::Device,
    command: vk::CommandBuffer,
    graphics: &'a mut Graphics,
    output: &'a RenderTarget<'a>,
    effects: &'a Effects,
    frame: FrameCommands<'a>,
    mask: Option<Layer>,
    stats: Stats,
}

impl Recorder<'_> {
    fn image(&self, layer: Layer) -> (vk::Image, vk::ImageView) {
        if let Some(key) = layer.scratch {
            let allocation = &self.effects.scratch[&key];
            (allocation.image.raw, allocation.image.view)
        } else {
            (self.output.image, self.output.view)
        }
    }

    fn slot(&self, layer: Layer) -> u32 {
        self.effects.scratch[&layer.scratch.expect("sampled offscreen target")].slot
    }

    fn transition(&self, layer: Layer, from: ImageAccess, to: ImageAccess) {
        let barriers = [memory::image_barrier(self.image(layer).0, COLOR, from, to)];
        // SAFETY: The effect stack tracks transitions for its command-buffer-owned images.
        unsafe { self.raw.cmd_pipeline_barrier2(self.command, &vk::DependencyInfo::default().image_memory_barriers(&barriers)) };
    }

    fn depth(&self, layer: Layer) -> Option<&Image> {
        self.effects.depth.get(&layer.scratch).map(|(depth, _)| depth)
    }

    fn depth_barrier(&self, layer: Layer, from: ImageAccess) {
        if let Some(depth) = self.depth(layer) {
            let barriers = [memory::image_barrier(depth.raw, DEPTH, from, RASTER_DEPTH)];
            // SAFETY: Starts or resumes the same ordered layer's depth attachment.
            unsafe { self.raw.cmd_pipeline_barrier2(self.command, &vk::DependencyInfo::default().image_memory_barriers(&barriers)) };
        }
    }

    fn begin(&mut self, layer: Layer, load: vk::AttachmentLoadOp, clear: [f32; 4]) {
        let region = vk::Rect2D::default().extent(layer.area.extent);
        let viewport = vk::Viewport::default().width(layer.area.extent.width as f32).height(layer.area.extent.height as f32).max_depth(1.0);
        let colors = [vk::RenderingAttachmentInfo::default()
            .image_view(self.image(layer).1)
            .image_layout(RASTER_COLOR.0)
            .load_op(load)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: clear } })];
        let depth = self.depth(layer).map(|depth| {
            vk::RenderingAttachmentInfo::default()
                .image_view(depth.view)
                .image_layout(RASTER_DEPTH.0)
                .load_op(load)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } })
        });
        let mut render = vk::RenderingInfo::default().render_area(region).layer_count(1).color_attachments(&colors);
        if let Some(depth) = &depth {
            render = render.depth_attachment(depth);
        }
        if load == vk::AttachmentLoadOp::LOAD {
            self.transition(layer, RASTER_COLOR, RASTER_COLOR);
            self.depth_barrier(layer, RASTER_DEPTH);
        }
        // SAFETY: Scratch extent covers the current ROI and the image has color attachment layout.
        unsafe {
            self.raw.cmd_begin_rendering(self.command, &render);
            self.raw.cmd_set_viewport(self.command, 0, &[viewport]);
            self.raw.cmd_set_scissor(self.command, 0, &[region]);
        }
        self.stats.passes += 1;
    }

    fn end(&self) {
        // SAFETY: Called only after begin for the same recorded rendering instance.
        unsafe { self.raw.cmd_end_rendering(self.command) };
    }

    fn clear(&mut self, layer: Layer, color: [f32; 4]) {
        self.transition(layer, DISCARD, RASTER_COLOR);
        self.depth_barrier(layer, DISCARD);
        self.begin(layer, vk::AttachmentLoadOp::CLEAR, color);
        self.end();
    }

    fn draw(&mut self, layer: Layer, range: Range<u32>, push: FramePush) -> Result<(), VulkanError> {
        if range.is_empty() {
            return Ok(());
        }
        let draws = self.frame.draws;
        let clips = self.frame.clip_nodes;
        let depth = self.depth(layer).is_some();
        let normal = self.graphics.draw_for_format(layer.format, false, depth)?;
        let cutout = if range.clone().any(|index| draws.at(index).kind == DrawKind::Cutout) {
            self.graphics.draw_for_format(layer.format, true, depth)?
        } else {
            normal
        };
        let mut first = range.start;
        let mut open = false;
        while first < range.end {
            let draw = draws.at(first);
            let is_cutout = draw.kind == DrawKind::Cutout;
            let deep = clip_is_deep(clips, draw.clip, layer.clip_stop);
            let mut end = first + 1;
            while end < range.end {
                let next = draws.at(end);
                if is_cutout != (next.kind == DrawKind::Cutout)
                    || next.clip != draw.clip && (deep || clip_is_deep(clips, next.clip, layer.clip_stop))
                {
                    break;
                }
                end += 1;
            }
            let pipeline = if is_cutout { cutout } else { normal };
            let mut draw_push = push;
            draw_push.cell[3] = layer.clip_stop;
            if deep {
                if open {
                    self.end();
                    open = false;
                }
                self.bind_mask(draw.clip, layer.clip_stop, &mut draw_push)?;
            }
            if !open {
                self.begin(layer, vk::AttachmentLoadOp::LOAD, [0.0; 4]);
                open = true;
            }
            self.encode_draw(pipeline, layer.push(draw_push), end - first, first);
            first = end;
        }
        self.end();
        Ok(())
    }

    fn encode_draw(&mut self, pipeline: vk::Pipeline, push: FramePush, instances: u32, first: u32) {
        self.graphics.textures.bind(self.command, self.graphics.layout);
        // SAFETY: The pipeline matches the active attachment format, and the slot owns the streams until completion.
        unsafe {
            self.raw.cmd_bind_pipeline(self.command, vk::PipelineBindPoint::GRAPHICS, pipeline);
            self.raw.cmd_push_constants(self.command, self.graphics.layout, GRAPHICS_STAGES, 0, bytemuck::bytes_of(&push));
            self.raw.cmd_draw(self.command, 6, instances, 0, first);
        }
        self.stats.draws += 1;
    }

    fn effect(&mut self, into: Layer, push: FramePush, replace: bool, load: vk::AttachmentLoadOp) -> Result<(), VulkanError> {
        let pipeline = self.graphics.effect_for_format(into.format, replace, self.depth(into).is_some())?;
        self.begin(into, load, [0.0; 4]);
        self.encode_draw(pipeline, into.push(push), 1, 0);
        self.end();
        Ok(())
    }

    fn composite(&mut self, into: Layer, source: Layer, opacity: f32, clip: u32, mut push: FramePush) -> Result<(), VulkanError> {
        self.transition(source, RASTER_COLOR, image_sampled());
        self.bind_mask(clip, into.clip_stop, &mut push)?;
        push.cell = [self.slot(source), 0, 0, clip];
        push.outline[2] = opacity.to_bits();
        push.outline_bounds = source.area.as_rect();
        push.curve_count = into.clip_stop;
        self.effect(into, push, false, vk::AttachmentLoadOp::LOAD)
    }

    fn display_p3(&mut self, source: Layer, output: Layer, mut push: FramePush) -> Result<(), VulkanError> {
        self.transition(source, RASTER_COLOR, image_sampled());
        self.transition(output, DISCARD, RASTER_COLOR);
        push.cell = [self.slot(source), 0, 7, CLIP_ROOT];
        push.outline_bounds = source.area.as_rect();
        self.effect(output, push, true, vk::AttachmentLoadOp::DONT_CARE)
    }

    fn copy_prefix(&self, source: Layer, area: Area, into: Layer) {
        let copy_src = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ);
        let copy_dst = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE);
        self.transition(source, RASTER_COLOR, copy_src);
        let region = area.intersect(source.area, 0);
        if region.offset != area.offset || region.extent != area.extent {
            let clear_dst = (copy_dst.0, vk::PipelineStageFlags2::CLEAR, vk::AccessFlags2::TRANSFER_WRITE);
            self.transition(into, DISCARD, clear_dst);
            // SAFETY: The prefix scratch has transfer destination usage and a compatible layout.
            unsafe {
                self.raw.cmd_clear_color_image(
                    self.command,
                    self.image(into).0,
                    copy_dst.0,
                    &vk::ClearColorValue { float32: [0.0; 4] },
                    &[memory::range(COLOR)],
                )
            };
            self.transition(into, clear_dst, copy_dst);
        } else {
            self.transition(into, DISCARD, copy_dst);
        }
        let regions = [vk::ImageCopy::default()
            .src_subresource(memory::layers(COLOR))
            .dst_subresource(memory::layers(COLOR))
            .src_offset(vk::Offset3D { x: region.offset.x - source.area.offset.x, y: region.offset.y - source.area.offset.y, z: 0 })
            .dst_offset(vk::Offset3D { x: region.offset.x - area.offset.x, y: region.offset.y - area.offset.y, z: 0 })
            .extent(vk::Extent3D { width: region.extent.width, height: region.extent.height, depth: 1 })];
        // SAFETY: Source and destination are distinct, identically formatted images covering the bounded ROI.
        if region.visible() {
            unsafe { self.raw.cmd_copy_image(self.command, self.image(source).0, copy_src.0, self.image(into).0, copy_dst.0, &regions) };
        }
        self.transition(source, copy_src, RASTER_COLOR);
        self.transition(into, copy_dst, image_sampled());
    }

    #[allow(clippy::too_many_arguments)]
    fn blur(
        &mut self,
        into: Layer,
        source: Layer,
        area: Area,
        aperture: [f32; 4],
        sigma: f32,
        radius: u32,
        tint: octara_render::frame::PackedColor,
        clip: u32,
        style: &BackdropStyle,
        mut push: FramePush,
    ) -> Result<(), VulkanError> {
        let original = Layer { scratch: Some(Scratch::Prefix(0, into.format)), area, ..into };
        self.copy_prefix(into, area, original);
        let mut sampled = if source.scratch == into.scratch {
            original
        } else {
            let parent = Layer { scratch: Some(Scratch::Prefix(1, source.format)), area, ..source };
            self.copy_prefix(source, area, parent);
            parent
        };
        push.outline_bounds = area.as_rect();
        push.outline = [radius, sigma.to_bits(), 0, 0];
        if radius > 0 {
            for index in 0..2 {
                let filtered = Layer { scratch: Some(Scratch::Filter(index)), area, format: LINEAR, clip_stop: CLIP_ROOT };
                self.transition(filtered, DISCARD, RASTER_COLOR);
                push.cell = [self.slot(sampled), 0, u32::from(index) + 1, CLIP_ROOT];
                self.effect(filtered, push, true, vk::AttachmentLoadOp::DONT_CARE)?;
                self.transition(filtered, RASTER_COLOR, image_sampled());
                sampled = filtered;
            }
        }
        push.cell = [self.slot(sampled), self.slot(original), 3, clip];
        push.outline = [style.blend_mode as u32, 0, tint[0], tint[1]];
        push.adjustments = [style.saturation, style.contrast, style.vibrancy, style.grain];
        push.details = [style.highlight, style.chromatic, 0.0, 0.0];
        push.curves = pack_float_pair(aperture[0], aperture[1]);
        push.media = pack_float_pair(aperture[2], aperture[3]);
        push.curve_count = into.clip_stop;
        self.bind_mask(clip, into.clip_stop, &mut push)?;
        self.effect(into, push, true, vk::AttachmentLoadOp::LOAD)
    }

    fn custom(
        &mut self,
        into: Layer,
        offscreen: Layer,
        destination: Area,
        pass: &custom_pass::Resolved<'_>,
        mut push: FramePush,
    ) -> Result<(), VulkanError> {
        let image = self.image(offscreen);
        let extend = |workgroups| custom_pass::VulkanCustomPassContext {
            device: self.raw,
            command_buffer: self.command,
            target: image.0,
            target_view: image.1,
            target_format: offscreen.format,
            extent: offscreen.area.extent,
            origin_px: destination.offset,
            binding: pass.binding,
            workgroups,
        };
        let load = if let Some(groups) = pass.workgroups {
            let dst = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::CLEAR, vk::AccessFlags2::TRANSFER_WRITE);
            let compute = (
                vk::ImageLayout::GENERAL,
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
            );
            self.transition(offscreen, DISCARD, dst);
            // SAFETY: The compute scratch image supports transfer and storage access.
            unsafe {
                self.raw.cmd_clear_color_image(
                    self.command,
                    image.0,
                    dst.0,
                    &vk::ClearColorValue { float32: [0.0; 4] },
                    &[memory::range(COLOR)],
                )
            };
            self.transition(offscreen, dst, compute);
            pass.encode(extend(Some(groups)))?;
            self.transition(offscreen, compute, RASTER_COLOR);
            vk::AttachmentLoadOp::LOAD
        } else {
            self.transition(offscreen, DISCARD, RASTER_COLOR);
            vk::AttachmentLoadOp::CLEAR
        };
        let context = extend(None);
        self.begin(offscreen, load, [0.0; 4]);
        let result = pass.encode(context);
        self.end();
        result?;
        self.transition(offscreen, RASTER_COLOR, image_sampled());
        self.bind_mask(pass.binding.clip_chain_id, into.clip_stop, &mut push)?;
        push.cell = [self.slot(offscreen), 0, 6, pass.binding.clip_chain_id];
        push.curve_count = into.clip_stop;
        push.outline = [pass.binding.transform_id, offscreen.area.extent.width, offscreen.area.extent.height, 0];
        push.outline_bounds = destination.as_rect();
        let [x0, y0, x1, y1] = pass.binding.rect;
        push.curves = pack_float_pair(x0, y0);
        push.media = pack_float_pair(x1, y1);
        self.effect(into, push, false, vk::AttachmentLoadOp::LOAD)
    }

    fn bind_mask(&mut self, mut clip: u32, stop: u32, push: &mut FramePush) -> Result<(), VulkanError> {
        let clips = self.frame.clip_nodes;
        if !clip_is_deep(clips, clip, stop) {
            return Ok(());
        }
        let mask = self.mask.expect("a deep clip chain has a scratch mask");
        let pipeline = self.graphics.mask_for_format(mask.format)?;
        self.transition(mask, DISCARD, RASTER_COLOR);
        self.begin(mask, vk::AttachmentLoadOp::CLEAR, [1.0; 4]);
        let mut mask_push = mask.push(*push);
        mask_push.outline_bounds = mask.area.as_rect();
        mask_push.curve_count = stop;
        while clip != CLIP_ROOT && clip != stop {
            mask_push.cell = [0, 0, 5, clip];
            let (parent, length) = advance_clip_batch(clips, clip, stop);
            mask_push.outline[0] = length;
            self.encode_draw(pipeline, mask_push, 1, 0);
            clip = parent;
        }
        self.end();
        self.transition(mask, RASTER_COLOR, image_sampled());
        push.details[2] = self.slot(mask) as f32;
        push.details[3] = 1.0;
        Ok(())
    }
}

fn pack_float_pair(first: f32, second: f32) -> u64 {
    u64::from(first.to_bits()) | (u64::from(second.to_bits()) << 32)
}
