//! Persistent Metal sessions for the direct frame streams.

mod clips;
mod custom;
mod effects;
mod frame_data;
mod mapped;
mod pipeline;
mod readback;
mod resources;
#[cfg(test)]
mod tests;
pub use custom::{MetalCustomCapabilities, MetalCustomCompute, MetalCustomGraphics, MetalCustomPass, MetalCustomPassContext};
pub(crate) use mapped::MappedPool;
pub use mapped::{MappedMetalFrame, MappedMetalFrameWriter};
pub(crate) use pipeline::Pipelines;

use crate::{
    GpuContext, MetalError, SubmitBackend, SubmitTiming, external,
    residency::Residency,
    submit::{FrameEncoder, Prepared, Queue, ReadbackCopy, SubmitResult, SubmitStatus, metal3::Metal3Frame, metal4::Metal4Window},
    target::{self, Buffer, Device, Texture},
};
use bytemuck::{Pod, Zeroable, bytes_of};
use effects::Scratch;
use frame_data::FrameData;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_core::model::capture::Picture;
use octara_render::{
    frame::{
        FrameHeader, FrameStream, FrameView,
        assets::{DeviceAssets, FrameAssets, FrameReservation, GpuCompletionToken, PreparedFrameAssets},
    },
    presentation::GpuError,
};
use readback::Offscreen;
use std::{
    ptr,
    sync::Arc,
    time::{Duration, Instant},
};

/// Persistent command slots and offscreen readback for the direct frame renderer.
pub struct MetalFrameSession {
    context: Arc<GpuContext>,
    pipelines: Arc<Pipelines>,
    modern: Option<Metal4Window>,
    slots: [FrameSlot; 2],
    next_frame: u64,
    pending: Option<PendingFrame>,
    offscreen: Option<Offscreen>,
    mapped_pool: MappedPool,
    pressure: bool,
    last_recorded: Option<MetalDirectFrameStats>,
    #[cfg(test)]
    fail_next_gpu_retirement: std::cell::Cell<bool>,
}

/// Hardware passes and CPU staging performed for one direct frame.
#[derive(Clone, Copy, Debug)]
pub struct MetalDirectFrameStats {
    pub frame_index: u64,
    pub encode: Duration,
    pub draw_calls: u32,
    pub render_passes: u32,
    pub glyph_raster_passes: u32,
    pub clip_mask_passes: u32,
    /// Bytes copied from RAM streams into staging at encode. Excludes direct
    /// writes into mapped streams, external and cached asset uploads.
    pub upload_bytes: u64,
    /// Actual bytes written to frame buffers while building a mapped frame.
    pub mapped_write_bytes: u64,
}

struct PendingFrame {
    prepared: Prepared,
    _target: Texture,
    _external: external::Frame,
    _mapped: Option<MappedMetalFrame>,
}

struct FrameSlot {
    streams: Buffer,
    bindings: Buffer,
    residency: Residency,
    scratch: Scratch,
    clips: clips::ClipMasks,
    resources: resources::ResourceSlot,
    fence: objc2::rc::Retained<ProtocolObject<dyn MTLFence>>,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Streams {
    addresses: [u64; FrameStream::COUNT],
    _pad: u64,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TargetUniforms {
    origin_px: [f32; 2],
    extent_px: [f32; 2],
    scale: f32,
    clip_stop: u32,
    _pad: [u32; 2],
}

pub(crate) enum FrameInput<'a> {
    Ram(FrameView<'a>),
    Mapped(MappedMetalFrame),
}

impl FrameInput<'_> {
    pub(crate) fn header(&self) -> &FrameHeader {
        match self {
            Self::Ram(view) => view.header,
            Self::Mapped(frame) => frame.header(),
        }
    }

    fn data(&self) -> FrameData<'_> {
        match self {
            Self::Ram(view) => FrameData::ram(*view),
            Self::Mapped(frame) => frame.data(),
        }
    }
}

