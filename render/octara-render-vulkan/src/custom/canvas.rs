use crate::{
    device::Device,
    ring::Frame,
    texture::{Access, Texture, barrier},
};
use ash::vk;
use octara_model::{
    capture::{PaintFallback, PaintOutcome, PaintSample},
    custom::{CustomComputePass, CustomPass},
    geometry::Rect,
    identity::NodeId,
    memory::{CacheBudget, MemoryPressure},
    paint::PaintInput,
};
use octara_render::plan::{CustomPassPaint, Draw, FramePlan, FrameProfile};
use std::{
    any::Any,
    cell::Cell,
    collections::VecDeque,
    sync::{Arc, Weak},
    time::Duration,
};

type Record = dyn Fn(VulkanPass<'_>) -> Result<(), PaintFallback> + Send + Sync;

/// Vulkan callback for a backend-neutral custom offscreen pass.
pub struct VulkanPassEncoder(Box<Record>);

impl VulkanPassEncoder {
    /// Records on Octara's graphics worker. Returning an error selects the effect's fallback.
    pub fn new(record: impl Fn(VulkanPass<'_>) -> Result<(), PaintFallback> + Send + Sync + 'static) -> Self {
        Self(Box::new(record))
    }
}

/// A live command buffer and its renderer-owned offscreen attachment.
///
/// The callback borrows the device and target for recording. Keep the target in
/// `GENERAL` layout when returning, and end every rendering instance you start.
/// Octara owns command buffer submission, attachment retention, and presentation.
/// The output contains premultiplied linear-sRGB pixels.
pub struct VulkanPass<'a> {
    pub device: &'a ash::Device,
    pub command_buffer: vk::CommandBuffer,
    pub target: vk::Image,
    pub target_view: vk::ImageView,
    pub size: [u32; 2],
    pub source: NodeId,
    pub scale: f32,
    /// Logical window coordinates, or local coordinates for a retained pass.
    pub rect: Rect,
    pub radius: [f32; 4],
    /// Available for volatile draws.
    pub sampled_at: Option<Duration>,
    pub input: &'a PaintInput,
    compute_spec: Option<CustomComputePass>,
    // The private field also prevents safe construction with unrelated handles.
    rendering: Cell<bool>,
    owner: &'a Arc<Device>,
}

impl VulkanPass<'_> {
    pub fn compute_spec(&self) -> Option<CustomComputePass> {
        self.compute_spec
    }

    pub const FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const TARGET_LAYOUT: vk::ImageLayout = vk::ImageLayout::GENERAL;

    /// The device owner for resources imported through the Vulkan backend.
    pub fn device_owner(&self) -> &Arc<Device> {
        self.owner
    }

    /// Opens dynamic rendering over the existing target pixels.
    ///
    /// The callback can bind pipelines and draw into the attachment. Returned
    /// errors still close the rendering instance.
    pub fn render(&self, record: impl FnOnce() -> Result<(), PaintFallback>) -> Result<(), PaintFallback> {
        if self.rendering.replace(true) {
            return Err(PaintFallback::EncodingFailed);
        }
        let attachment = [vk::RenderingAttachmentInfo::default()
            .image_view(self.target_view)
            .image_layout(Self::TARGET_LAYOUT)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let info = vk::RenderingInfo::default().render_area(area(self.size)).layer_count(1).color_attachments(&attachment);
        // SAFETY: Octara initializes this target for dynamic rendering before invoking the callback.
        unsafe { self.device.cmd_begin_rendering(self.command_buffer, &info) };
        let _scope = Rendering(self);
        record()
    }
}

struct Rendering<'a, 'device>(&'a VulkanPass<'device>);

impl Drop for Rendering<'_, '_> {
    fn drop(&mut self) {
        // SAFETY: The matching begin call owns this rendering instance.
        unsafe { self.0.device.cmd_end_rendering(self.0.command_buffer) };
        self.0.rendering.set(false);
    }
}

pub(super) fn area([width, height]: [u32; 2]) -> vk::Rect2D {
    vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } }
}

