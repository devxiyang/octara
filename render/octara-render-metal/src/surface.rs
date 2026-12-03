//! Concrete Metal window surface and command admission.

mod drawable;
pub use drawable::{MetalDrawableTarget, MetalFrameReport, MetalFrameTimestamps};

use crate::{
    GpuContext, MappedMetalFrame, MappedMetalFrameWriter, MetalFrameSession, SubmitBackend, WindowGpuState,
    direct::{FrameInput, MappedPool},
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceExtendedLinearDisplayP3, kCGColorSpaceSRGB};
use objc2_metal::{MTLPixelFormat, MTLResidencySet, MTLTexture};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer, CATransaction};
use octara_core::model::{capture::Picture, memory::MemoryPressure, window::WindowColorSpace};
use octara_render::{
    GpuScene, OutputColor,
    abi::{GpuFrameFeedback, WorldSpatial},
    device::DeviceGeneration,
    frame::{
        FrameView,
        assets::{DeviceAssets, FrameAssets, FrameReservation},
    },
    presentation::{DrawableAcquisition, DrawnFrame, FrameParameters, FrameProfile, GpuError, ProgressPool, SpatialReader},
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct MetalSurface {
    layer: Retained<CAMetalLayer>,
    color_space: WindowColorSpace,
    window: Rc<RefCell<Option<Window>>>,
    mapped: Rc<RefCell<Option<MappedPool>>>,
    policy: Rc<Cell<(bool, bool)>>,
}

impl MetalSurface {
    /// Create the surface for a live Apple view on the main thread.
    ///
    /// # Safety
    /// The view must remain live until its surface is dropped.
    pub unsafe fn from_window(display: RawDisplayHandle, window: RawWindowHandle) -> Result<Self, String> {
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
        Ok(Self::new(layer))
    }

    pub fn new(layer: Retained<CAMetalLayer>) -> Self {
        Self {
            layer,
            color_space: WindowColorSpace::default(),
            window: Rc::default(),
            mapped: Rc::default(),
            policy: Rc::new(Cell::new((true, false))),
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
        if self.layer.presentsWithTransaction() != transactional {
            self.layer.setPresentsWithTransaction(transactional);
        }
        DrawableAcquisition::Ready(MetalDrawableTarget::new(drawable, color, transactional, self.window.clone()))
    }
}

impl MetalSurface {
    pub fn configure(
        &self,
        context: &Arc<GpuContext>,
        _: &Arc<DeviceGeneration>,
        [width, height]: [u32; 2],
        transparent: bool,
    ) -> Result<Option<OutputColor>, String> {
        let _main = MainThreadMarker::new().ok_or("Metal surfaces must be configured on the main thread")?;
        let layer = &self.layer;
        let extended = self.color_space == WindowColorSpace::DisplayP3Extended;
        let format = if extended { MTLPixelFormat::RGBA16Float } else { MTLPixelFormat::BGRA8Unorm_sRGB };
        // SAFETY: Core Graphics exports these color space names for the process lifetime.
        let color_name = unsafe { if extended { kCGColorSpaceExtendedLinearDisplayP3 } else { kCGColorSpaceSRGB } };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let _transaction = std::mem::DropGuard::new((), |()| CATransaction::commit());
        if !layer.device().is_some_and(|current| std::ptr::eq(&*current, context.device())) {
            layer.setDevice(Some(context.device()));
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

    pub fn set_window_active(&self, active: bool) {
        let (_, pressure) = self.policy.get();
        self.policy.set((active, pressure));
        if let Ok(mut window) = self.window.try_borrow_mut()
            && let Some(window) = window.as_mut()
            && let SurfaceRenderer::Legacy(state) = &mut window.state
        {
            state.set_glyph_window_active(active);
            state.set_effect_visible(active);
        }
    }

    pub fn set_surface_memory_pressure(&self, pressure: octara_core::model::memory::MemoryPressure) {
        let (active, _) = self.policy.get();
        let pressure = pressure != octara_core::model::memory::MemoryPressure::Normal;
        self.policy.set((active, pressure));
        if let Some(pool) = self.mapped.borrow().as_ref() {
            pool.set_pressure(pressure);
        }
        if let Ok(mut window) = self.window.try_borrow_mut()
            && let Some(window) = window.as_mut()
        {
            match &mut window.state {
                SurfaceRenderer::Legacy(state) => state.set_effect_memory_pressure(pressure),
                SurfaceRenderer::Direct(state) => state.set_pressure(pressure),
            }
        }
    }

    pub fn ready_for_scene_write(&self) -> bool {
        self.window.try_borrow_mut().ok().is_some_and(|mut window| window.as_mut().is_none_or(|window| window.state.ready_for_frame()))
    }

    pub fn draw(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        mut target: MetalDrawableTarget,
        scene: &GpuScene,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<MetalDrawableTarget>, GpuError> {
        if generation.is_lost() {
            return Err(GpuError::Unavailable);
        }
        if !Rc::ptr_eq(&self.window, &target.window) {
            return Err(GpuError::Encode("the drawable belongs to another Metal surface".into()));
        }
        let stamp = parameters.stamp;
        let (profile, progress) = {
            let mut slot = self.window.borrow_mut();
            if slot
                .as_ref()
                .is_none_or(|window| window.generation != generation.number() || !matches!(window.state, SurfaceRenderer::Legacy(_)))
            {
                let mut state = WindowGpuState::new(context.clone()).map_err(|error| GpuError::Encode(error.to_string()))?;
                let (active, pressure) = self.policy.get();
                state.set_glyph_window_active(active);
                state.set_effect_visible(active);
                state.set_effect_memory_pressure(pressure);
                let drawable_residency = (context.submit_backend() == SubmitBackend::Metal4).then(|| self.layer.residencySet());
                *slot = Some(Window {
                    generation: generation.number(),
                    state: SurfaceRenderer::Legacy(Box::new(state)),
                    scene_revision: None,
                    progress: ProgressPool::default(),
                    drawable_residency,
                });
            }
            let window = slot.as_mut().expect("Metal window state was installed");
            let SurfaceRenderer::Legacy(state) = &mut window.state else { unreachable!() };
            if !state.ready_for_frame() {
                return Err(GpuError::Busy);
            }
            let scene_updated = window.scene_revision != Some(parameters.scene_revision);
            if scene_updated {
                state.update_scene(scene).map_err(|error| GpuError::Encode(error.to_string()))?;
                window.scene_revision = Some(parameters.scene_revision);
            }
            let color = if target.color == OutputColor::SrgbOpaque { [0.0, 0.0, 0.0, 1.0] } else { [0.0; 4] };
            let stats = state
                .record(
                    &target.drawable.texture(),
                    crate::FrameParameters {
                        scale_factor: parameters.scale,
                        frame_time_s: stamp.sample.sampled_at.as_secs_f64(),
                        pointer_px: parameters.pointer_px,
                        clear_color: color,
                    },
                    window.drawable_residency.as_deref(),
                    None,
                )
                .map_err(|error| GpuError::Encode(error.to_string()))?;
            (
                FrameProfile {
                    frame_index: stats.frame_index,
                    encode: stats.encode,
                    scene_updated,
                    draw_calls: stats.render_executions,
                    render_passes: stats.render_executions,
                    upload_bytes: 0,
                },
                window.progress.acquire(stamp),
            )
        };
        target.recorded(progress.clone(), generation.clone());
        Ok(DrawnFrame { target, stamp, profile, progress })
    }

    /// Acquires a write-only Metal UMA stream slot before a drawable is needed.
    pub fn mapped_writer(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        viewport_px: [f32; 2],
        scale: f32,
    ) -> Result<MappedMetalFrameWriter, GpuError> {
        if generation.is_lost() || !context.supports_mapped_frames() {
            return Err(GpuError::Unavailable);
        }
        let mut state = self.mapped.borrow_mut();
        if state.as_ref().is_none_or(|pool| !pool.matches(context, generation.number())) {
            *state = Some(MappedPool::new(context, generation.number()));
        }
        let pool = state.as_ref().expect("Metal window mapped slot pool");
        pool.set_pressure(self.policy.get().1);
        if !pool.available() {
            return Err(GpuError::Busy);
        }
        pool.begin(viewport_px, scale).map_err(|error| GpuError::Encode(error.to_string()))
    }

    /// Records an Apple UMA frame and keeps its mapped lease until GPU retirement.
    pub fn draw_mapped_frame(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        target: MetalDrawableTarget,
        frame: MappedMetalFrame,
        assets: &FrameAssets,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<MetalDrawableTarget>, GpuError> {
        if !self.mapped.borrow().as_ref().is_some_and(|pool| pool.matches(context, generation.number()) && pool.owns(&frame)) {
            return Err(GpuError::Unavailable);
        }
        self.record_direct(context, generation, target, FrameInput::Mapped(frame), assets, parameters)
    }

    /// Records a validated direct frame into an acquired layer drawable.
    pub fn draw_frame(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        target: MetalDrawableTarget,
        view: FrameView<'_>,
        assets: &FrameAssets,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<MetalDrawableTarget>, GpuError> {
        self.record_direct(context, generation, target, FrameInput::Ram(view), assets, parameters)
    }

    fn record_direct(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        mut target: MetalDrawableTarget,
        source: FrameInput<'_>,
        assets: &FrameAssets,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<MetalDrawableTarget>, GpuError> {
        if generation.is_lost() {
            return Err(GpuError::Unavailable);
        }
        if !Rc::ptr_eq(&self.window, &target.window) {
            return Err(GpuError::Encode("the drawable belongs to another Metal surface".into()));
        }

        let texture = target.drawable.texture();
        if !crate::direct::drawable_fits(&texture, source.header()) {
            return Err(GpuError::Busy);
        }
        let mut slot = self.window.borrow_mut();
        if slot
            .as_ref()
            .is_none_or(|window| window.generation != generation.number() || !matches!(window.state, SurfaceRenderer::Direct(_)))
        {
            let mut state = MetalFrameSession::new(context.clone()).map_err(|error| GpuError::Encode(error.to_string()))?;
            state.set_pressure(self.policy.get().1);
            let drawable_residency = (context.submit_backend() == SubmitBackend::Metal4).then(|| self.layer.residencySet());
            *slot = Some(Window {
                generation: generation.number(),
                state: SurfaceRenderer::Direct(Box::new(state)),
                scene_revision: None,
                progress: ProgressPool::default(),
                drawable_residency,
            });
        }
        let window = slot.as_mut().expect("Metal direct frame state");
        let SurfaceRenderer::Direct(state) = &mut window.state else { unreachable!() };
        if !state.ready_for_frame() {
            return Err(GpuError::Busy);
        }
        let clear = if target.color == OutputColor::SrgbOpaque { [0.0, 0.0, 0.0, 1.0] } else { [0.0; 4] };
        let stats = state
            .record_frame(&texture, source, assets, clear, window.drawable_residency.as_deref(), None)
            .map_err(|error| GpuError::Encode(error.to_string()))?;
        let stamp = parameters.stamp;
        let scene_updated = window.scene_revision != Some(parameters.scene_revision);
        window.scene_revision = Some(parameters.scene_revision);
        let profile = FrameProfile {
            frame_index: stats.frame_index,
            encode: stats.encode,
            scene_updated,
            draw_calls: stats.draw_calls,
            render_passes: stats.render_passes,
            upload_bytes: stats.upload_bytes,
        };
        let progress = window.progress.acquire(stamp);
        target.recorded(progress.clone(), generation.clone());
        Ok(DrawnFrame { target, stamp, profile, progress })
    }

    pub fn poll_completion(&self) {
        if let Ok(mut window) = self.window.try_borrow_mut()
            && let Some(window) = window.as_mut()
        {
            window.state.ready_for_frame();
        }
    }

    pub fn spatial_reader(&self) -> SpatialReader {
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

    pub fn with_completed_spatial<R>(&self, read: impl FnOnce(u64, &[WorldSpatial], GpuFrameFeedback) -> R) -> Option<R> {
        let mut window = self.window.try_borrow_mut().ok()?;
        let (frame_index, world, feedback) = window.as_mut()?.state.completed_spatial()?;
        Some(read(frame_index, world, feedback))
    }

    pub fn acquire(&self, color: OutputColor) -> DrawableAcquisition<MetalDrawableTarget> {
        self.acquire_with_transaction(color, false)
    }

    pub fn acquire_with_transaction(&self, color: OutputColor, transactional: bool) -> DrawableAcquisition<MetalDrawableTarget> {
        let layer = &self.layer;
        if layer.device().is_none() {
            return DrawableAcquisition::Reconfigure;
        }
        let size = layer.drawableSize();
        if size.width == 0.0 || size.height == 0.0 {
            return DrawableAcquisition::Suspended;
        }
        let Some(drawable) = layer.nextDrawable() else { return DrawableAcquisition::Retry };
        self.acquire_display_update(drawable, color, transactional)
    }
}

pub(super) struct Window {
    generation: u64,
    state: SurfaceRenderer,
    scene_revision: Option<u64>,
    progress: ProgressPool,
    drawable_residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
}

enum SurfaceRenderer {
    Legacy(Box<WindowGpuState>),
    Direct(Box<MetalFrameSession>),
}

impl SurfaceRenderer {
    fn ready_for_frame(&mut self) -> bool {
        match self {
            Self::Legacy(state) => state.ready_for_frame(),
            Self::Direct(state) => state.ready_for_frame(),
        }
    }

    fn discard_unsubmitted(&mut self) {
        match self {
            Self::Legacy(state) => state.discard_unsubmitted(),
            Self::Direct(state) => state.discard_unsubmitted(),
        }
    }

    fn completed_spatial(&mut self) -> Option<(u64, &[WorldSpatial], GpuFrameFeedback)> {
        match self {
            Self::Legacy(state) => state.completed_spatial(),
            Self::Direct(_) => None,
        }
    }

    fn submit_drawable(
        &mut self,
        drawable: &ProtocolObject<dyn objc2_metal::MTLDrawable>,
        transactional: bool,
        reservation: Option<(FrameReservation, DeviceAssets)>,
        completion: impl FnOnce(crate::submit::SubmitResult) + Send + 'static,
    ) -> Result<(), crate::MetalError> {
        match self {
            Self::Legacy(state) => state.submit_drawable(drawable, transactional, completion),
            Self::Direct(state) => state.submit_drawable(drawable, transactional, reservation, completion),
        }
    }
}

impl GpuContext {
    pub fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.set_glyph_memory_pressure(pressure);
        if pressure != MemoryPressure::Normal {
            self.trim_unused_images();
        }
    }

    pub fn drain(&self, generation: &DeviceGeneration) {
        if generation.pending_submissions() != 0 {
            let _ = self.drain_queue();
        }
    }

    pub fn capture_picture(
        self: &Arc<Self>,
        scene: &GpuScene,
        width: u32,
        height: u32,
        scale: f32,
        time_s: f64,
    ) -> Result<Picture, GpuError> {
        let pixels =
            crate::capture(self.clone(), scene, width, height, scale, time_s).map_err(|error| GpuError::Readback(error.to_string()))?;
        octara_render::pixels::premultiplied_srgb_to_picture(pixels.width, pixels.height, pixels.rgba)
            .ok_or_else(|| GpuError::Readback("Metal returned an invalid RGBA buffer".into()))
    }
}

pub fn capture_picture(scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let context = GpuContext::system_default().map_err(|error| GpuError::Readback(error.to_string()))?;
    context.capture_picture(scene, width, height, scale, time_s)
}