impl GpuContext {
    pub fn supports_mapped_frames(&self) -> bool {
        self.device().hasUnifiedMemory()
    }
}

impl MetalFrameSession {
    pub fn new(context: Arc<GpuContext>) -> Result<Self, MetalError> {
        let device = context.device();
        let pipelines = context.frame_pipelines()?;
        let slots = [FrameSlot::new(device)?, FrameSlot::new(device)?];
        let mapped_pool = MappedPool::new(&context, 0);
        let modern = (context.submit_backend() == SubmitBackend::Metal4).then(|| Metal4Window::new(device)).transpose()?;
        Ok(Self {
            context,
            pipelines,
            modern,
            slots,
            next_frame: 1,
            pending: None,
            offscreen: None,
            mapped_pool,
            pressure: false,
            last_recorded: None,
            #[cfg(test)]
            fail_next_gpu_retirement: std::cell::Cell::default(),
        })
    }

    pub fn last_recorded_stats(&self) -> Option<MetalDirectFrameStats> {
        self.last_recorded
    }

    /// Records a RAM frame for a caller-owned offscreen color target. No readback
    /// is encoded. Submit it with `submit_offscreen` and retire it with `wait_for_frame`.
    pub fn encode_offscreen(
        &mut self,
        target: &ProtocolObject<dyn MTLTexture>,
        view: FrameView<'_>,
        assets: &FrameAssets,
    ) -> Result<MetalDirectFrameStats, MetalError> {
        if assets.device_generation().is_some() {
            return Err("offscreen Metal encode needs CPU-resolved frame assets".into());
        }
        self.record_frame(target, FrameInput::Ram(view), assets, [0.0; 4], None, None)
    }

    /// Submits the offscreen recording without scheduling presentation.
    pub fn submit_offscreen(&mut self) -> Result<(), MetalError> {
        self.submit(None, false, None, |_| {})
    }

    /// Acquires a write-only stream lease for this persistent offscreen session.
    pub fn mapped_writer(&self, viewport_px: [f32; 2], scale: f32) -> Result<MappedMetalFrameWriter, MetalError> {
        self.mapped_pool.set_pressure(self.pressure || self.pipelines.pressure());
        self.mapped_pool.begin(viewport_px, scale)
    }

    pub fn capture_mapped(&mut self, frame: MappedMetalFrame, assets: &FrameAssets) -> Result<Picture, GpuError> {
        self.capture_cpu_assets(FrameInput::Mapped(frame), assets)
    }

    pub fn capture(&mut self, view: FrameView<'_>, assets: &FrameAssets) -> Result<Picture, GpuError> {
        self.capture_cpu_assets(FrameInput::Ram(view), assets)
    }

    fn capture_cpu_assets(&mut self, source: FrameInput<'_>, assets: &FrameAssets) -> Result<Picture, GpuError> {
        if assets.device_generation().is_some() {
            return Err(GpuError::Readback("device frame assets require a Metal capture reservation".into()));
        }
        self.capture_with_reservation(source, assets, None)
    }

    /// Captures a frame using the same atlas reservation lifecycle as a display frame.
    pub fn capture_prepared(&mut self, view: FrameView<'_>, prepared: PreparedFrameAssets) -> Result<Picture, GpuError> {
        self.capture_device_assets(FrameInput::Ram(view), prepared)
    }

    pub fn capture_mapped_prepared(&mut self, frame: MappedMetalFrame, prepared: PreparedFrameAssets) -> Result<Picture, GpuError> {
        self.capture_device_assets(FrameInput::Mapped(frame), prepared)
    }

    fn capture_device_assets(&mut self, source: FrameInput<'_>, prepared: PreparedFrameAssets) -> Result<Picture, GpuError> {
        let generation = prepared.reservation.device_generation();
        let assets =
            self.context.frame_asset_policy().ok_or_else(|| GpuError::Readback("the Metal session has no device asset policy".into()))?;
        if assets.device_generation() != generation
            || !assets.owns(&prepared.reservation)
            || !prepared.reservation.owns_assets(&prepared.assets)
        {
            return Err(GpuError::Readback("the Metal capture reservation belongs to a stale generation".into()));
        }
        self.capture_with_reservation(source, &prepared.assets, Some((prepared.reservation, assets)))
    }

