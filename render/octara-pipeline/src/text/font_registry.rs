//! Bundled and registered fonts, with independent Parley query state per shaper.

#[cfg(any(feature = "paint", test))]
use octara_core::model::CacheLine;
use octara_core::model::paint::FontData;
#[cfg(any(feature = "paint", test))]
use octara_core::model::paint::{FontFace, FontId};
use parley::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, FallbackKey, GenericFamily, Script, SourceCache};
#[cfg(any(feature = "paint", test))]
use rustc_hash::{FxHashMap, FxHasher};
use std::sync::Arc;
#[cfg(any(feature = "paint", test))]
use std::sync::Mutex;
#[cfg(any(feature = "paint", test))]
use std::{
    hash::{Hash, Hasher},
    sync::atomic::{AtomicU64, Ordering},
};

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
    #[cfg(any(feature = "paint", test))]
    faces: Arc<Mutex<FontFaces>>,
    pub(super) generation: u64,
    pub(super) locale: Arc<str>,
    pub(super) bold_text: bool,
    system_fonts: bool,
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
        Self {
            collection,
            source_cache: SourceCache::new_shared(),
            #[cfg(any(feature = "paint", test))]
            faces: Arc::default(),
            generation: 0,
            locale: "en-US".into(),
            bold_text: false,
            system_fonts,
        }
    }

    #[cfg(any(feature = "paint", test))]
    pub(super) fn face(&self, data: &linebender_resource_handle::FontData) -> FontFace {
        self.faces.lock().expect("font raster identities").face(data)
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
        Some(Self {
            collection,
            source_cache: self.source_cache.clone(),
            #[cfg(any(feature = "paint", test))]
            faces: self.faces.clone(),
            generation,
            locale: self.locale.clone(),
            bold_text: self.bold_text,
            system_fonts: self.system_fonts,
        })
    }

    pub(super) fn with_preferences(&self, locale: &Arc<str>, bold_text: bool) -> Option<Self> {
        if self.locale == *locale && self.bold_text == bold_text {
            return None;
        }
        let mut collection = self.collection.clone();
        if self.system_fonts
            && let Some(families) = regional_families(locale)
        {
            let language = locale.parse().ok();
            let key = FallbackKey::new(Script::from_bytes(*b"Hani"), language.as_ref());
            let mut ordered: Vec<_> =
                families.iter().filter_map(|name| collection.family_by_name(name).map(|family| family.id())).collect();
            if !ordered.is_empty() {
                for id in collection.fallback_families(key) {
                    if !ordered.contains(&id) {
                        ordered.push(id);
                    }
                }
                collection.set_fallbacks(key, ordered.into_iter());
            }
        }
        Some(Self {
            collection,
            source_cache: self.source_cache.clone(),
            #[cfg(any(feature = "paint", test))]
            faces: self.faces.clone(),
            generation: self.generation.checked_add(1).expect("font generations exhausted"),
            locale: locale.clone(),
            bold_text,
            system_fonts: self.system_fonts,
        })
    }

    #[cfg(all(test, feature = "paint", any(unix, windows)))]
    pub(super) fn from_collection(collection: Collection) -> Self {
        Self {
            collection,
            source_cache: SourceCache::new_shared(),
            #[cfg(any(feature = "paint", test))]
            faces: Arc::default(),
            generation: 0,
            locale: "en-US".into(),
            bold_text: false,
            system_fonts: false,
        }
    }
}

