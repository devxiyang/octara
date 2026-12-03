//! Metal submission. Scene resources and encoder algorithms are shared.

mod encoding;
pub(crate) mod metal3;
pub(crate) mod metal4;

pub(crate) use encoding::*;

use crate::{MetalError, target::Device};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{MTLCommandQueue, MTLDevice, MTLDrawable, MTLSize};

/// The command submission API used by a Metal context.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SubmitBackend {
    Metal3,
    Metal4,
}

impl SubmitBackend {
    /// Whether the installed operating system provides the Metal 4 API.
    pub fn metal4_available() -> bool {
        objc2::available!(macos = 26.0, ios = 26.0)
    }

    pub(crate) fn preferred() -> Self {
        if Self::metal4_available() { Self::Metal4 } else { Self::Metal3 }
    }
}

/// GPU start and end times in the system's media-clock seconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct SubmitTiming {
    pub gpu_start_s: f64,
    pub gpu_end_s: f64,
}

pub(crate) struct SubmitFailure {
    pub(crate) error: String,
    pub(crate) device_removed: bool,
}

pub(crate) type SubmitResult = Result<SubmitTiming, SubmitFailure>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SubmitStatus {
    Recorded,
    Submitted,
    Completed,
    Failed,
}

pub(crate) struct ReadbackCopy<'a> {
    pub(crate) pixels: &'a Buffer,
    pub(crate) size: MTLSize,
    pub(crate) row: usize,
    pub(crate) bytes: usize,
}

#[derive(Clone)]
pub(crate) enum Queue {
    Metal3(Retained<ProtocolObject<dyn MTLCommandQueue>>),
    Metal4(metal4::Metal4Queue),
}

impl Queue {
    pub(crate) fn new(device: &Device, backend: SubmitBackend) -> Result<Self, MetalError> {
        match backend {
            SubmitBackend::Metal3 => Ok(Self::Metal3(device.newCommandQueue().ok_or("Could not create the Metal 3 queue")?)),
            SubmitBackend::Metal4 => Ok(Self::Metal4(metal4::Metal4Queue::new(device)?)),
        }
    }

    pub(crate) fn backend(&self) -> SubmitBackend {
        match self {
            Self::Metal3(_) => SubmitBackend::Metal3,
            Self::Metal4(_) => SubmitBackend::Metal4,
        }
    }

    pub(crate) fn identity(&self) -> usize {
        match self {
            Self::Metal3(queue) => std::ptr::from_ref(&**queue).addr(),
            Self::Metal4(queue) => queue.identity(),
        }
    }

    pub(crate) fn drain(&self) -> Result<(), MetalError> {
        match self {
            Self::Metal3(queue) => {
                let prepared = metal3::Metal3Frame::new(queue)?.finish()?;
                prepared.submit(None, false, None::<fn(SubmitResult)>)?;
                prepared.wait().map(|_| ())
            }
            Self::Metal4(queue) => queue.drain(),
        }
    }
}

pub(crate) enum Prepared {
    Metal3(metal3::Metal3Prepared),
    Metal4(metal4::Metal4Prepared),
}

impl Prepared {
    pub(crate) fn submit(
        &self,
        drawable: Option<&ProtocolObject<dyn MTLDrawable>>,
        transactional: bool,
        completion: Option<impl FnOnce(SubmitResult) + Send + 'static>,
    ) -> Result<(), MetalError> {
        match self {
            Self::Metal3(prepared) => prepared.submit(drawable, transactional, completion),
            Self::Metal4(prepared) => prepared.submit(drawable, transactional, completion),
        }
    }

    pub(crate) fn status(&self) -> SubmitStatus {
        match self {
            Self::Metal3(prepared) => prepared.status(),
            Self::Metal4(prepared) => prepared.status(),
        }
    }

    pub(crate) fn wait(&self) -> Result<SubmitTiming, MetalError> {
        match self {
            Self::Metal3(prepared) => prepared.wait(),
            Self::Metal4(prepared) => prepared.wait(),
        }
    }
}