    fn capture_with_reservation(
        &mut self,
        source: FrameInput<'_>,
        assets: &FrameAssets,
        reservation: Option<(FrameReservation, DeviceAssets)>,
    ) -> Result<Picture, GpuError> {
        let fail = |error: MetalError| GpuError::Readback(error.to_string());
        let [width, height] = source.header().viewport_px;
        let extent = octara_render::pixels::dimensions((width, height), 1.0).map_err(GpuError::Readback)?;
        if self.offscreen.as_ref().is_none_or(|capture| capture.extent != [extent.0, extent.1]) {
            self.offscreen = Some(Offscreen::new(self.context.device(), extent.0, extent.1).map_err(fail)?);
        }

        let offscreen = self.offscreen.take().expect("Metal frame capture target");
        let capture = (|| {
            self.record_frame(&offscreen.target, source, assets, [0.0; 4], Some(offscreen.residency.set()), Some(offscreen.copy()))?;
            let (completed, retirement) = std::sync::mpsc::sync_channel(1);
            if let Err(error) = self.submit(None, false, reservation, move |result| {
                let _ = completed.send(result.map_err(|failure| failure.error));
            }) {
                self.discard_unsubmitted();
                return Err(error);
            }
            self.wait_for_frame()?;
            retirement
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(|_| MetalError::from("Metal capture did not retire its GPU asset reservation"))?
                .map_err(MetalError::from)?;
            offscreen.picture()
        })();
        self.offscreen = Some(offscreen);
        capture.map_err(fail)
    }

    pub(crate) fn set_pressure(&mut self, pressure: bool) {
        self.pressure = pressure;
        self.mapped_pool.set_pressure(pressure || self.pipelines.pressure());
        self.ready_for_frame();
    }

    pub(crate) fn ready_for_frame(&mut self) -> bool {
        if let Some(frame) = &self.pending {
            if matches!(frame.prepared.status(), SubmitStatus::Recorded | SubmitStatus::Submitted) {
                return false;
            }
            self.pending = None;
            let slot = &mut self.slots[((self.next_frame - 1) & 1) as usize];
            slot.resources.retire(&mut slot.residency, true);
            slot.residency.commit();
        }
        if self.pressure || self.pipelines.pressure() {
            for slot in &mut self.slots {
                slot.scratch.release(&mut slot.residency);
                slot.clips.release(&mut slot.residency);
                slot.resources.clear(&mut slot.residency);
                slot.residency.commit();
            }
            self.pipelines.trim_under_pressure(self.context.frame_asset_policy().as_ref());
        }
        true
    }

    pub(crate) fn discard_unsubmitted(&mut self) {
        if self.pending.as_ref().is_some_and(|frame| frame.prepared.status() == SubmitStatus::Recorded) {
            self.pending = None;
            let slot = &mut self.slots[((self.next_frame - 1) & 1) as usize];
            slot.resources.clear(&mut slot.residency);
            slot.residency.commit();
        }
    }

    pub(crate) fn submit_drawable(
        &mut self,
        drawable: &ProtocolObject<dyn MTLDrawable>,
        transactional: bool,
        reservation: Option<(FrameReservation, DeviceAssets)>,
        completion: impl FnOnce(SubmitResult) + Send + 'static,
    ) -> Result<(), MetalError> {
        self.submit(Some(drawable), transactional, reservation, completion)
    }

