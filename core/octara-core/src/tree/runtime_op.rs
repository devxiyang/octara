//! Writes to transient state. Hosts and the interaction arbiter produce these operations.

use crate::model::geometry::{Placed, Vec2};
use crate::model::image::{ImageState, MediaAsset};
use crate::model::scroll::{ActiveScrollTrack, ScrollAnchorPolicy, ScrollState};
use crate::model::style::{State, StyleCondition};
use crate::model::theme::{Breakpoint, ResponsiveBreakpoint, Theme};
use crate::tree::editor::EditorRuntimeUpdate;
use crate::tree::selection::DocSelection;
use crate::tree::tables::ScrollSlot;
use crate::tree::{DirtyBitmap, ExitTicket, GeometryDemand, NodeId, StyleInvalidation, Tree, TreeDelta, sensitivity};
use smallvec::SmallVec;

/// A two-dimensional scroll request, its resolution, or a motion sample.
#[derive(Clone, Copy, Debug)]
pub enum ScrollUpdate {
    /// Request a logical target for the host to resolve against current geometry.
    Request { target: Vec2 },
    /// Reconcile the logical offset and acknowledge any pending request.
    Resolve { offset: Vec2, clamped: bool },
    /// Sample visual motion while leaving the pending request and clamp result intact.
    Motion { state: ScrollState, track: Option<ActiveScrollTrack> },
}

#[derive(Debug)]
pub enum RuntimeOp {
    SetState {
        node: NodeId,
        state: State,
        on: bool,
    },
    SetFocus {
        node: Option<NodeId>,
        visible: bool,
    },
    UpdateScroll {
        node: NodeId,
        update: ScrollUpdate,
    },
    ReleaseFollowTail {
        node: NodeId,
    },
    ResumeFollowTail {
        node: NodeId,
    },
    SetPlacement {
        node: NodeId,
        placed: Option<Placed>,
    },
    EditorApply {
        node: NodeId,
        update: EditorRuntimeUpdate,
    },
    SearchMarks {
        region: NodeId,
        marks: Vec<super::search::SearchMark>,
    },
    SetDocSelection {
        region: NodeId,
        selection: Option<DocSelection>,
    },
    SetMedia {
        node: NodeId,
        state: ImageState,
        asset: Option<MediaAsset>,
    },
    SetInlineMedia {
        node: NodeId,
        index: usize,
        state: ImageState,
        asset: Option<MediaAsset>,
    },
    SetNativeFrame {
        node: NodeId,
        frame: Option<crate::model::image::ExternalTextureHandle>,
    },
    SetNativeLive {
        node: NodeId,
        live: bool,
    },
    SetViewportContext {
        breakpoint: Breakpoint,
        width: f32,
        touch: bool,
    },
    SetInputMode {
        touch: bool,
    },
    SetWindowActive(bool),
    SetViewportScale(f32),
    ThemeChanged(Box<Theme>),
    #[cfg(debug_assertions)]
    LayoutProbe {
        node: NodeId,
        probe: Option<crate::tree::LayoutProbe>,
    },
    #[cfg(debug_assertions)]
    ShaderProbe {
        node: NodeId,
        program: crate::model::paint::PaintProgram,
    },
    FinishExit(ExitTicket),
}

