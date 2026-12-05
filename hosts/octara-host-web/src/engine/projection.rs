//! Apply authored deltas to browser nodes before sampling their layout.

use super::{DomEngine, EntryState, VirtualExtentDom, exit::ExitPlan, subtrees};
use crate::{css, dom, rich};
use octara::runtime::engine::ProjectFeedback;
use octara::tree::{DirtyBitmap, NodeFlags, NodeId, NodeKind, RetiredNode, Tree, TreeDelta};
use octara_core::model::geometry::WindowViewport;
use octara_core::model::input::{CursorStyle, HostReply};
use octara_core::model::paint::Image;
use octara_core::model::semantic::SemanticRole;
use octara_core::model::style::{Display, State, UserSelect};
use rustc_hash::{FxHashMap, FxHashSet};
use std::fmt::Write;
use std::sync::Arc;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::HtmlElement;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Affordance {
    activatable: bool,
    cursor: Option<CursorStyle>,
    disabled: bool,
    hidden: bool,
    role: Option<SemanticRole>,
    select: Option<UserSelect>,
}

impl DomEngine {
    pub(super) fn virtual_slot_changes(&self, tree: &Tree, delta: &TreeDelta) -> DirtyBitmap {
        let mut slots = delta.virtual_origins.clone();
        for parent in delta.virtual_extents.iter().chain(delta.layout_dirty.iter().filter(|node| !delta.virtual_extents.contains(node))) {
            let axes = tree.virtual_extent(parent).map(|_| css::scroll_axes(tree, parent));
            let previous = self.entries.get(&parent).and_then(|entry| entry.virtual_extent.as_ref()).map(|extent| extent.axes);
            if axes != previous {
                slots.extend(tree.children(parent).iter().copied().filter(|&child| tree.slot_origin(child).is_some()));
            }
        }
        slots
    }

