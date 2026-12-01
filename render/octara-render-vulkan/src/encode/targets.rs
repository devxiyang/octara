//! Per-surface backing, isolated layers, and attachment transitions.

use crate::{
    device::Device,
    ring::Frame,
    texture::{self, Access, Texture},
};
use ash::vk;
use octara_render::{
    RenderOptFlags,
    plan::{PassBounds, SceneSnapshot},
};
use std::sync::Arc;

pub(super) const WORKING_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

const COLOR_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw() | vk::ImageUsageFlags::SAMPLED.as_raw() | vk::ImageUsageFlags::TRANSFER_SRC.as_raw(),
);

#[derive(Clone)]
pub(super) struct Attachment {
    pub(super) texture: Texture,
    pub(super) initialized: bool,
}

impl Attachment {
    fn update(
        slot: &mut Option<Self>,
        device: &Arc<Device>,
        size: [u32; 2],
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Self, String> {
        if let Some(current) = slot
            && current.texture.size() == size
            && current.texture.format() == format
        {
            return Ok(current.clone());
        }
        let next = Self { texture: Texture::new(device, size, format, usage, aspect)?, initialized: false };
        *slot = Some(next.clone());
        Ok(next)
    }

    pub(super) fn record_color(&self, device: &Device, frame: &mut Frame<'_>) {
        frame.retain(self.texture.retain());
        let before = if self.initialized { Access::FRAGMENT_READ } else { Access::UNDEFINED };
        transition(device, frame.command(), &self.texture, before, Access::COLOR_ATTACHMENT);
    }

    pub(super) fn record_sampling(&self, device: &Device, command: vk::CommandBuffer) {
        transition(device, command, &self.texture, Access::COLOR_ATTACHMENT, Access::FRAGMENT_READ);
    }

    pub(super) fn record_depth(&self, device: &Device, command: vk::CommandBuffer, initialized: bool) {
        let before = if initialized { Access::DEPTH_ATTACHMENT } else { Access::UNDEFINED };
        transition(device, command, &self.texture, before, Access::DEPTH_ATTACHMENT);
    }
}

pub(super) fn transition(device: &Device, command: vk::CommandBuffer, image: &Texture, before: Access, after: Access) {
    // SAFETY: The caller records these transitions in command order on the
    // graphics queue. The frame retains all transitioned owned attachments.
    unsafe { texture::barrier(device, command, image.image(), image.range(), before, after) };
}

#[derive(Default)]
pub(super) struct WindowTargets {
    backing: Option<Attachment>,
    layers: Vec<Option<Attachment>>,
    depth: Option<Attachment>,
    pub(super) snapshot: Option<SceneSnapshot>,
    graph: octara_render::graph::SceneGraph,
    claimed: Vec<bool>,
}

pub(super) struct Attachments {
    pub(super) backing: Attachment,
    pub(super) layers: Vec<Option<Attachment>>,
    pub(super) depth: Option<Attachment>,
}

impl Attachments {
    pub(super) fn pass(&self, index: usize) -> Option<&Attachment> {
        match index {
            0 => Some(&self.backing),
            i => self.layers.get(i - 1)?.as_ref(),
        }
    }
}

#[derive(Default)]
pub(super) struct LayerPlan {
    steps: Vec<LayerStep>,
    reads: Vec<usize>,
    extents: Vec<[u32; 2]>,
    pub(super) slots: Vec<Option<usize>>,
}

struct LayerStep {
    index: usize,
    reads: std::ops::Range<usize>,
}

impl LayerPlan {
    pub(super) fn clear(&mut self) {
        self.steps.clear();
        self.reads.clear();
        self.extents.clear();
        self.slots.clear();
    }

    pub(super) fn passes(&self) -> impl Iterator<Item = (usize, &[usize])> {
        self.steps.iter().map(|step| (step.index, &self.reads[step.reads.clone()])).chain(self.steps.is_empty().then_some((0, &[][..])))
    }