impl Tree {
    pub fn apply_runtime(&mut self, op: RuntimeOp) -> TreeDelta {
        if matches!(op, RuntimeOp::SetInputMode { touch } if self.input_touch == touch)
            || matches!(op, RuntimeOp::SetWindowActive(active) if self.appears_active == active)
        {
            return TreeDelta::default();
        }
        let mut delta = TreeDelta::default();
        let mut disabled_changed = false;
        let selections = matches!(
            op,
            RuntimeOp::SetState { .. }
                | RuntimeOp::SetFocus { .. }
                | RuntimeOp::SetViewportContext { .. }
                | RuntimeOp::SetViewportScale(_)
                | RuntimeOp::SetInputMode { .. }
                | RuntimeOp::SetWindowActive(_)
                | RuntimeOp::ThemeChanged(_)
        )
        .then(|| self.selection_projections().collect());
        match op {
            RuntimeOp::SetState { node, state, on } => {
                if self.is_live(node) {
                    let flags = &mut self.nodes[node].state;
                    let previous = *flags;
                    flags.set(state - State::TREE_DERIVED, on);
                    if previous != *flags {
                        let changed = previous ^ *flags;
                        let conditions = if changed.contains(State::HOVER) {
                            self.style(node).and_then(|style| style.authored.group).map_or(0, sensitivity::group)
                        } else {
                            0
                        };
                        disabled_changed = changed.contains(State::DISABLED);
                        if changed.intersects(State::DISABLED | State::BUSY) {
                            self.logical_semantics_changed(node, &mut delta);
                        } else {
                            self.semantics_changed(node, &mut delta);
                        }
                        self.resolve_subtree(
                            node,
                            StyleInvalidation { conditions, local_state: sensitivity::state(changed), ..StyleInvalidation::default() },
                            &mut delta,
                        );
                        self.reconcile_focus(&mut delta);
                    }
                }
            }
            RuntimeOp::SetFocus { node, visible } => {
                if self.can_set_focus(node) {
                    self.change_focus(node, visible, &mut delta);
                    self.reconcile_group_stops(&mut delta);
                    let mut restore = std::mem::take(&mut self.focus_restore);
                    restore.remember(self, self.focus);
                    self.focus_restore = restore;
                }
            }
            RuntimeOp::UpdateScroll { node, update } => {
                if self.is_live(node)
                    && let Some(slot) = self.tables.scrolls.get_mut(node)
                {
                    let next = match update {
                        ScrollUpdate::Request { target } if finite(target) => {
                            self.scroll_seq = self.scroll_seq.checked_add(1).expect("scroll request sequence exhausted");
                            delta.geometry_demands.insert(GeometryDemand::Scrollport(node));
                            ScrollSlot { requested: Some((self.scroll_seq, target)), ..*slot }
                        }
                        ScrollUpdate::Resolve { offset, clamped } if finite(offset) => {
                            ScrollSlot { offset, clamped, requested: None, ..*slot }
                        }
                        ScrollUpdate::Motion { state: ScrollState { offset, overscroll, velocity, activity }, track }
                            if finite(offset) && finite(overscroll) && finite(velocity) =>
                        {
                            ScrollSlot { offset, overscroll, velocity, activity, track, ..*slot }
                        }
                        _ => return delta,
                    };
                    if *slot != next {
                        *slot = next;
                        delta.scroll_dirty.insert(node);
                    }
                }
            }
            RuntimeOp::ReleaseFollowTail { node } => {
                if let Some(slot) = self.tables.scrolls.get_mut(node)
                    && slot.follow_tail_active
                {
                    slot.follow_tail_active = false;
                    delta.scroll_dirty.insert(node);
                }
            }
            RuntimeOp::ResumeFollowTail { node } => {
                if let Some(slot) = self.tables.scrolls.get_mut(node)
                    && matches!(slot.policy.anchor, ScrollAnchorPolicy::FollowTail { .. })
                    && !slot.follow_tail_active
                {
                    slot.follow_tail_active = true;
                    delta.scroll_dirty.insert(node);
                }
            }
            RuntimeOp::SetPlacement { node, placed } => {
                if self.is_live(node)
                    && let Some(overlay) = self.tables.overlays.get_mut(node)
                    && overlay.placed != placed
                {
                    overlay.placed = placed;
                    delta.overlay_dirty.insert(node);
                    self.layout_changed(node, &mut delta);
                }
            }
            RuntimeOp::EditorApply { node, update } => {
                if self.focus == Some(node)
                    && self.is_focusable(node)
                    && let Some(editor) = self.tables.editors.get_mut(node)
                    && editor.apply_update(self.id, node, update)
                {
                    self.editor_changed(node, &mut delta);
                }
            }
            RuntimeOp::SearchMarks { region, marks } => self.update_search_marks(region, marks, &mut delta),
            RuntimeOp::SetDocSelection { region, selection } => {
                if let Some(selection) = selection
                    && !self.valid_doc_selection(region, selection)
                {
                    return delta;
                }
                if self.doc_selection(region) != selection {
                    self.semantics_changed(region, &mut delta);
                    let previous = self.doc_selections.remove(region);
                    if let Some(selection) = selection {
                        self.doc_selections.insert(region, selection);
                    }
                    let dirty: DirtyBitmap = previous
                        .into_iter()
                        .chain(selection)
                        .flat_map(|range| self.selected_text_ranges(region, range).into_iter().flatten())
                        .map(|(node, _)| node)
                        .collect();
                    for node in dirty.iter() {
                        self.paint_changed(node, &mut delta);
                    }
                }
            }
            RuntimeOp::SetMedia { node, state, asset } => {
                if self.is_live(node)
                    && let Some(slot) = self.tables.media_sources.get_mut(node)
                    && slot.set(state, asset)
                {
                    self.content_changed(node, &mut delta);
                }
            }
            RuntimeOp::SetInlineMedia { node, index, state, asset } => {
                if self.is_live(node)
                    && let Some(slot) = self.tables.inline_media.get_mut(node).and_then(|slots| slots.get_mut(&index))
                {
                    let paint_changed = slot.asset != asset;
                    slot.set(state, asset);
                    if paint_changed {
                        self.paint_changed(node, &mut delta);
                    }
                }
            }
            RuntimeOp::SetNativeFrame { node, frame } => {
                if self.is_live(node)
                    && let Some(provider) = self.tables.natives.get_mut(node)
                    && provider.slot == crate::model::native::NativeSlot::Media
                    && provider.frame != frame
                {
                    provider.frame = frame;
                    delta.paint_dirty.insert(node);
                }
            }
            RuntimeOp::SetNativeLive { node, live } => {
                if self.is_live(node)
                    && let Some(native) = self.tables.natives.get_mut(node)
                    && native.props.is_some()
                    && native.live != live
                {
                    native.live = live;
                    self.paint_changed(node, &mut delta);
                    self.semantics_changed(node, &mut delta);
                }
            }
            RuntimeOp::SetViewportContext { breakpoint, width, touch } => {
                let responsive = ResponsiveBreakpoint::at_width(width);
                let old = (self.breakpoint, self.responsive_breakpoint, self.touch_input());
                (self.breakpoint, self.responsive_breakpoint, self.touch) = (breakpoint, responsive, touch);
                let conditions = sensitivity::viewport(old, (breakpoint, responsive, self.touch_input()));
                if conditions != 0 {
                    self.resolve_subtree(self.root, StyleInvalidation { conditions, ..StyleInvalidation::default() }, &mut delta);
                    self.reconcile_focus(&mut delta);
                }
            }
            RuntimeOp::SetInputMode { touch } => {
                self.input_touch = touch;
                self.resolve_subtree(
                    self.root,
                    StyleInvalidation { conditions: sensitivity::TOUCH, ..StyleInvalidation::default() },
                    &mut delta,
                );
                self.reconcile_focus(&mut delta);
            }
            RuntimeOp::SetWindowActive(active) => {
                self.appears_active = active;
                self.resolve_subtree(
                    self.root,
                    StyleInvalidation { conditions: sensitivity::WINDOW_ACTIVE, ..StyleInvalidation::default() },
                    &mut delta,
                );
                self.reconcile_focus(&mut delta);
            }
            RuntimeOp::SetViewportScale(scale) => {
                let scale = crate::model::style::hairline_scale(scale);
                if self.viewport_scale != scale {
                    self.viewport_scale = scale;
                    let conditions = sensitivity::HAIRLINE;
                    self.resolve_subtree(self.root, StyleInvalidation { conditions, ..StyleInvalidation::default() }, &mut delta);
                }
            }
            RuntimeOp::ThemeChanged(theme) => {
                let changed = sensitivity::theme(&self.theme, &theme);
                if changed != 0 {
                    self.theme = *theme;
                    self.root_theme_revision = self.next_theme_revision();
                    self.update_initial_style();
                    self.resolve_subtree(self.root, StyleInvalidation { theme: changed, ..StyleInvalidation::default() }, &mut delta);
                    self.paint_changed(self.root, &mut delta);
                    self.reconcile_focus(&mut delta);
                }
            }
            #[cfg(debug_assertions)]
            RuntimeOp::LayoutProbe { node, probe } => self.apply_layout_probe(node, probe, &mut delta),
            #[cfg(debug_assertions)]
            RuntimeOp::ShaderProbe { node, program } => self.apply_shader_probe(node, program, &mut delta),
            RuntimeOp::FinishExit(ticket) => {
                self.logical_ancestry.begin_edit();
                self.finish_exit(ticket, &mut delta);
                self.logical_ancestry.finish_edit(!delta.retired.is_empty());
            }
        }
        if let Some(selections) = selections {
            self.revalidate_selection(selections, &mut delta);
        }
        if disabled_changed || !delta.layout_dirty.is_empty() || !delta.overlay_dirty.is_empty() {
            self.logical_ancestry.interaction_changed();
        }
        self.rebuild_child_orders(&mut delta);
        delta
    }