    pub(super) fn patch_structure(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        mut exits: FxHashMap<NodeId, ExitPlan>,
        feedback: &mut ProjectFeedback,
    ) -> Result<(FxHashSet<NodeId>, FxHashSet<NodeId>), JsValue> {
        if let Some((node, active)) = self.active_editor(tree) {
            let changing_tag = tree.editor(node).is_some_and(|editor| active.local_name() != dom::editor_tag(editor));
            let changing_type = tree.editor(node).is_some_and(|editor| {
                !editor.multiline
                    && active.get_attribute("type").as_deref()
                        != Some(if editor.is_secure() && !editor.revealed { "password" } else { "text" })
            });
            if changing_tag || active.local_name() == "div" {
                self.remember_focus(&active);
            } else if !tree.is_interactive(node) || changing_type {
                self.park_editor(node, active)?;
            }
        }

        let mut created = FxHashSet::default();
        for &node in &delta.created {
            if tree.node(node).is_some() && !self.entries.contains_key(&node) {
                let element = dom::create_element(&self.document, tree, node)?;
                self.remember(node);
                self.entries.insert(node, EntryState::default());
                self.dom.register(node, element);
                self.pending().created.insert(node);
                created.insert(node);
            }
        }
        for node in delta.editor_dirty.iter() {
            let Some(editor) = tree.editor(node) else { continue };
            let Some(element) = self.dom.element(node) else { continue };
            if element.local_name() == dom::editor_tag(editor) {
                continue;
            }
            let next = dom::create_element(&self.document, tree, node)?;
            let parent = element.parent_node();
            if let Some(parent) = &parent {
                self.pending().undo.place(&next, Some(parent), Some(&element))?;
            }
            self.pending().undo.place(&element, None, None)?;
            let dom = self.dom.clone();
            self.pending().undo.replace_element(&dom, node, next);
            if self.dom.composing() == Some(node) {
                self.dom.set_composing(None);
            }
            self.remember(node);
            let entry = self.entries.get_mut(&node).expect("retained editor");
            entry.rich_editor_rev = None;
            entry.rich_selection = None;
            entry.inline_images = false;
            self.register_indexes(node);
            created.insert(node);
        }
        if let Some(root) = self.dom.element(tree.root())
            && root.parent_element().is_none()
        {
            let surface = self.surface.clone();
            let parking = self.parking.clone();
            self.pending().undo.place(&root, Some(&surface), Some(&parking))?;
            self.root = Some(tree.root());
        }
        for &retired in &delta.retired {
            let node = match retired {
                RetiredNode::Destroyed(node) => node,
                RetiredNode::Exiting { ticket, .. } => {
                    if !tree.accepts_exit(ticket) {
                        continue;
                    }
                    let node = ticket.node;
                    let plan = exits.remove(&node);
                    if plan.is_none() {
                        self.detach_external_canvases(node)?;
                        feedback.replies.push(HostReply::ExitFinished(ticket));
                    }
                    if let Some(element) = self.projected_element(node) {
                        self.stage_exit(node, &element, plan)?;
                    }
                    continue;
                }
            };
            if let Some(element) = self.projected_element(node) {
                self.detach_external_canvases(node)?;
                self.pending().undo.place(&element, None, None)?;
                self.pending().retired.insert(node);
                self.pending().exits.remove(&node);
                self.remove_paint(node);
            }
        }
        for node in delta.virtual_origins.iter() {
            if tree.is_parked(node)
                && tree.physical_parent(node).is_none()
                && let Some(element) = self.projected_element(node)
                && element.parent_node().is_some()
            {
                if let Some(active) = self.document.active_element().and_then(|active| active.dyn_into::<HtmlElement>().ok())
                    && element.contains(Some(&active))
                {
                    self.remember_focus(&active);
                }
                for descendant in tree.subtree(node) {
                    self.remove_paint(descendant);
                    if self.scrollports.contains(&descendant)
                        && let Some(element) = self.projected_element(descendant)
                    {
                        self.pending().undo.save_scroll(&element);
                    }
                    self.remember(descendant);
                    if let Some(entry) = self.entries.get_mut(&descendant) {
                        entry.geometry = None;
                    }
                }
                self.pending().undo.place(&element, None, None)?;
            }
        }

        let mut moved = FxHashSet::default();
        for parent in delta.topology_dirty.iter() {
            self.reorder(tree, parent, &mut created, &mut moved)?;
        }

        Ok((created, moved))
    }

