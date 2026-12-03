mod record;

use super::{
    COLOR, FramePush, RenderTarget,
    assets::image_sampled,
    commands::FrameCommands,
    custom_pass,
    graphics::{GRAPHICS_STAGES, Graphics},
};
use crate::{
    FrameCapabilities, VulkanError,
    context::Device,
    memory::{self, Image},
};
use ash::vk;
use octara_render::frame::{
    abi::{CLIP_ROOT, ClipNode, DrawKind},
    assets::FrameAssets,
    ops::{BACKDROP_READ_PARENT, BackdropStyle, PassOp},
};
use std::{collections::HashMap, ops::Range, sync::Arc};

const LINEAR: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const RGBA: vk::Format = vk::Format::R8G8B8A8_SRGB;
const INLINE_CLIPS: usize = 8;
pub(super) const DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT;
const DEPTH: vk::ImageAspectFlags = vk::ImageAspectFlags::DEPTH;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Scratch {
    Root,
    Group(usize, vk::Format),
    Prefix(u8, vk::Format),
    Filter(u8),
    Custom,
    Mask,
}

#[derive(Clone, Copy)]
struct Area {
    offset: vk::Offset2D,
    extent: vk::Extent2D,
}

impl Area {
    fn full(extent: vk::Extent2D) -> Self {
        Self { offset: vk::Offset2D::default(), extent }
    }

    fn x_end(self) -> i32 {
        self.offset.x + self.extent.width as i32
    }
    fn y_end(self) -> i32 {
        self.offset.y + self.extent.height as i32
    }

    fn visible(self) -> bool {
        self.extent.width != 0 && self.extent.height != 0
    }

    fn as_rect(self) -> [f32; 4] {
        [self.offset.x as f32, self.offset.y as f32, self.x_end() as f32, self.y_end() as f32]
    }

    fn from_rect(rect: [f32; 4], scale: f32, halo: f32, clip: Self) -> Self {
        let x = (rect[0] * scale - halo).floor().clamp(clip.offset.x as f32, clip.x_end() as f32) as i32;
        let y = (rect[1] * scale - halo).floor().clamp(clip.offset.y as f32, clip.y_end() as f32) as i32;
        let x1 = (rect[2] * scale + halo).ceil().clamp(x as f32, clip.x_end() as f32) as i32;
        let y1 = (rect[3] * scale + halo).ceil().clamp(y as f32, clip.y_end() as f32) as i32;
        Self { offset: vk::Offset2D { x, y }, extent: vk::Extent2D { width: (x1 - x) as u32, height: (y1 - y) as u32 } }
    }

    fn intersect(self, clip: Self, halo: i32) -> Self {
        let x = self.offset.x.saturating_sub(halo).clamp(clip.offset.x, clip.x_end());
        let y = self.offset.y.saturating_sub(halo).clamp(clip.offset.y, clip.y_end());
        let x1 = self.x_end().saturating_add(halo).clamp(x, clip.x_end());
        let y1 = self.y_end().saturating_add(halo).clamp(y, clip.y_end());
        Self { offset: vk::Offset2D { x, y }, extent: vk::Extent2D { width: (x1 - x) as u32, height: (y1 - y) as u32 } }
    }
}

#[derive(Clone, Copy)]
struct Layer {
    scratch: Option<Scratch>,
    area: Area,
    format: vk::Format,
    clip_stop: u32,
}

impl Layer {
    fn push(self, mut push: FramePush) -> FramePush {
        push.target_origin_px = [self.area.offset.x as f32, self.area.offset.y as f32];
        push.target_extent_px = [self.area.extent.width as f32, self.area.extent.height as f32];
        push
    }
}

struct Group {
    layer: Layer,
    opacity: f32,
    clip: u32,
}

