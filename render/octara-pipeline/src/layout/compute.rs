//! Direct traversal and stateless layout algorithms over the physical ECS tree.

mod bridge;

use super::anchor::{Fit, isolated_anchor};
use super::kernel::{LayoutFlags, LayoutKernel};
use super::slots::{virtual_axes, virtual_parent};
use super::style::{OctaraStyleRef, StyleOverride};
use super::text::LayoutText;
use super::work::SubtreeInput;
use octara_model::geometry::{Edges, Rect, Size, VirtualExtent};
use octara_model::identity::EntityMap;
use octara_model::scroll::ScrollAxes;
use octara_model::style::{Contain, Display, FlexDirection, LayoutLength, LayoutStyle, Overflow, Position};
use octara_tree::{NodeFlags, NodeId, NodeKind, Tree};
use smallvec::SmallVec;
use taffy::{AvailableSpace, CoreStyle, LayoutContainingBlock, LayoutPartialTree, MaybeResolve, ResolveOrZero};

#[derive(Clone)]
pub(super) struct BoundaryState {
    pub(super) input: taffy::LayoutInput,
    pub(super) output: taffy::LayoutOutput,
}

#[derive(Clone, Copy)]
struct SizingProbe {
    input: taffy::LayoutInput,
    size: taffy::Size<f32>,
}

