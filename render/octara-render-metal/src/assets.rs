//! Bindless textures shared by all live windows on this device.

use crate::{
    MetalError,
    external::{MetalImage, MetalTextureCache, PlanarImage},
    media::{ImageReadiness, ImageResources, PreparedImage},
    residency::Residency,
    submit::Queue,
    target::{self, Buffer, Device, Library, Texture},
};
use objc2::runtime::ProtocolObject;
use objc2_core_video::CVPixelBuffer;
use objc2_metal::*;
use octara_core::model::image::{CoreVideoFrame, ExternalTextureHandle};
use octara_render::{frame::assets::ImageBindingSource, pages::SceneTexture, video::MediaSampling};
use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, Weak},
};

const TABLE_SIZE: usize = 16_384;
const RESOURCE_BYTES: usize = TABLE_SIZE * size_of::<MTLResourceID>();

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum AssetKey {
    Pixels { source: u64, revision: u64 },
    External(ExternalTextureHandle),
    Stream { window: u64, position: usize },
}

enum ImageAsset {
    Prepared(PreparedImage),
    External(Texture),
    Video(PlanarImage),
}

impl ImageAsset {
    fn textures(&self) -> &[Texture] {
        match self {
            Self::Prepared(prepared) => std::slice::from_ref(&prepared.texture),
            Self::External(texture) => std::slice::from_ref(texture),
            Self::Video(video) => &video.textures,
        }
    }
}

struct Asset {
    image: ImageAsset,
    slot: TextureSlot,
    chroma: Option<u32>,
    lease: Weak<TextureSlot>,
    frame: Option<ExternalTextureHandle>,
}

/// Pins a resource table entry through window updates and command completion.
#[derive(Clone, Copy)]
pub(crate) struct TextureSlot {
    pub(crate) index: u32,
}

pub(crate) struct Assets {
    table: Buffer,
    residency: Residency,
    cache: HashMap<AssetKey, Asset>,
    texture_pins: HashMap<usize, usize>,
    free: Vec<u32>,
    images: ImageResources,
    video: MetalTextureCache,
}

// SAFETY: A single context mutex protects slot changes, GPU submissions and
// the retained immutable native video frames. GPU readers hold slot leases.
unsafe impl Send for Assets {}

impl Assets {
    pub(crate) fn new(device: &Device, queue: Queue, library: &Library) -> Result<Self, MetalError> {
        let table = target::shared_buffer(device, RESOURCE_BYTES + TABLE_SIZE * size_of::<MediaSampling>())?;
        let mut residency = Residency::new(device, "Octara shared asset residency")?;
        residency.add(ProtocolObject::from_ref(&*table));
        residency.commit();
        Ok(Self {
            table,
            residency,
            cache: HashMap::new(),
            texture_pins: HashMap::new(),
            free: (0..TABLE_SIZE as u32).rev().collect(),
            images: ImageResources::new(device, queue, library)?,
            video: MetalTextureCache::new(device)?,
        })
    }

    pub(crate) fn table(&self) -> &Buffer {
        &self.table
    }

    pub(crate) fn allocated_bytes(&self) -> u64 {
        self.residency.allocated_bytes()
    }

    pub(crate) fn texture_slots(&self) -> u32 {
        (TABLE_SIZE - self.free.len()) as u32
    }

    pub(crate) fn reap(&mut self) {
        self.images.reap();
        self.cache.retain(|_, asset| {
            if asset.lease.strong_count() != 0 {
                return true;
            }
            if let ImageAsset::Prepared(prepared) = &asset.image
                && !self.images.release_unused(prepared)
            {
                return true;
            }
            self.free.push(asset.slot.index);
            self.free.extend(asset.chroma);
            for texture in asset.image.textures() {
                unpin(&mut self.residency, &mut self.texture_pins, texture);
            }
            if let ImageAsset::Prepared(prepared) = &asset.image
                && prepared.texture.heap().is_some()
            {
                // SAFETY: This allocation belongs to our shared heap. Both the producer
                // preparation and every GPU reader have retired.
                unsafe { prepared.texture.makeAliasable() };
            }
            false
        });
    }

    pub(crate) fn trim(&mut self) {
        self.reap();
        self.images.trim_empty_heaps();
        self.residency.commit();
    }

    pub(crate) fn image_readiness(&self) -> Option<Arc<ImageReadiness>> {
        self.images.readiness()
    }

    pub(crate) fn residency_set(&self) -> &ProtocolObject<dyn MTLResidencySet> {
        self.residency.set()
    }

    pub(crate) fn resident(&mut self, allocation: &ProtocolObject<dyn MTLAllocation>) {
        self.residency.add(allocation);
    }

