//! Ordered frame operations and per-slot scratch targets.

mod scratch;
pub(super) use scratch::Scratch;
use scratch::{Rect, blur_region, format_slot, frame_draws, group_format, is_cutout, pointwise};

use super::{Drawing, TargetUniforms, custom, pipeline::Pass};
use crate::{
    MetalError,
    submit::{FrameEncoder, RenderEncoder, RenderProfile},
    target::{self, Device, Texture},
};
use bytemuck::{Pod, Zeroable, bytes_of};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_render::frame::{BackdropStyle, CLIP_ROOT, PassOp};

struct Scope<'a> {
    target: Option<&'a Texture>,
    area: Rect,
    clear: [f64; 4],
    loaded: bool,
    group: Option<Group>,
    mask: Option<&'a Texture>,
    mask_loaded: bool,
}

#[derive(Clone, Copy)]
struct Group {
    opacity: f32,
    clip: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GroupComposite {
    rect: [u32; 4],
    target_origin: [u32; 2],
    opacity: f32,
    scale: f32,
    clip: u32,
    clip_stop: u32,
    _pad: [u32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurFilter {
    region: [u32; 4],
    domain: [u32; 4],
    sigma: f32,
    vertical: u32,
    _pad: [u32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurComposite {
    region: [u32; 4],
    target_origin: [u32; 2],
    shifts: [f32; 2],
    levels: [f32; 4],
    rect: [f32; 4],
    scale: f32,
    clip: u32,
    tint: u32,
    blend: u32,
    clip_stop: u32,
    _pad: u32,
    sample_extent: [u32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct KawaseFilter {
    input_origin: [u32; 2],
    input_size: [u32; 2],
    output_size: [u32; 2],
    tap: f32,
    up: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CustomComposite {
    rect: [f32; 4],
    area: [u32; 2],
    offset: [u32; 2],
    transform: u32,
    clip: u32,
    scale: f32,
    clip_stop: u32,
}

type Fence = ProtocolObject<dyn MTLFence>;

impl Drawing<'_> {
    pub(super) fn effects(&self, frame: &impl FrameEncoder, mut passes: u32, mut draws: u32) -> Result<(u32, u32), MetalError> {
        let extent = Rect::viewport_area(&self.view);
        let scratch = self.slot.scratch.root_active.then(|| self.slot.scratch.root.as_ref().expect("Metal readable root target"));
        let root = scratch.unwrap_or(self.target);
        let format = root.pixelFormat();
        let wide_gamut = self.target.pixelFormat() == MTLPixelFormat::RGBA16Float;
        let mut domains = vec![(extent, format)];
        let mut scopes =
            vec![Scope { target: Some(root), area: extent, clear: self.clear, loaded: false, group: None, mask: None, mask_loaded: false }];
        for op in self.view.streams.pass_ops {
            match op {
                PassOp::DrawSpan(span) if !span.is_empty() => {
                    let scope = scopes.last_mut().expect("frame draw scope");
                    if let Some(target) = scope.target {
                        let mut first = span.start as usize;
                        for run in frame_draws(&self.view, span).chunk_by(|left, right| is_cutout(left) == is_cutout(right)) {
                            let cutout = is_cutout(&run[0]);
                            let encoder = if cutout {
                                let depth = self.slot.scratch.depth.as_deref().expect("Metal cutout depth");
                                begin_pass(frame, scope, Some(depth), &self.slot.fence, passes != 0)?
                            } else {
                                begin(frame, scope, &self.slot.fence, passes != 0)?
                            };
                            let pass = if cutout { Pass::Cutout } else { Pass::Draw };
                            encoder.set_pipeline(self.pipelines.get(target.pixelFormat(), pass, wide_gamut)?.as_ref());
                            if cutout {
                                encoder.set_depth(&self.pipelines.write_depth);
                            }
                            self.bind_draw(&encoder, scope);
                            encoder.draw_instances(6, first, run.len());
                            draws += 1;
                            finish(encoder, &self.slot.fence);
                            passes += 1;

                            if cutout && scope.mask.is_some() {
                                let encoder = begin_mask(frame, scope, &self.slot.fence)?;
                                encoder.set_pipeline(self.pipelines.get(MTLPixelFormat::R8Unorm, Pass::CutoutMask, false)?.as_ref());
                                self.bind_draw(&encoder, scope);
                                encoder.draw_instances(6, first, run.len());
                                draws += 1;
                                finish(encoder, &self.slot.fence);
                                passes += 1;
                            }
                            first += run.len();
                        }
                    }
                }
                PassOp::BeginGroup { rect, opacity, clip_chain_id, target_format, .. } => {
                    let (parent, format) = *domains.last().expect("frame group parent");
                    let area = Rect::from_logical(*rect, self.view.header.scale).intersect(parent);
                    let format = group_format(*target_format, format)?;
                    let target = (!area.empty()).then(|| {
                        self.slot.scratch.groups[scopes.len() - 1][format_slot(format)].as_ref().expect("allocated Metal group target")
                    });
                    let group = Group { opacity: *opacity, clip: *clip_chain_id };
                    let mask = self.slot.scratch.masks.get(scopes.len() - 1).and_then(Option::as_ref);
                    scopes.push(Scope { target, area, clear: [0.0; 4], loaded: false, group: Some(group), mask, mask_loaded: false });
                    domains.push((area, format));
                }
                PassOp::EndGroup => {
                    let child = scopes.pop().expect("balanced frame group");
                    domains.pop();
                    let parent = scopes.last_mut().expect("frame group parent");
                    if let (true, Some(source), Some(target)) = (child.loaded, child.target, parent.target) {
                        let group = child.group.expect("frame group parameters");
                        if let (true, Some(mask)) = (child.mask_loaded, child.mask) {
                            let encoder = begin(frame, parent, &self.slot.fence, passes != 0)?;
                            encoder.set_pipeline(self.pipelines.get(target.pixelFormat(), Pass::GroupErase, false)?.as_ref());
                            self.bind_group(&encoder, mask, child.area, parent, group);
                            draws += 1;
                            finish(encoder, &self.slot.fence);
                            passes += 1;
                            if parent.mask.is_some() {
                                let encoder = begin_mask(frame, parent, &self.slot.fence)?;
                                encoder.set_pipeline(self.pipelines.get(MTLPixelFormat::R8Unorm, Pass::GroupMask, false)?.as_ref());
                                self.bind_group(&encoder, mask, child.area, parent, group);
                                draws += 1;
                                finish(encoder, &self.slot.fence);
                                passes += 1;
                            }
                        }
                        let encoder = begin(frame, parent, &self.slot.fence, passes != 0)?;
                        encoder.set_pipeline(self.pipelines.get(target.pixelFormat(), Pass::Group, wide_gamut)?.as_ref());
                        self.bind_group(&encoder, source, child.area, parent, group);
                        draws += 1;
                        finish(encoder, &self.slot.fence);
                        passes += 1;
                    }
                }
                PassOp::BackdropBlur { rect, sigma_px, clip_chain_id, tint, style, flags } => {
                    let Some((region, source)) = blur_region(&domains, *rect, *sigma_px, *flags, self.view.header.scale) else { continue };
                    let (sample, sample_extent, composite) = if pointwise(*sigma_px, *style, *flags) {
                        (None, region.size().map(|v| v as u32), Pass::PointwiseBackdrop)
                    } else {
                        if !scopes[source].loaded {
                            let encoder = begin(frame, &mut scopes[source], &self.slot.fence, passes != 0)?;
                            finish(encoder, &self.slot.fence);
                            passes += 1;
                        }
                        let (texture, size, work) = self.filter_backdrop(frame, &scopes[source], region, *sigma_px)?;
                        passes += work;
                        draws += work;
                        (Some(texture), size, Pass::Backdrop)
                    };
                    let current = scopes.last_mut().expect("current Metal backdrop target");
                    let target = current.target.expect("visible Metal backdrop");
                    let encoder = begin(frame, current, &self.slot.fence, passes != 0)?;
                    encoder.set_pipeline(self.pipelines.get(target.pixelFormat(), composite, wide_gamut)?.as_ref());
                    encoder.set_fragment_buffer(0, &self.slot.bindings, 0);
                    self.slot.clips.bind(&encoder);
                    if let Some(sample) = sample {
                        encoder.set_fragment_texture(0, sample);
                    }
                    let BackdropStyle { saturation, contrast, vibrancy, grain, highlight, chromatic, blend_mode } = *style;
                    encoder.set_fragment_bytes(
                        1,
                        bytes_of(&BlurComposite {
                            region: region.0,
                            target_origin: current.area.origin(),
                            shifts: [highlight, chromatic],
                            levels: [saturation, contrast, vibrancy, grain],
                            rect: *rect,
                            scale: self.view.header.scale,
                            clip: *clip_chain_id,
                            tint: *tint,
                            blend: u32::from(blend_mode as u8),
                            clip_stop: current.group.map_or(CLIP_ROOT, |group| group.clip),
                            _pad: 0,
                            sample_extent,
                        }),
                    );
                    encoder.draw_triangles(3);
                    draws += 1;
                    finish(encoder, &self.slot.fence);
                    passes += 1;
                }
                PassOp::CustomPass { pass_id } => {
                    let current = scopes.last_mut().expect("current Metal custom target");
                    let Some(target) = current.target else { continue };
                    let binding = self.assets.custom_pass(*pass_id).ok_or("Metal custom pass binding is missing")?;
                    let [w, h] = custom::extent(&self.view, binding)?;
                    if w == 0 || h == 0 {
                        continue;
                    }
                    let canvas = self.slot.scratch.canvas.as_ref().expect("Metal custom canvas allocation");
                    let area = custom::render(frame, canvas, binding, &self.slot.fence, &self.view, wide_gamut, (&mut passes, &mut draws))?;
                    let encoder = begin(frame, current, &self.slot.fence, true)?;
                    encoder.set_pipeline(self.pipelines.get(target.pixelFormat(), Pass::Custom, wide_gamut)?.as_ref());
                    encoder.set_fragment_buffer(0, &self.slot.bindings, 0);
                    self.slot.clips.bind(&encoder);
                    encoder.set_fragment_texture(0, canvas);
                    encoder.set_fragment_bytes(
                        1,
                        bytes_of(&CustomComposite {
                            rect: binding.rect,
                            area,
                            offset: current.area.origin(),
                            transform: binding.transform_id,
                            clip: binding.clip_chain_id,
                            scale: self.view.header.scale,
                            clip_stop: current.group.map_or(CLIP_ROOT, |group| group.clip),
                        }),
                    );
                    encoder.draw_triangles(3);
                    draws += 1;
                    finish(encoder, &self.slot.fence);
                    passes += 1;
                }
                _ => {}
            }
        }
        if !scopes[0].loaded {
            let encoder = begin(frame, &mut scopes[0], &self.slot.fence, passes != 0)?;
            finish(encoder, &self.slot.fence);
            passes += 1;
        }
        if let Some(scratch) = scratch {
            let mut drawable = Scope {
                target: Some(self.target),
                area: extent,
                clear: self.clear,
                loaded: false,
                group: None,
                mask: None,
                mask_loaded: false,
            };
            let encoder = begin(frame, &mut drawable, &self.slot.fence, true)?;
            encoder.set_pipeline(self.pipelines.get(self.target.pixelFormat(), Pass::Copy, wide_gamut)?.as_ref());
            encoder.set_fragment_texture(0, scratch);
            encoder.draw_triangles(3);
            draws += 1;
            finish(encoder, &self.slot.fence);
            passes += 1;
        }
        Ok((passes, draws))
    }

    fn filter_backdrop(
        &self,
        frame: &impl FrameEncoder,
        source: &Scope<'_>,
        region: Rect,
        sigma: f32,
    ) -> Result<(&Texture, [u32; 2], u32), MetalError> {
        let [width, height] = region.size().map(|v| v as u32);
        let extent = [width, height];
        let mut input = source.target.expect("Metal backdrop source");
        let [a, b] = self.slot.scratch.filter.each_ref().map(|texture| texture.as_ref().expect("Metal backdrop filter scratch"));
        if sigma > 4.0 {
            let half = extent.map(|n| n.div_ceil(2));
            let quarter = extent.map(|n| n.div_ceil(4));
            let source_origin = source.area.origin();
            let origin = region.origin();
            let mut input_origin = [origin[0] - source_origin[0], origin[1] - source_origin[1]];
            let mut input_size = extent;
            let tap = (3.0 * sigma).clamp(12.0, 256.0) / 8.0;
            for (up, (output, size)) in [(a, half), (b, quarter), (a, half)].into_iter().enumerate() {
                self.filter_pass(
                    frame,
                    input,
                    output,
                    size,
                    Pass::Kawase,
                    bytes_of(&KawaseFilter { input_origin, input_size, output_size: size, tap, up: u32::from(up == 2) }),
                )?;
                input = output;
                input_origin = [0; 2];
                input_size = size;
            }
            return Ok((a, half, 3));
        }

        for (vertical, output) in [a, b].into_iter().enumerate() {
            self.filter_pass(
                frame,
                input,
                output,
                extent,
                Pass::Filter,
                bytes_of(&BlurFilter { region: region.0, domain: source.area.0, sigma, vertical: vertical as u32, _pad: [0; 2] }),
            )?;
            input = output;
        }
        Ok((b, extent, 2))
    }

    fn filter_pass(
        &self,
        frame: &impl FrameEncoder,
        input: &Texture,
        output: &Texture,
        [width, height]: [u32; 2],
        pipeline: Pass,
        params: &[u8],
    ) -> Result<(), MetalError> {
        let mut scope = Scope {
            target: Some(output),
            area: Rect([0, 0, width, height]),
            clear: [0.0; 4],
            loaded: false,
            group: None,
            mask: None,
            mask_loaded: false,
        };
        let encoder = begin(frame, &mut scope, &self.slot.fence, true)?;
        encoder.set_pipeline(self.pipelines.get(MTLPixelFormat::RGBA16Float, pipeline, false)?.as_ref());
        encoder.set_fragment_texture(0, input);
        encoder.set_fragment_bytes(1, params);
        encoder.draw_triangles(3);
        finish(encoder, &self.slot.fence);
        Ok(())
    }

    fn bind_group(&self, encoder: &impl RenderEncoder, source: &Texture, child: Rect, parent: &Scope<'_>, group: Group) {
        encoder.set_fragment_buffer(0, &self.slot.bindings, 0);
        self.slot.clips.bind(encoder);
        encoder.set_fragment_texture(0, source);
        encoder.set_fragment_bytes(
            1,
            bytes_of(&GroupComposite {
                rect: child.0,
                target_origin: parent.area.origin(),
                opacity: group.opacity,
                scale: self.view.header.scale,
                clip: group.clip,
                clip_stop: parent.group.map_or(CLIP_ROOT, |group| group.clip),
                _pad: [0; 2],
            }),
        );
        encoder.draw_triangles(3);
    }

    fn bind_draw(&self, pass: &impl RenderEncoder, scope: &Scope<'_>) {
        pass.set_vertex_buffer(0, &self.slot.bindings, 0);
        pass.set_fragment_buffer(0, &self.slot.bindings, 0);
        self.slot.clips.bind(pass);
        pass.set_fragment_buffer(2, &self.slot.resources.root, 0);
        self.slot.resources.sample_atlas(pass);
        let uniforms = TargetUniforms {
            origin_px: scope.area.origin().map(|value| value as f32),
            extent_px: scope.area.size().map(|value| value as f32),
            scale: self.view.header.scale,
            clip_stop: scope.group.map_or(CLIP_ROOT, |group| group.clip),
            _pad: [0; 2],
        };
        pass.set_vertex_bytes(1, bytes_of(&uniforms));
        pass.set_fragment_bytes(1, bytes_of(&uniforms));
    }
}

fn begin_mask<'a, F: FrameEncoder>(frame: &'a F, scope: &mut Scope<'_>, fence: &Fence) -> Result<F::Render<'a>, MetalError> {
    let mut mask = Scope {
        target: scope.mask,
        area: scope.area,
        clear: [0.0; 4],
        loaded: scope.mask_loaded,
        group: None,
        mask: None,
        mask_loaded: false,
    };
    let encoder = begin(frame, &mut mask, fence, true)?;
    scope.mask_loaded = true;
    Ok(encoder)
}

fn begin<'a, F: FrameEncoder>(frame: &'a F, scope: &mut Scope<'_>, fence: &Fence, wait: bool) -> Result<F::Render<'a>, MetalError> {
    begin_pass(frame, scope, None, fence, wait)
}

fn begin_pass<'a, F: FrameEncoder>(
    frame: &'a F,
    scope: &mut Scope<'_>,
    depth: Option<&ProtocolObject<dyn MTLTexture>>,
    fence: &Fence,
    wait: bool,
) -> Result<F::Render<'a>, MetalError> {
    let target = scope.target.expect("nonempty render scope");
    let load = if scope.loaded { MTLLoadAction::Load } else { MTLLoadAction::Clear };
    let descriptor = target::pass_descriptor(target, depth, load, scope.clear);
    let [width, height] = scope.area.size();
    descriptor.setRenderTargetWidth(width);
    descriptor.setRenderTargetHeight(height);
    let encoder = frame.render(&descriptor, None, RenderProfile::Color)?;
    if wait {
        encoder.wait_fence(fence, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
    }
    encoder.set_viewport(scope.area.viewport());
    encoder.set_scissor(MTLScissorRect { x: 0, y: 0, width, height });
    scope.loaded = true;
    Ok(encoder)
}

fn finish(encoder: impl RenderEncoder, fence: &Fence) {
    encoder.update_fence(fence, MTLRenderStages::Fragment);
    encoder.finish();
}

pub(super) fn new_fence(device: &Device) -> Result<Retained<Fence>, MetalError> {
    device.newFence().ok_or_else(|| "could not allocate a Metal pass fence".into())
}