    pub(super) fn patch_semantics(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        created: &FxHashSet<NodeId>,
        moved: &FxHashSet<NodeId>,
        modal_changed: bool,
        virtual_slots: &DirtyBitmap,
    ) -> Result<DirtyBitmap, JsValue> {
        let modal = tree.front_modal();
        let mut styles = delta.layout_dirty.clone();
        styles.union_with(&delta.paint_dirty);
        styles.union_with(virtual_slots);
        styles.union_with(&delta.virtual_extents);
        styles.extend(created.iter().copied());
        styles.extend(moved.iter().copied());
        styles.extend(delta.scroll_dirty.iter().chain(delta.topology_dirty.iter()).filter(|&node| tree.scroll(node).is_some()));
        let mut semantics = delta.semantics_dirty.clone();
        semantics.extend(created.iter().copied());
        if modal_changed || (modal.is_some() && !delta.semantics_dirty.is_disjoint(&delta.overlay_dirty)) {
            semantics.extend(tree.subtree(tree.root()));
        } else if modal.is_some() {
            for &node in moved {
                semantics.extend(tree.subtree(node));
            }
        }
        let modal_ancestors = modal.map_or_else(FxHashSet::default, |modal| {
            tree.overlay_nodes()
                .chain([modal])
                .filter(|&node| tree.is_in_modal_scope(node, modal))
                .flat_map(|node| std::iter::successors(tree.physical_parent(node), |&id| tree.physical_parent(id)))
                .collect()
        });
        let mut actions = FxHashSet::default();
        for node in semantics.iter().chain(moved.iter().copied()).chain(delta.overlay_dirty.iter()) {
            if tree.is_live(node) {
                let action = dom::action(tree, node, modal);
                if let Some(previous) = self.dom.set_action(node, action) {
                    self.pending().actions.entry(node).or_insert(previous);
                    actions.insert(node);
                }
            }
        }
        actions.extend(moved);
        actions.extend(delta.overlay_dirty.iter().filter(|node| semantics.contains(node)));
        if !actions.is_empty() {
            for node in subtrees(tree, actions) {
                if let Some(previous) = self.dom.set_action(node, dom::action(tree, node, modal)) {
                    self.pending().actions.entry(node).or_insert(previous);
                }
            }
        }
        // A local change can alter descendant cursors even when the node's own cursor stays the same.
        let mut cursor_roots = moved.clone();
        for node in styles.iter().chain(semantics.iter().filter(|node| !styles.contains(node))) {
            if !tree.is_live(node) {
                continue;
            }
            let core = tree.node(node).expect("live node");
            let slot = tree.semantics(node);
            let affordance = Some(Affordance {
                activatable: tree.has_activation_handler(node),
                cursor: tree.visual(node).cursor.or_else(|| slot.and_then(|slot| slot.cursor)),
                disabled: core.state.contains(State::DISABLED),
                hidden: core.flags.contains(NodeFlags::DECORATIVE) || tree.layout_style_ref(node).display == Display::None,
                role: slot.and_then(|slot| slot.role),
                select: tree.user_select(node),
            });
            let relates = slot.is_some_and(|slot| !slot.relations.is_empty());
            if let Some(entry) = self.entries.get(&node)
                && (entry.affordance != affordance || entry.relates != relates)
            {
                if entry.affordance != affordance {
                    cursor_roots.insert(node);
                }
                self.remember(node);
                let entry = self.entries.get_mut(&node).expect("retained semantics");
                entry.affordance = affordance;
                entry.relates = relates;
                self.register_indexes(node);
            }
        }
        styles.extend(subtrees(tree, cursor_roots));
        for node in semantics.iter() {
            if tree.is_live(node)
                && let Some(element) = self.projected_element(node)
            {
                let inert = tree.is_inert(node);
                if self.entries.get(&node).is_some_and(|entry| entry.inert != inert) {
                    self.remember(node);
                    self.entries.get_mut(&node).expect("retained semantics").inert = inert;
                    self.register_indexes(node);
                    self.pending().inert_dirty = true;
                }
                dom::update_semantics(&mut self.pending().undo, &element, tree, node, modal, &modal_ancestors)?;
            }
        }
        if !delta.layout_dirty.is_empty() || !delta.topology_dirty.is_empty() || !delta.retired.is_empty() || !semantics.is_empty() {
            let related: Vec<_> = self.relations.iter().copied().filter(|node| !semantics.contains(node)).collect();
            for node in related {
                if tree.is_live(node)
                    && let Some(element) = self.projected_element(node)
                {
                    dom::update_relations(&mut self.pending().undo, &element, tree, node, modal)?;
                }
            }
        }
        Ok(styles)
    }

