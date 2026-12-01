//! Metal attachments and the persistent output backing.

use super::backdrop::BlurTargets;
use super::pipeline::{Pipeline, Pipelines};
use super::prepare::LayerContent;
use super::residency::Allocation;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_render::{
    DamageRect, FrameProfile, OutputColor,
    plan::{Raster, SceneSnapshot},
};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const WORKING_FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA16Float;
pub(crate) type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
pub(crate) type Encoder = ProtocolObject<dyn MTLRenderCommandEncoder>;
pub(crate) type Command = ProtocolObject<dyn MTLCommandBuffer>;
pub(crate) type Device = ProtocolObject<dyn MTLDevice>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    pub(crate) extent: [u32; 2],
    pub(crate) format: MTLPixelFormat,
    pub(crate) color: OutputColor,
    pub(crate) blit: bool,
}

impl Output {
    pub(crate) fn new(drawable: &ProtocolObject<dyn MTLTexture>, color: OutputColor) -> Result<Self, String> {
        let extent = [drawable.width(), drawable.height()];
        if extent.iter().any(|&n| n == 0 || n > 16384)
            || drawable.textureType() != MTLTextureType::Type2D
            || drawable.sampleCount() != 1
            || drawable.storageMode() == MTLStorageMode::Memoryless
        {
            return Err("Octara Metal requires a single-sample 2D output texture".into());
        }
        let usage = drawable.usage();
        if usage != MTLTextureUsage::Unknown && !usage.contains(MTLTextureUsage::RenderTarget) {
            return Err("Octara Metal requires output with render-target usage".into());
        }
        let format = drawable.pixelFormat();
        let valid = match color {
            OutputColor::Linear | OutputColor::DisplayP3Extended => format == WORKING_FORMAT,
            _ => matches!(format, MTLPixelFormat::RGBA8Unorm | MTLPixelFormat::BGRA8Unorm) || is_srgb(format),
        };
        if !valid {
            return Err(format!("Unsupported Metal output format {format:?} for {color:?}"));
        }
        Ok(Self { extent: extent.map(|n| n as u32), format, color, blit: !drawable.isFramebufferOnly() })
    }

    pub(crate) fn requires_resolve(self) -> bool {
        self.color.requires_resolve(is_srgb(self.format))
    }

    pub(crate) fn working_format(self) -> MTLPixelFormat {
        if !self.requires_resolve() || (self.color == OutputColor::SrgbPremultiplied && is_srgb(self.format)) {
            self.format
        } else {
            WORKING_FORMAT
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SurfaceTransfer {
    pub(crate) resolve: bool,
    pub(crate) blit: bool,
}

pub(crate) struct Surface {
    output: Output,
    resolve: bool,
    retain: bool,
    resolved: Option<Texture>,
    working: Option<Texture>,
    backing_valid: bool,
    allocations_changed: bool,
    pub(crate) snapshot: Option<SceneSnapshot>,
}

impl Surface {
    pub(crate) fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        self.working.iter().chain(&self.resolved).map(|texture| ProtocolObject::from_ref(&**texture))
    }

    pub(crate) fn new(device: &Device, output: Output, resolve: bool, retain: bool) -> Result<Self, String> {
        let resolved = if output.blit { Some(texture(device, output.extent, output.format, MTLStorageMode::Private, true)?) } else { None };
        let working =
            if resolve { Some(texture(device, output.extent, output.working_format(), MTLStorageMode::Private, true)?) } else { None };
        Ok(Self { output, retain, resolve, resolved, working, backing_valid: false, allocations_changed: true, snapshot: None })
    }

    pub(crate) fn matches(&self, output: Output, resolve: bool, retain: bool) -> bool {
        self.output == output && self.resolve == resolve && self.retain == retain
    }

    pub(crate) fn tracks_damage(&self) -> bool {
        self.retain
    }

    /// A full direct frame leaves the backing stale. Seed it on demand when returning
    /// to partial raster, since a framebuffer-only drawable cannot be copied or sampled.
    pub(crate) fn prepare_backing(&mut self, device: &Device, raster: Raster, reads_root: bool) -> Result<(bool, Raster), String> {
        let backed = self.output.blit || self.resolve || reads_root || !matches!(raster, Raster::Full);
        if backed && self.working.is_none() && self.resolved.is_none() {
            self.resolved = Some(texture(device, self.output.extent, self.output.format, MTLStorageMode::Private, true)?);
            self.allocations_changed = true;
        }
        let raster = if backed && !self.backing_valid { Raster::Full } else { raster };
        Ok((backed, raster))
    }

    pub(crate) fn draw_texture<'a>(
        &'a self,
        drawable: &'a ProtocolObject<dyn MTLTexture>,
        backed: bool,
    ) -> &'a ProtocolObject<dyn MTLTexture> {
        if backed { self.working.as_deref().or(self.resolved.as_deref()).expect("prepared Metal backing") } else { drawable }
    }

