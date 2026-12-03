//! Shared atlas liveness across active windows and submitted commands.

use std::sync::{Arc, Mutex};

use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_core::model::memory::MemoryPressure;

use crate::{
    MetalError,
    residency::Residency,
    target::{self, Buffer, Device, Texture},
};

use super::{ATLAS_SIDE, ATLAS_SLOTS_PER_SLICE, GlyphBuffers};

pub(super) struct AtlasLifetime {
    state: Mutex<Liveness>,
}

struct Liveness {
    allocation: Option<Arc<AtlasAllocation>>,
    windows: usize,
    readers: usize,
    pressure: bool,
    volatile: bool,
    generation: u32,
}

pub(super) struct AtlasAllocation {
    pub(super) texture: Texture,
    pub(super) arguments: Buffer,
    pub(super) slices: usize,
    residency: Residency,
}

// The coverage texture is updated by the GPU. The owning lifetime serializes
// purge transitions with readers, and the argument buffer is immutable.
unsafe impl Send for AtlasAllocation {}
unsafe impl Sync for AtlasAllocation {}

impl AtlasAllocation {
    fn new(device: &Device, slices: usize) -> Result<Self, MetalError> {
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::R8Unorm,
                ATLAS_SIDE,
                ATLAS_SIDE,
                false,
            )
        };
        descriptor.setTextureType(MTLTextureType::Type2DArray);
        unsafe { descriptor.setArrayLength(slices) };
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget);
        let texture = device.newTextureWithDescriptor(&descriptor).ok_or("Could not allocate the Metal glyph atlas")?;
        let arguments = target::shared_buffer(device, size_of::<MTLResourceID>())?;
        // This is a single Tier 2 texture handle at the start of the argument buffer.
        unsafe { arguments.contents().cast::<MTLResourceID>().as_ptr().write(texture.gpuResourceID()) };
        let mut residency = Residency::new(device, "Octara glyph coverage residency")?;
        residency.add(ProtocolObject::from_ref(&*texture));
        residency.add(ProtocolObject::from_ref(&*arguments));
        residency.commit();
        Ok(Self { texture, arguments, slices, residency })
    }
}

impl AtlasLifetime {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(Liveness { allocation: None, windows: 0, readers: 0, pressure: false, volatile: false, generation: 1 }),
        })
    }

    pub(super) fn window(self: &Arc<Self>) -> GlyphWindow {
        self.state.lock().expect("Metal atlas liveness").windows += 1;
        GlyphWindow { atlas: self.clone(), active: true }
    }

    pub(super) fn bytes(&self) -> usize {
        let state = self.state.lock().expect("Metal atlas liveness");
        state.allocation.as_ref().map_or(0, |atlas| atlas.slices * ATLAS_SIDE * ATLAS_SIDE)
    }

    pub(super) fn acquire(
        self: &Arc<Self>,
        device: &Device,
        desired_slices: usize,
        outlines: &Arc<GlyphBuffers>,
    ) -> Result<GlyphRead, MetalError> {
        let mut state = self.state.lock().expect("Metal atlas liveness");
        let slices = state.allocation.as_ref().map_or(0, |atlas| atlas.slices);
        if desired_slices > slices && state.readers == 0 {
            state.allocation = Some(Arc::new(AtlasAllocation::new(device, desired_slices)?));
            if slices != 0 {
                state.generation = state.generation.checked_add(1).expect("Metal atlas generation exhausted");
            }
            state.volatile = false;
        }
        let allocation = Arc::clone(state.allocation.as_ref().ok_or("The Metal glyph atlas was not allocated")?);
        if state.volatile {
            if allocation.texture.setPurgeableState(MTLPurgeableState::NonVolatile) == MTLPurgeableState::Empty {
                state.generation = state.generation.checked_add(1).expect("Metal atlas generation exhausted");
            }
            state.volatile = false;
        }
        state.readers += 1;
        Ok(GlyphRead { atlas: self.clone(), allocation, outlines: outlines.clone(), generation: state.generation })
    }

    pub(super) fn pressure(&self, pressure: MemoryPressure) {
        let mut state = self.state.lock().expect("Metal atlas liveness");
        state.pressure = pressure != MemoryPressure::Normal;
        offer_reclaim(&mut state);
    }
}

