//! Stateless layout trait implementations for Taffy.

use super::{Compute, LayoutFlags, LayoutText, OctaraStyleRef, is_measure_leaf, native_id, octara_id};
use crate::layout::slots::virtual_overflow;
use octara_model::style::{Contain, Display};
use octara_tree::NodeId;
use smallvec::SmallVec;
use taffy::{
    CacheTree, DetailedGridInfo, DetailedLayoutInfo, LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer, LayoutPartialTree,
    TraversePartialTree,
};

pub(in crate::layout) struct Children<'a> {
    children: std::iter::Enumerate<std::slice::Iter<'a, NodeId>>,
    excluded: &'a [usize],
}

impl Iterator for Children<'_> {
    type Item = taffy::NodeId;

    fn next(&mut self) -> Option<Self::Item> {
        for (index, &child) in self.children.by_ref() {
            if self.excluded.first() == Some(&index) {
                self.excluded = &self.excluded[1..];
            } else {
                return Some(native_id(child));
            }
        }
        None
    }
}

impl<T: LayoutText> TraversePartialTree for Compute<'_, T> {
    type ChildIter<'a>
        = Children<'a>
    where
        Self: 'a;

    fn child_ids(&self, node: taffy::NodeId) -> Children<'_> {
        let node = octara_id(node);
        let children = self.authored_children(node);
        let excluded: &[usize] =
            if children.is_empty() { &[] } else { self.kernel.excluded_children.get(node).map_or(&[], SmallVec::as_slice) };
        Children { children: children.iter().enumerate(), excluded }
    }

    fn child_count(&self, node: taffy::NodeId) -> usize {
        let node = octara_id(node);
        let length = self.authored_children(node).len();
        if length == 0 { 0 } else { length - self.kernel.excluded_children.get(node).map_or(0, SmallVec::len) }
    }

    fn get_child_id(&self, node: taffy::NodeId, mut index: usize) -> taffy::NodeId {
        let node = octara_id(node);
        if let Some(excluded) = self.kernel.excluded_children.get(node) {
            for &skip in excluded {
                if skip > index {
                    break;
                }
                index += 1;
            }
        }
        native_id(self.authored_children(node)[index])
    }
}

impl<T: LayoutText> LayoutPartialTree for Compute<'_, T> {
    type CoreContainerStyle<'a>
        = OctaraStyleRef<'a>
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        self.style(node)
    }

    fn set_unrounded_layout(&mut self, id: taffy::NodeId, layout: &taffy::Layout) {
        let node = octara_id(id);
        let mut layout = *layout;
        if let Some(extent) = self.tree.virtual_extent(node) {
            layout.scrollable_overflow_rect = virtual_overflow(extent);
        }
        if self.kernel.layouts.get(node) != Some(&layout) {
            self.kernel.layouts.insert(node, layout);
            self.kernel.stamp(node);
        }
    }

    fn compute_child_layout(&mut self, id: taffy::NodeId, input: taffy::LayoutInput) -> taffy::LayoutOutput {
        let node = octara_id(id);
        let display = self.tree.layout_style_ref(node).display;
        if display == Display::None || input.run_mode == taffy::RunMode::PerformHiddenLayout {
            self.kernel.pending_boundaries.remove(&node);
            self.kernel.clear_deferred_resize(node);
            self.clear_hoisted_children(id);
            self.kernel.grid_info.remove(node);
            self.kernel.boundary_states.remove(node);
            self.kernel.boundary_probes.remove(node);
            self.kernel.meta[node].flags = LayoutFlags::LIVE;
            // Hidden descendants keep their warm state. Their published frames are removed
            // by the visibility walk, and future edits still invalidate their caches.
            let suppressed = self.suppressed_children.replace(node);
            let output = taffy::compute_hidden_layout(self, id);
            self.suppressed_children = suppressed;
            return output;
        }
        let has_children = self.child_count(id) != 0;
        let measured = self.tree.node(node).is_some_and(|core| is_measure_leaf(core.kind));
        let containment = self.tree.layout_style_ref(node).contain;
        let size_contained = containment.contains(Contain::SIZE);
        let known_size = input.known_dimensions.width.is_some() && input.known_dimensions.height.is_some();
        if input.run_mode == taffy::RunMode::PerformLayout
            && self.kernel.split_boundaries
            && self.eager_root != Some(node)
            && has_children
            && containment.contains(Contain::LAYOUT)
            && (size_contained || known_size)
            && self.cache_get(id, &input).is_none()
        {
            // Parent constraints or size containment fix the outer box. Layout containment
            // suppresses baselines, escaping out-of-flow boxes and overflow contributions.
            let mut output = self.contained_outer_layout(id, input, display, size_contained);
            if let Some(previous) = self.kernel.layouts.get(node) {
                output.scrollable_overflow_rect = previous.scrollable_overflow_rect;
            }
            self.kernel.pending_boundaries.insert(node, input);
            self.kernel.stamp(node);
            return output;
        }
        let output = if has_children || measured || display == Display::Grid {
            taffy::compute_cached_layout(self, id, input, |this, id, input| {
                if input.run_mode == taffy::RunMode::PerformLayout {
                    this.kernel.stamp(node);
                    this.kernel.grid_info.remove(node);
                }
                this.compute_visible(id, input, display, has_children, measured)
            })
        } else {
            if input.run_mode == taffy::RunMode::PerformLayout {
                self.cache_clear(id);
                self.kernel.boundary_probes.remove(node);
                self.clear_hoisted_children(id);
                self.kernel.grid_info.remove(node);
            }
            self.compute_visible(id, input, display, false, false)
        };
        if input.run_mode == taffy::RunMode::PerformLayout {
            self.record_layout(node, input, &output);
        } else if has_children && self.rechecking != Some(node) {
            self.record_size_probe(node, input, output.size);
        }
        output
    }
}

