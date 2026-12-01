//! Native author passes and their window-local retained outputs.

use super::residency::Allocation;
use super::target::{Command, Device, Texture, WORKING_FORMAT, render_pass};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::{
    capture::{PaintFallback, PaintOutcome, PaintSample},
    custom::{CustomComputePass, CustomPass, CustomPassMode},
    geometry::Rect,
    identity::NodeId,
    paint::PaintInput,
};
use octara_render::plan::{CustomPassPaint, Draw, FramePlan, FrameProfile};
use std::{any::Any, collections::VecDeque, sync::Weak, time::Duration};

type Record = dyn Fn(MetalPass<'_>) -> Result<(), PaintFallback> + Send + Sync;

/// Metal recording callback bound to a backend-agnostic [`CustomPass`].
pub struct MetalPassEncoder(Box<Record>);

impl MetalPassEncoder {
    /// Binds a callback that records on the renderer's device worker. Returning a
    /// failure causes the fallback quad to be composited for this draw.
    pub fn new(record: impl Fn(MetalPass<'_>) -> Result<(), PaintFallback> + Send + Sync + 'static) -> Self {
        Self(Box::new(record))
    }
}

/// Native GPU resources and the immutable paint inputs for one custom draw.
pub struct MetalPass<'a> {
    pub device: &'a ProtocolObject<dyn MTLDevice>,
    /// The active frame command buffer. Finish any encoders you create before
    /// returning. Submission and presentation are managed by Octara.
    pub command_buffer: &'a ProtocolObject<dyn MTLCommandBuffer>,
    /// The renderer-owned texture begins transparent and supports render targets,
    /// shader reads and shader writes. Write premultiplied linear-sRGB pixels.
    /// Use this texture only while recording this callback.
    pub target: &'a ProtocolObject<dyn MTLTexture>,
    pub source: NodeId,
    /// Target dimensions in device pixels.
    pub size: [u32; 2],
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// Logical coordinates in the window, or in the local box for a retained pass.
    pub rect: Rect,
    /// Logical corner radii in top-left, top-right, bottom-right, bottom-left order.
    pub radius: [f32; 4],
    /// The application clock sampled for this frame, when available. Retained passes receive `None`.
    pub sampled_at: Option<Duration>,
    pub input: &'a PaintInput,
    compute_spec: Option<CustomComputePass>,
}

impl MetalPass<'_> {
    pub fn compute_spec(&self) -> Option<CustomComputePass> {
        self.compute_spec
    }

    /// Color format of [`Self::target`].
    pub const FORMAT: MTLPixelFormat = WORKING_FORMAT;

    /// Opens a render encoder that loads and stores the current target pixels.
    pub fn render(
        &self,
        record: impl FnOnce(&ProtocolObject<dyn MTLRenderCommandEncoder>) -> Result<(), PaintFallback>,
    ) -> Result<(), PaintFallback> {
        let encoder = render_pass(self.command_buffer, self.target, None, true, [0.0; 4]).map_err(|_| PaintFallback::EncodingFailed)?;
        let result = record(&encoder);
        encoder.endEncoding();
        result
    }

    /// Opens a serial compute encoder on the frame command buffer.
    pub fn compute(
        &self,
        record: impl FnOnce(&ProtocolObject<dyn MTLComputeCommandEncoder>) -> Result<(), PaintFallback>,
    ) -> Result<(), PaintFallback> {
        let encoder = self.command_buffer.computeCommandEncoder().ok_or(PaintFallback::EncodingFailed)?;
        let result = record(&encoder);
        encoder.endEncoding();
        result
    }
}

type OpaqueOwner = Weak<dyn Any + Send + Sync>;

struct Key {
    program: OpaqueOwner,
    data: Option<OpaqueOwner>,
    source: NodeId,
    rect: [u32; 4],
    params: [u32; 4],
    radius: [u32; 4],
    size: [u32; 2],
    scale: u32,
}

impl Key {
    fn new(paint: &CustomPassPaint, scale: f32) -> Self {
        let Rect { x, y, w, h } = paint.rect;
        Self {
            program: paint.program.downgrade(),
            data: paint.input.downgrade_data(),
            source: paint.source,
            rect: [x, y, w, h].map(f32::to_bits),
            params: paint.input.params.map(f32::to_bits),
            radius: paint.radius.map(f32::to_bits),
            size: paint.size,
            scale: scale.to_bits(),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.program.ptr_eq(&other.program)
            && self.source == other.source
            && self.rect == other.rect
            && self.params == other.params
            && self.radius == other.radius
            && self.size == other.size
            && self.scale == other.scale
            && match (&self.data, &other.data) {
                (None, None) => true,
                (Some(a), Some(b)) => a.ptr_eq(b),
                _ => false,
            }
    }

    fn bytes(&self) -> u64 {
        let [width, height] = self.size;
        u64::from(width) * u64::from(height) * 8
    }
}

struct Output {
    mount: Weak<()>,
    key: Key,
    texture: Texture,
}

struct Entry {
    output: Output,
    revision: Option<u64>,
    producer: Option<Retained<Command>>,
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: VecDeque<Entry>,
    bytes: u64,
    allocations_changed: bool,
}

#[derive(Default)]
pub(crate) struct Outputs {
    pub(crate) textures: Vec<Option<Texture>>,
    pub(crate) refreshed_retained: Vec<NodeId>,
    fresh: Vec<Output>,
}

impl Cache {
    const MAX_BYTES: u64 = 32 * 1024 * 1024;
    const MAX_ENTRIES: usize = 64;

    pub(crate) fn take_allocations_changed(&mut self) -> bool {
        std::mem::take(&mut self.allocations_changed)
    }

