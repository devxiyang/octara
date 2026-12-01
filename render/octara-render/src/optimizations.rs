//! Policy for independent rendering optimizations.

bitflags::bitflags! {
    /// Selects optional passes while keeping the same rendering semantics.
    ///
    /// Support depends on the backend and device. Passes can also require an
    /// eligible scene, such as damage for subgroup compaction.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct RenderOptFlags: u16 {
        /// Baseline without optional passes.
        const NONE = 0;
        /// Repaint only damaged regions, where retained output permits it.
        const PARTIAL_DAMAGE = 1 << 0;
        /// Eliminate dead graph passes and reuse disjoint transient lifetimes.
        const GRAPH_DCE_ALIASING = 1 << 1;
        /// Batch compatible draws and use supported bindless and subgroup paths.
        const BINDLESS_COMPACTION = 1 << 2;
        /// Retain eligible isolated-layer or backdrop output pixels.
        const LAYER_AND_BACKDROP_CACHE = 1 << 3;
        /// Use mesh stages to emit hollow geometry on supported devices.
        const HOLLOW_MESH_SHADERS = 1 << 4;
        /// Merge eligible filter stages into their consumers.
        const SHADER_PASS_FUSION = 1 << 5;
        /// Use analytic glyph outlines for magnified and projected text.
        const ANALYTIC_ZOOM_TEXT = 1 << 6;
        /// Adjust the frame admission depth and backpressure from GPU feedback.
        const ADAPTIVE_PACING = 1 << 7;
        /// Enable every supported optimization, the production default.
        const ALL = Self::PARTIAL_DAMAGE.bits()
            | Self::GRAPH_DCE_ALIASING.bits()
            | Self::BINDLESS_COMPACTION.bits()
            | Self::LAYER_AND_BACKDROP_CACHE.bits()
            | Self::HOLLOW_MESH_SHADERS.bits()
            | Self::SHADER_PASS_FUSION.bits()
            | Self::ANALYTIC_ZOOM_TEXT.bits()
            | Self::ADAPTIVE_PACING.bits();
    }
}

impl Default for RenderOptFlags {
    fn default() -> Self {
        Self::ALL
    }
}
