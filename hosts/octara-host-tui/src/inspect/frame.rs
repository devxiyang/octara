use super::TuiHostEngine;
use octara_core::runtime::HostEngine;
use octara_core::tree::Tree;
use serde_json::{Value, json};

impl TuiHostEngine {
    pub(crate) fn frame_number(&self) -> u64 {
        self.frame
    }

    pub(crate) fn inspect_frame(&self, tree: &Tree, cpu_micros: Option<u64>) -> Value {
        let nodes: Vec<_> = tree
            .nodes()
            .take(4096)
            .map(|(id, node)| {
                json!({
                    "id": format!("{id:?}"),
                    "parent": tree.logical_parent(id).map(|p| format!("{p:?}")),
                    "kind": format!("{:?}", node.kind),
                    "bounds": self.interaction_bounds(tree, id),
                })
            })
            .collect();
        let grid = &self.screen.grid;
        let hits = self.hits.inspect_runs(32768);
        let cells = (0..grid.rows).flat_map(|row| grid.row(row));
        let colored = cells.filter(|cell| cell.fg != 0 || cell.bg != 0).count();
        json!({
            "version": 1,
            "frame": self.frame,
            "cpu_us": cpu_micros,
            "paint_us": self.console.as_ref().and_then(|log| log.last_frame_time()).map(|time| time.as_micros() as u64),
            "screen_mode": format!("{:?}", self.options.screen),
            "active": self.active,
            "color_scheme": format!("{:?}", tree.theme().scheme),
            "color_tier": format!("{:?}", self.capabilities.color),
            "reduce_motion": tree.system_preferences().reduced_motion,
            "focus": tree.focus().map(|id| format!("{id:?}")),
            "selections": tree.document_selections().count(),
            "grid": { "columns": grid.cols, "rows": grid.rows, "colored": colored, "cell_bytes": size_of::<crate::Cell>() },
            "nodes": nodes,
            "hits": hits,
        })
    }
}