    pub(crate) fn change_focus(&mut self, next: Option<NodeId>, visible: bool, delta: &mut TreeDelta) {
        let previous = self.focus;
        if previous == next && (next.is_none() || self.focus_visible() == visible) {
            return;
        }
        let common = previous.zip(next).and_then(|(before, after)| self.logical_common_ancestor(before, after));
        self.focus = next;
        if previous != next {
            for node in previous.into_iter().chain(next) {
                if let Some(editor) = self.tables.editors.get_mut(node) {
                    editor.reset_session();
                    self.editor_changed(node, delta);
                }
            }
        }
        let mut styles = DirtyBitmap::default();
        let mut cursor = next;
        while let Some(node) = cursor {
            self.set_focus_state(node, self.focus_path_state(node, visible), &mut styles, delta);
            if Some(node) == common {
                break;
            }
            cursor = self.logical_parent(node);
        }
        let mut cursor = previous;
        while let Some(node) = cursor.filter(|&node| Some(node) != common) {
            self.set_focus_state(node, State::empty(), &mut styles, delta);
            cursor = self.logical_parent(node);
        }
        self.resolve_focus_styles(styles, delta);
    }

    pub(crate) fn focus_visible(&self) -> bool {
        self.focus.and_then(|node| self.node(node)).is_some_and(|core| core.state.contains(State::FOCUS_VISIBLE))
    }

