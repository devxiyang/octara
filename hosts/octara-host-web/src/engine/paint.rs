//! Stage paint outcomes alongside the corresponding CSS and WebGPU plans.

use super::DomEngine;
use octara::tree::{DirtyBitmap, NodeId, Tree};
use octara_core::model::capture::{PaintFallback, PaintOutcome};
use octara_core::model::custom::BackdropEffect;

impl DomEngine {
    pub(super) fn remove_paint(&mut self, node: NodeId) {
        let pending = self.pending.as_ref().expect("an open DOM projection");
        let has_paint = self.dom.has_paint(node) || pending.paint_receipts.contains_key(&node);
        #[cfg(feature = "webgpu")]
        let has_paint = has_paint || pending.gpu.contains_key(&node);
        if has_paint {
            let pending = self.pending();
            pending.paint_receipts.insert(node, None);
            #[cfg(feature = "webgpu")]
            pending.gpu.insert(node, None);
        }
    }

    pub(super) fn stage_paints(&mut self, tree: &Tree, styles: &DirtyBitmap, measured: &[NodeId], scale: f32, now: f64) {
        #[cfg(feature = "webgpu")]
        let affected = {
            let mut affected = styles.clone();
            affected.extend(measured.iter().copied().filter(|&node| tree.paint(node).is_some_and(|paint| paint.custom.is_some())));
            affected
        };
        #[cfg(not(feature = "webgpu"))]
        let affected = {
            let _ = (measured, scale, now);
            styles
        };
        for node in affected.iter().filter(|&node| tree.is_live(node)) {
            let Some(paint) = tree.paint(node).and_then(|paint| paint.custom.as_ref()) else {
                self.remove_paint(node);
                continue;
            };
            let outcome = match paint.program.downcast_ref::<BackdropEffect>() {
                Some(BackdropEffect::Builtin(_)) if self.backdrop_property.is_some() => PaintOutcome::Rendered,
                Some(_) => PaintOutcome::Fallback { reason: PaintFallback::BackdropUnavailable },
                None => {
                    #[cfg(feature = "webgpu")]
                    match self.webgpu_plan(tree, node, paint, scale, now) {
                        Ok(plan) => {
                            let pending = self.pending();
                            pending.paint_receipts.remove(&node);
                            pending.gpu.insert(node, Some(plan));
                            continue;
                        }
                        Err(reason) => PaintOutcome::Fallback { reason },
                    }
                    #[cfg(not(feature = "webgpu"))]
                    PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram }
                }
            };
            let pending = self.pending();
            pending.paint_receipts.insert(node, Some(outcome));
            #[cfg(feature = "webgpu")]
            pending.gpu.insert(node, None);
        }
    }

    #[cfg(feature = "webgpu")]
    fn webgpu_plan(
        &self,
        tree: &Tree,
        node: NodeId,
        paint: &octara::tree::tables::CustomPaintBinding,
        scale: f32,
        now: f64,
    ) -> Result<crate::gpu::Plan, PaintFallback> {
        use octara::runtime::engine::HostEngine;
        use std::time::Duration;
        let mut layout = self.geometry(node).ok_or(PaintFallback::InvalidSize)?;
        let size = self.sample(node).ok_or(PaintFallback::InvalidSize)?.box_size;
        layout.rect.w = size.width;
        layout.rect.h = size.height;
        let element = self.dom.element(node).ok_or(PaintFallback::UnsupportedRegion)?;
        let now = Duration::try_from_secs_f64(now).unwrap_or_default();
        crate::gpu::Plan::new(paint, &element, layout, tree.visual(node).radius, scale, now)
    }
}