impl SizingProbe {
    fn matches(self, size: taffy::Size<f32>) -> bool {
        match self.input.axis {
            taffy::RequestedAxis::Horizontal => self.size.width == size.width,
            taffy::RequestedAxis::Vertical => self.size.height == size.height,
            taffy::RequestedAxis::Both => self.size == size,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct BoundaryProbes {
    entries: SmallVec<[SizingProbe; 4]>,
    incomplete: bool,
}

impl BoundaryProbes {
    fn record(&mut self, input: taffy::LayoutInput, size: taffy::Size<f32>) {
        if self.incomplete {
            return;
        }
        if let Some(probe) = self.entries.iter_mut().find(|probe| probe.input == input) {
            probe.size = size;
        } else if self.entries.len() < self.entries.inline_size() {
            self.entries.push(SizingProbe { input, size });
        } else {
            // A boundary without a complete record of its parent-facing probes
            // must defer to the enclosing layout.
            self.incomplete = true;
        }
    }
}

pub(super) struct Compute<'a, T> {
    pub(super) kernel: &'a mut LayoutKernel,
    tree: &'a Tree,
    text: &'a mut T,
    rechecking: Option<NodeId>,
    suppressed_children: Option<NodeId>,
    eager_root: Option<NodeId>,
}

impl<'a, T: LayoutText> Compute<'a, T> {
    pub(super) fn new(kernel: &'a mut LayoutKernel, tree: &'a Tree, text: &'a mut T) -> Self {
        Self { kernel, tree, text, rechecking: None, suppressed_children: None, eager_root: None }
    }

    pub(super) fn root(&mut self, node: NodeId, extent: Size) {
        self.eager_root = Some(node);
        self.kernel.work.computes += 1;
        taffy::compute_root_layout(
            self,
            native_id(node),
            taffy::Size { width: AvailableSpace::Definite(extent.width), height: AvailableSpace::Definite(extent.height) },
        );
    }

    pub(super) fn boundary(&mut self, node: NodeId, input: taffy::LayoutInput) -> (taffy::LayoutOutput, bool) {
        self.eager_root = Some(node);
        self.kernel.work.computes += 1;
        let id = native_id(node);
        let mut probes_changed = false;
        if let Some(probes) = self.kernel.boundary_probes.get(node) {
            let entries = probes.entries.clone();
            // A definite CSS used size can still originate in an intrinsic probe,
            // such as the auto flex basis of an item in a definite container.
            self.rechecking = Some(node);
            probes_changed = entries.into_iter().any(|probe| !probe.matches(self.compute_child_layout(id, probe.input).size));
            self.rechecking = None;
        }
        let output = self.compute_child_layout(id, input);
        let mut layout = self.kernel.layouts[node];
        layout.size = output.size;
        layout.scrollable_overflow_rect = output.scrollable_overflow_rect;
        self.set_unrounded_layout(id, &layout);
        (output, probes_changed)
    }

    pub(super) fn independent(&mut self, node: NodeId, input: SubtreeInput) {
        match input {
            SubtreeInput::Slot(constraints) => self.root(node, constraints.client_size),
            SubtreeInput::Boundary(input) => {
                self.boundary(node, input);
            }
        }
    }

    fn authored_children(&self, node: NodeId) -> &[NodeId] {
        if self.suppressed_children == Some(node) || self.tree.text(node).is_some() {
            &[]
        } else if let Some(port) = self.kernel.virtual_ports.get(node) {
            &port.flow_children
        } else {
            self.tree.children(node)
        }
    }

    fn style(&self, node: taffy::NodeId) -> OctaraStyleRef<'_> {
        effective_style(self.tree, octara_id(node), &self.kernel.fits, self.kernel.window)
    }

    fn measure(&mut self, node: NodeId, known: taffy::Size<Option<f32>>, available: taffy::Size<AvailableSpace>) -> taffy::Size<f32> {
        let width = known.width.or(match available.width {
            AvailableSpace::Definite(width) => Some(width),
            AvailableSpace::MinContent => Some(0.0),
            AvailableSpace::MaxContent => None,
        });
        let tree = self.tree;
        let size = if let Some(size) = self.text.measure(tree, node, known.width, width) {
            size
        } else if let Some(&size) = self.kernel.native_sizes.get(node) {
            size
        } else if tree.icon(node).is_some() {
            let size = tree.text_style(node).font_size;
            Size::new(size, size)
        } else if let Some((width, height)) = tree
            .image(node)
            .map(|slot| slot.image.size())
            .or_else(|| tree.media_source(node).map(|slot| slot.natural_size().unwrap_or((300, 150))))
        {
            let ratio = width as f32 / (height as f32).max(1.0);
            match (known.width, known.height) {
                (Some(w), None) => Size::new(w, w / ratio.max(f32::EPSILON)),
                (None, Some(h)) => Size::new(h * ratio, h),
                _ => Size::new(width as f32, height as f32),
            }
        } else {
            Size::new(300.0, 150.0)
        };
        taffy::Size { width: known.width.unwrap_or(size.width), height: known.height.unwrap_or(size.height) }
    }

    fn compute_visible(
        &mut self,
        id: taffy::NodeId,
        input: taffy::LayoutInput,
        display: Display,
        has_children: bool,
        measured: bool,
    ) -> taffy::LayoutOutput {
        let node = octara_id(id);
        let style = effective_style(self.tree, node, &self.kernel.fits, self.kernel.window);
        let contain = self.tree.layout_style_ref(node).contain;
        let mut inner_input = input;
        if contain.contains(Contain::SIZE) && (has_children || measured) {
            // CSS size containment sizes the box as if it were empty. A grid's explicit
            // tracks and gaps still contribute, then its real descendants are laid out.
            let empty = self.size_contained(id, input, display, has_children);
            if !has_children || input.run_mode == taffy::RunMode::ComputeSize {
                return empty;
            }
            inner_input.known_dimensions = empty.size.map(Some);
            let style = self.style(id);
            let authored_size = if input.sizing_mode == taffy::SizingMode::InherentSize {
                style.size().maybe_resolve(input.parent_size, |_, _| 0.0)
            } else {
                taffy::Size::NONE
            };
            inner_input.known_dimensions_are_definite = taffy::Size {
                width: input.known_dimensions.width.map_or(authored_size.width.is_some(), |_| input.known_dimensions_are_definite.width),
                height: input
                    .known_dimensions
                    .height
                    .map_or(authored_size.height.is_some(), |_| input.known_dimensions_are_definite.height),
            };
        }

        if let Some(extent) = self.tree.virtual_extent(node) {
            let [width, height] = virtual_auto_axes(self.tree, node);
            if width || height {
                let preferred = measure_virtual_extent(input, &style, extent, [width, height]);
                if !has_children && display != Display::Grid {
                    return preferred;
                }
                if width && input.known_dimensions.width.is_none() {
                    inner_input.known_dimensions.width = Some(preferred.size.width);
                    inner_input.known_dimensions_are_definite.width = false;
                }
                if height && input.known_dimensions.height.is_none() {
                    inner_input.known_dimensions.height = Some(preferred.size.height);
                    inner_input.known_dimensions_are_definite.height = false;
                }
            }
        }

        let mut output = match (display, has_children) {
            (Display::Flex, true) => taffy::compute_flexbox_layout(self, id, inner_input),
            (Display::Grid, _) if has_children || !measured => taffy::compute_grid_layout(self, id, inner_input),
            (_, false) if measured => {
                // Borrow the authored style and copy only the scalar overrides so measurement
                // can mutate the text engine independently of the layout tree.
                let style = OctaraStyleRef::new(
                    self.tree.layout_style_ref(node),
                    overrides(self.tree, node, &self.kernel.fits, self.kernel.window),
                );
                taffy::compute_leaf_layout(inner_input, &style, |_, _| 0.0, |known, available| self.measure(node, known, available))
            }
            (_, false) => empty_leaf(inner_input, &style),
            _ => unreachable!("hidden nodes dispatch before visible layout"),
        };
        if input.run_mode == taffy::RunMode::PerformLayout {
            if output.oof_candidates.is_empty() {
                self.clear_hoisted_children(id);
            } else {
                taffy::compute_oof_layout(self, id, &mut output);
            }
        }
        output
    }

    fn size_contained(
        &mut self,
        id: taffy::NodeId,
        mut input: taffy::LayoutInput,
        display: Display,
        has_children: bool,
    ) -> taffy::LayoutOutput {
        if display != Display::Grid || !has_children {
            return empty_leaf(input, &self.style(id));
        }
        if input.run_mode == taffy::RunMode::PerformLayout {
            input.run_mode = taffy::RunMode::ComputeSize;
            input.axis = taffy::RequestedAxis::Both;
        }
        let suppressed = self.suppressed_children.replace(octara_id(id));
        let output = taffy::compute_grid_layout(self, id, input);
        self.suppressed_children = suppressed;
        output
    }

    fn contained_outer_layout(
        &mut self,
        id: taffy::NodeId,
        mut input: taffy::LayoutInput,
        display: Display,
        size_contained: bool,
    ) -> taffy::LayoutOutput {
        if size_contained {
            input.known_dimensions = self.size_contained(id, input, display, true).size.map(Some);
        }
        let suppressed = self.suppressed_children.replace(octara_id(id));
        let output = match display {
            Display::Flex => taffy::compute_flexbox_layout(self, id, input),
            Display::Grid => taffy::compute_grid_layout(self, id, input),
            Display::None => unreachable!("hidden layout is dispatched first"),
        };
        self.suppressed_children = suppressed;
        output
    }

    fn record_size_probe(&mut self, node: NodeId, input: taffy::LayoutInput, size: taffy::Size<f32>) {
        if input.known_dimensions.width.is_some() && input.known_dimensions.height.is_some() {
            return;
        }
        let authored = self.tree.layout_style_ref(node);
        if authored.contain.contains(Contain::SIZE)
            || authored.overflow_x == Overflow::Visible
            || authored.overflow_y == Overflow::Visible
            || self.is_inflexible_min_probe(node, input, authored)
        {
            return;
        }
        self.kernel.boundary_probes.entry(node).expect("live layout node").or_default().record(input, size);
    }

    fn is_inflexible_min_probe(&self, node: NodeId, input: taffy::LayoutInput, authored: &LayoutStyle) -> bool {
        if input.sizing_mode != taffy::SizingMode::ContentSize
            || authored.flex_basis.is_some()
            || authored.flex_grow != 0.0
            || authored.flex_shrink != 0.0
            || matches!(authored.position, Position::Absolute | Position::Fixed)
            || self.tree.overlay(node).is_some_and(|slot| slot.target.is_some())
        {
            return false;
        }
        let Some(parent) = self.tree.physical_parent(node) else { return false };
        let parent_style = self.tree.layout_style_ref(parent);
        if parent_style.display != Display::Flex {
            return false;
        }
        let direction = if parent == self.tree.root() || parent == self.tree.overlay_root() {
            FlexDirection::Column
        } else {
            parent_style.flex_direction
        };
        let (axis, size, space) = match direction {
            FlexDirection::Row | FlexDirection::RowReverse => {
                (taffy::RequestedAxis::Horizontal, authored.size.width, input.available_space.width)
            }
            FlexDirection::Column | FlexDirection::ColumnReverse => {
                (taffy::RequestedAxis::Vertical, authored.size.height, input.available_space.height)
            }
        };
        // Flexbox caps this automatic minimum at the explicitly authored main
        // size. The inflexible item already uses that size as its flex basis.
        input.axis == axis && matches!(size, Some(LayoutLength::Px(_))) && space == AvailableSpace::MinContent
    }

    fn record_layout(&mut self, node: NodeId, input: taffy::LayoutInput, output: &taffy::LayoutOutput) {
        let authored = self.tree.layout_style_ref(node);
        let escaping = !output.oof_candidates.is_empty();
        let definite = input.known_dimensions.width.is_some()
            && input.known_dimensions.height.is_some()
            && input.known_dimensions_are_definite.width
            && input.known_dimensions_are_definite.height;
        let authored_definite =
            [authored.size.width, authored.size.height].into_iter().all(|size| matches!(size, Some(LayoutLength::Px(_))));
        let overflow = self.style(native_id(node)).overflow();
        let independent = node == self.tree.root() || isolated_anchor(self.tree, node) || virtual_parent(self.tree, node).is_some();
        let explicit = independent || authored.contain.contains(Contain::LAYOUT | Contain::SIZE);
        let implicit = !escaping
            && self.kernel.boundary_probes.get(node).is_none_or(|probes| !probes.incomplete)
            && (definite || authored_definite)
            && overflow.x != taffy::Overflow::Visible
            && overflow.y != taffy::Overflow::Visible;
        self.kernel.pending_boundaries.remove(&node);
        self.kernel.clear_deferred_resize(node);
        let flags = &mut self.kernel.meta[node].flags;
        flags.remove(LayoutFlags::DIRTY | LayoutFlags::SUBTREE_DIRTY);
        flags.set(LayoutFlags::HAS_ESCAPING_OOF, escaping);
        flags.set(LayoutFlags::BOUNDARY_EXPLICIT, explicit);
        flags.set(LayoutFlags::BOUNDARY_IMPLICIT, implicit && !explicit);
        if (explicit || implicit) && !independent {
            let state = BoundaryState { input, output: output.clone() };
            if let Some(current) = self.kernel.boundary_states.get_mut(node) {
                **current = state;
            } else {
                self.kernel.boundary_states.insert(node, Box::new(state));
            }
        } else {
            self.kernel.boundary_states.remove(node);
        }
    }
}

pub(super) fn is_measure_leaf(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Text | NodeKind::TextInput | NodeKind::Icon | NodeKind::Image | NodeKind::Media | NodeKind::Native)
}

