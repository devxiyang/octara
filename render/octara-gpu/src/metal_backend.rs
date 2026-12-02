//! Metal drawable and command queue lifecycle on the window thread.

mod device;
mod drawable;

pub use device::{MetalGpuDevice, capture};
pub use drawable::MetalDrawableTarget;

use crate::{DeviceGeneration, DrawableAcquisition, GpuBackend, SurfaceSession};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceExtendedLinearDisplayP3, kCGColorSpaceSRGB};
use objc2_metal::{MTLPixelFormat, MTLTexture};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer, CATransaction};
use octara_model::window::WindowColorSpace;
use octara_render::{
    OutputColor,
    abi::{GpuFrameFeedback, WorldSpatial},
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct MetalBackend;

impl GpuBackend for MetalBackend {
    type Device = MetalGpuDevice;
    type Surface = MetalSurfaceSession;

    unsafe fn create_surface(&self, display: RawDisplayHandle, window: RawWindowHandle) -> Result<MetalSurfaceSession, String> {
        let _main = MainThreadMarker::new().ok_or("Metal windows must be bound on the main thread")?;
        let view = match (display, window) {
            #[cfg(target_os = "macos")]
            (RawDisplayHandle::AppKit(_), RawWindowHandle::AppKit(window)) => window.ns_view,
            #[cfg(target_os = "ios")]
            (RawDisplayHandle::UiKit(_), RawWindowHandle::UiKit(window)) => window.ui_view,
            _ => return Err("Metal requires an Apple view".into()),
        };
        // SAFETY: Both view types expose the layer selector, and the caller keeps the view alive on the main thread.
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![view.cast::<AnyObject>().as_ref(), layer] };
        let layer = layer.and_then(|layer| layer.downcast::<CAMetalLayer>().ok()).ok_or("the window view has no CAMetalLayer")?;
        Ok(MetalSurfaceSession::new(layer))
    }

    fn create_device(&self, _: &MetalSurfaceSession, generation: Arc<DeviceGeneration>) -> Result<MetalGpuDevice, String> {
        MetalGpuDevice::new(generation)
    }
}

#[derive(Clone)]
pub struct MetalSurfaceSession {
    layer: Retained<CAMetalLayer>,
    color_space: WindowColorSpace,
    window: Rc<RefCell<Option<device::Window>>>,
    policy: Rc<Cell<(bool, bool)>>,
    awaiting_scanout: Arc<AtomicBool>,
}

impl MetalSurfaceSession {
    pub fn new(layer: Retained<CAMetalLayer>) -> Self {
        Self {
            layer,
            color_space: WindowColorSpace::default(),
            window: Rc::default(),
            policy: Rc::new(Cell::new((true, false))),
            awaiting_scanout: Arc::default(),
        }
    }

    pub fn with_color_space(mut self, color_space: WindowColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    pub fn acquire_display_update(
        &self,
        drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
        color: OutputColor,
        transactional: bool,
    ) -> DrawableAcquisition<MetalDrawableTarget> {
        let size = self.layer.drawableSize();
        let texture = drawable.texture();
        if texture.width() != size.width as usize
            || texture.height() != size.height as usize
            || texture.pixelFormat() != self.layer.pixelFormat()
        {
            return DrawableAcquisition::Retry;
        }
        if self.awaiting_scanout.load(Ordering::Acquire) {
            return DrawableAcquisition::WaitingForClock;
        }
        if self.layer.presentsWithTransaction() != transactional {
            self.layer.setPresentsWithTransaction(transactional);
        }
        DrawableAcquisition::Ready(MetalDrawableTarget::new(
            drawable,
            color,
            transactional,
            self.window.clone(),
            self.policy.clone(),
            self.awaiting_scanout.clone(),
        ))
    }
}

impl SurfaceSession for MetalSurfaceSession {
    type Device = MetalGpuDevice;

