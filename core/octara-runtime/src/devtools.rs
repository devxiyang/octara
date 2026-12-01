//! Debug-only controls over the app's normal cycle and projection.

use crate::cycle::{AppError, CycleReceipt};
use crate::{AppRuntime, ReactiveId, WindowRuntime};
use octara_model::devtools::{LayoutDetails, LayoutProbe};
use octara_model::geometry::Rect;
use octara_model::identity::{NodeId, TargetGuard, WindowId};
use octara_model::paint::{FrameScene, PaintProgram};
use octara_model::telemetry::FrameBackend;
use octara_model::theme::Theme;
use octara_tree::{NodeRef, RuntimeOp};

pub type ThemeProbe = Box<dyn Fn(&Theme) -> Theme>;

impl AppRuntime {
    /// Observe diagnostics without consuming the Inspector's existing receipt stream.
    pub fn pending_diagnostics(&self) -> &[octara_model::diagnostics::Diagnostic] {
        &self.diagnostics
    }

    pub fn enable_devtools_observation(&mut self, id: WindowId) {
        self.enable_frame_telemetry();
        self.world.enable_inspection();
        if let Some(window) = self.windows.get_mut(&id) {
            window.authoring.inspecting_paint = true;
            if let Some(telemetry) = window.frame_telemetry() {
                telemetry.enable_paint_inspection();
            }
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
        self.engine.interaction_bounds(node)
    }

    pub fn devtools_layout(&self, node: NodeId) -> LayoutDetails {
        self.engine.devtools_layout(&self.tree, node)
    }

    pub fn previous_devtools_draw(&self) -> Option<&FrameScene> {
        self.authoring.previous_devtools_draw.as_deref()
    }

    pub fn devtools_hovered(&self) -> Option<TargetGuard> {
        self.arbiter.inspect_hover(&self.tree)
    }

    pub fn devtools_binding_target(&self, id: ReactiveId) -> Option<TargetGuard> {
        let NodeRef::Existing { id, .. } = self.bindings.get(&id)?.node else { return None };
        self.tree.is_live(id).then(|| self.tree.guard(id))
    }
}