fn offer_reclaim(state: &mut Liveness) {
    if !state.volatile
        && state.readers == 0
        && (state.windows == 0 || state.pressure)
        && let Some(allocation) = &state.allocation
    {
        allocation.texture.setPurgeableState(MTLPurgeableState::Volatile);
        state.volatile = true;
        state.pressure = false;
    }
}

pub(crate) struct GlyphWindow {
    atlas: Arc<AtlasLifetime>,
    active: bool,
}

impl GlyphWindow {
    pub(crate) fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        let mut state = self.atlas.state.lock().expect("Metal atlas liveness");
        if active {
            state.windows += 1;
        } else {
            state.windows -= 1;
            offer_reclaim(&mut state);
        }
    }
}

impl Drop for GlyphWindow {
    fn drop(&mut self) {
        self.set_active(false);
    }
}

pub(crate) struct GlyphRead {
    atlas: Arc<AtlasLifetime>,
    pub(super) allocation: Arc<AtlasAllocation>,
    pub(super) outlines: Arc<GlyphBuffers>,
    pub(super) generation: u32,
}

impl GlyphRead {
    pub(super) fn residency(&self) -> &ProtocolObject<dyn MTLResidencySet> {
        self.allocation.residency.set()
    }

    pub(super) fn slot_count(&self) -> u32 {
        (self.allocation.slices * ATLAS_SLOTS_PER_SLICE) as u32
    }
}

impl Drop for GlyphRead {
    fn drop(&mut self) {
        let mut state = self.atlas.state.lock().expect("Metal atlas liveness");
        state.readers -= 1;
        offer_reclaim(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use crate::{GpuContext, WindowGpuState, capture};
    use octara_core::model::paint::{FontFace, FontId};
    use octara_render::{
        GpuScene,
        abi::{GlyphPayload, PrimHeader, PrimKind},
    };
    use skrifa::{FontRef, MetadataProvider};

    use super::*;

    #[test]
    fn private_atlas_rebuilds_after_discard_and_respects_active_windows() {
        let context = match GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() && error.diagnostic().is_some() => return,
            Err(error) => panic!("Metal required for atlas lifetime test: {error}"),
        };
        let font = octara_render::fonts::cjk::REGULAR;
        let glyph = FontRef::new(font).unwrap().charmap().map('字').unwrap();
        let mut scene = GpuScene::default();
        scene.fonts.push(FontFace { id: FontId(0x0050_5552_4745), data: font.into(), index: 0 }.into());
        let bounds = [0.0, 24.0, 24.0, 48.0];
        let payload = GlyphPayload { rect: bounds, color: 0xffffffff, font_id: 0, glyph_id: glyph.to_u32(), font_size: 24.0 };
        scene.alloc_page(0, u32::MAX, [0.0, 0.0, 30.0, 30.0], &[(PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0), payload.into())]).unwrap();

        let mut first_window = WindowGpuState::new(context.clone()).unwrap();
        let mut second_window = WindowGpuState::new(context.clone()).unwrap();
        let before = capture(context.clone(), &scene, 32, 32, 1.0, 0.0).unwrap();
        assert_eq!(before.feedback.glyph_miss_count, 1);
        assert!(before.rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 150));
        first_window.set_glyph_window_active(false);
        let atlas = &context.legacy().glyphs.atlas;
        {
            let state = atlas.state.lock().unwrap();
            assert!(!state.volatile);
            assert_eq!(
                state.allocation.as_ref().unwrap().texture.setPurgeableState(MTLPurgeableState::KeepCurrent),
                MTLPurgeableState::NonVolatile
            );
        }
        second_window.set_glyph_window_active(false);
        context.set_glyph_memory_pressure(MemoryPressure::Critical);
        {
            let state = atlas.state.lock().unwrap();
            assert_eq!(state.readers, 0);
            assert!(state.volatile);
            state.allocation.as_ref().unwrap().texture.setPurgeableState(MTLPurgeableState::Empty);
        }

        first_window.set_glyph_window_active(true);
        let after = capture(context, &scene, 32, 32, 1.0, 1.0).unwrap();
        assert_eq!(after.feedback.glyph_miss_count, 1);
        assert_eq!(before.rgba, after.rgba);
        eprintln!("Purged private atlas rebuilt from resident outlines in a {:.3} ms GPU frame", after.gpu_time.as_secs_f64() * 1000.0);
    }
}