type OpaqueOwner = Weak<dyn Any + Send + Sync>;

struct Key {
    program: OpaqueOwner,
    data: Option<OpaqueOwner>,
    source: NodeId,
    rect: [u32; 4],
    params: [u32; 4],
    radius: [u32; 4],
    scale: u32,
    size: [u32; 2],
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
            scale: scale.to_bits(),
            size: paint.size,
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.program.ptr_eq(&other.program)
            && self.source == other.source
            && self.rect == other.rect
            && self.params == other.params
            && self.radius == other.radius
            && self.scale == other.scale
            && self.size == other.size
            && match (&self.data, &other.data) {
                (None, None) => true,
                (Some(a), Some(b)) => a.ptr_eq(b),
                _ => false,
            }
    }

    fn bytes(&self) -> usize {
        let [width, height] = self.size;
        (width as usize).saturating_mul(height as usize).saturating_mul(8)
    }
}

struct Retained {
    mount: Weak<()>,
    key: Key,
    texture: Texture,
    revision: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Outputs {
    pub(crate) textures: Vec<Option<Texture>>,
    pub(crate) refreshed_retained: Vec<NodeId>,
    retained: Vec<Retained>,
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: VecDeque<Retained>,
    bytes: usize,
    pressure: MemoryPressure,
}

impl Cache {
    const BYTES: CacheBudget = CacheBudget::reclaimable(32 * 1024 * 1024);
    const ENTRIES: CacheBudget = CacheBudget::reclaimable(64);

    pub(crate) fn trim(&mut self, pressure: MemoryPressure) {
        self.pressure = pressure;
        self.entries.retain(|entry| {
            let alive = entry.mount.strong_count() != 0;
            if !alive {
                self.bytes -= entry.key.bytes();
            }
            alive
        });
        while self.bytes > Self::BYTES.limit(pressure) || self.entries.len() > Self::ENTRIES.limit(pressure) {
            let entry = self.entries.pop_front().expect("canvas exceeds budget");
            self.bytes -= entry.key.bytes();
        }
    }

    fn reuse(&mut self, mount: &Weak<()>, key: &Key) -> Option<(Texture, Option<u64>)> {
        let index = self.entries.iter().position(|entry| entry.mount.ptr_eq(mount) && entry.key.matches(key))?;
        let entry = self.entries.remove(index).expect("matched retained canvas");
        let output = (entry.texture.clone(), entry.revision);
        self.entries.push_back(entry);
        Some(output)
    }

    pub(crate) fn record(
        &mut self,
        device: &Arc<Device>,
        frame: &mut Frame<'_>,
        plan: &mut FramePlan,
        scale: f32,
        profile: &mut FrameProfile,
    ) -> Outputs {
        self.trim(self.pressure);
        let mut outputs = Outputs { textures: Vec::with_capacity(plan.requests.custom_passes.len()), ..Outputs::default() };
        for (index, request) in plan.requests.custom_passes.iter().enumerate() {
            let paint = &request.paint;
            let retained = request.retained_mount.as_ref().map(|mount| (mount, Key::new(paint, scale)));
            let receipt = &mut plan.requests.receipts[request.receipt];
            if let Some((mount, key)) = &retained
                && let Some((texture, revision)) = self.reuse(mount, key)
            {
                frame.retain(texture.clone());
                outputs.textures.push(Some(texture));
                receipt.outcome = PaintOutcome::Retained { revision };
                profile.retained_canvases += 1;
                continue;
            }
            let encoder = paint.program.downcast_ref::<CustomPass>().and_then(CustomPass::backend::<VulkanPassEncoder>);
            let rendered = match encoder {
                Some(encoder) => {
                    if retained.is_some() {
                        outputs.refreshed_retained.push(paint.source);
                    }
                    record(device, frame, paint, scale, encoder)
                }
                None => Err(PaintFallback::UnsupportedProgram),
            };
            match rendered {
                Ok(texture) => {
                    if let Some((mount, key)) = retained {
                        outputs.retained.push(Retained { mount: mount.clone(), key, texture: texture.clone(), revision: None });
                    }
                    let [width, height] = paint.size;
                    profile.canvas_pixels += u64::from(width) * u64::from(height);
                    receipt.outcome = PaintOutcome::Rendered;
                    outputs.textures.push(Some(texture));
                }
                Err(reason) => {
                    let pass = &mut plan.passes[request.pass];
                    let batch = pass.batches.iter_mut().find(|batch| batch.draw == Draw::CustomPass(index)).expect("planned canvas");
                    pass.paints[batch.instances.clone()].fill(request.fallback);
                    batch.draw = Draw::Quad;
                    receipt.outcome = PaintOutcome::Fallback { reason };
                    outputs.textures.push(None);
                }
            }
        }
        outputs
    }

