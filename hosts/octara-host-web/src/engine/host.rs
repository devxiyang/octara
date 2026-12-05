//! Publishes or rolls back a projection and exposes settled geometry.

use super::*;

impl HostEngine for DomEngine {
    fn frame_capabilities(&self) -> octara_core::model::telemetry::FrameCapabilities {
        use octara_core::model::telemetry::{FrameBackend, FrameCapabilities};
        FrameCapabilities { display_tick: self.browser_display_ticks, ..FrameCapabilities::for_backend(FrameBackend::WebDom) }
    }

    fn owns_scroll_physics(&self) -> bool {
        true
    }

    fn set_frame_interval(&mut self, interval: Duration) {
        self.frame_interval = interval;
    }

    fn platform_drag_out(&self) -> bool {
        true
    }

    fn platform_text_selection(&self) -> bool {
        true
    }

    fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.reduced_motion = reduced_motion;
    }

    fn shortcut_modifier(&self) -> octara_core::model::input::Modifiers {
        self.document.default_view().as_ref().map_or(octara_core::model::input::Modifiers::CTRL, crate::services::shortcut_modifier)
    }

    fn project(&mut self, tree: &Tree, delta: &TreeDelta, viewport: WindowViewport, now: f64) -> Result<ProjectFeedback, ProjectError> {
        let _guard = self.dom.project_guard();
        self.project_round(tree, delta, viewport, now)
            .map_err(|error| ProjectError(error.as_string().unwrap_or_else(|| format!("DOM projection failed: {error:?}"))))
    }

    fn commit(&mut self, _: &mut octara::tree::Tree, _: octara::WindowViewport, now: std::time::Duration) -> CommitOutput {
        let _guard = self.dom.project_guard();
        if self.pending.is_none() {
            return CommitOutput::default();
        }
        if let Err(error) = self.release_editor() {
            web_sys::console::error_1(&error);
        }
        let mut pending = self.pending.take().expect("an open DOM projection");
        pending.undo.clear();
        for &node in &pending.retired {
            self.exits.remove(&node);
            self.dom.remove(node);
            self.entries.remove(&node);
            self.register_indexes(node);
        }
        for &node in &pending.created {
            self.dom.observe(node);
        }
        self.fallback_focus = None;
        let openers = self.publish_layer_dom(&mut pending);
        let active = self.document.active_element();
        if openers
            .into_iter()
            .any(|opener| undo::focus(&opener).is_ok() && self.document.active_element().as_ref() == Some(opener.as_ref()))
            || (pending.preserve_dom_focus && active.is_some() && active == pending.active_before)
        {
            // The focused control is owned by the page or by a typed view.
        } else if let Some(next) = pending.focus.and_then(|node| self.dom.element(node)) {
            if active.as_ref() != Some(next.as_ref()) && active.as_ref().and_then(dom::native_view_host).as_ref() != Some(next.as_ref()) {
                let _ = undo::focus(&next);
                if let Some(selection) = pending.focus.and_then(|node| self.entries.get(&node)?.rich_selection) {
                    let _ = crate::rich::select(&next, selection);
                }
            }
        } else if let Some(active) = active.and_then(|active| active.dyn_into::<HtmlElement>().ok())
            && self.surface.contains(Some(&active))
            && (self.dom.node(&active).is_some() || pending.modal.is_some())
        {
            let _ = active.blur();
        }
        if pending.reduced_motion == Some(true) {
            self.reduce_active_exits(now);
        }
        self.publish_exits(pending.exits);
        self.publish_reveals(pending.reveals);
        self.publish_flips(pending.flips);
        self.publish_scroll_edges(pending.scroll_edges);
        self.viewport = pending.viewport;
        self.modal = pending.modal;
        self.focus = pending.focus;
        self.keyboard_focus = pending.keyboard_focus;
        if let Some(reduced_motion) = pending.reduced_motion {
            self.published_reduced_motion = reduced_motion;
        }
        if let Some(generation) = pending.inline_pixel_generation {
            self.inline_pixel_generation = generation;
        }
        self.dom.publish_paint(pending.paint_receipts);
        #[cfg(feature = "webgpu")]
        self.gpu.publish(self.frame + 1, pending.gpu);
        self.frame += 1;
        CommitOutput { frame: Some(self.frame) }
    }

    fn rollback(&mut self) {
        let Some(mut pending) = self.pending.take() else { return };
        let _guard = self.dom.project_guard();
        pending.undo.rollback();
        self.parked = None;
        if let Some(FocusSnapshot { element, input, rich_selection, composing }) = self.fallback_focus.take() {
            let _ = undo::focus(&element);
            if let Some(input) = input {
                let _ = input.restore(&element);
            }
            if let Some(selection) = rich_selection {
                let _ = crate::rich::select(&element, selection);
            }
            self.dom.set_composing(composing);
        }
        for (node, previous) in pending.actions {
            self.dom.set_action(node, previous);
        }
        for node in pending.created {
            self.dom.remove(node);
        }
        for (node, previous) in pending.entries {
            if let Some(entry) = previous {
                self.entries.insert(node, entry);
            } else {
                self.entries.remove(&node);
            }
            self.register_indexes(node);
        }
        self.dom.resize_nodes(&pending.observed.into_iter().collect::<Vec<_>>());
        if pending.full_measure {
            self.dom.request_full_measure();
        }
    }

    fn hit_test(&self, tree: &Tree, pos: Point) -> Option<ContactTarget> {
        let surface = self.surface.get_bounding_client_rect();
        let element = self.document.element_from_point(pos.x + surface.x() as f32, pos.y + surface.y() as f32)?;
        self.dom.target(tree, &element)
    }

    fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        let entry = self.entries.get(&node)?;
        Some(entry.geometry?.layout(entry.parent.and_then(|parent| self.sample(parent)), entry.virtual_slot))
    }

    fn interaction_bounds(&self, _: &octara::tree::Tree, node: NodeId) -> Option<Rect> {
        self.element_bounds(&self.dom.element(node)?)
    }

    fn inline_attachment_bounds(&self, _: &octara::tree::Tree, node: NodeId, index: usize) -> Option<Rect> {
        let owner = self.dom.element(node)?;
        self.element_bounds(&crate::rich::media_element(&owner, index)?)
    }

    fn caret_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        (tree.focus() == Some(node)).then(|| self.text_anchor_rect(tree, node, true)).flatten()
    }

    fn selection_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        self.text_anchor_rect(tree, node, false)
    }

    fn clipped_text(&self, tree: &Tree) -> Vec<(NodeId, TextClip)> {
        self.clipped.iter().filter(|&(&node, _)| tree.is_live(node)).map(|(&node, &clip)| (node, clip)).collect()
    }

    fn scroll_range(&self, node: NodeId) -> Option<ScrollRange> {
        self.scrollports.contains(&node).then(|| self.sample(node)).flatten().map(|geometry| ScrollRange { max: geometry.scroll_max() })
    }

    fn scroll_anchor(&self, tree: &Tree, node: NodeId) -> Option<NodeId> {
        if !tree.maintains_scroll_anchor(node) {
            return None;
        }
        let port = self.sample(node)?;
        let viewport = Rect::new(port.bounds.x + port.border.left, port.bounds.y + port.border.top, port.client.width, port.client.height);
        tree.children(node).iter().copied().find(|&child| {
            tree.is_live(child)
                && tree.node(child).is_some_and(|core| !core.flags.contains(NodeFlags::DECORATIVE))
                && self.sample(child).is_some_and(|sample| !sample.bounds.intersect(&viewport).is_empty())
        })
    }
}
