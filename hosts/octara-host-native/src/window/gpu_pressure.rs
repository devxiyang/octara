//! Window visibility and pressure forwarded to the GPU resource owners.

use super::HostWindow;

impl HostWindow {
    pub fn set_application_active(&mut self, active: bool) {
        self.application_active = active;
        self.update_surface_activity();
    }

    #[cfg(target_os = "macos")]
    pub fn set_native_visible(&mut self, visible: bool) {
        self.native_visible = visible;
        self.update_surface_activity();
    }

    pub(super) fn update_surface_activity(&self) {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.surface.set_window_active(self.application_active && self.native_visible && !self.suspended);
    }

    pub fn set_gpu_memory_pressure(&self, pressure: octara_core::model::memory::MemoryPressure) {
        self.surface.set_surface_memory_pressure(pressure);
    }
}