    /// Call after successful submission on this device's graphics queue.
    pub(crate) fn finish(&mut self, outputs: &mut Outputs, sample: Option<PaintSample>) {
        for mut entry in outputs.retained.drain(..) {
            if let Some(index) = self.entries.iter().position(|old| old.mount.ptr_eq(&entry.mount)) {
                self.bytes -= self.entries.remove(index).expect("matched cached mount").key.bytes();
            }
            entry.revision = sample.map(|sample| sample.revision);
            self.bytes = self.bytes.saturating_add(entry.key.bytes());
            self.entries.push_back(entry);
        }
        self.trim(self.pressure);
    }
}

const GENERAL: Access = Access {
    layout: vk::ImageLayout::GENERAL,
    stage: vk::PipelineStageFlags2::ALL_COMMANDS,
    access: vk::AccessFlags2::from_raw(vk::AccessFlags2::MEMORY_READ.as_raw() | vk::AccessFlags2::MEMORY_WRITE.as_raw()),
};

fn record(
    device: &Arc<Device>,
    frame: &mut Frame<'_>,
    paint: &CustomPassPaint,
    scale: f32,
    encoder: &VulkanPassEncoder,
) -> Result<Texture, PaintFallback> {
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::STORAGE
        | vk::ImageUsageFlags::SAMPLED
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::TRANSFER_SRC;
    let texture = Texture::new(device, paint.size, VulkanPass::FORMAT, usage, vk::ImageAspectFlags::COLOR)
        .map_err(|_| PaintFallback::PreparationFailed)?;
    let command = frame.command();
    frame.retain(texture.clone());
    // SAFETY: The fresh texture supports clearing, and the frame retains it through submission.
    unsafe {
        barrier(device, command, texture.image(), texture.range(), Access::UNDEFINED, Access::TRANSFER_DST);
        device.raw().cmd_clear_color_image(
            command,
            texture.image(),
            Access::TRANSFER_DST.layout,
            &vk::ClearColorValue { float32: [0.0; 4] },
            &[texture.range()],
        );
        barrier(device, command, texture.image(), texture.range(), Access::TRANSFER_DST, GENERAL);
    }
    (encoder.0)(VulkanPass {
        device: device.raw(),
        command_buffer: command,
        target: texture.image(),
        target_view: texture.view(),
        size: paint.size,
        source: paint.source,
        scale,
        rect: paint.rect,
        radius: paint.radius,
        sampled_at: paint.sampled_at,
        input: &paint.input,
        compute_spec: paint.compute(),
        rendering: Cell::new(false),
        owner: device,
    })?;
    // SAFETY: The callback's completed commands left the retained attachment in GENERAL.
    unsafe { barrier(device, command, texture.image(), texture.range(), GENERAL, Access::FRAGMENT_READ) };
    Ok(texture)
}
