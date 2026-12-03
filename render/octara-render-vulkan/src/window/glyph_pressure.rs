use super::WindowGpuState;

impl WindowGpuState {
    /// Releases the window's retired glyph atlas lease and transient effect targets.
    pub fn release_glyph_cache(&mut self) {
        if self.ready_for_frame() {
            self.scene.glyphs.release_atlas();
            self.backdrop = None;
        }
    }
}
