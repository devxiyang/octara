use super::{ShaderMaterial, SpirVEntry};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const PENDING: u8 = 0;
const PREPARED: u8 = 1;
const REJECTED: u8 = 2;

/// The owned output of the optional developer shader compiler.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct LiveShaderArtifact(Source);

#[derive(Debug, PartialEq, Eq, Hash)]
enum Source {
    Metal(String),
    SpirV(Vec<u32>, SpirVEntry),
    Wgsl(String),
}

impl LiveShaderArtifact {
    pub fn msl(source: String) -> Self {
        Self(Source::Metal(source))
    }

    pub fn wgsl_callable(source: String) -> Self {
        Self(Source::Wgsl(source))
    }

    /// # Safety
    ///
    /// The words must satisfy the same SPIR-V requirements as
    /// [`super::SpirVModule::new_unchecked`].
    pub unsafe fn spirv_unchecked(words: Vec<u32>, entry: SpirVEntry) -> Self {
        Self(Source::SpirV(words, entry))
    }

    pub(super) fn metal(&self) -> Option<&str> {
        if let Source::Metal(source) = &self.0 { Some(source) } else { None }
    }

    pub(super) fn wgsl(&self) -> Option<&str> {
        if let Source::Wgsl(source) = &self.0 { Some(source) } else { None }
    }

    pub(super) fn spirv(&self) -> Option<(&[u32], SpirVEntry)> {
        if let Source::SpirV(words, entry) = &self.0 { Some((words, *entry)) } else { None }
    }
}

#[derive(Debug)]
pub(super) struct LiveShader {
    pub(super) artifact: Arc<LiveShaderArtifact>,
    pub(super) previous: ShaderMaterial,
    status: AtomicU8,
}

impl LiveShader {
    pub(super) fn mark_prepared(&self) {
        self.status.store(PREPARED, Ordering::Release);
    }

    pub(super) fn mark_rejected(&self) {
        let _ = self.status.compare_exchange(PENDING, REJECTED, Ordering::Release, Ordering::Relaxed);
    }
}

impl PartialEq for LiveShader {
    fn eq(&self, other: &Self) -> bool {
        self.artifact == other.artifact
    }
}

impl Eq for LiveShader {}

impl ShaderMaterial {
    /// Replaces the fragment source while retaining the previous validated program.
    #[doc(hidden)]
    pub fn with_live_shader(&self, artifact: LiveShaderArtifact) -> Self {
        let mut hasher = DefaultHasher::new();
        artifact.hash(&mut hasher);
        let previous = self.patch_fallback();
        Self {
            artifact: self.artifact,
            identity: hasher.finish(),
            uses_time: self.uses_time,
            live: Some(Arc::new(LiveShader { artifact: Arc::new(artifact), previous, status: AtomicU8::new(PENDING) })),
        }
    }

    fn patch_fallback(&self) -> Self {
        let mut candidate = self;
        while let Some(live) = &candidate.live {
            match live.status.load(Ordering::Acquire) {
                PREPARED => {
                    let authored = Self { uses_time: self.uses_time, ..Self::new(self.artifact) };
                    let live = LiveShader { artifact: live.artifact.clone(), previous: authored, status: AtomicU8::new(PREPARED) };
                    return Self { live: Some(Arc::new(live)), ..candidate.retain() };
                }
                REJECTED => candidate = &live.previous,
                _ => break, // A submitted predecessor can still finish preparing on the renderer.
            }
        }
        candidate.retain()
    }
}