    pub(crate) fn transfer_plan(&self, backed: bool, raster: &Raster) -> SurfaceTransfer {
        SurfaceTransfer {
            resolve: backed && (!self.output.blit || self.resolve && !matches!(raster, Raster::Reuse)),
            blit: self.output.blit,
        }
    }

    pub(crate) fn did_record(&mut self, backed: bool, snapshot: Option<SceneSnapshot>) {
        self.backing_valid = backed;
        self.snapshot = snapshot;
    }

    pub(crate) fn take_allocations_changed(&mut self) -> bool {
        std::mem::take(&mut self.allocations_changed)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transfer(
        &self,
        command: &Command,
        drawable: &ProtocolObject<dyn MTLTexture>,
        pipelines: &Pipelines,
        raster: &Raster,
        backed: bool,
        transfer: SurfaceTransfer,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        if transfer.resolve {
            let target = if self.output.blit { self.resolved.as_deref().expect("blit backing") } else { drawable };
            let damage = match raster {
                Raster::Damage(region) if self.output.blit => Some(region.rectangles()),
                _ => None,
            };
            let load = if damage.is_some() { MTLLoadAction::Load } else { MTLLoadAction::DontCare };
            let pass = color_pass(command, target, None, load, [0.0; 4])?;
            pass.setRenderPipelineState(pipelines.state(Pipeline::Resolve, self.output.format, MTLPixelFormat::Invalid));
            let encoding = if self.working.is_some() { self.output.color } else { OutputColor::Linear };
            let params = [encoding as u32, u32::from(is_srgb(self.output.format))];
            fragment_bytes(&pass, &params, 0);
            // The source and destination have the same extent, and the shader reads level zero.
            unsafe { pass.setFragmentTexture_atIndex(Some(self.draw_texture(drawable, backed)), 0) };
            if let Some(rectangles) = damage {
                for &rect in rectangles {
                    scissor(&pass, rect);
                    fullscreen(&pass);
                    let [_, _, width, height] = rect.pixels_rect();
                    profile.output_resolve_pixels += u64::from(width) * u64::from(height);
                }
            } else {
                fullscreen(&pass);
                let [width, height] = self.output.extent;
                profile.output_resolve_pixels += u64::from(width) * u64::from(height);
            }
            pass.endEncoding();
            profile.render_passes += 1;
        }
        if transfer.blit {
            let blit = command.blitCommandEncoder().ok_or("Could not begin the Octara Metal backing blit")?;
            let origin = MTLOrigin { x: 0, y: 0, z: 0 };
            let [width, height] = self.output.extent.map(|n| n as usize);
            let size = MTLSize { width, height, depth: 1 };
            let source = self.resolved.as_deref().expect("blit backing");
            // Both textures have the same format, sample count and extent, and are distinct.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    source, 0, 0, origin, size, drawable, 0, 0, origin,
                );
            }
            blit.endEncoding();
            profile.output_blits += 1;
        }
        if transfer.blit || transfer.resolve {
            let [w, h] = self.output.extent;
            profile.output_pixels = u64::from(w) * u64::from(h);
        }
        Ok(())
    }
}

fn is_srgb(format: MTLPixelFormat) -> bool {
    matches!(format, MTLPixelFormat::RGBA8Unorm_sRGB | MTLPixelFormat::BGRA8Unorm_sRGB)
}

#[derive(Default)]
pub(crate) struct Attachments {
    layers: Vec<Option<Texture>>,
    transient_layers: Vec<Option<Texture>>,
    layer_content: Vec<Option<Arc<LayerContent>>>,
    transition_targets: Vec<TransitionTexture>,
    depth: HashMap<([u32; 2], MTLPixelFormat), Texture>,
    pub(crate) blur: BlurTargets,
    pub(crate) graph: crate::encode::graph::Arena,
    allocations_changed: bool,
}

#[derive(Clone)]
pub(crate) struct TransitionTexture {
    pub(crate) texture: Texture,
    lease: Arc<()>,
}