fn empty_leaf(input: taffy::LayoutInput, style: &OctaraStyleRef<'_>) -> taffy::LayoutOutput {
    taffy::compute_leaf_layout(input, style, |_, _| 0.0, |known, _| known.map(|dimension| dimension.unwrap_or(0.0)))
}

pub(super) fn virtual_auto_axes(tree: &Tree, node: NodeId) -> [bool; 2] {
    let style = tree.layout_style_ref(node);
    if style.contain.contains(Contain::SIZE) || node == tree.root() || node == tree.overlay_root() {
        return [false; 2];
    }
    let axes = virtual_axes(tree, node);
    [
        axes.allows_x() && style.overflow_x.scrolls() && style.size.width.is_none(),
        axes.allows_y() && style.overflow_y.scrolls() && style.size.height.is_none(),
    ]
}

fn measure_virtual_extent(
    input: taffy::LayoutInput,
    style: &OctaraStyleRef<'_>,
    extent: VirtualExtent,
    [width, height]: [bool; 2],
) -> taffy::LayoutOutput {
    let padding = style.padding().resolve_or_zero(input.parent_size.width, |_, _| 0.0);
    let measure = |auto: bool, extent: f32, padding: f32, available| {
        if !auto {
            return 0.0;
        }
        // VirtualExtent starts at the scroll origin. Taffy expects a size
        // inside the padding box in its intrinsic measure callback.
        let size = (extent - padding).max(0.0);
        match available {
            AvailableSpace::Definite(available) => size.min(available.max(0.0)),
            AvailableSpace::MaxContent => size,
            AvailableSpace::MinContent => 0.0,
        }
    };
    taffy::compute_leaf_layout(
        input,
        style,
        |_, _| 0.0,
        |_, available| taffy::Size {
            width: measure(width, extent.content_size.width, padding.horizontal_axis_sum(), available.width),
            height: measure(height, extent.content_size.height, padding.vertical_axis_sum(), available.height),
        },
    )
}