    fn submit(
        &mut self,
        drawable: Option<&ProtocolObject<dyn MTLDrawable>>,
        transactional: bool,
        reservation: Option<(FrameReservation, DeviceAssets)>,
        completion: impl FnOnce(SubmitResult) + Send + 'static,
    ) -> Result<(), MetalError> {
        let prepared = self.pending()?;
        if prepared.status() != SubmitStatus::Recorded {
            return Err("the Metal frame was already submitted".into());
        }
        let Some((reservation, assets)) = reservation else {
            return prepared.submit(drawable, transactional, Some(completion));
        };
        let device_gen = reservation.device_generation();
        let policy = self.context.frame_asset_policy().ok_or("the Metal session has no device asset policy")?;
        let recorded =
            self.slots[((self.next_frame - 1) & 1) as usize].resources.assets().ok_or("Metal frame asset bindings were retired")?;
        if assets.device_generation() != device_gen
            || !policy.owns(&reservation)
            || !assets.owns(&reservation)
            || !reservation.owns_assets(recorded)
        {
            return Err("the Metal frame reservation does not own the recorded device assets".into());
        }
        let mut sequence = self.context.frame_submissions.lock().expect("Metal frame submission order");
        let submission = sequence.checked_add(1).ok_or("the Metal submission sequence was exhausted")?;
        let token = GpuCompletionToken { device_gen, submission };
        let pipelines = self.pipelines.clone();
        #[cfg(test)]
        let force_failure = self.fail_next_gpu_retirement.replace(false);
        let result = prepared.submit(
            drawable,
            transactional,
            Some(move |result: SubmitResult| {
                #[cfg(test)]
                let result = if force_failure {
                    Err(crate::submit::SubmitFailure { error: "injected Metal retirement failure".into(), device_removed: false })
                } else {
                    result
                };
                assets.complete(token, result.is_ok());
                pipelines.trim_under_pressure(Some(&assets));
                completion(result);
            }),
        );
        // Transactional drawable presentation can fail after Metal accepted its command.
        if prepared.status() != SubmitStatus::Recorded {
            *sequence = submission;
            reservation.commit(token).map_err(|error| MetalError::from(error.to_string()))?;
        }
        result
    }

    fn pending(&self) -> Result<&Prepared, MetalError> {
        self.pending.as_ref().map(|frame| &frame.prepared).ok_or_else(|| "the Metal frame session has no recording".into())
    }

    /// Waits for the previous submission and returns Metal's hardware execution timestamps.
    pub fn wait_for_frame(&mut self) -> Result<SubmitTiming, MetalError> {
        let completion = self.pending()?.wait();
        self.ready_for_frame();
        completion
    }

    #[cfg(test)]
    pub(super) fn record(
        &mut self,
        target: &ProtocolObject<dyn MTLTexture>,
        view: FrameView<'_>,
        assets: &FrameAssets,
        clear: [f64; 4],
        target_residency: Option<&ProtocolObject<dyn MTLResidencySet>>,
        readback: Option<ReadbackCopy<'_>>,
    ) -> Result<MetalDirectFrameStats, MetalError> {
        self.record_frame(target, FrameInput::Ram(view), assets, clear, target_residency, readback)
    }

