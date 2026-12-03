use octara_core::model::telemetry::{FrameStageTimings, FrameWork, LayoutWork, PaintMetrics, TextWork};
use std::time::Duration;

#[derive(Default)]
pub(super) struct ProjectionProfile {
    pub(super) baseline: Option<WorkCounters>,
    pub(super) committed: (FrameStageTimings, FrameWork),
    stages: FrameStageTimings,
}

#[derive(Clone, Copy)]
pub(super) struct WorkCounters {
    pub(super) layout: LayoutWork,
    pub(super) text: TextWork,
    pub(super) paint: PaintMetrics,
}

impl ProjectionProfile {
    pub(super) fn record_layout(&mut self, layout: Duration, text: Duration) {
        add_time(&mut self.stages.layout, layout);
        add_time(&mut self.stages.text, text);
    }

    pub(super) fn record_paint(&mut self, paint: Duration) {
        add_time(&mut self.stages.paint, paint);
    }

    pub(super) fn commit(&mut self, current: WorkCounters) {
        let stages = std::mem::take(&mut self.stages);
        let work = self.baseline.take().map_or_else(FrameWork::default, |baseline| current.since(baseline));
        self.committed = (stages, work);
    }

    pub(super) fn discard_pending(&mut self) {
        self.baseline = None;
        self.stages = FrameStageTimings::default();
    }
}

fn add_time(total: &mut Option<Duration>, elapsed: Duration) {
    *total = Some(total.unwrap_or_default().saturating_add(elapsed));
}

impl WorkCounters {
    fn since(self, baseline: Self) -> FrameWork {
        macro_rules! delta {
            ($kind:ident, $counter:ident) => {
                self.$kind.$counter.saturating_sub(baseline.$kind.$counter)
            };
        }
        let layout = LayoutWork {
            computes: delta!(layout, computes),
            frames: delta!(layout, frames),
            anchors: delta!(layout, anchors),
            links: delta!(layout, links),
            boundaries_hit: delta!(layout, boundaries_hit),
            escalations: delta!(layout, escalations),
        };
        let text = TextWork {
            font_generation: self.text.font_generation,
            shapes_built: delta!(text, shapes_built),
            shape_cache_hits: delta!(text, shape_cache_hits),
            documents_built: delta!(text, documents_built),
            presentations_built: delta!(text, presentations_built),
            measure_probe_hits: delta!(text, measure_probe_hits),
            line_breaks: delta!(text, line_breaks),
            nodes_projected: delta!(text, nodes_projected),
        };
        let paint = PaintMetrics {
            drawings_compiled: delta!(paint, drawings_compiled),
            draw_keys_evaluated: delta!(paint, draw_keys_evaluated),
            subtrees_rebuilt: delta!(paint, subtrees_rebuilt),
            child_spans_rebuilt: delta!(paint, child_spans_rebuilt),
            scroll_wrappers_updated: delta!(paint, scroll_wrappers_updated),
            timed_nodes_sampled: delta!(paint, timed_nodes_sampled),
            timed_child_spans_sampled: delta!(paint, timed_child_spans_sampled),
        };
        FrameWork { layout: Some(layout), text: Some(text), paint: Some(paint), ..Default::default() }
    }
}
