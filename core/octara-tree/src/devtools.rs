use super::{LayoutProbe, NodeId, Tree, TreeDelta};
use octara_model::geometry::Edges;
use octara_model::paint::PaintProgram;
use octara_model::style::{LayoutLength, LayoutStyle};

impl Tree {
    pub(super) fn apply_layout_probe(&mut self, node: NodeId, probe: Option<LayoutProbe>, delta: &mut TreeDelta) {
        if self.is_live(node) && self.layout_probes.get(node) != probe.as_ref() {
            if let Some(probe) = probe {
                self.layout_probes.insert(node, probe);
            } else {
                self.layout_probes.remove(node);
            }
            self.resolve_layout_probe(node, delta);
        }
    }

    pub(crate) fn layout_with_probe(&self, node: NodeId, mut layout: LayoutStyle) -> LayoutStyle {
        let Some(probe) = self.layout_probes.get(node) else { return layout };
        layout.size.width = probe.width.map(LayoutLength::Px).or(layout.size.width);
        layout.size.height = probe.height.map(LayoutLength::Px).or(layout.size.height);
        if let Some(padding) = probe.padding {
            layout.padding = edges(padding, LayoutLength::Px);
        }
        if let Some(margin) = probe.margin {
            layout.margin = edges(margin, |pixels| Some(LayoutLength::Px(pixels)));
        }
        if let Some(border) = probe.border {
            layout.border = edges(border, LayoutLength::Px);
        }
        layout.contain = probe.contain.unwrap_or(layout.contain);
        layout
    }

    pub(super) fn apply_shader_probe(&mut self, node: NodeId, program: PaintProgram, delta: &mut TreeDelta) {
        if self.is_live(node)
            && let Some(custom) = self.tables.paints.get_mut(node).and_then(|paint| paint.custom.as_mut())
        {
            custom.program = program;
            self.paint_changed(node, delta);
        }
    }
}

fn edges<T>(value: Edges, map: impl Fn(f32) -> T) -> Edges<T> {
    Edges { top: map(value.top), right: map(value.right), bottom: map(value.bottom), left: map(value.left) }
}