    pub(super) fn patch_styles(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        viewport: WindowViewport,
        viewport_changed: bool,
        now: f64,
        styles: &mut DirtyBitmap,
    ) -> Result<(), JsValue> {
        styles.union_with(&delta.overlay_dirty);
        let generation = Image::pixel_generation();
        if self.pending().inline_pixel_generation.unwrap_or(self.inline_pixel_generation) != generation {
            styles.extend(self.inline_images.iter().copied());
            self.pending().inline_pixel_generation = Some(generation);
        }
        let portals =
            tree.overlay_nodes().filter(|&node| tree.overlay(node).is_some_and(|slot| slot.target.is_some() || slot.mount.is_some()));
        for node in portals {
            let visible = tree.is_shown(node);
            if self.entries.get(&node).is_some_and(|entry| entry.overlay_visible != Some(visible)) {
                self.remember(node);
                self.entries.get_mut(&node).expect("retained overlay").overlay_visible = Some(visible);
                styles.insert(node);
            }
            if viewport_changed {
                styles.insert(node);
            }
        }
        self.include_dependent_styles(tree, delta, styles);
        for node in styles.iter() {
            if !tree.is_live(node) {
                continue;
            }
            if let Some(element) = self.projected_element(node) {
                let mut visual = tree.visual(node);
                if let Some(transaction) = delta.animations.get(&node) {
                    visual.animation = transaction.animation;
                }
                let direction = tree.text_style(node).direction;
                // An inline link with the paragraph's direction should stay in its BiDi sequence.
                let inline = tree.node(node).is_some_and(|core| core.kind == NodeKind::Link)
                    && tree.physical_parent(node).is_some_and(|parent| tree.text_style(parent).direction == direction);
                self.pending().undo.attr(&element, "dir", (!inline).then(|| css::text_direction(direction)))?;
                let mut style = css::style(
                    tree,
                    node,
                    visual,
                    viewport,
                    tree.has_activation_handler(node),
                    self.reduced_motion,
                    self.backdrop_property,
                );
                if let Some(track) = visual.translation {
                    let offset = track.offset(now);
                    let _ = write!(style, "translate:{}px {}px;", offset.x, offset.y);
                }
                #[cfg(feature = "webgpu")]
                let style = if element.get_attribute("data-octara-gpu").as_deref() == Some("submitted") {
                    style + crate::gpu::HIDE_FALLBACK_DECLARATIONS
                } else {
                    style
                };
                self.pending().undo.attr(&element, "style", Some(&style))?;
                if let Some(revision) = tree.text(node).map(|text| {
                    let theme_revision = if text.runs.is_empty() && text.attachments.is_empty() { 0 } else { tree.theme_revision_at(node) };
                    let pixel_revision = if rich::has_images(&text.attachments) { Image::pixel_generation() } else { 0 };
                    (text.text_rev, theme_revision, pixel_revision)
                }) && self.entries.get(&node).is_some_and(|entry| entry.text_rev != Some(revision))
                {
                    let dom = self.dom.clone();
                    let document = self.document.clone();
                    dom::update_text(&dom, &mut self.pending().undo, &document, &element, tree, node)?;
                    self.remember(node);
                    let entry = self.entries.get_mut(&node).expect("retained text");
                    entry.text_rev = Some(revision);
                    entry.inline_images = rich::has_images(&tree.text(node).expect("text").attachments);
                    if let Some(inline) = entry.inline_media.as_deref_mut() {
                        let count = tree.inline_media_on(node).count();
                        let external: Vec<_> = inline
                            .iter()
                            .filter(|&(&index, _)| index >= count)
                            .filter_map(|(_, frame)| frame.mounted_external())
                            .cloned()
                            .collect();
                        inline.retain(|&occurrence, _| occurrence < count);
                        if inline.is_empty() {
                            entry.inline_media = None;
                        }
                        for canvas in external {
                            self.pending().undo.place(&canvas, None, None)?;
                        }
                    }
                    self.register_indexes(node);
                }
                if let Some(icon) = tree.icon(node)
                    && let Some(entry) = self.entries.get(&node)
                    && entry.icon.as_ref().is_none_or(|(old, _)| !Arc::ptr_eq(old, icon))
                {
                    let previous = entry.icon.as_ref().map(|(_, svg)| svg.clone());
                    let svg = dom::icon(&self.document, icon)?;
                    if let Some(previous) = previous {
                        self.pending().undo.place(&previous, None, None)?;
                    }
                    self.pending().undo.place(&svg, Some(&element), None)?;
                    self.remember(node);
                    self.entries.get_mut(&node).expect("retained icon").icon = Some((icon.clone(), svg));
                }
            }
        }

        Ok(())
    }

