use super::TuiHostEngine;
use octara_core::runtime::HostEngine;
use octara_core::tree::Tree;
use serde_json::{Value, json};

impl TuiHostEngine {
    pub(crate) fn frame_number(&self) -> u64 {
        self.frame
    }

    pub(crate) fn inspect_frame(&self, tree: &Tree, cpu_micros: Option<u64>) -> Value {
        let visible = |id| tree.node(id).is_some() && !tree.is_semantically_sensitive(id);
        let bounds: Vec<_> = tree
            .nodes()
            .filter(|(id, _)| visible(*id))
            .take(4096)
            .map(|(id, _)| {
                json!({
                    "id": format!("{id:?}"),
                    "target": tree.guard(id),
                    "bounds": self.interaction_bounds(tree, id),
                })
            })
            .collect();
        let grid = &self.screen.grid;
        let hits = self.hits.inspect_runs(32768, visible);
        let cells = (0..grid.rows).flat_map(|row| grid.row(row));
        let colored = cells.filter(|cell| cell.fg != 0 || cell.bg != 0).count();
        json!({
            "frame": self.frame,
            "cpu_us": cpu_micros,
            "paint_us": self.console.as_ref().and_then(|log| log.last_frame_time()).map(|time| time.as_micros() as u64),
            "screen_mode": format!("{:?}", self.options.screen),
            "active": self.active,
            "color_scheme": format!("{:?}", tree.theme().scheme),
            "color_tier": format!("{:?}", self.capabilities.color),
            "reduce_motion": tree.system_preferences().reduced_motion,
            "focus": tree.focus().filter(|&id| visible(id)).map(|id| format!("{id:?}")),
            "selections": tree.document_selections().filter(|(id, range)| visible(*id) && range.iter().all(|(node, _)| visible(*node))).count(),
            "grid": { "columns": grid.cols, "rows": grid.rows, "colored": colored, "cell_bytes": size_of::<crate::Cell>() },
            "bounds": bounds,
            "hits": hits,
        })
    }
}
