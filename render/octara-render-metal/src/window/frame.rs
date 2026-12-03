//! Record the shared frame algorithm through the selected submission shell.

use super::{ExpansionKey, FrameParameters, FrameStats, WindowGpuState};
use crate::{
    GpuContext, MetalError, SubmitTiming,
    compute::ComputeCounts,
    cull::CullState,
    effects::{EffectFrame, Effects},
    extensions::{ProfileStage, WindowExtensions},
    external,
    glyphs::{GlyphRead, GlyphWork},
    scene::SceneUpload,
    submit::{ComputeEncoder, FrameEncoder, Prepared, Queue, ReadbackCopy, SubmitResult, SubmitStatus, metal3::Metal3Frame},
    target::Buffer,
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_render::{extensions::ComputePhase, pages::SceneReadLease};
use std::{ptr, sync::Arc, time::Instant};

pub(super) struct PendingFrame {
    pub(super) prepared: Prepared,
    _scene_read: Option<SceneReadLease>,
    _glyphs: Option<GlyphRead>,
    _external: external::Frame,
}

impl WindowGpuState {
    /// Records an offscreen pass. Submit or discard it before recording again.
    pub fn encode(&mut self, target: &ProtocolObject<dyn MTLTexture>, parameters: FrameParameters) -> Result<FrameStats, MetalError> {
        self.record(target, parameters, None, None)
    }

    /// Commits the recorded offscreen pass.
    pub fn submit(&mut self) -> Result<(), MetalError> {
        self.prepared_frame()?.submit(None, false, None::<fn(SubmitResult)>)
    }

    /// Waits for a submitted frame and publishes its final spatial feedback.
    pub fn wait_for_frame(&mut self) -> Result<SubmitTiming, MetalError> {
        let result = self.prepared_frame()?.wait();
        self.ready_for_frame();
        result
    }

    /// The two Metal 4 command allocators' reserved bytes.
    pub fn command_allocator_bytes(&self) -> Option<[u64; 2]> {
        self.modern.as_ref().map(|modern| modern.allocated_bytes())
    }

    pub(crate) fn submit_drawable(
        &mut self,
        drawable: &ProtocolObject<dyn MTLDrawable>,
        transactional: bool,
        completion: impl FnOnce(SubmitResult) + Send + 'static,
    ) -> Result<(), MetalError> {
        self.prepared_frame()?.submit(Some(drawable), transactional, Some(completion))
    }

    fn prepared_frame(&self) -> Result<&Prepared, MetalError> {
        self.pending.as_ref().map(|frame| &frame.prepared).ok_or_else(|| "The Metal window has no recorded frame".into())
    }

    pub(crate) fn record(
        &mut self,
        target: &ProtocolObject<dyn MTLTexture>,
        parameters: FrameParameters,
        target_residency: Option<&ProtocolObject<dyn MTLResidencySet>>,
        copy: Option<ReadbackCopy<'_>>,
    ) -> Result<FrameStats, MetalError> {
        let start = Instant::now();
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        if !parameters.scale_factor.is_finite() || parameters.scale_factor <= 0.0 || !parameters.frame_time_s.is_finite() {
            return Err("Metal frame scale and time must be finite, with a positive scale".into());
        }
        if !ptr::eq(&*target.device(), self.context.device()) {
            return Err("The Metal render target must belong to the window's device".into());
        }
        let [width, height] = [target.width(), target.height()];
        self.prepare_depth(width, height)?;
        let mut frame_index = self.frame_index.checked_add(1).ok_or("Metal frame index exhausted")?;
        if self.completed.is_some_and(|frame| (frame ^ frame_index) & 1 == 0) {
            // Preserve the last published slot after an abandoned or failed submission.
            frame_index = frame_index.checked_add(1).ok_or("Metal frame index exhausted")?;
        }
        let expansion =
            ExpansionKey { revision: self.scene.expansion_revision, logical_width: (width as f32 / parameters.scale_factor).to_bits() };
        let mut work = self.scene.compute_counts;
        if self.completed_expansion == Some(expansion) {
            work.paragraphs = 0;
            work.code_grids = 0;
            work.selections = 0;
        }
        if self.scene.prefix_lists.as_ref().zip(self.completed_prefix.as_ref()).is_some_and(|(next, prior)| Arc::ptr_eq(next, prior)) {
            work.prefix_lists = 0;
        }
        self.prepare_root(frame_index, [width as f32, height as f32], parameters, work)?;
        self.effects.prepare(self.context.device(), &mut self.residency, target, parameters.scale_factor)?;
        self.set_offscreen_target((self.modern.is_some() && target_residency.is_none()).then_some(target));
        if let Some(profiler) = &mut self.extensions.profiler {
            profiler.start(self.context.device());
        }
        let page_read = self.scene.readers.as_ref().map(|fence| fence.lease().ok_or("Metal scene pages are being updated")).transpose()?;
        let encoding = Recording {
            residency: self.residency.set(),
            context: &self.context,
            root: &self.root,
            scene: &self.scene,
            cull: &self.cull,
            effects: &mut self.effects,
            depth: self.depth.as_deref().expect("depth attachment"),
            glyphs: self.glyph_work.as_ref(),
            extensions: &self.extensions,
            target,
            target_residency,
            parameters,
            work,
        };
        let (prepared, (render_executions, glyphs, external)) = match &self.context.queue {
            Queue::Metal4(queue) => {
                let frame = self.modern.as_ref().expect("Metal 4 window").begin(queue)?;
                let recorded = encoding.encode(&frame, copy)?;
                (Prepared::Metal4(frame.finish()?), recorded)
            }
            Queue::Metal3(queue) => {
                let frame = Metal3Frame::new(queue)?;
                let recorded = encoding.encode(&frame, copy)?;
                (Prepared::Metal3(frame.finish()?), recorded)
            }
        };
        self.pending = Some(PendingFrame { prepared, _scene_read: page_read, _glyphs: glyphs, _external: external });
        self.frame_index = frame_index;
        self.pending_expansion = Some(expansion);
        self.pending_prefix = self.scene.prefix_lists.clone();
        Ok(FrameStats { frame_index, render_executions, encode: start.elapsed() })
    }

    fn set_offscreen_target(&mut self, target: Option<&ProtocolObject<dyn MTLTexture>>) {
        if match (self.offscreen_target.as_deref(), target) {
            (Some(old), Some(next)) => ptr::eq(old, next),
            (None, None) => true,
            _ => false,
        } {
            return;
        }
        if let Some(old) = &self.offscreen_target {
            self.residency.remove(ProtocolObject::from_ref(&**old));
        }
        self.offscreen_target = target.map(|target| {
            self.residency.add(ProtocolObject::from_ref(target));
            // SAFETY: The argument borrows a live texture. The window owns the new retain.
            unsafe { Retained::retain(ptr::from_ref(target).cast_mut()) }.expect("live Metal render target")
        });
        self.residency.commit();
    }
}

impl Drop for WindowGpuState {
    fn drop(&mut self) {
        // A window owns the scene and scratch referenced by its only in-flight frame.
        if let Some(frame) = &self.pending
            && frame.prepared.status() == SubmitStatus::Submitted
        {
            let _ = frame.prepared.wait();
        }
    }
}

struct Recording<'a> {
    residency: &'a ProtocolObject<dyn MTLResidencySet>,
    context: &'a GpuContext,
    root: &'a Buffer,
    scene: &'a SceneUpload,
    cull: &'a CullState,
    effects: &'a mut Effects,
    depth: &'a ProtocolObject<dyn MTLTexture>,
    glyphs: Option<&'a GlyphWork>,
    extensions: &'a WindowExtensions,
    target: &'a ProtocolObject<dyn MTLTexture>,
    target_residency: Option<&'a ProtocolObject<dyn MTLResidencySet>>,
    parameters: FrameParameters,
    work: ComputeCounts,
}

