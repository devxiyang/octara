//! Borrow native handles only while installing a surface under its window owner.

use super::{CursorStyle, FrameClockActivity, NativeViewMounts, PendingNativeViews, Presentation, WindowChrome};
use super::{HostWindow, NativeSurfaceSession, OsWindow, WindowId};
use octara_core::model::input::Modifiers;

impl HostWindow {
    pub fn new(
        id: WindowId,
        os: Box<dyn OsWindow>,
        transparent: bool,
        _color_space: octara_core::model::window::WindowColorSpace,
    ) -> Result<Self, String> {
        let mut os = os;
        let requested_size = os.physical_size();
        let surface = create_surface(os.as_ref())?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let surface = surface.with_color_space(_color_space);
        let hit_regions = super::hit_routing::HitRegions::install(os.as_mut());
        Ok(Self {
            id,
            native_mounts: NativeViewMounts::default(),
            pending_module_views: PendingNativeViews::default(),
            os,
            accessibility_active: false,
            hit_regions,
            native_changes: Vec::new(),
            scene_has_tracks: false,
            synchronized: None,
            presented: None,
            recent_presented: std::array::from_fn(|_| None),
            recent_cursor: 0,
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
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            outlines: Default::default(),
            pointer_px: [-1.0, -1.0],
            presented_gpu_frame: None,
            pacing: Default::default(),
            next_wake_seq: 0,
            gpu_wake: None,
            clock_activity: FrameClockActivity::Paused,
            continuous_input: false,
            cursor: CursorStyle::Arrow,
            redraw_at: None,
            suspended: false,
            application_active: true,
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            native_visible: true,
        })
    }

    pub(super) fn replace_surface(&mut self) -> Result<(), String> {
        let surface = create_surface(self.os.as_ref())?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let surface = surface.with_color_space(self.color_space);
        self.hit_regions = super::hit_routing::HitRegions::install(&mut *self.os);
        self.surface = surface;
        self.update_surface_activity();
        self.presented_gpu_frame = None;
        Ok(())
    }
}

fn create_surface(window: &dyn OsWindow) -> Result<NativeSurfaceSession, String> {
    let (display, handle) = window.raw_handles()?;
    // SAFETY: The two callers install the session on the owner of both handles.
    // HostWindow drops the surface before the native window. The shell drains its
    // GPU work before releasing retired windows and during shutdown.
    unsafe { NativeSurfaceSession::from_window(display, handle) }
}
