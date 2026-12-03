//! Debug-only controls over the app's normal cycle and projection.

use crate::model::devtools::{LayoutDetails, LayoutProbe};
use crate::model::geometry::Rect;
use crate::model::identity::{NodeId, TargetGuard, WindowId};
use crate::model::paint::PaintProgram;
use crate::model::telemetry::FrameBackend;
use crate::model::theme::Theme;
use crate::runtime::cycle::{AppError, CycleReceipt};
use crate::runtime::{AppRuntime, ReactiveId, WindowRuntime};
use crate::tree::{NodeRef, RuntimeOp};

pub type ThemeProbe = Box<dyn Fn(&Theme) -> Theme>;

impl AppRuntime {
    /// Observe diagnostics without consuming the Inspector's existing receipt stream.
    pub fn pending_diagnostics(&self) -> &[crate::model::diagnostics::Diagnostic] {
        &self.diagnostics
    }

    pub fn enable_devtools_observation(&mut self, id: WindowId) {
        self.enable_frame_telemetry();
        self.world.enable_inspection();
        if let Some(telemetry) = self.windows.get(&id).and_then(|window| window.frame_telemetry()) {
            telemetry.enable_paint_inspection();
        }
    }

    pub fn devtools_patch_theme(&mut self, id: WindowId, probe: Option<ThemeProbe>) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        let window = self.windows.get_mut(&id).ok_or(AppError::UnknownWindow(id))?;
        window.authoring.theme_probe = probe;
        window.pending_presentation.get_or_insert_with(|| window.options.presentation.clone());
        self.run_cycle(None)
    }

    pub fn devtools_patch_layout(&mut self, id: WindowId, node: NodeId, probe: Option<LayoutProbe>) -> Result<CycleReceipt, AppError> {
        self.devtools_apply(id, RuntimeOp::LayoutProbe { node, probe })
    }

    pub fn devtools_patch_shader(&mut self, id: WindowId, node: NodeId, program: PaintProgram) -> Result<CycleReceipt, AppError> {
        self.devtools_apply(id, RuntimeOp::ShaderProbe { node, program })
    }

    fn devtools_apply(&mut self, id: WindowId, operation: RuntimeOp) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        self.windows.get_mut(&id).ok_or(AppError::UnknownWindow(id))?.apply(operation);
        self.run_cycle(None)
    }
}

impl WindowRuntime {
    pub fn devtools_backend(&self) -> FrameBackend {
        self.engine.frame_capabilities().backend
    }

    pub fn devtools_node_bounds(&self, node: NodeId) -> Option<Rect> {
        self.engine.interaction_bounds(&self.tree, node)
    }

    pub fn devtools_layout(&self, node: NodeId) -> LayoutDetails {
        self.engine.devtools_layout(&self.tree, node)
    }

    pub fn devtools_hovered(&self) -> Option<TargetGuard> {
        self.arbiter.inspect_hover(&self.tree)
    }

    pub fn devtools_binding_target(&self, id: ReactiveId) -> Option<TargetGuard> {
        let NodeRef::Existing { id, .. } = self.bindings.get(&id)?.node else { return None };
        self.tree.is_live(id).then(|| self.tree.guard(id))
    }
}