    pub(crate) fn focus_ancestors(&self) -> SmallVec<[NodeId; 8]> {
        std::iter::successors(self.focus, |&node| self.logical_parent(node)).collect()
    }

    pub(crate) fn reconcile_focus_states(
        &mut self,
        previous: SmallVec<[NodeId; 8]>,
        visible: bool,
        style_roots: &mut DirtyBitmap,
        delta: &mut TreeDelta,
    ) {
        let mut previous: DirtyBitmap = previous.into_iter().collect();
        let mut current = self.focus.filter(|&node| self.nodes.contains_key(node));
        while let Some(node) = current {
            previous.remove(node);
            self.set_focus_state(node, self.focus_path_state(node, visible), style_roots, delta);
            current = self.logical_parent(node);
        }
        for node in previous.iter() {
            self.set_focus_state(node, State::empty(), style_roots, delta);
        }
    }

    fn focus_path_state(&self, node: NodeId, visible: bool) -> State {
        let focused = Some(node) == self.focus;
        let mut state = State::FOCUS_WITHIN;
        state.set(State::FOCUSED, focused);
        state.set(State::FOCUS_VISIBLE, focused && visible);
        state
    }

    fn set_focus_state(&mut self, node: NodeId, state: State, style_roots: &mut DirtyBitmap, delta: &mut TreeDelta) {
        let Some(core) = self.nodes.get_mut(node) else { return };
        let changed = (core.state & State::TREE_DERIVED) ^ state;
        if changed.is_empty() {
            return;
        }
        core.state = (core.state - State::TREE_DERIVED) | state;
        self.semantics_changed(node, delta);
        if self.style(node).is_some_and(|style| {
            style.authored.overrides.iter().any(|(when, _)| matches!(when, StyleCondition::State(state) if changed.intersects(*state)))
        }) {
            style_roots.insert(node);
        }
    }
}

fn finite(vector: Vec2) -> bool {
    vector.x.is_finite() && vector.y.is_finite()
}