    pub(crate) fn commit(&mut self) -> Result<(), MetalError> {
        self.residency.commit();
        self.images.flush()
    }

    pub(crate) fn load<R>(&mut self, load: impl FnOnce(&mut Self) -> Result<R, MetalError>) -> Result<R, MetalError> {
        let staged = load(self);
        // Earlier uploads still need to retire if a later asset failed to load.
        self.commit()?;
        staged
    }

    pub(crate) fn image(
        &mut self,
        device: &Device,
        source: &SceneTexture,
        window: u64,
        position: usize,
    ) -> Result<Arc<TextureSlot>, MetalError> {
        match source {
            SceneTexture::Pixels(sample) => self.pixels(device, sample),
            SceneTexture::External(handle) => self.external_slot(device, handle),
            SceneTexture::Stream(frame) => self.stream(device, AssetKey::Stream { window, position }, frame),
        }
    }

    pub(crate) fn frame_image(&mut self, device: &Device, image: &ImageBindingSource) -> Result<Arc<TextureSlot>, MetalError> {
        match image {
            ImageBindingSource::Pixels(sample) => self.pixels(device, sample),
            ImageBindingSource::External(handle) => match self.external_slot(device, handle) {
                Ok(slot) => Ok(slot),
                Err(error) => image.pixel_fallback().map_or(Err(error), |sample| self.pixels(device, sample)),
            },
        }
    }

    fn pixels(&mut self, device: &Device, sample: &octara_core::model::image::Sample) -> Result<Arc<TextureSlot>, MetalError> {
        let frame = sample.frame();
        let key = AssetKey::Pixels { source: sample.source().id(), revision: frame.version };
        if let Some(slot) = self.lookup(&key) {
            return Ok(slot);
        }
        let (width, height, pixels): (_, _, &[u8]) =
            if frame.width == 0 || frame.height == 0 { (1, 1, &[0; 4]) } else { (frame.width, frame.height, &frame.rgba) };
        let image = ImageAsset::Prepared(self.images.prepare(device, width as usize, height as usize, pixels)?);
        self.insert(key, image, false, None)
    }

    fn external_slot(&mut self, device: &Device, handle: &ExternalTextureHandle) -> Result<Arc<TextureSlot>, MetalError> {
        let key = AssetKey::External(handle.clone());
        if let Some(slot) = self.lookup(&key) {
            return Ok(slot);
        }
        let image = self.external(device, handle)?;
        self.insert(key, image, false, None)
    }

    fn external(&self, device: &Device, handle: &ExternalTextureHandle) -> Result<ImageAsset, MetalError> {
        if let Some(frame) = handle.downcast_ref::<CoreVideoFrame>() {
            // SAFETY: The owned payload pins an immutable live CVPixelBuffer.
            let pixels = unsafe { frame.as_ptr().cast::<CVPixelBuffer>().as_ref() };
            Ok(ImageAsset::Video(self.video.planes(pixels)?))
        } else {
            let image = handle.downcast_ref::<MetalImage>().ok_or("This external texture belongs to another GPU backend")?;
            if !ptr::eq(&*image.texture.device(), device) {
                return Err("A Metal scene may only reference external textures from its device".into());
            }
            Ok(ImageAsset::External(image.texture.clone()))
        }
    }

    fn stream(&mut self, device: &Device, key: AssetKey, frame: &Option<ExternalTextureHandle>) -> Result<Arc<TextureSlot>, MetalError> {
        if self.cache.get(&key).is_some_and(|asset| &asset.frame == frame) {
            return Ok(self.lookup(&key).expect("cached stream"));
        }
        let image = match frame {
            Some(handle) => self.external(device, handle)?,
            None => ImageAsset::Prepared(self.images.prepare(device, 1, 1, &[0; 4])?),
        };
        if let Some(mut asset) = self.cache.remove(&key) {
            // update_scene admits mutations only after this unique window's readers retire.
            for texture in asset.image.textures() {
                unpin(&mut self.residency, &mut self.texture_pins, texture);
            }
            self.publish(&image, asset.slot.index, asset.chroma);
            if let ImageAsset::Prepared(prepared) = &asset.image {
                self.images.discard_unsubmitted(prepared);
            }
            asset.image = image;
            asset.frame.clone_from(frame);
            self.cache.insert(key.clone(), asset);
            return Ok(self.lookup(&key).expect("updated stream"));
        }
        self.insert(key, image, true, frame.clone())
    }

    fn lookup(&mut self, key: &AssetKey) -> Option<Arc<TextureSlot>> {
        let cached = self.cache.get_mut(key)?;
        if let Some(slot) = cached.lease.upgrade() {
            return Some(slot);
        }
        let slot = Arc::new(cached.slot);
        cached.lease = Arc::downgrade(&slot);
        Some(slot)
    }