type ChildIndices = SmallVec<[usize; 2]>;

pub(super) fn excluded_children(tree: &Tree, parent: NodeId) -> Option<ChildIndices> {
    if tree.text(parent).is_some() {
        return None;
    }
    let excluded: ChildIndices = tree
        .children(parent)
        .iter()
        .enumerate()
        .filter_map(|(index, &child)| (!participates_in_layout(tree, child)).then_some(index))
        .collect();
    (!excluded.is_empty()).then_some(excluded)
}

pub(super) fn participates_in_layout(tree: &Tree, node: NodeId) -> bool {
    // A parked root is detached, but its child lists still describe the flow
    // layout it will use after reattachment.
    tree.node(node)
        .is_some_and(|core| core.flags.intersects(NodeFlags::ATTACHED | NodeFlags::PARKED) && !core.flags.contains(NodeFlags::EXITING))
        && tree.link(node).is_none()
        && !isolated_anchor(tree, node)
}

fn native_id(node: NodeId) -> taffy::NodeId {
    u64::from(node.bits()).into()
}

fn octara_id(node: taffy::NodeId) -> NodeId {
    NodeId::from_bits(u64::from(node) as u32)
}

pub(super) fn effective_style<'a>(tree: &'a Tree, node: NodeId, fits: &EntityMap<Fit>, window: Rect) -> OctaraStyleRef<'a> {
    OctaraStyleRef::new(tree.layout_style_ref(node), overrides(tree, node, fits, window))
}