impl Recording<'_> {
    fn encode(
        self,
        frame: &impl FrameEncoder,
        copy: Option<ReadbackCopy<'_>>,
    ) -> Result<(u32, Option<GlyphRead>, external::Frame), MetalError> {
        frame.use_residency(self.residency);
        frame.use_residency(self.context.legacy().asset_residency.set());
        if let Some(readiness) = &self.context.legacy().image_readiness {
            readiness.encode_wait(frame);
        }
        if let Some(residency) = self.target_residency {
            frame.use_residency(residency);
        }
        let external = external::Frame::begin(self.context.device(), frame, &self.scene.external)?;
        self.context.legacy().spatial_compute.encode(
            frame,
            self.root,
            &self.cull.read_spatial,
            self.work,
            Some((self.context, self.extensions)),
        )?;
        self.context.legacy().cull_compute.encode(
            frame,
            self.root,
            self.cull,
            self.target.pixelFormat(),
            self.scene.page_count,
            (self.effects, self.extensions),
        )?;
        let glyphs = self
            .glyphs
            .zip(self.scene.glyphs.as_ref())
            .map(|(work, outlines)| {
                self.context.legacy().glyphs.encode(
                    frame,
                    self.root,
                    work,
                    &self.cull.read_commands,
                    self.extensions.profiler.as_ref(),
                    outlines,
                )
            })
            .transpose()?;
        if self.extensions.has_compute(ComputePhase::PreRender) {
            let encoder = frame.compute(self.extensions.profiler.as_ref(), ProfileStage::Prepare)?;
            encoder.wait_fence(&self.cull.read_commands);
            let result = self.extensions.run_compute(self.context, &encoder, self.root, ComputePhase::PreRender);
            encoder.update_fence(&self.cull.read_commands);
            encoder.finish();
            result?;
        }
        let render_executions = self.effects.render(EffectFrame {
            command: frame,
            target: self.target,
            depth: self.depth,
            context: self.context,
            root: self.root,
            texture_table: &self.scene.texture_table,
            glyphs: glyphs.as_ref(),
            cull: self.cull,
            extensions: self.extensions,
            parameters: self.parameters,
        })?;
        if let Some(copy) = copy {
            frame.copy_texture(self.target, copy.pixels, copy.size, copy.row, copy.bytes)?;
        }
        external.finish(frame);
        Ok((render_executions, glyphs, external))
    }
}