    fn insert(
        &mut self,
        key: AssetKey,
        image: ImageAsset,
        stream: bool,
        frame: Option<ExternalTextureHandle>,
    ) -> Result<Arc<TextureSlot>, MetalError> {
        let needs_chroma = stream || image.textures().len() == 2;
        if self.free.len() < 1 + usize::from(needs_chroma) {
            if let ImageAsset::Prepared(prepared) = &image {
                self.images.discard_unsubmitted(prepared);
            }
            return Err("The Metal bindless texture table is full".into());
        }
        let index = self.free.pop().expect("available primary slot");
        let chroma = needs_chroma.then(|| self.free.pop().expect("available chroma slot"));
        self.publish(&image, index, chroma);
        let slot = Arc::new(TextureSlot { index });
        self.cache.insert(key, Asset { image, slot: *slot, chroma, frame, lease: Arc::downgrade(&slot) });
        Ok(slot)
    }

    fn publish(&mut self, image: &ImageAsset, index: u32, chroma: Option<u32>) {
        for (texture, slot) in image.textures().iter().zip([Some(index), chroma].into_iter().flatten()) {
            // SAFETY: The binding belongs to this window or has just been allocated.
            unsafe { self.table.contents().cast::<MTLResourceID>().as_ptr().add(slot as usize).write(texture.gpuResourceID()) };
            let pins = self.texture_pins.entry(ptr::from_ref(&**texture).addr()).or_default();
            if *pins == 0 {
                self.residency.add(ProtocolObject::from_ref(&**texture));
            }
            *pins += 1;
        }
        let sampling = match image {
            ImageAsset::Video(video) => MediaSampling::planar(chroma.expect("two plane slots"), video.color, video.ten_bit),
            _ => MediaSampling::RGBA,
        };
        // SAFETY: The appended metadata table mirrors MSL's resource-ID array.
        unsafe {
            self.table.contents().cast::<u8>().as_ptr().add(RESOURCE_BYTES).cast::<MediaSampling>().add(index as usize).write(sampling)
        };
    }
}

fn unpin(residency: &mut Residency, pins: &mut HashMap<usize, usize>, texture: &Texture) {
    let address = ptr::from_ref(&**texture).addr();
    let count = pins.get_mut(&address).expect("published texture residency");
    *count -= 1;
    if *count == 0 {
        pins.remove(&address);
        residency.remove(ProtocolObject::from_ref(&**texture));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_core::model::image::Image;

    #[test]
    fn small_images_share_a_heap_and_trim_only_after_their_readers_retire() {
        let context = match crate::GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let pixels = [255u8; 128 * 128 * 4];
        let first = SceneTexture::Pixels(Image::rgba(128, 128, pixels.as_slice()).sample());
        let second = SceneTexture::Pixels(Image::rgba(128, 128, pixels.as_slice()).sample());
        let mut assets = context.legacy().assets.lock().unwrap();
        let (a, b) = assets
            .load(|assets| Ok((assets.image(context.device(), &first, 1, 0)?, assets.image(context.device(), &second, 1, 1)?)))
            .unwrap();
        assert_ne!(a.index, b.index);
        let textures: Vec<_> = assets.cache.values().map(|entry| &entry.image.textures()[0]).collect();
        assert_eq!(textures.len(), 2);
        let first_heap = textures[0].heap().unwrap();
        let second_heap = textures[1].heap().unwrap();
        assert!(ptr::eq(&*first_heap, &*second_heap));
        assert_eq!(textures[0].mipmapLevelCount(), 8);
        assert_eq!(textures[1].mipmapLevelCount(), 8);
        assets.trim();
        assert_eq!(assets.cache.len(), 2);
        context.drain_queue().unwrap();
        drop(a);
        drop(b);
        assets.trim();
        assert!(assets.cache.is_empty());
        assert_eq!(first_heap.usedSize(), 0);

        let aborted: Result<(), MetalError> = assets.load(|assets| {
            assets.image(context.device(), &first, 1, 0)?;
            Err("Rejected texture batch".into())
        });
        assert!(aborted.is_err());
        context.drain_queue().unwrap();
        assets.trim();
        assert!(assets.cache.is_empty());

        let unsubmitted = assets.image(context.device(), &first, 1, 0).unwrap();
        assets.trim();
        assert_eq!(assets.cache.len(), 1);
        drop(unsubmitted);
        assets.trim();
        assert!(assets.cache.is_empty());

        let retry = assets.image(context.device(), &first, 1, 0).unwrap();
        assets.trim();
        assets.commit().unwrap();
        context.drain_queue().unwrap();
        drop(retry);
        assets.trim();
        assert!(assets.cache.is_empty());
    }
}
