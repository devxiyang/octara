use super::{AssetError, ImageBindingSource};
use octara_core::model::image::ExternalTextureHandle;
use std::collections::HashMap;

const MAX_FRAME_TEXTURES: usize = 65_536;

/// Assigns compact frame slots to immutable pixel snapshots and external handles.
///
/// Backends may share uploads by source identity and version. The sealed frame
/// retains the source snapshots and the reservation owns external GPU leases.
#[derive(Default)]
pub struct TextureStore {
    images: Vec<ImageBindingSource>,
    pixels: HashMap<(u64, u64), u32>,
    external: HashMap<ExternalTextureHandle, u32>,
}

impl TextureStore {
    pub fn bind(&mut self, image: &ImageBindingSource) -> Result<u32, AssetError> {
        let current = match image {
            ImageBindingSource::Pixels(sample) => self.pixels.get(&(sample.source().id(), sample.frame().version)),
            ImageBindingSource::External(texture) => self.external.get(texture),
        };
        if let Some(&slot) = current {
            return Ok(slot);
        }
        if self.images.len() >= MAX_FRAME_TEXTURES {
            return Err(AssetError::Capacity);
        }
        let slot = self.images.len() as u32;
        match image {
            ImageBindingSource::Pixels(sample) => self.pixels.insert((sample.source().id(), sample.frame().version), slot),
            ImageBindingSource::External(texture) => self.external.insert(texture.clone(), slot),
        };
        self.images.push(image.clone());
        Ok(slot)
    }

    pub(super) fn into_images(self) -> Vec<ImageBindingSource> {
        self.images
    }
}
