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

    /// Resolves a material using the node's theme and the window's host preferences.
    pub fn material_style(&self, node: NodeId, material: crate::model::theme::Material) -> crate::model::theme::MaterialStyle {
        material.resolve(self.theme_at(node), self.reduced_transparency, self.system_preferences.glass_opacity, false)
    }

    /// Returns the opaque paint when the effective glass settings suppress a material backdrop.
    pub fn opaque_glass_fallback(&self, node: NodeId, material: crate::model::theme::Material) -> Option<crate::model::theme::Color> {
        material.opaque_glass_fallback(self.theme_at(node), self.reduced_transparency, self.system_preferences.glass_opacity)
    }

    pub(crate) fn authored_backdrop(&self, node: NodeId) -> Option<crate::model::backdrop::BackdropFilter> {
        use crate::model::custom::BackdropEffect;
        match self.paint(node)?.custom.as_ref()?.program.downcast_ref::<BackdropEffect>()? {
            BackdropEffect::Builtin(filter) => Some(*filter),
            BackdropEffect::Shader(_) => None,
        }
    }

    /// Resolves a directly authored backdrop against the same node profile as themed materials.
    pub fn backdrop_style(&self, node: NodeId) -> Option<crate::model::theme::MaterialStyle> {
        use crate::model::{
            backdrop::resolve_glass_filter,
            theme::{ColorToken, MaterialStyle},
        };
        let filter = self.authored_backdrop(node)?;
        let theme = self.theme_at(node);
        let visual = self.visual(node);
        let fallback = visual
            .background
            .filter(|color| color.components[3] > 0.0)
            .or_else(|| (filter.tint.components[3] > 0.0).then_some(filter.tint))
            .unwrap_or_else(|| theme.get(ColorToken::Surface))
            .with_alpha(1.0);
        let opacity = theme.effective_glass_opacity(self.system_preferences.glass_opacity);
        let backdrop = resolve_glass_filter(filter, opacity, self.reduced_transparency);
        Some(MaterialStyle { fallback, backdrop, terminal_border: None })
    }

    /// Whether an ancestor already supplies a live glass material.
    pub fn has_backdrop_material_ancestor(&self, node: NodeId) -> bool {
        std::iter::successors(self.logical_parent(node), |&parent| self.logical_parent(parent)).any(|parent| {
            self.backdrop_style(parent).map_or_else(
                || self.visual(parent).material.is_some_and(|material| self.material_style(parent, material).backdrop.is_some()),
                |style| style.backdrop.is_some(),
            )
        })
    }

    pub fn visual(&self, node: NodeId) -> Visual {
        *self.style_interner.visual(self.style_ids(node).visual)
    }

    pub fn text_style(&self, node: NodeId) -> TextStyle {
        *self.style_interner.text(self.style_ids(node).text)
    }

    pub(in crate::tree) fn touch_profile(&self) -> bool {
        self.touch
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