enum Op<'a> {
    Clear(Layer, [f32; 4]),
    Draw(Layer, Range<u32>),
    DisplayP3 {
        source: Layer,
        output: Layer,
    },
    Composite {
        into: Layer,
        source: Layer,
        opacity: f32,
        clip: u32,
    },
    Blur {
        into: Layer,
        source: Layer,
        area: Area,
        aperture: [f32; 4],
        sigma: f32,
        radius: u32,
        tint: octara_render::frame::PackedColor,
        clip: u32,
        style: &'a BackdropStyle,
    },
    Custom {
        into: Layer,
        offscreen: Layer,
        destination: Area,
        pass: custom_pass::Resolved<'a>,
    },
}

struct Request {
    key: Scratch,
    extent: vk::Extent2D,
    format: vk::Format,
}

pub(super) struct Plan<'a> {
    frame: FrameCommands<'a>,
    ops: Vec<Op<'a>>,
    requests: Vec<Request>,
    mask: Option<Layer>,
    needs_depth: bool,
}

impl<'a> Plan<'a> {
    pub(super) fn new(
        frame: FrameCommands<'a>,
        assets: &'a FrameAssets,
        target: &RenderTarget<'_>,
        clear: [f32; 4],
        capabilities: FrameCapabilities,
        needs_depth: bool,
    ) -> Result<Self, VulkanError> {
        let display_p3 = target.color == octara_render::OutputColor::DisplayP3Nonlinear;
        let needs_readable_root = display_p3 || frame.pass_ops.iter().any(|op| matches!(op, PassOp::BackdropBlur { .. }));
        let output = Layer { scratch: None, area: Area::full(target.extent), format: target.format, clip_stop: CLIP_ROOT };
        let root = if needs_readable_root { Layer { scratch: Some(Scratch::Root), format: LINEAR, ..output } } else { output };
        let mut plan = Self { frame, ops: vec![Op::Clear(root, clear)], requests: Vec::new(), mask: None, needs_depth };
        plan.require(root);
        if has_deep_clips(frame.clip_nodes) {
            let mask = Layer { scratch: Some(Scratch::Mask), format: LINEAR, ..output };
            plan.require(mask);
            plan.mask = Some(mask);
        }
        let mut groups = Vec::<Group>::new();
        let scale = frame.header.scale;
        for operation in frame.pass_ops {
            let into = groups.last().map_or(root, |group| group.layer);
            match operation {
                PassOp::DrawSpan(range) if into.area.visible() => plan.ops.push(Op::Draw(into, range.clone())),
                PassOp::DrawSpan(_) => {}
                PassOp::BeginGroup { rect, opacity, clip_chain_id, target_format, .. } => {
                    let format = match target_format {
                        0 => into.format,
                        1 => RGBA,
                        2 => LINEAR,
                        _ => return Err(VulkanError::Invalid("unknown Vulkan isolated group format")),
                    };
                    let area = Area::from_rect(*rect, scale, 0.0, into.area);
                    let layer = Layer { scratch: Some(Scratch::Group(groups.len(), format)), area, format, clip_stop: *clip_chain_id };
                    groups.push(Group { layer, opacity: *opacity, clip: *clip_chain_id });
                    if area.visible() {
                        plan.require(layer);
                        plan.ops.push(Op::Clear(layer, [0.0; 4]));
                    }
                }
                PassOp::EndGroup => {
                    let group = groups.pop().expect("validated group balance");
                    let into = groups.last().map_or(root, |parent| parent.layer);
                    if group.layer.area.visible() {
                        plan.ops.push(Op::Composite { into, source: group.layer, opacity: group.opacity, clip: group.clip });
                    }
                }
                PassOp::BackdropBlur { rect, sigma_px, tint, clip_chain_id, style, flags } if into.area.visible() => {
                    let source = if flags & BACKDROP_READ_PARENT != 0 && !groups.is_empty() {
                        groups.iter().rev().nth(1).map_or(root, |parent| parent.layer)
                    } else {
                        into
                    };
                    let radius = (3.0 * sigma_px).ceil().min(256.0) as u32;
                    let visible = Area::from_rect(*rect, scale, 0.0, into.area);
                    let area = visible.intersect(source.area, radius as i32);
                    if visible.visible() && area.visible() {
                        plan.require(Layer { scratch: Some(Scratch::Prefix(0, into.format)), area, ..into });
                        if source.scratch != into.scratch {
                            plan.require(Layer { scratch: Some(Scratch::Prefix(1, source.format)), area, ..source });
                        }
                        if radius > 0 {
                            for index in 0..2 {
                                plan.require(Layer { scratch: Some(Scratch::Filter(index)), area, format: LINEAR, ..output });
                            }
                        }
                        plan.ops.push(Op::Blur {
                            into,
                            source,
                            area,
                            aperture: *rect,
                            sigma: *sigma_px,
                            radius,
                            tint: *tint,
                            clip: *clip_chain_id,
                            style,
                        });
                    }
                }
                PassOp::BackdropBlur { .. } => {}
                PassOp::CustomPass { pass_id } if into.area.visible() => {
                    let pass = custom_pass::Resolved::new(assets, *pass_id, capabilities)?;
                    if pass.binding.clip_chain_id != CLIP_ROOT && pass.binding.clip_chain_id as usize >= frame.clip_nodes.len() {
                        return Err(VulkanError::Invalid("Vulkan custom pass clip is out of bounds"));
                    }
                    let transform = frame
                        .transforms
                        .get(pass.binding.transform_id as usize)
                        .ok_or(VulkanError::Invalid("Vulkan custom pass transform is out of bounds"))?;
                    let [x0, y0, x1, y1] = pass.binding.rect;
                    let [xx, yx, xy, yy, x, y] = transform.m;
                    let roots = [[x0, y0], [x0, y1], [x1, y0], [x1, y1]].map(|[px, py]| [xx * px + xy * py + x, yx * px + yy * py + y]);
                    let rect = roots
                        .into_iter()
                        .fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |[x0, y0, x1, y1], [px, py]| {
                            [x0.min(px), y0.min(py), x1.max(px), y1.max(py)]
                        });
                    let destination = Area::from_rect(rect, scale, 0.0, into.area);
                    if destination.visible() {
                        let extent = vk::Extent2D {
                            width: ((x1 - x0) * xx.hypot(yx) * scale).ceil().max(1.0) as u32,
                            height: ((y1 - y0) * xy.hypot(yy) * scale).ceil().max(1.0) as u32,
                        };
                        let offscreen = Layer { scratch: Some(Scratch::Custom), area: Area::full(extent), format: LINEAR, ..output };
                        plan.require(offscreen);
                        plan.ops.push(Op::Custom { into, offscreen, destination, pass });
                    }
                }
                PassOp::CustomPass { .. } => {}
            }
        }
        if display_p3 {
            plan.ops.push(Op::DisplayP3 { source: root, output });
        } else if needs_readable_root {
            plan.ops.push(Op::Clear(output, [0.0; 4]));
            plan.ops.push(Op::Composite { into: output, source: root, opacity: 1.0, clip: CLIP_ROOT });
        }
        Ok(plan)
    }

    fn require(&mut self, layer: Layer) {
        let Some(key) = layer.scratch else { return };
        if let Some(existing) = self.requests.iter_mut().find(|request| request.key == key) {
            existing.extent.width = existing.extent.width.max(layer.area.extent.width);
            existing.extent.height = existing.extent.height.max(layer.area.extent.height);
        } else {
            self.requests.push(Request { key, extent: layer.area.extent, format: layer.format });
        }
    }
}