    pub(super) fn patch_virtual_extents(&mut self, tree: &Tree, delta: &TreeDelta, created: &FxHashSet<NodeId>) -> Result<(), JsValue> {
        let mut candidates = delta.virtual_extents.clone();
        candidates.union_with(&delta.layout_dirty);
        candidates.extend(created.iter().copied());
        for node in candidates.iter() {
            if !tree.is_live(node) {
                continue;
            }
            let previous = self.entries.get(&node).and_then(|entry| entry.virtual_extent.clone());
            let Some(extent) = tree.virtual_extent(node) else {
                if let Some(previous) = previous {
                    self.pending().undo.place(&previous.element, None, None)?;
                    self.remember(node);
                    self.entries.get_mut(&node).expect("retained virtual container").virtual_extent = None;
                }
                continue;
            };
            let axes = css::scroll_axes(tree, node);
            if !delta.virtual_extents.contains(&node)
                && !created.contains(&node)
                && previous.as_ref().is_some_and(|previous| previous.axes == axes)
            {
                continue;
            }
            let Some(element) = self.projected_element(node) else { continue };
            let sizer = if let Some(previous) = &previous {
                previous.element.clone()
            } else {
                let sizer = dom::html(&self.document, "div")?;
                sizer.set_attribute("data-octara-virtual-extent", "")?;
                sizer.set_attribute("aria-hidden", "true")?;
                sizer
            };
            if previous.is_none_or(|previous| previous.axes != axes) {
                self.remember(node);
                self.entries.get_mut(&node).expect("retained virtual container").virtual_extent =
                    Some(VirtualExtentDom { element: sizer.clone(), axes });
            }
            let size = extent.content_size;
            let style = format!(
                "position:absolute;top:0;left:0;display:block;box-sizing:border-box;margin:0;padding:0;border:0;visibility:hidden;pointer-events:none;width:{}px;height:{}px;",
                size.width, size.height
            );
            let undo = &mut self.pending().undo;
            undo.attr(&sizer, "style", Some(&style))?;
            if sizer.parent_element().as_ref() != Some(element.as_ref()) {
                undo.place(&sizer, Some(&element), element.first_child().as_ref())?;
            }
        }
        Ok(())
    }

    pub(super) fn patch_editors(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        created: &FxHashSet<NodeId>,
        styles: &DirtyBitmap,
    ) -> Result<(), JsValue> {
        let mut fields = delta.editor_dirty.clone();
        fields.extend(created.iter().copied());
        fields.extend(styles.iter().filter(|&node| tree.editor(node).is_some_and(|editor| editor.is_rich())));
        for node in fields.iter() {
            let Some(element) = self.projected_element(node) else { continue };
            let Some(editor) = tree.editor(node) else { continue };
            let composing = self.dom.composing() == Some(node);
            if !editor.is_rich() {
                dom::update_editor(&mut self.pending().undo, &element, tree, node, composing)?;
            } else if !composing {
                let inline_images = rich::has_images(editor.attachments());
                let revision =
                    (editor.document_rev(), tree.theme_revision_at(node), if inline_images { Image::pixel_generation() } else { 0 });
                let entry = &self.entries[&node];
                let rebuild = entry.rich_editor_rev != Some(revision)
                    || element.get_attribute("aria-placeholder").as_deref()
                        != (!editor.placeholder.is_empty()).then_some(&*editor.placeholder);
                let selection = editor.composition().map_or_else(|| Some(editor.selection()), |draft| draft.selection());
                if rebuild || entry.rich_selection != selection {
                    dom::update_rich_editor(&mut self.pending().undo, &element, tree, node, rebuild)?;
                    self.remember(node);
                    let entry = self.entries.get_mut(&node).expect("retained rich editor");
                    entry.rich_editor_rev = Some(revision);
                    entry.rich_selection = selection;
                    entry.inline_images = inline_images;
                    self.register_indexes(node);
                }
            }
        }
        for node in created.iter().copied().chain(delta.editor_traits_dirty.iter().filter(|node| !created.contains(node))) {
            if let (Some(editor), Some(element)) = (tree.editor(node), self.projected_element(node)) {
                dom::update_input_traits(&mut self.pending().undo, &element, editor.input_traits)?;
            }
        }
        if let Some(parked) = self.parked.as_ref()
            && tree.is_interactive(parked.node)
            && parked.stand_in.is_connected()
        {
            self.release_editor()?;
        }

        Ok(())
    }

