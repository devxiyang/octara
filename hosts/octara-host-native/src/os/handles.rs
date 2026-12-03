//! Register module handles from a window owned by the native shell.

use super::{Shell, WindowId};

impl Shell {
    pub(super) fn register_module_surface(&mut self, id: WindowId) {
        if let Some(raw) = self.windows[&id].os.host_surface().raw_native() {
            // SAFETY: The shell owns this window and its handles for the same ID.
            // Detaching clears the registration before removing the host window.
            // On failure the runtime field drops before the shell's windows.
            unsafe { self.app.runtime_mut().set_module_native_surface(id, raw) };
        }
    }
}