struct Allocation {
    image: Image,
    extent: vk::Extent2D,
    slot: u32,
}

#[derive(Default)]
pub(super) struct Effects {
    scratch: HashMap<Scratch, Allocation>,
    depth: HashMap<Option<Scratch>, (Image, vk::Extent2D)>,
}

#[derive(Default)]
pub(super) struct Stats {
    pub(super) draws: u32,
    pub(super) passes: u32,
}

pub(super) fn has_deep_clips(clips: &[ClipNode]) -> bool {
    clips.iter().enumerate().skip(INLINE_CLIPS).any(|(index, _)| clip_is_deep(clips, index as u32, CLIP_ROOT))
}

fn advance_clip_batch(clips: &[ClipNode], mut id: u32, stop: u32) -> (u32, u32) {
    let mut length = 0;
    for _ in 0..INLINE_CLIPS {
        if id == CLIP_ROOT || id == stop {
            break;
        }
        id = clips[id as usize].parent_id;
        length += 1;
    }
    (id, length)
}

fn clip_is_deep(clips: &[ClipNode], id: u32, stop: u32) -> bool {
    let parent = advance_clip_batch(clips, id, stop).0;
    parent != CLIP_ROOT && parent != stop
}

impl Effects {
    pub(super) fn prepare(
        &mut self,
        device: &Arc<Device>,
        plan: &Plan<'_>,
        slots: &mut Vec<(u32, vk::ImageView)>,
        limit: u32,
    ) -> Result<(), VulkanError> {
        if plan.needs_depth {
            self.allocate_depth(device, plan)?;
        } else {
            self.depth.clear();
        }
        let start = slots.iter().map(|&(slot, _)| slot + 1).max().unwrap_or(0);
        if plan.requests.len() as u64 + u64::from(start) > u64::from(limit) {
            return Err(VulkanError::Invalid("Vulkan effect image slots exceeded the device limit"));
        }
        for (index, request) in plan.requests.iter().enumerate() {
            let slot = start + index as u32;
            let allocation = match self.scratch.entry(request.key) {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let extent = entry.get().extent;
                    if extent.width < request.extent.width || extent.height < request.extent.height {
                        entry.insert(allocate(device, request, slot)?);
                    }
                    entry.into_mut()
                }
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(allocate(device, request, slot)?),
            };
            allocation.slot = slot;
            slots.push((slot, allocation.image.view));
        }
        Ok(())
    }
    fn allocate_depth(&mut self, device: &Arc<Device>, plan: &Plan<'_>) -> Result<(), VulkanError> {
        let mut sizes = HashMap::<_, vk::Extent2D>::new();
        for op in &plan.ops {
            if let Op::Clear(layer, _) = op {
                let size = sizes.entry(layer.scratch).or_default();
                size.width = size.width.max(layer.area.extent.width);
                size.height = size.height.max(layer.area.extent.height);
            }
        }
        self.depth.retain(|key, _| sizes.contains_key(key));
        for (key, extent) in sizes {
            if self.depth.get(&key).is_none_or(|(_, prior)| prior.width < extent.width || prior.height < extent.height) {
                let image = Image::new(device, extent, DEPTH_FORMAT, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, DEPTH)?;
                self.depth.insert(key, (image, extent));
            }
        }
        Ok(())
    }
}