    pub(super) fn patch_images(&mut self, tree: &Tree, styles: &DirtyBitmap) -> Result<FxHashSet<NodeId>, JsValue> {
        let mut changed = FxHashSet::default();
        let mut image_nodes = self.images.clone();
        image_nodes.extend(styles.iter().filter(|&node| {
            tree.image(node).is_some() || tree.media_source(node).is_some() || tree.inline_media_on(node).next().is_some()
        }));
        self.release_replaced_canvases(tree, image_nodes.iter().copied())?;
        for node in image_nodes {
            if !tree.is_live(node) {
                continue;
            }
            if let Some(slot) = tree.image(node) {
                let sample = slot.image.sample();
                if self.entries.get(&node).and_then(|entry| entry.image.as_ref()) != Some(&sample) {
                    let scrollports = self.scroll_ancestors(tree, [node]);
                    self.save_scrollports(&scrollports);
                    self.update_image(node, sample)?;
                    changed.insert(node);
                }
            } else if let Some(slot) = tree.media_source(node)
                && self.update_media(node, slot.asset.as_ref(), slot.fit)?
            {
                changed.insert(node);
            } else {
                self.update_inline_media(tree, node)?;
            }
        }
        Ok(changed)
    }

    fn reorder(
        &mut self,
        tree: &Tree,
        parent: NodeId,
        created: &mut FxHashSet<NodeId>,
        moved: &mut FxHashSet<NodeId>,
    ) -> Result<(), JsValue> {
        if !tree.is_live(parent) || tree.text(parent).is_some() {
            return Ok(());
        }
        let Some(element) = self.projected_element(parent) else { return Ok(()) };
        let mut order = Vec::with_capacity(tree.children(parent).len());
        let pending = self.pending.as_ref().expect("an open DOM projection");
        let projected = |child| self.projected_element(child).map(|element| (child, element));
        for &child in tree.children(parent) {
            order.extend(projected(child));
            if !tree.is_live(child) {
                // Independently fading descendants need their own opacity context.
                order.extend(
                    tree.subtree(child)
                        .skip(1)
                        .filter(|node| self.exits.contains_key(node) || pending.exits.contains_key(node))
                        .filter_map(projected),
                );
            }
        }
        let mut ranks = FxHashMap::default();
        let mut current = element.first_element_child();
        let mut rank = 0;
        while let Some(child) = current {
            let node = self
                .parked
                .as_ref()
                .filter(|parked| child.is_same_node(Some(&parked.stand_in)))
                .map(|parked| parked.node)
                .or_else(|| self.dom.node(child.as_ref()));
            if let Some(node) = node {
                ranks.insert(node, rank);
            }
            rank += 1;
            current = child.next_element_sibling();
        }
        let stationary = octara::tree::reconcile::stationary_indices(order.iter().map(|(child, _)| ranks.get(child).copied()));
        let mut next: Option<HtmlElement> = None;
        for ((child, mut current), stationary) in order.into_iter().zip(stationary).rev() {
            let next_node = next.as_ref().map(|element| element.as_ref());
            if !stationary {
                if current.parent_node().is_none() && !created.contains(&child) && tree.is_live(child) {
                    // Republish changes made while the virtual subtree was detached.
                    created.extend(tree.subtree(child));
                }
                if let Some((node, active)) = self.active_editor(tree)
                    && current.contains(Some(&active))
                {
                    if self.pending().undo.try_move_connected(&current, &element, next_node) {
                        moved.insert(child);
                        next = Some(current);
                        continue;
                    }
                    self.park_editor(node, active)?;
                    current = self.projected_element(child).expect("projected child");
                }
                self.pending().undo.place(&current, Some(&element), next_node)?;
                moved.insert(child);
            }
            next = Some(current);
        }
        Ok(())
    }
}