    fn configure(&self, device: &MetalGpuDevice, [width, height]: [u32; 2], transparent: bool) -> Result<Option<OutputColor>, String> {
        let _main = MainThreadMarker::new().ok_or("Metal surfaces must be configured on the main thread")?;
        let layer = &self.layer;
        let extended = self.color_space == WindowColorSpace::DisplayP3Extended;
        let format = if extended { MTLPixelFormat::RGBA16Float } else { MTLPixelFormat::BGRA8Unorm_sRGB };
        // SAFETY: Core Graphics exports these color space names for the process lifetime.
        let color_name = unsafe { if extended { kCGColorSpaceExtendedLinearDisplayP3 } else { kCGColorSpaceSRGB } };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let _transaction = std::mem::DropGuard::new((), |()| CATransaction::commit());
        if !layer.device().is_some_and(|current| std::ptr::eq(&*current, device.context().device())) {
            layer.setDevice(Some(device.context().device()));
        }
        if layer.pixelFormat() != format {
            layer.setPixelFormat(format);
        }
        if !layer.framebufferOnly() {
            layer.setFramebufferOnly(true);
        }
        if layer.colorspace().and_then(|space| CGColorSpace::name(Some(&space))).as_deref() != Some(color_name) {
            let space = CGColorSpace::with_name(Some(color_name)).ok_or("could not create the Metal layer color space")?;
            layer.setColorspace(Some(&space));
        }
        if layer.wantsExtendedDynamicRangeContent() != extended {
            layer.setWantsExtendedDynamicRangeContent(extended);
        }
        if layer.isOpaque() == transparent {
            layer.setOpaque(!transparent);
        }
        let size = CGSize::new(f64::from(width), f64::from(height));
        if layer.drawableSize() != size {
            layer.setDrawableSize(size);
        }
        Ok(Some(if extended {
            OutputColor::DisplayP3Extended
        } else if transparent {
            OutputColor::SrgbPremultiplied
        } else {
            OutputColor::SrgbOpaque
        }))
    }

    fn set_window_active(&self, active: bool) {
        let (_, pressure) = self.policy.get();
        self.policy.set((active, pressure));
        if let Ok(mut window) = self.window.try_borrow_mut()
            && let Some(window) = window.as_mut()
        {
            window.state.set_glyph_window_active(active);
            window.state.set_effect_visible(active);
        }
    }

    fn set_surface_memory_pressure(&self, pressure: octara_model::memory::MemoryPressure) {
        let (active, _) = self.policy.get();
        let pressure = pressure != octara_model::memory::MemoryPressure::Normal;
        self.policy.set((active, pressure));
        if let Ok(mut window) = self.window.try_borrow_mut()
            && let Some(window) = window.as_mut()
        {
            window.state.set_effect_memory_pressure(pressure);
        }
    }

    fn poll_completion(&self) {
        if let Ok(mut window) = self.window.try_borrow_mut()
            && let Some(window) = window.as_mut()
        {
            window.state.ready_for_frame();
        }
    }

    fn spatial_reader(&self) -> crate::SpatialReader {
        let window = Rc::downgrade(&self.window);
        Box::new(move |visit| {
            if let Some(window) = window.upgrade()
                && let Ok(mut window) = window.try_borrow_mut()
                && let Some((index, world, _)) = window.as_mut().and_then(|window| window.state.completed_spatial())
            {
                visit(index, world);
            }
        })
    }

    fn with_completed_spatial<R>(&self, read: impl FnOnce(u64, &[WorldSpatial], GpuFrameFeedback) -> R) -> Option<R> {
        let mut window = self.window.try_borrow_mut().ok()?;
        let (frame_index, world, feedback) = window.as_mut()?.state.completed_spatial()?;
        Some(read(frame_index, world, feedback))
    }

    fn acquire(&self, color: OutputColor) -> DrawableAcquisition<MetalDrawableTarget> {
        self.acquire_with_transaction(color, false)
    }

    fn acquire_with_transaction(&self, color: OutputColor, transactional: bool) -> DrawableAcquisition<MetalDrawableTarget> {
        let layer = &self.layer;
        if layer.device().is_none() {
            return DrawableAcquisition::Reconfigure;
        }
        let size = layer.drawableSize();
        if size.width == 0.0 || size.height == 0.0 {
            return DrawableAcquisition::Suspended;
        }
        if self.awaiting_scanout.load(Ordering::Acquire) {
            return DrawableAcquisition::Retry;
        }
        let Some(drawable) = layer.nextDrawable() else { return DrawableAcquisition::Retry };
        self.acquire_display_update(drawable, color, transactional)
    }
}