fn allocate(device: &Arc<Device>, request: &Request, slot: u32) -> Result<Allocation, VulkanError> {
    let limit = device.limits.max_image_dimension2_d;
    if request.extent.width > limit || request.extent.height > limit {
        return Err(VulkanError::Invalid("the Vulkan offscreen effect target exceeds the device extent limit"));
    }
    let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_SRC
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::SAMPLED;
    if request.key == Scratch::Custom {
        usage |= vk::ImageUsageFlags::STORAGE;
    }
    Ok(Allocation { image: Image::new(device, request.extent, request.format, usage, COLOR)?, extent: request.extent, slot })
}

type ImageAccess = (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2);
pub(super) const RASTER_COLOR: ImageAccess = (
    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
    vk::AccessFlags2::from_raw(vk::AccessFlags2::COLOR_ATTACHMENT_READ.as_raw() | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE.as_raw()),
);
const DISCARD: ImageAccess = (
    vk::ImageLayout::UNDEFINED,
    vk::PipelineStageFlags2::ALL_COMMANDS,
    vk::AccessFlags2::from_raw(vk::AccessFlags2::MEMORY_READ.as_raw() | vk::AccessFlags2::MEMORY_WRITE.as_raw()),
);
const RASTER_DEPTH: ImageAccess = (
    vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
    vk::PipelineStageFlags2::from_raw(
        vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS.as_raw() | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS.as_raw(),
    ),
    vk::AccessFlags2::from_raw(
        vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ.as_raw() | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE.as_raw(),
    ),
);
