use std::any::Any;
use std::sync::{Arc, Weak};

/// A shared handle to a renderer-specific paint program.
#[derive(Clone, Debug)]
pub struct PaintProgram(Arc<dyn Any + Send + Sync>);

impl PartialEq for PaintProgram {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PaintProgram {
    /// Stores a program that a renderer can recognize by type.
    pub fn new(program: impl Any + Send + Sync) -> Self {
        Self(Arc::new(program))
    }

    /// Gets the renderer's program if its type matches.
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }

    /// Tracks the program's identity and lifetime without keeping it alive.
    pub fn downgrade(&self) -> Weak<dyn Any + Send + Sync> {
        Arc::downgrade(&self.0)
    }
}

/// Per-element arguments frozen with a drawing, including an optional immutable data version.
#[derive(Clone, Debug, Default)]
pub struct PaintInput {
    pub params: [f32; 4],
    data: Option<Arc<dyn Any + Send + Sync>>,
}

impl PaintInput {
    /// Binds a version of application data. Reuse the same `Arc` while the data is unchanged,
    /// and supply a new `Arc` to publish a change. Saved scenes keep the data they sampled.
    pub fn with_data<T: Any + Send + Sync>(params: [f32; 4], data: Arc<T>) -> Self {
        Self { params, data: Some(data) }
    }

    /// Reads the typed data version, if the drawing supplied one of this type.
    pub fn data<T: Any>(&self) -> Option<&T> {
        self.data.as_deref()?.downcast_ref()
    }

    /// Tracks the data's identity without extending its lifetime in the renderer's output cache.
    #[doc(hidden)]
    pub fn downgrade_data(&self) -> Option<Weak<dyn Any + Send + Sync>> {
        self.data.as_ref().map(Arc::downgrade)
    }
}

impl From<[f32; 4]> for PaintInput {
    fn from(params: [f32; 4]) -> Self {
        Self { params, data: None }
    }
}

impl PartialEq for PaintInput {
    fn eq(&self, other: &Self) -> bool {
        self.params.map(f32::to_bits) == other.params.map(f32::to_bits)
            && match (&self.data, &other.data) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
}

/// The lifetime of one mounted drawing, including snapshots that keep it alive after detach.
#[derive(Clone, Debug, Default)]
pub struct PaintMount(Arc<()>);

impl PartialEq for PaintMount {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PaintMount {
    /// Lets a renderer retain resources without prolonging the mount's lifetime.
    pub fn downgrade(&self) -> Weak<()> {
        Arc::downgrade(&self.0)
    }
}