impl Attachments {
    pub(crate) fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        self.layers
            .iter()
            .chain(&self.transient_layers)
            .flatten()
            .map(|texture| ProtocolObject::from_ref(&**texture))
            .chain(self.transition_targets.iter().map(|target| ProtocolObject::from_ref(&*target.texture)))
            .chain(self.blur.allocations())
    }

    pub(crate) fn take_allocations_changed(&mut self) -> bool {
        std::mem::take(&mut self.allocations_changed) | self.blur.take_allocations_changed()
    }

    pub(crate) fn trim_effect_scratch(&mut self) {
        self.blur.clear();
        let count = self.transition_targets.len();
        self.transition_targets.retain(|target| Arc::strong_count(&target.lease) > 1);
        self.allocations_changed |= self.transition_targets.len() != count;
    }

    pub(crate) fn begin_frame(&mut self, layer_count: usize, targets: impl Iterator<Item = ([u32; 2], MTLPixelFormat)> + Clone) {
        self.allocations_changed |= self.layers.get(layer_count..).is_some_and(|layers| layers.iter().any(Option::is_some));
        self.layers.resize_with(layer_count, || None);
        self.layer_content.resize_with(layer_count, || None);
        self.depth.retain(|key, _| targets.clone().any(|target| target == *key));
    }

    pub(crate) fn update_layer_content(&mut self, index: usize, content: Option<&Arc<LayerContent>>) -> bool {
        let previous = &mut self.layer_content[index];
        let reused = content.is_some_and(|content| previous.as_ref().is_some_and(|previous| **previous == **content));
        *previous = content.cloned();
        reused
    }

    pub(crate) fn invalidate_layer_content(&mut self) {
        self.layer_content.fill(None);
    }

    pub(crate) fn layer(&mut self, device: &Device, index: usize, extent: [u32; 2]) -> Result<Texture, String> {
        Self::color_target(&mut self.layers[index], device, extent, &mut self.allocations_changed)
    }

    fn color_target(
        entry: &mut Option<Texture>,
        device: &Device,
        extent: [u32; 2],
        allocations_changed: &mut bool,
    ) -> Result<Texture, String> {
        if let Some(found) = entry.as_ref().filter(|texture| matching_extent(texture, extent)) {
            return Ok(found.clone());
        }
        let layer = texture(device, extent, WORKING_FORMAT, MTLStorageMode::Private, true)?;
        *entry = Some(layer.clone());
        *allocations_changed = true;
        Ok(layer)
    }

    pub(crate) fn transition_target(&mut self, device: &Device, extent: [u32; 2]) -> Result<TransitionTexture, String> {
        let mut reusable = None;
        for (index, target) in self.transition_targets.iter().enumerate() {
            // The owning serial queue orders prior commands. An accepted or
            // pending paint history entry keeps its lease alive until retired.
            if Arc::strong_count(&target.lease) == 1 {
                if matching_extent(&target.texture, extent) {
                    return Ok(target.clone());
                }
                reusable = Some(index);
            }
        }
        let target =
            TransitionTexture { texture: texture(device, extent, WORKING_FORMAT, MTLStorageMode::Private, true)?, lease: Arc::new(()) };
        if let Some(index) = reusable {
            self.transition_targets[index] = target.clone();
        } else {
            self.transition_targets.push(target.clone());
        }
        self.allocations_changed = true;
        Ok(target)
    }

    pub(crate) fn retain_graph_slots(&mut self, count: usize) {
        self.allocations_changed |= self.transient_layers.get(count..).is_some_and(|layers| layers.iter().any(Option::is_some));
        self.transient_layers.resize_with(count, || None);
    }

    pub(crate) fn transient_layer(&mut self, device: &Device, slot: usize, extent: [u32; 2]) -> Result<Texture, String> {
        Self::color_target(&mut self.transient_layers[slot], device, extent, &mut self.allocations_changed)
    }

    pub(crate) fn depth(&mut self, device: &Device, extent: [u32; 2], format: MTLPixelFormat) -> Result<Option<Texture>, String> {
        if format == MTLPixelFormat::Invalid {
            return Ok(None);
        }
        let entry = match self.depth.entry((extent, format)) {
            std::collections::hash_map::Entry::Occupied(entry) => return Ok(Some(entry.get().clone())),
            std::collections::hash_map::Entry::Vacant(entry) => entry,
        };
        #[cfg(target_abi = "sim")]
        let storage = MTLStorageMode::Private;
        #[cfg(not(target_abi = "sim"))]
        let storage = MTLStorageMode::Memoryless;
        let depth = texture(device, extent, format, storage, false)?;
        Ok(Some(entry.insert(depth).clone()))
    }
}

fn matching_extent(texture: &Texture, extent: [u32; 2]) -> bool {
    [texture.width(), texture.height()] == extent.map(|axis| axis as usize)
}

pub(crate) fn texture(
    device: &Device,
    [width, height]: [u32; 2],
    format: MTLPixelFormat,
    storage: MTLStorageMode,
    sampleable: bool,
) -> Result<Texture, String> {
    // All callers supply a supported attachment format and an extent within device limits.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, width as usize, height as usize, false)
    };
    desc.setStorageMode(storage);
    let mut usage = MTLTextureUsage::RenderTarget;
    if sampleable {
        usage |= MTLTextureUsage::ShaderRead;
    }
    desc.setUsage(usage);
    device.newTextureWithDescriptor(&desc).ok_or_else(|| format!("Could not allocate an Octara Metal {width}x{height} {format:?} texture"))
}

