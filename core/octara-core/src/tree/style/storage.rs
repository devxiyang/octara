//! Read retained styles and synchronize scroll state from resolved geometry.

use crate::model::scroll::{ScrollAnchorPolicy, ScrollAxes, ScrollPolicy};
use crate::model::style::{LayoutStyle, Visual};
use crate::model::text::TextStyle;
use crate::tree::tables::{ScrollSlot, TableMask};
use crate::tree::{GeometryDemand, NodeId, Tree, TreeDelta};

use super::StyleIds;

impl Tree {
    /// The independent resolved style handles of a retained node.
    pub fn style_ids(&self, node: NodeId) -> StyleIds {
        self.resolved_styles.get(node).copied().unwrap_or(self.initial_style)
    }

    pub fn layout_style_ref(&self, node: NodeId) -> &LayoutStyle {
        self.style_interner.layout(self.style_ids(node).layout)
    }

    pub fn layout_style(&self, node: NodeId) -> LayoutStyle {
        *self.layout_style_ref(node)
    }

    pub fn visual(&self, node: NodeId) -> Visual {
        *self.style_interner.visual(self.style_ids(node).visual)
    }

    pub fn text_style(&self, node: NodeId) -> TextStyle {
        *self.style_interner.text(self.style_ids(node).text)
    }

    pub fn reduced_transparency(&self) -> bool {
        self.reduced_transparency
    }

    pub(crate) fn sync_scroll_slot(&mut self, node: NodeId, delta: &mut TreeDelta) {
        let style = self.layout_style(node);
        let axes = super::scroll_axes(&style).or_else(|| {
            (self.editor(node).is_some_and(|editor| editor.multiline)
                || self.overlay(node).and_then(|overlay| overlay.target).is_some_and(|(_, placement)| placement.fit))
            .then_some(ScrollAxes::Both)
        });
        let Some(axes) = axes else {
            if self.has_table(node, TableMask::SCROLLS) {
                self.nodes[node].present.remove(TableMask::SCROLLS);
                self.tables.scrolls.remove(node);
                delta.scroll_dirty.insert(node);
            }
            return;
        };
        let policy = self.style(node).and_then(|slot| slot.scroll_policy).unwrap_or(ScrollPolicy { axes, ..ScrollPolicy::default() });
        let follows_tail = matches!(policy.anchor, ScrollAnchorPolicy::FollowTail { .. });
        if let Some(slot) = self.tables.scrolls.get_mut(node) {
            if slot.policy != policy {
                if matches!(slot.policy.anchor, ScrollAnchorPolicy::FollowTail { .. }) != follows_tail {
                    slot.follow_tail_active = follows_tail;
                }
                slot.policy = policy;
                delta.scroll_dirty.insert(node);
            }
        } else {
            self.nodes[node].present.insert(TableMask::SCROLLS);
            self.tables.scrolls.insert(node, ScrollSlot { policy, follow_tail_active: follows_tail, ..ScrollSlot::default() });
            delta.geometry_demands.insert(GeometryDemand::Scrollport(node));
        }
    }
}
