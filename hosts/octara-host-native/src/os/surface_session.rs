//! Borrow native handles only while installing a surface under its window owner.

use super::{CursorStyle, FrameClockActivity, NativePublication, NativeViewMounts, PendingNativeViews, Presentation, WindowChrome};
use super::{HostWindow, NativeGpuBackend, NativeSurfaceSession, OsWindow, WindowId};
use octara_gpu::GpuBackend;
use octara_model::input::Modifiers;

impl HostWindow {
    pub fn new(
        id: WindowId,
        os: Box<dyn OsWindow>,
        backend: &NativeGpuBackend,
        publication: NativePublication,
        transparent: bool,
        _color_space: octara_model::window::WindowColorSpace,
    ) -> Result<Self, String> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let mut os = os;
        let requested_size = os.physical_size();
        let surface = create_surface(backend, os.as_ref())?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let surface = surface.with_color_space(_color_space);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let hit_routing = {
            let hit_routing = super::hit_routing::HitRouting::default();
            hit_routing.install(&mut *os, &surface);
            hit_routing
        };
        Ok(Self {
            id,
            native_mounts: NativeViewMounts::default(),
            pending_module_views: PendingNativeViews::default(),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            hit_routing,
            os,
            accessibility_active: false,
            publication,
            synchronized: None,
            presented: None,
            pointer: None,
            pointer_modifiers: Modifiers::empty(),
            file_drop: None,
            chrome: WindowChrome::default(),
            initial_fullscreen: false,
            service_cleanup: std::collections::HashMap::new(),
            surface,
            presentation: Presentation::default(),
            surface_info: None,
            requested_size,
            requested_extent: requested_size,
            pending_resize: false,
            live_resize: false,
            resize_draw: None,
            transparent,
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            color_space: _color_space,
            draw: None,
            sample_scratch: Default::default(),
            pacing: Default::default(),
            clock_activity: FrameClockActivity::Paused,
            continuous_input: false,
            scroll_draw: None,
            cursor: CursorStyle::Arrow,
            redraw_at: None,
            suspended: false,
        })
    }

    pub(super) fn replace_surface(&mut self, backend: &NativeGpuBackend) -> Result<(), String> {
        let surface = create_surface(backend, self.os.as_ref())?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let surface = surface.with_color_space(self.color_space);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.hit_routing.install(&mut *self.os, &surface);
        self.surface = surface;
        Ok(())
    }
}

fn create_surface(backend: &NativeGpuBackend, window: &dyn OsWindow) -> Result<NativeSurfaceSession, String> {
    let (display, handle) = window.raw_handles()?;
    // SAFETY: The two callers install the session on the owner of both handles.
    // HostWindow drops the surface before the native window. The shell drains its
    // GPU work before releasing retired windows and during shutdown.
    unsafe { backend.create_surface(display, handle) }
}