impl<T: LayoutText> CacheTree for Compute<'_, T> {
    fn cache_get(&mut self, node: taffy::NodeId, input: &taffy::LayoutInput) -> Option<taffy::LayoutOutput> {
        self.kernel.caches.get_mut(octara_id(node))?.get(input)
    }

    fn cache_store(&mut self, node: taffy::NodeId, input: &taffy::LayoutInput, output: taffy::LayoutOutput) {
        self.kernel.caches.entry(octara_id(node)).expect("live layout node").or_default().store(input, output);
    }

    fn cache_clear(&mut self, node: taffy::NodeId) {
        self.kernel.caches.remove(octara_id(node));
    }
}

impl<T: LayoutText> LayoutContainingBlock for Compute<'_, T> {
    type OofItemStyle<'a>
        = OctaraStyleRef<'a>
    where
        Self: 'a;

    fn get_oof_item_style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        self.style(node)
    }

    fn clear_hoisted_children(&mut self, node: taffy::NodeId) {
        let owner = octara_id(node);
        for child in self.kernel.hoisted_oof.remove(owner).into_iter().flatten() {
            if self.kernel.hoisted_by.get(child) == Some(&owner) {
                self.kernel.hoisted_by.remove(child);
                self.kernel.stamp(child);
            }
        }
    }

    fn add_hoisted_children(&mut self, node: taffy::NodeId, hoisted: &[taffy::NodeId]) {
        if hoisted.is_empty() {
            return;
        }
        let owner = octara_id(node);
        for child in hoisted.iter().copied().map(octara_id) {
            self.kernel.hoisted_oof.entry(owner).expect("live layout node").or_default().push(child);
            if self.kernel.hoisted_by.insert(child, owner) != Some(owner) {
                self.kernel.stamp(child);
            }
        }
    }

    fn get_detailed_layout_info(&self, node: taffy::NodeId) -> &DetailedLayoutInfo<String> {
        self.kernel.grid_info.get(octara_id(node)).unwrap_or(&DetailedLayoutInfo::None)
    }
}

impl<T: LayoutText> LayoutFlexboxContainer for Compute<'_, T> {
    type FlexboxContainerStyle<'a>
        = OctaraStyleRef<'a>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = OctaraStyleRef<'a>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        self.style(node)
    }

    fn get_flexbox_child_style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        self.style(node)
    }
}

impl<T: LayoutText> LayoutGridContainer for Compute<'_, T> {
    type GridContainerStyle<'a>
        = OctaraStyleRef<'a>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = OctaraStyleRef<'a>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        self.style(node)
    }

    fn get_grid_child_style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        self.style(node)
    }

    fn set_detailed_grid_info(&mut self, node: taffy::NodeId, info: DetailedGridInfo<String>) {
        let node = octara_id(node);
        if self.suppressed_children != Some(node) {
            self.kernel.grid_info.insert(node, DetailedLayoutInfo::Grid(Box::new(info)));
        }
    }
}