fn overrides(tree: &Tree, node: NodeId, fits: &EntityMap<Fit>, window: Rect) -> StyleOverride {
    let style = tree.layout_style_ref(node);
    let mut adjusted = StyleOverride::for_style(style);
    let full = Some(LayoutLength::Pct(1.0));
    if node == tree.root() || node == tree.overlay_root() {
        adjusted.size = Size::new(full, full);
        adjusted.flex_direction = FlexDirection::Column;
    }
    if node == tree.overlay_root() || tree.overlay(node).is_some_and(|overlay| overlay.target.is_some()) {
        let zero = Some(LayoutLength::Px(0.0));
        adjusted.position = Some(Position::Absolute);
        adjusted.inset = Edges { left: zero, top: zero, ..Edges::default() };
    }
    if let Some(parent) = virtual_parent(tree, node) {
        adjusted.contain.insert(Contain::LAYOUT | Contain::PAINT);
        adjusted.position = Some(Position::Static);
        adjusted.virtual_slot = true;
        match virtual_axes(tree, parent) {
            ScrollAxes::X if adjusted.size.height.is_none() => adjusted.size.height = full,
            ScrollAxes::Y if adjusted.size.width.is_none() => adjusted.size.width = full,
            _ => {}
        }
    }
    if let Some(&fit) = fits.get(node) {
        if let Some(width) = fit.width {
            limit_axis(width, window.w, &mut adjusted.min_size.width, &mut adjusted.max_size.width);
            adjusted.overflow[0] = Overflow::Scroll;
        }
        if let Some(height) = fit.height {
            limit_axis(height, window.h, &mut adjusted.min_size.height, &mut adjusted.max_size.height);
            adjusted.overflow[1] = Overflow::Scroll;
        }
    }
    adjusted
}

fn limit_axis(limit: f32, available: f32, min: &mut Option<LayoutLength>, max: &mut Option<LayoutLength>) {
    let resolve = |length| match length {
        LayoutLength::Px(px) => px,
        LayoutLength::Pct(fraction) => fraction * available,
    };
    if min.is_some_and(|min| resolve(min) > limit) {
        *min = Some(LayoutLength::Px(limit));
    }
    if max.is_none_or(|max| resolve(max) > limit) {
        *max = Some(LayoutLength::Px(limit));
    }
}