    pub(crate) fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        self.entries.iter().map(|entry| ProtocolObject::from_ref(&*entry.output.texture))
    }

    pub(crate) fn prune(&mut self) {
        self.entries.retain_mut(|entry| {
            if entry.producer.as_ref().is_some_and(|command| command.status() == MTLCommandBufferStatus::Completed) {
                entry.producer = None;
            }
            let keep = entry.output.mount.strong_count() != 0 && entry.producer.as_ref().is_none_or(|command| submitted(command.status()));
            if !keep {
                self.bytes -= entry.output.key.bytes();
                self.allocations_changed = true;
            }
            keep
        });
    }

    fn reuse(&mut self, mount: &Weak<()>, key: &Key, command: &Command) -> Option<(Texture, Option<u64>)> {
        let index = self.entries.iter().position(|entry| {
            mount.ptr_eq(&entry.output.mount)
                && key.matches(&entry.output.key)
                && entry.producer.as_ref().is_none_or(|producer| {
                    let status = producer.status();
                    status == MTLCommandBufferStatus::Completed
                        || (submitted(status) && std::ptr::eq(&*command.commandQueue(), &*producer.commandQueue()))
                })
        })?;
        let entry = self.entries.remove(index).expect("matched custom pass output");
        let reused = (entry.output.texture.clone(), entry.revision);
        self.entries.push_back(entry);
        Some(reused)
    }

    pub(crate) fn record(
        &mut self,
        device: &Device,
        command: &Command,
        plan: &mut FramePlan,
        scale: f32,
        profile: &mut FrameProfile,
    ) -> Outputs {
        let mut outputs = Outputs::default();
        let requests = &mut plan.requests;
        outputs.textures.reserve(requests.custom_passes.len());
        for (index, request) in requests.custom_passes.iter().enumerate() {
            let paint = &request.paint;
            let retained = request.retained_mount.as_ref().map(|mount| (mount, Key::new(paint, scale)));
            let receipt = &mut requests.receipts[request.receipt];
            if let Some((mount, key)) = &retained
                && let Some((texture, revision)) = self.reuse(mount, key, command)
            {
                outputs.textures.push(Some(texture));
                receipt.outcome = PaintOutcome::Retained { revision };
                profile.retained_canvases += 1;
                continue;
            }
            let descriptor = paint.program.downcast_ref::<CustomPass>().expect("planned custom pass descriptor");
            let result = match descriptor.backend::<MetalPassEncoder>() {
                Some(encoder) => {
                    if descriptor.mode() == CustomPassMode::Retained {
                        outputs.refreshed_retained.push(paint.source);
                    }
                    record(device, command, paint, scale, encoder)
                }
                None => Err(PaintFallback::UnsupportedProgram),
            };
            match result {
                Ok(texture) => {
                    if let Some((mount, key)) = retained {
                        outputs.fresh.push(Output { mount: mount.clone(), key, texture: texture.clone() });
                    }
                    let [width, height] = paint.size;
                    profile.canvas_pixels += u64::from(width) * u64::from(height);
                    outputs.textures.push(Some(texture));
                    receipt.outcome = PaintOutcome::Rendered;
                }
                Err(reason) => {
                    let pass = &mut plan.passes[request.pass];
                    let batch = pass.batches.iter_mut().find(|batch| batch.draw == Draw::CustomPass(index)).expect("planned custom draw");
                    pass.paints[batch.instances.start] = request.fallback;
                    batch.draw = Draw::Quad;
                    outputs.textures.push(None);
                    receipt.outcome = PaintOutcome::Fallback { reason };
                }
            }
        }
        outputs
    }

    pub(crate) fn finish(&mut self, outputs: &mut Outputs, command: &Retained<Command>, sample: Option<PaintSample>) {
        self.allocations_changed |= !outputs.fresh.is_empty();
        for output in outputs.fresh.drain(..) {
            if let Some(index) = self.entries.iter().position(|entry| entry.output.mount.ptr_eq(&output.mount)) {
                self.bytes -= self.entries.remove(index).expect("matched cached mount").output.key.bytes();
            }
            self.bytes += output.key.bytes();
            self.entries.push_back(Entry { output, revision: sample.map(|sample| sample.revision), producer: Some(command.clone()) });
            while self.bytes > Self::MAX_BYTES || self.entries.len() > Self::MAX_ENTRIES {
                self.bytes -= self.entries.pop_front().expect("cache is over its budget").output.key.bytes();
            }
        }
    }
}

fn submitted(status: MTLCommandBufferStatus) -> bool {
    matches!(status, MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled | MTLCommandBufferStatus::Completed)
}

fn record(
    device: &Device,
    command: &Command,
    paint: &CustomPassPaint,
    scale: f32,
    encoder: &MetalPassEncoder,
) -> Result<Texture, PaintFallback> {
    let [width, height] = paint.size;
    // The plan validated both dimensions against the device limit.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            WORKING_FORMAT,
            width as usize,
            height as usize,
            false,
        )
    };
    descriptor.setStorageMode(MTLStorageMode::Private);
    descriptor.setHazardTrackingMode(MTLHazardTrackingMode::Tracked);
    descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
    let texture = device.newTextureWithDescriptor(&descriptor).ok_or(PaintFallback::PreparationFailed)?;
    let clear = render_pass(command, &texture, None, false, [0.0; 4]).map_err(|_| PaintFallback::EncodingFailed)?;
    clear.endEncoding();
    (encoder.0)(MetalPass {
        device,
        command_buffer: command,
        target: &texture,
        source: paint.source,
        size: paint.size,
        scale,
        rect: paint.rect,
        radius: paint.radius,
        sampled_at: paint.sampled_at,
        input: &paint.input,
        compute_spec: paint.compute(),
    })?;
    Ok(texture)
}