fn regional_families(locale: &str) -> Option<&'static [&'static str]> {
    let normalized = locale.to_ascii_lowercase();
    let mut tag = normalized.split('-');
    match tag.next()? {
        "ja" => Some(&["Hiragino Sans", "Yu Gothic", "Noto Sans CJK JP", "Noto Sans JP"]),
        "ko" => Some(&["Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans CJK KR", "Noto Sans KR"]),
        "zh" => {
            let parts: Vec<_> = tag.collect();
            if parts.contains(&"hk") || parts.contains(&"mo") {
                Some(&["PingFang HK", "Microsoft JhengHei", "Noto Sans CJK HK", "Noto Sans HK", "Noto Sans CJK TC"])
            } else if !parts.contains(&"hans") && (parts.contains(&"hant") || parts.contains(&"tw")) {
                Some(&["PingFang TC", "Microsoft JhengHei", "Noto Sans CJK TC", "Noto Sans TC"])
            } else {
                Some(&["PingFang SC", "Microsoft YaHei", "Noto Sans CJK SC", "Noto Sans SC"])
            }
        }
        _ => None,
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
        let worker = registry.face(&linebender_resource_handle::FontData::new(worker, 0));
        let main = registered.face(&linebender_resource_handle::FontData::new(main, 0));
        assert_eq!(worker.id, main.id);
    }

    #[test]
    fn cjk_regions_choose_their_own_fallback_order() {
        for (locale, family) in [
            ("zh-Hans-CN", "Noto Sans CJK SC"),
            ("zh-Hant-TW", "Noto Sans CJK TC"),
            ("zh-HK", "Noto Sans CJK HK"),
            ("ja-JP", "Noto Sans CJK JP"),
            ("ko", "Noto Sans CJK KR"),
        ] {
            assert!(regional_families(locale).unwrap().contains(&family));
        }
        assert!(regional_families("en-US").is_none());
    }

    #[test]
    fn equivalent_blobs_share_a_raster_face_without_aliasing_replacements() {
        let mut faces = FontFaces::default();
        let original = vec![0; 4096];
        let mut replacement = original.clone();
        replacement[100] = 1;
        let face = |bytes: Vec<u8>, index| linebender_resource_handle::FontData::new(Blob::from(bytes), index);
        let first = face(original.clone(), 0);
        let second = face(original.clone(), 0);
        assert_ne!(first.data.id(), second.data.id());
        assert_eq!(faces.face(&first).id, faces.face(&second).id);
        assert_ne!(faces.face(&first).id, faces.face(&face(replacement, 0)).id);
        assert_ne!(faces.face(&first).id, faces.face(&face(original, 1)).id);
    }
}

#[cfg(any(feature = "paint", test))]
#[derive(Default)]
struct FontFaces {
    faces: FxHashMap<(u64, u32), FontFace>,
    contents: FxHashMap<u64, Vec<FontFace>>,
}

#[cfg(any(feature = "paint", test))]
impl FontFaces {
    fn face(&mut self, font: &linebender_resource_handle::FontData) -> FontFace {
        static NEXT_FACE: CacheLine<AtomicU64> = CacheLine(AtomicU64::new(1));
        let alias = (font.data.id(), font.index);
        if let Some(face) = self.faces.get(&alias) {
            return face.clone();
        }

        // A platform font can come back through a different blob identity.
        // A sampled hash only selects candidates. The full byte comparison
        // keeps replaced or colliding faces distinct.
        let bytes = font.data.as_ref();
        let mut hash = FxHasher::default();
        bytes.len().hash(&mut hash);
        font.index.hash(&mut hash);
        for region in bytes.chunks(bytes.len().div_ceil(16).max(1)) {
            region[..region.len().min(32)].hash(&mut hash);
        }
        let candidates = self.contents.entry(hash.finish()).or_default();
        let face = if let Some(face) = candidates.iter().find(|face| face.index == font.index && face.data.as_ref() == bytes) {
            face.clone()
        } else {
            let face = FontFace {
                id: FontId(NEXT_FACE.fetch_add(1, Ordering::Relaxed)),
                data: FontData::new(font.data.clone().into_raw_parts().0),
                index: font.index,
            };
            candidates.push(face.clone());
            face
        };
        if self.faces.len() == 1024 {
            self.faces.clear();
        }
        self.faces.insert(alias, face.clone());
        face
    }
}
