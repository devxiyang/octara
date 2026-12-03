//! Coverage masks for clip chains that exceed the fragment inline budget.

use super::{Drawing, pipeline::Pass, write};
use crate::{
    MetalError,
    residency::Residency,
    submit::{FrameEncoder, RenderEncoder, RenderProfile},
    target::{self, Buffer, Device, Texture},
};
use bytemuck::{Pod, Zeroable, bytes_of};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::frame::{CLIP_ROOT, FrameView, PassOp, assets::FrameAssets};

const INLINE_LIMIT: u8 = 8;
const MASK_BUDGET: usize = 64 * 1024 * 1024;

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaskBindings {
    table: u64,
    count: u32,
    scale: f32,
}

#[repr(C)]
struct MaskEntry {
    texture: MTLResourceID,
    clip: u32,
    stop: u32,
}
const _: () = assert!(size_of::<MaskEntry>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaskParams {
    clip: u32,
    stop: u32,
    scale: f32,
    _pad: u32,
}

pub(super) struct ClipMasks {
    extent: [usize; 2],
    ids: Vec<(u32, u32)>,
    images: Vec<Texture>,
    table: Buffer,
    root: Buffer,
}

impl ClipMasks {
    pub(super) fn new(device: &Device, residency: &mut Residency) -> Result<Self, MetalError> {
        let table = target::shared_buffer(device, 0)?;
        let root = target::shared_buffer(device, size_of::<MaskBindings>())?;
        residency.add(ProtocolObject::from_ref(&*table));
        residency.add(ProtocolObject::from_ref(&*root));
        Ok(Self { extent: [0; 2], ids: Vec::new(), images: Vec::new(), table, root })
    }

    pub(super) fn prepare(
        &mut self,
        device: &Device,
        residency: &mut Residency,
        view: &FrameView<'_>,
        assets: &FrameAssets,
        extent: [usize; 2],
    ) -> Result<(), MetalError> {
        self.ids.clear();
        if view.streams.clip_nodes.len() > INLINE_LIMIT as usize {
            let mut depths = Vec::with_capacity(view.streams.clip_nodes.len());
            for node in view.streams.clip_nodes {
                let parent: u8 = if node.parent_id == CLIP_ROOT { 0 } else { depths[node.parent_id as usize] };
                depths.push(parent.saturating_add(1));
            }

            let mut add = |clip, stop| {
                if clip != stop && depths.get(clip as usize).is_some_and(|&depth| depth > INLINE_LIMIT) {
                    self.ids.push((clip, stop));
                }
            };
            let mut groups = vec![CLIP_ROOT];
            for op in view.streams.pass_ops {
                let stop = *groups.last().expect("current mask scope");
                match op {
                    PassOp::DrawSpan(span) => {
                        for draw in &view.streams.draws[span.start as usize..span.end as usize] {
                            add(draw.clip_chain_id, stop);
                        }
                    }
                    PassOp::BeginGroup { clip_chain_id, .. } => {
                        add(*clip_chain_id, stop);
                        groups.push(*clip_chain_id);
                    }
                    PassOp::EndGroup => {
                        groups.pop();
                    }
                    PassOp::BackdropBlur { clip_chain_id, .. } => add(*clip_chain_id, stop),
                    PassOp::CustomPass { pass_id } => {
                        if let Some(binding) = assets.custom_pass(*pass_id) {
                            add(binding.clip_chain_id, stop);
                        }
                    }
                }
            }
            self.ids.sort_unstable();
            self.ids.dedup();
        }

        if !self.ids.is_empty() && extent != self.extent {
            self.release(residency);
            self.extent = extent;
        }
        let [width, height] = extent;
        let bytes = width.checked_mul(height).and_then(|size| size.checked_mul(2)).and_then(|size| size.checked_mul(self.ids.len()));
        if bytes.is_none_or(|bytes| bytes > MASK_BUDGET) {
            return Err("Metal frame clip masks exceed their scratch budget".into());
        }
        while self.images.len() < self.ids.len() {
            let mask = target::texture(
                device,
                MTLPixelFormat::R16Float,
                width,
                height,
                MTLStorageMode::Private,
                MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
            )?;
            residency.add(ProtocolObject::from_ref(&*mask));
            self.images.push(mask);
        }
        let mask_bytes = self.ids.len() * size_of::<MaskEntry>();
        if self.table.length() < mask_bytes {
            let table = target::shared_buffer(device, mask_bytes)?;
            residency.remove(ProtocolObject::from_ref(&*self.table));
            residency.add(ProtocolObject::from_ref(&*table));
            self.table = table;
        }

        for (index, (&(clip, stop), image)) in self.ids.iter().zip(&self.images).enumerate() {
            let entry = MaskEntry { texture: image.gpuResourceID(), clip, stop };
            // SAFETY: This retired slot owns the reserved and aligned table entry.
            unsafe { self.table.contents().cast::<MaskEntry>().as_ptr().add(index).write(entry) };
        }
        write(
            &self.root,
            0,
            bytes_of(&MaskBindings { table: self.table.gpuAddress(), count: self.ids.len() as u32, scale: view.header.scale }),
        );
        residency.commit();
        Ok(())
    }

    pub(super) fn bind(&self, encoder: &impl RenderEncoder) {
        encoder.set_fragment_buffer(3, &self.root, 0);
        for image in self.images.iter().take(self.ids.len()) {
            encoder.sample_texture(image);
        }
    }

    pub(super) fn release(&mut self, residency: &mut Residency) {
        for image in self.images.drain(..) {
            residency.remove(ProtocolObject::from_ref(&*image));
        }
    }
}

impl Drawing<'_> {
    pub(super) fn rasterize_clip_masks(&self, frame: &impl FrameEncoder, mut passes: u32) -> Result<(u32, u32), MetalError> {
        let mut draws = 0;
        if self.slot.clips.ids.is_empty() {
            return Ok((passes, draws));
        }
        let pipeline = self.pipelines.get(MTLPixelFormat::R16Float, Pass::ClipMask, false)?;
        for (&(clip, stop), texture) in self.slot.clips.ids.iter().zip(&self.slot.clips.images) {
            let desc = target::pass_descriptor(texture, None, MTLLoadAction::Clear, [1.0; 4]);
            let encoder = frame.render(&desc, None, RenderProfile::Color)?;
            if passes != 0 {
                encoder.wait_fence(&self.slot.fence, MTLRenderStages::Fragment);
            }
            encoder.set_pipeline(&pipeline);
            encoder.set_fragment_buffer(0, &self.slot.bindings, 0);
            let mut chunk = clip;
            while chunk != CLIP_ROOT && chunk != stop {
                encoder.set_fragment_bytes(1, bytes_of(&MaskParams { clip: chunk, stop, scale: self.view.header.scale, _pad: 0 }));
                encoder.draw_triangles(3);
                draws += 1;
                for _ in 0..INLINE_LIMIT {
                    if chunk == CLIP_ROOT || chunk == stop {
                        break;
                    }
                    chunk = self.view.streams.clip_nodes[chunk as usize].parent_id;
                }
            }
            encoder.update_fence(&self.slot.fence, MTLRenderStages::Fragment);
            encoder.finish();
            passes += 1;
        }
        Ok((passes, draws))
    }
}
