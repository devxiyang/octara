use super::LayoutKernel;
use octara_core::model::devtools::LayoutDetails;
use octara_core::model::geometry::{Edges, Rect};
use octara_core::model::style::{Display, FlexDirection, Position};
use octara_core::tree::{NodeId, Tree};

impl LayoutKernel {
    pub(crate) fn devtools_details(&self, tree: &Tree, node: NodeId) -> LayoutDetails {
        let Some(border) = self.bounds(node) else { return LayoutDetails::default() };
        let margin = self.layouts.get(node).map_or_else(Edges::default, |layout| {
            let margin = layout.margin;
            Edges::from([margin.top, margin.right, margin.bottom, margin.left])
        });
        let style = tree.layout_style(node);
        let content = self.content_bounds(node).unwrap_or(border);
        let tracks = match style.display {
            Display::Grid => {
                let Some(taffy::DetailedLayoutInfo::Grid(grid)) = self.grid_info.get(node) else {
                    return LayoutDetails { margin, tracks: Vec::new() };
                };
                grid.columns
                    .positions
                    .iter()
                    .map(|line| Rect::new(border.x + line.start, content.y, line.end - line.start, content.h))
                    .chain(
                        grid.rows
                            .positions
                            .iter()
                            .map(|line| Rect::new(content.x, border.y + line.start, content.w, line.end - line.start)),
                    )
                    .collect()
            }
            Display::Flex => {
                let row = matches!(style.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
                let mut cross: Vec<(f32, f32)> = tree
                    .children(node)
                    .iter()
                    .copied()
                    .filter(|&child| tree.is_shown(child) && tree.layout_style_ref(child).position != Position::Absolute)
                    .filter_map(|child| self.bounds(child))
                    .map(|bounds| if row { (bounds.y, bounds.bottom()) } else { (bounds.x, bounds.right()) })
                    .collect();
                cross.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut spans: Vec<(f32, f32)> = Vec::new();
                for (start, end) in cross {
                    if let Some(previous) = spans.last_mut().filter(|previous| start < previous.1) {
                        previous.1 = previous.1.max(end);
                    } else {
                        spans.push((start, end));
                    }
                }
                spans
                    .into_iter()
                    .map(|(start, end)| {
                        if row {
                            Rect::new(content.x, start, content.w, end - start)
                        } else {
                            Rect::new(start, content.y, end - start, content.h)
                        }
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        LayoutDetails { margin, tracks }
    }
}
