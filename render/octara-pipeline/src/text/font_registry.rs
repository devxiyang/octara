//! Bundled and registered fonts, with independent Parley query state per shaper.

#[cfg(any(feature = "paint", test))]
use octara_core::model::CacheLine;
use octara_core::model::paint::FontData;
#[cfg(any(feature = "paint", test))]
use octara_core::model::paint::{FontFace, FontId};
use parley::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, FallbackKey, GenericFamily, Script, SourceCache};
#[cfg(any(feature = "paint", test))]
use rustc_hash::FxHashMap;
use std::sync::Arc;
#[cfg(any(feature = "paint", test))]
use std::sync::atomic::{AtomicU64, Ordering};

const BUNDLED: [&[u8]; 4] = [
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
];

pub(super) struct FontRegistry {
    // A shaper clones the collection before looking up fonts.
    collection: Collection,
    source_cache: SourceCache,
    pub(super) generation: u64,
}

impl FontRegistry {
    pub(super) fn new(system_fonts: bool) -> Self {
        let system_fonts = system_fonts && cfg!(feature = "system-fonts");
        let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts });
        for data in BUNDLED {
            collection.register_fonts(Blob::new(Arc::new(data)), None);
        }
        let family = |collection: &mut Collection, names: &[&str]| {
            names.iter().find_map(|name| collection.family_by_name(name).map(|family| family.id()))
        };
        let inter = family(&mut collection, &["Inter"]);
        let plex = family(&mut collection, &["IBM Plex Mono"]);
        let sans = if system_fonts { collection.generic_families(GenericFamily::SystemUi).next().or(inter) } else { inter };
        let mono = if system_fonts {
            family(&mut collection, &["SF Mono", "Menlo", "Cascadia Mono", "Consolas", "DejaVu Sans Mono", "Liberation Mono"]).or(plex)
        } else {
            plex
        };
        collection.set_generic_families(GenericFamily::SystemUi, sans.into_iter());
        collection.set_generic_families(GenericFamily::UiMonospace, mono.into_iter());
        if !system_fonts {
            collection.set_generic_families(GenericFamily::SansSerif, sans.into_iter());
            collection.set_generic_families(GenericFamily::Monospace, mono.into_iter());
        }
        Self { collection, source_cache: SourceCache::new_shared(), generation: 0 }
    }

    pub(super) fn is_bundled_plex(font: &parley::FontData) -> bool {
        font.index == 0 && font.data.as_ref() == BUNDLED[3]
    }

    pub(super) fn context(&self) -> FontContext {
        // Raster cache keys depend on blob identity. Share file-backed fonts
        // between shapers while keeping their local query state independent.
        FontContext { collection: self.collection.clone(), source_cache: self.source_cache.clone() }
    }

    pub(super) fn register(&self, data: FontData, scripts: &[[u8; 4]]) -> Option<Self> {
        let mut collection = self.collection.clone();
        let families = collection.register_fonts(Blob::new(data.into_shared()), None);
        if families.is_empty() {
            return None;
        }
        for script in scripts {
            collection.append_fallbacks(FallbackKey::new(Script::from_bytes(*script), None), families.iter().map(|(id, _)| *id));
        }
        let generation = self.generation.checked_add(1).expect("font generations exhausted");
        Some(Self { collection, source_cache: self.source_cache.clone(), generation })
    }

    #[cfg(all(test, feature = "paint", any(unix, windows)))]
    pub(super) fn from_collection(collection: Collection) -> Self {
        Self { collection, source_cache: SourceCache::new_shared(), generation: 0 }
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use parley::fontique::{SourceId, SourceInfo, SourceKind};
    use std::path::Path;

    #[test]
    fn worker_and_projection_share_the_raster_identity_of_file_backed_fonts() {
        let registry = Arc::new(FontRegistry::new(false));
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/IBMPlexMono-Regular.ttf"));
        let source = SourceInfo::new(SourceId::new(), SourceKind::Path(path.into()));
        let worker = std::thread::spawn({
            let registry = registry.clone();
            let source = source.clone();
            move || registry.context().source_cache.get(&source).unwrap()
        })
        .join()
        .unwrap();
        let registered = registry.register(FontData::new(Arc::new(BUNDLED[0])), &[]).unwrap();
        let main = registered.context().source_cache.get(&source).unwrap();
        let mut faces = FontFaces::default();
        let worker = faces.face(&linebender_resource_handle::FontData::new(worker, 0));
        let main = faces.face(&linebender_resource_handle::FontData::new(main, 0));
        assert_eq!(worker.id, main.id);
    }
}

#[cfg(any(feature = "paint", test))]
#[derive(Default)]
pub(super) struct FontFaces {
    faces: FxHashMap<(u64, u32), FontFace>,
}

#[cfg(any(feature = "paint", test))]
impl FontFaces {
    pub(super) fn face(&mut self, font: &linebender_resource_handle::FontData) -> FontFace {
        static NEXT_FACE: CacheLine<AtomicU64> = CacheLine(AtomicU64::new(1));
        self.faces
            .entry((font.data.id(), font.index))
            .or_insert_with(|| FontFace {
                id: FontId(NEXT_FACE.fetch_add(1, Ordering::Relaxed)),
                data: FontData::new(font.data.clone().into_raw_parts().0),
                index: font.index,
            })
            .clone()
    }
}