pub(crate) fn render_pass(
    command: &Command,
    target: &ProtocolObject<dyn MTLTexture>,
    depth: Option<&ProtocolObject<dyn MTLTexture>>,
    load: bool,
    [r, g, b, a]: [f32; 4],
) -> Result<Retained<Encoder>, String> {
    color_pass(command, target, depth, if load { MTLLoadAction::Load } else { MTLLoadAction::Clear }, [r, g, b, a])
}

pub(crate) fn color_pass(
    command: &Command,
    target: &ProtocolObject<dyn MTLTexture>,
    depth: Option<&ProtocolObject<dyn MTLTexture>>,
    load: MTLLoadAction,
    [r, g, b, a]: [f32; 4],
) -> Result<Retained<Encoder>, String> {
    let desc = MTLRenderPassDescriptor::renderPassDescriptor();
    // The descriptor has a fixed array of color attachments, starting at zero.
    let color = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(target));
    color.setLoadAction(load);
    color.setStoreAction(MTLStoreAction::Store);
    color.setClearColor(MTLClearColor { red: r.into(), green: g.into(), blue: b.into(), alpha: a.into() });
    if let Some(depth) = depth {
        let attachment = desc.depthAttachment();
        attachment.setTexture(Some(depth));
        attachment.setLoadAction(MTLLoadAction::Clear);
        attachment.setClearDepth(0.0);
        attachment.setStoreAction(MTLStoreAction::DontCare);
    }
    command.renderCommandEncoderWithDescriptor(&desc).ok_or_else(|| "Could not begin an Octara Metal render pass".into())
}

pub(crate) fn scissor(encoder: &Encoder, rect: DamageRect) {
    let [x, y, width, height] = rect.pixels_rect().map(|n| n as usize);
    // Damage is clamped to the attachment dimensions by the scene planner.
    encoder.setScissorRect(MTLScissorRect { x, y, width, height })
}

pub(crate) fn fragment_bytes<T: octara_render::plan::bytemuck::Pod>(encoder: &Encoder, value: &T, slot: usize) {
    let bytes = octara_render::plan::bytemuck::bytes_of(value);
    let ptr = std::ptr::NonNull::from(bytes).cast();
    // Metal copies these initialized uniform bytes immediately.
    unsafe { encoder.setFragmentBytes_length_atIndex(ptr, bytes.len(), slot) }
}

pub(crate) fn fullscreen(encoder: &Encoder) {
    // The full-screen vertex function uses three vertices and no vertex buffers.
    unsafe { encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn framebuffer_only_surface_seeds_the_partial_backing_on_demand() {
        objc2::rc::autoreleasepool(|_| {
            let Some(device) = MTLCreateSystemDefaultDevice() else {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
                return;
            };
            let output = Output { extent: [32, 32], format: MTLPixelFormat::BGRA8Unorm_sRGB, color: OutputColor::SrgbOpaque, blit: false };
            let mut surface = Surface::new(&device, output, false, true).unwrap();

            let (backed, raster) = surface.prepare_backing(&device, Raster::Full, false).unwrap();
            assert!(!backed && matches!(raster, Raster::Full));
            assert!(surface.resolved.is_none());
            surface.did_record(backed, None);

            let (backed, raster) = surface.prepare_backing(&device, Raster::Reuse, false).unwrap();
            assert!(backed && matches!(raster, Raster::Full));
            assert!(surface.transfer_plan(backed, &raster).resolve);
            let backing = surface.resolved.clone().expect("the partial backing");
            surface.did_record(backed, None);

            let (backed, raster) = surface.prepare_backing(&device, Raster::Reuse, false).unwrap();
            assert!(backed && matches!(raster, Raster::Reuse));
            assert!(std::ptr::eq(&*backing, surface.resolved.as_deref().unwrap()));

            let (backed, _) = surface.prepare_backing(&device, Raster::Full, false).unwrap();
            surface.did_record(backed, None);
            let (_, raster) = surface.prepare_backing(&device, Raster::Reuse, false).unwrap();
            assert!(matches!(raster, Raster::Full));

            let (backed, raster) = surface.prepare_backing(&device, Raster::Full, true).unwrap();
            assert!(backed && surface.transfer_plan(backed, &raster).resolve);
            assert_eq!(surface.resolved.unwrap().pixelFormat(), MTLPixelFormat::BGRA8Unorm_sRGB);
            assert!(surface.working.is_none());
        });
    }
}

pub(crate) fn premultiplied(color: octara_model::theme::Color) -> [f32; 4] {
    let [r, g, b, a] = color.convert::<octara_render::plan::color::LinearSrgb>().components;
    [r * a, g * a, b * a, a]
}