    pub(crate) fn record_frame(
        &mut self,
        target: &ProtocolObject<dyn MTLTexture>,
        source: FrameInput<'_>,
        assets: &FrameAssets,
        clear: [f64; 4],
        target_residency: Option<&ProtocolObject<dyn MTLResidencySet>>,
        readback: Option<ReadbackCopy<'_>>,
    ) -> Result<MetalDirectFrameStats, MetalError> {
        if !self.ready_for_frame() {
            return Err("a Metal frame is still pending".into());
        }
        let start = Instant::now();
        match &source {
            FrameInput::Ram(view) => view.validate().map_err(|error| MetalError::from(error.to_string()))?,
            FrameInput::Mapped(frame) if !frame.matches_queue(&self.context) => {
                return Err("the mapped Metal frame belongs to another device context".into());
            }
            FrameInput::Mapped(_) => {}
        }
        if !ptr::eq(&*target.device(), self.context.device()) {
            return Err("the Metal target belongs to another device".into());
        }
        if !drawable_fits(target, source.header()) {
            return Err("the Metal target is smaller than the frame viewport".into());
        }
        let data = source.data();
        resources::validate(&data, assets)?;

        let index = self.next_frame;
        let next_frame = index.checked_add(1).ok_or("the Metal frame counter was exhausted")?;
        let slot = &mut self.slots[(index & 1) as usize];
        let wire_bytes =
            FrameStream::ALL.into_iter().map(|stream| u64::from(data.header.counts[stream as usize]) * u64::from(stream.stride())).sum();
        let (upload_bytes, mapped_write_bytes, mapped_residency) = match &source {
            FrameInput::Ram(view) => {
                slot.upload(self.context.device(), view)?;
                (wire_bytes, 0, None)
            }
            FrameInput::Mapped(frame) => {
                write(&slot.bindings, 0, bytes_of(&frame.streams()));
                (0, wire_bytes, Some(frame.residence()))
            }
        };
        slot.scratch.prepare(self.context.device(), &mut slot.residency, target, &data, assets)?;
        slot.clips.prepare(self.context.device(), &mut slot.residency, &data, assets, viewport_extent(data.header))?;
        let policy = self.context.frame_asset_policy();
        if assets.device_generation().is_some() && !policy.as_ref().is_some_and(|policy| policy.owns_frame(assets)) {
            return Err("the Metal frame assets belong to a different or stale device generation".into());
        }
        slot.resources.prepare(self.context.device(), &mut slot.residency, &self.pipelines.assets, assets, policy.as_ref())?;
        // SAFETY: The borrowed target is held by the caller through this retain.
        let pinned_target = unsafe { objc2::rc::Retained::retain(ptr::from_ref(target).cast_mut()) }.expect("live Metal target");
        let draw = Drawing {
            view: data,
            assets,
            slot,
            target: &pinned_target,
            target_residency,
            mapped_residency,
            clear,
            pipelines: &self.pipelines,
        };
        let recorded = (|| {
            let result = match &self.context.queue {
                Queue::Metal3(queue) => {
                    let frame = Metal3Frame::new(queue)?;
                    let work = draw.encode(&frame, readback)?;
                    (Prepared::Metal3(frame.finish()?), work)
                }
                Queue::Metal4(queue) => {
                    let frame = self.modern.as_ref().expect("Metal 4 frame session").begin(queue)?;
                    if target_residency.is_none() {
                        frame.retain_allocation(ProtocolObject::from_ref(target));
                    }
                    let work = draw.encode(&frame, readback)?;
                    (Prepared::Metal4(frame.finish()?), work)
                }
            };
            Ok::<_, MetalError>(result)
        })();
        let (prepared, (work, external)) = match recorded {
            Ok(recorded) => recorded,
            Err(error) => {
                slot.resources.clear(&mut slot.residency);
                slot.residency.commit();
                return Err(error);
            }
        };
        let mapped = match source {
            FrameInput::Ram(_) => None,
            FrameInput::Mapped(frame) => Some(frame),
        };
        self.pending = Some(PendingFrame { prepared, _target: pinned_target, _external: external, _mapped: mapped });
        self.next_frame = next_frame;
        let stats = MetalDirectFrameStats {
            frame_index: index,
            encode: start.elapsed(),
            draw_calls: work.draws,
            render_passes: work.passes,
            glyph_raster_passes: work.glyph_passes,
            clip_mask_passes: work.clip_passes,
            upload_bytes,
            mapped_write_bytes,
        };
        self.last_recorded = Some(stats);
        Ok(stats)
    }
}

fn viewport_extent(header: &octara_render::frame::FrameHeader) -> [usize; 2] {
    header.viewport_px.map(|pixels| pixels.ceil().max(1.0) as usize)
}

pub(crate) fn drawable_fits(target: &ProtocolObject<dyn MTLTexture>, header: &FrameHeader) -> bool {
    let [width, height] = viewport_extent(header);
    target.width() >= width && target.height() >= height
}

