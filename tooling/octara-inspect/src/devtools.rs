//! Debug command delivery and settled observations.

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod paint;
mod patch;

pub(crate) use patch::apply;

use crate::inspector::snapshot;
use crate::protocol::devtools::{BoxModel, CausalCycle, DevtoolsSnapshot, ReactiveGraph, ReactiveKind, ReactiveNode};
use crate::{AgentReceipt, InspectHost};
use octara::runtime::arena::NodeKind;
use octara::{App, WindowRuntime};
use octara_core::model::geometry::{Edges, Rect};
use octara_core::model::identity::WindowId;

#[derive(Default)]
pub(crate) struct Observations {
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    painting: std::collections::BTreeMap<WindowId, paint::PaintObservation>,
}

impl Observations {
    pub(crate) fn observe(&mut self, app: &mut App, _host: &impl InspectHost, id: WindowId, picking: bool, receipt: &mut AgentReceipt) {
        app.runtime_mut().enable_devtools_observation(id);
        let runtime = app.runtime();
        let window = runtime.window(id).expect("validated window");
        let world = runtime.world();
        let nodes = world
            .inspection_nodes(id)
            .map(|node| ReactiveNode {
                id: node.id.inspection_id(),
                kind: match node.kind {
                    NodeKind::ValueSource => ReactiveKind::Signal,
                    NodeKind::Memo => ReactiveKind::Memo,
                    NodeKind::ListSource => ReactiveKind::List,
                    NodeKind::ListOp => ReactiveKind::ListView,
                    NodeKind::RowSource => ReactiveKind::Row,
                    NodeKind::TextBuffer => ReactiveKind::TextBuffer,
                    NodeKind::Structure => ReactiveKind::Structure,
                    NodeKind::Binding => ReactiveKind::Binding,
                    NodeKind::Watch => ReactiveKind::Watch,
                },
                sources: node.sources.into_iter().map(|id| id.inspection_id()).collect(),
                target: window.devtools_binding_target(node.id),
            })
            .collect();
        let cycle = world.inspected_cycle(id).map(|cycle| {
            let ids = |ids: &[octara::runtime::ReactiveId]| ids.iter().map(|id| id.inspection_id()).collect();
            CausalCycle {
                delivered: cycle.receipt.delivered,
                handled: cycle.receipt.handled,
                rounds: cycle.receipt.rounds,
                writes: ids(&cycle.writes),
                early_cutoffs: ids(&cycle.early_cutoffs),
                bindings: ids(&cycle.bindings),
            }
        });
        let observation = DevtoolsSnapshot {
            hovered: window.devtools_hovered(),
            nodes: boxes(window),
            graph: ReactiveGraph { nodes, cycle },
            ..DevtoolsSnapshot::default()
        };
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        let observation = {
            let mut observation = observation;
            self.painting.retain(|&id, _| runtime.window(id).is_some());
            if let Some(engine) = window.host_engine::<octara_pipeline::NativeEngine>() {
                engine.with_gpu_scene(|projection, revision| {
                    self.painting.entry(id).or_default().observe(window, projection, revision, &mut observation);
                });
            }
            observation
        };
        receipt.snapshot = Some(snapshot(window, picking));
        receipt.telemetry = window.frame_telemetry().map(|history| history.snapshot());
        receipt.devtools = Some(observation);
    }
}

fn boxes(window: &WindowRuntime) -> Vec<BoxModel> {
    let tree = window.tree();
    tree.subtree(tree.root())
        .filter(|&node| tree.is_live(node))
        .filter_map(|node| {
            let layout = window.geometry(node)?;
            let border = window.devtools_node_bounds(node).unwrap_or(layout.rect);
            let details = window.devtools_layout(node);
            let outer = details.margin;
            let margin = inset(border, Edges::from([-outer.top, -outer.right, -outer.bottom, -outer.left]));
            let padding = inset(border, layout.border);
            let content = inset(padding, layout.padding);
            Some(BoxModel {
                target: tree.guard(node),
                margin,
                border,
                padding,
                content,
                contain: tree.layout_style_ref(node).contain,
                tracks: details.tracks,
            })
        })
        .collect()
}

fn inset(rect: Rect, edges: Edges) -> Rect {
    Rect::new(
        rect.x + edges.left,
        rect.y + edges.top,
        (rect.w - edges.left - edges.right).max(0.0),
        (rect.h - edges.top - edges.bottom).max(0.0),
    )
}