    pub(super) fn finishes_root_implicitly(&self) -> bool {
        self.steps.is_empty()
    }
}

impl WindowTargets {
    pub(super) fn plan_layers(
        &mut self,
        plan: &octara_render::FramePlan,
        geometry: &super::geometry::Geometry,
        optimizations: RenderOptFlags,
        result: &mut LayerPlan,
    ) {
        use octara_render::plan::Draw;
        if plan.passes.len() <= 1 {
            return;
        }
        result.extents.extend(plan.bounds.iter().map(|bounds| bounds.size));
        let draws = |index: usize| {
            geometry.packets[index].iter().flat_map(|packet| packet.batches(&geometry.batches, false).iter().map(|batch| &batch.draw))
        };
        let graph = self.graph.compile_with_optimizations(
            &result.extents,
            geometry.batches.len(),
            draws,
            |index| draws(index).any(|draw| matches!(draw, Draw::Backdrop(_))) || plan.passes[index].transition.is_some(),
            optimizations,
        );
        result.slots.extend((0..result.extents.len()).map(|index| graph.scene_slot(index)));
        for pass in graph.passes() {
            let start = result.reads.len();
            result.reads.extend(
                graph
                    .barriers(pass)
                    .iter()
                    .filter(|edge| edge.after == octara_render::graph::Access::FragmentSample)
                    .map(|edge| edge.resource.index()),
            );
            result.steps.push(LayerStep { index: pass.label, reads: start..result.reads.len() });
        }
    }

    pub(super) fn prepare(
        &mut self,
        device: &Arc<Device>,
        extent: [u32; 2],
        bounds: &[PassBounds],
        draw: bool,
        slots: &[Option<usize>],
        layers: &mut Vec<Option<Attachment>>,
    ) -> Result<Attachments, String> {
        let backing = Attachment::update(&mut self.backing, device, extent, WORKING_FORMAT, COLOR_USAGE, vk::ImageAspectFlags::COLOR)?;
        if !backing.initialized {
            self.snapshot = None;
        }
        layers.clear();
        if !draw {
            return Ok(Attachments { backing, layers: std::mem::take(layers), depth: None });
        }

        let slot_count = slots.iter().flatten().max().map_or(0, |max| max + 1);
        self.layers.resize_with(slot_count, || None);
        let mut depth_extent = extent;
        self.claimed.clear();
        self.claimed.resize(slot_count, false);
        layers.resize_with(bounds.len().saturating_sub(1), || None);
        for (index, (&bounds, slot)) in bounds.iter().zip(slots).enumerate().rev() {
            let Some(slot) = *slot else { continue };
            if bounds.is_empty() {
                continue;
            }
            depth_extent = [depth_extent[0].max(bounds.size[0]), depth_extent[1].max(bounds.size[1])];
            let mut attachment =
                Attachment::update(&mut self.layers[slot], device, bounds.size, WORKING_FORMAT, COLOR_USAGE, vk::ImageAspectFlags::COLOR)?;
            // Each earlier logical user has returned the same image to its
            // sampled layout before the alias becomes writable again.
            attachment.initialized |= std::mem::replace(&mut self.claimed[slot], true);
            layers[index - 1] = Some(attachment);
        }
        let depth = Attachment::update(
            &mut self.depth,
            device,
            depth_extent,
            device.depth_format(),
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
            vk::ImageAspectFlags::DEPTH,
        )?;
        Ok(Attachments { backing, layers: std::mem::take(layers), depth: Some(depth) })
    }

    pub(super) fn settle(&mut self, rendered: bool, recorded: &Attachments, snapshot: Option<SceneSnapshot>) {
        if rendered {
            if let Some(backing) = &mut self.backing {
                backing.initialized = true;
            }
            if let Some(depth) = &mut self.depth {
                depth.initialized = true;
            }
            for current in self.layers.iter_mut().flatten() {
                current.initialized |= recorded.layers.iter().flatten().any(|layer| layer.texture.image() == current.texture.image());
            }
        }
        self.snapshot = snapshot;
    }

    pub(super) fn trim_working(&mut self) {
        self.layers.clear();
        self.depth = None;
    }
}

pub(super) fn area([width, height]: [u32; 2]) -> vk::Rect2D {
    vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } }
}

pub(super) fn viewport([width, height]: [u32; 2]) -> vk::Viewport {
    vk::Viewport { x: 0.0, y: 0.0, width: width as f32, height: height as f32, min_depth: 0.0, max_depth: 1.0 }
}