impl Drop for MetalFrameSession {
    fn drop(&mut self) {
        if let Some(frame) = &self.pending
            && frame.prepared.status() == SubmitStatus::Submitted
        {
            let _ = frame.prepared.wait();
        }
    }
}

impl FrameSlot {
    fn new(device: &Device) -> Result<Self, MetalError> {
        let streams = target::shared_buffer(device, 0)?;
        let bindings = target::shared_buffer(device, size_of::<Streams>())?;
        let mut residency = Residency::new(device, "Octara direct frame slot")?;
        residency.add(ProtocolObject::from_ref(&*streams));
        residency.add(ProtocolObject::from_ref(&*bindings));
        let resources = resources::ResourceSlot::new(device, &mut residency)?;
        let clips = clips::ClipMasks::new(device, &mut residency)?;
        residency.commit();
        Ok(Self { streams, bindings, residency, resources, clips, scratch: Scratch::default(), fence: effects::new_fence(device)? })
    }

    fn upload(&mut self, device: &Device, view: &FrameView<'_>) -> Result<(), MetalError> {
        let header = view.header;
        let last = FrameStream::CurveIndex as usize;
        // FrameView validation checked all stream ranges before the upload.
        let length = header.offsets[last] as usize + view.stream_bytes(FrameStream::CurveIndex).len();
        if self.streams.length() < length {
            let replacement = target::shared_buffer(device, length.checked_next_power_of_two().ok_or("Metal frame upload is too large")?)?;
            self.residency.remove(ProtocolObject::from_ref(&*self.streams));
            self.residency.add(ProtocolObject::from_ref(&*replacement));
            self.residency.commit();
            self.streams = replacement;
        }
        for stream in FrameStream::ALL {
            let offset = header.offsets[stream as usize] as usize;
            write(&self.streams, offset, view.stream_bytes(stream));
        }
        let streams = Streams { addresses: header.offsets.map(|offset| self.streams.gpuAddress() + u64::from(offset)), _pad: 0 };
        write(&self.bindings, 0, bytes_of(&streams));
        Ok(())
    }
}

fn write(buffer: &Buffer, offset: usize, bytes: &[u8]) {
    if !bytes.is_empty() {
        debug_assert!(offset + bytes.len() <= buffer.length());
        // SAFETY: The caller holds a retired slot and validated the destination range.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.contents().cast::<u8>().as_ptr().add(offset), bytes.len()) };
    }
}

struct Drawing<'a> {
    view: FrameData<'a>,
    assets: &'a FrameAssets,
    slot: &'a FrameSlot,
    target: &'a Texture,
    target_residency: Option<&'a ProtocolObject<dyn MTLResidencySet>>,
    mapped_residency: Option<&'a ProtocolObject<dyn MTLResidencySet>>,
    clear: [f64; 4],
    pipelines: &'a Pipelines,
}

struct DirectWork {
    passes: u32,
    draws: u32,
    glyph_passes: u32,
    clip_passes: u32,
}

impl Drawing<'_> {
    fn encode(self, frame: &impl FrameEncoder, readback: Option<ReadbackCopy<'_>>) -> Result<(DirectWork, external::Frame), MetalError> {
        frame.use_residency(self.slot.residency.set());
        for residency in [self.target_residency, self.mapped_residency].into_iter().flatten() {
            frame.use_residency(residency);
        }

        let external = self.slot.acquire_externals(&self, frame)?;
        let glyph_passes = self.rasterize_glyphs(frame)?;
        let (prefix_passes, clip_draws) = self.rasterize_clip_masks(frame, glyph_passes)?;
        let clip_passes = prefix_passes - glyph_passes;
        let (passes, draws) = self.effects(frame, prefix_passes, self.view.raster_jobs.len() as u32 + clip_draws)?;
        if let Some(copy) = readback {
            frame.copy_texture(self.target, copy.pixels, copy.size, copy.row, copy.bytes)?;
        }
        external.finish(frame);
        Ok((DirectWork { passes, draws, glyph_passes, clip_passes }, external))
    }
}
