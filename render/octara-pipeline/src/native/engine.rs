//! Native engine projection and input through the host interface.

use super::*;
#[cfg(feature = "a11y")]
use octara_core::runtime::task::WorkerQos;

impl HostEngine for NativeEngine {
    fn register_caches(&mut self, caches: &Arc<octara_core::runtime::memory::CacheCoordinator>) {
        self.text.register_caches(caches);
    }

    fn frame_capabilities(&self) -> FrameCapabilities {
        FrameCapabilities::for_backend(self.frame_backend)
    }

    fn enable_frame_telemetry(&mut self) {
        self.profile.get_or_insert_default();
        self.text.enable_layout_timing();
    }

    fn projection_telemetry(&self) -> (FrameStageTimings, FrameWork) {
        self.profile.as_ref().map_or_else(Default::default, |profile| profile.committed)
    }

    fn text_pre_shaper(&self) -> Option<TextPreShaper> {
        Some(self.text.pre_shaper())
    }

    fn samples_scroll_tracks(&self) -> bool {
        true
    }

    fn set_frame_interval(&mut self, interval: Duration) {
        self.frame_interval = (!interval.is_zero()).then_some(interval);
    }

    #[cfg(feature = "a11y")]
    fn set_accessibility_active(&self, tree: &Tree, consumer: AccessibilityConsumer, active: bool) {
        let publication = &self.access;
        publication.set_active(consumer, active);
        if active && self.frame != 0 && !publication.has_tree() {
            self.accessibility.activate(tree, &self.layout, &self.text, self.committed_scale, self.config.check_a11y_cache);
        }
    }

    fn set_window_active(&mut self, active: bool) {
        self.window_active = active;
    }

    fn set_live_resize(&mut self, active: bool) {
        self.layout.set_live_resize(active);
    }

    fn set_reduced_motion(&mut self, reduced_motion: bool) {
        NativeEngine::set_reduced_motion(self, reduced_motion);
    }

    fn set_window_material(&mut self, material: WindowMaterial) -> bool {
        let vibrant = self.config.supports_window_vibrancy && matches!(material, WindowMaterial::Vibrancy(_));
        std::mem::replace(&mut self.vibrant_window, vibrant) != vibrant && !self.config.transparent_window
    }

    fn project(&mut self, tree: &Tree, delta: &TreeDelta, viewport: WindowViewport, now: f64) -> Result<ProjectFeedback, ProjectError> {
        if !now.is_finite() || now < 0.0 {
            return Err(timestamp_error());
        }
        if !viewport.scale.is_finite()
            || viewport.scale <= 0.0
            || !viewport.size.width.is_finite()
            || !viewport.size.height.is_finite()
            || viewport.size.width < 0.0
            || viewport.size.height < 0.0
        {
            return Err(viewport_error());
        }
        if self.profile.as_ref().is_some_and(|profile| profile.baseline.is_none()) {
            let baseline = self.work_counters();
            self.profile.as_mut().expect("enabled projection profiler").baseline = Some(baseline);
        }
        let retire = self.profile.is_some().then(CpuTimer::start);
        self.text.set_font_preferences(tree.system_preferences());
        self.text.begin_stage();
        self.text.retire(delta);
        let retire = retire.and_then(CpuTimer::elapsed).unwrap_or_default();
        let layout_viewport = WindowViewport { size: viewport.unobscured_size(), keyboard_inset: 0.0, ..viewport };
        let sampled_at = Duration::from_secs_f64(now);
        self.query_cache.stage(tree.id(), viewport, sampled_at);
        self.layout.begin_resize_reconciliation(sampled_at);
        let oracle = (self.config.check_layout_cache && !self.layout.live_resize()).then(|| {
            let mut cold = LayoutKernel::default();
            self.layout.copy_measure_inputs_to(tree, &mut cold);
            (cold, self.text.fork_for_layout_check())
        });
        let layout_time = self.profile.is_some().then(CpuTimer::start);
        let updates =
            if self.text.can_reuse_projection() && self.layout.patch_retained_geometry(tree, delta, layout_viewport, &mut self.text) {
                if delta.scroll_dirty.is_empty() {
                    self.text.clear_project_changes();
                }
                Vec::new()
            } else {
                self.layout.project_with_shaping(tree, delta, layout_viewport, &mut self.text)
            };
        let layout_time = layout_time.and_then(CpuTimer::elapsed);
        if let (Some(profile), Some(layout_time)) = (&mut self.profile, layout_time) {
            let text = self.text.take_layout_time();
            profile.record_layout(layout_time.saturating_sub(text), retire.saturating_add(text));
        }
        self.pending_animations.transactions.extend(delta.animations.iter().map(|(&node, &animation)| (node, animation)));
        for (&node, &visual) in &delta.animation_origins {
            self.pending_animations.origins.entry(node).or_insert(visual);
        }
        let semantic_time = (!self.config.reduced_motion && !self.layout.live_resize()).then_some(now);
        let submitted = self.submitted.as_deref().map(|(_, frame)| frame).filter(|frame| frame.stamp.tree == tree.id());
        let motion_deadline = self
            .interaction
            .project(tree, &self.layout, delta, semantic_time, |node| submitted.and_then(|frame| frame.presented_geometry(node)));
        let paint_time = self.profile.is_some().then(CpuTimer::start);
        self.paint.stage(delta, &self.layout, &self.text);
        let (replies, retire_deadline) = self.paint.stage_retirement(tree, delta, submitted, sampled_at, self.config.reduced_motion);
        if let (Some(profile), Some(paint_time)) = (&mut self.profile, paint_time.and_then(CpuTimer::elapsed)) {
            profile.record_paint(paint_time);
        }
        if let Some((mut cold, mut text)) = oracle.filter(|_| self.layout.allows_cold_layout_check()) {
            cold.project_with_shaping(tree, delta, layout_viewport, &mut text);
            self.check_layout(tree, &cold);
        }
        #[cfg(feature = "a11y")]
        {
            let workers = self.semantic_workers();
            let access_active = self.access.active();
            let accessibility = &mut self.accessibility;
            let layout = &self.layout;
            let text = &mut self.text;
            let verify = self.config.check_a11y_cache;
            let mut project = move || accessibility.project(tree, delta, layout, text, viewport.scale, verify);
            if access_active {
                workers.run_scoped(WorkerQos::Utility, project);
            } else {
                project();
            }
        }
        self.native.project(tree, &self.layout, viewport);
        let interval = self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667));
        let resize_deadline = self.layout.resize_reconciliation_deadline(sampled_at, interval);
        let next_deadline = resize_deadline.into_iter().chain(retire_deadline).chain(motion_deadline).min();
        Ok(ProjectFeedback { updates, replies, next_deadline })
    }

    fn commit(&mut self, tree: &mut Tree, viewport: WindowViewport, now: Duration) -> CommitOutput {
        self.frame = self.frame.checked_add(1).expect("native frame identity exhausted");
        self.committed_scale = viewport.scale;
        self.committed_at = now;
        self.layout.publish_geometry(tree);
        self.layout.commit_stage();
        self.query_cache.finish();
        self.interaction.commit();
        std::mem::swap(&mut self.animations, &mut self.pending_animations);
        self.pending_animations.transactions.clear();
        self.pending_animations.origins.clear();
        if self.latest.as_ref().is_some_and(|latest| latest.tree != tree.id()) {
            *self.paint = sample::SampleCache::default();
        } else {
            self.paint.commit();
        }
        self.text.commit_stage();
        #[cfg(feature = "a11y")]
        let accessibility = self.accessibility.commit();
        #[cfg(feature = "a11y")]
        if let Some(update) = &accessibility {
            self.access.publish_logical(self.frame, update.clone());
        }
        let epoch = self.advance_epoch();
        let (native_changes, measurements) = self.native.commit(epoch);
        self.pending_native_changes.extend(native_changes);
        if let Some(mut profile) = self.profile.take() {
            profile.commit(self.work_counters());
            self.profile = Some(profile);
        }
        let editor = octara_core::tree::editor::EditorSession::active(tree);
        let editor_stamp = editor.as_ref().map(|session| (session.id(), session.editor().document_rev()));
        let editor_caret =
            editor.as_ref().filter(|_| self.window_active).and_then(|session| self.text.caret(session.id().node, &self.layout));
        let editor_geometry = editor.as_ref().and_then(|session| self.text.geometry(session.id().node, &self.layout));
        self.latest = Some(NativeFrame {
            tree: tree.id(),
            number: self.frame,
            epoch,
            sampled_at: now,
            viewport,
            has_native_cutout: tree.native_nodes().any(|node| {
                tree.native(node).is_some_and(|view| {
                    view.live && view.props.is_some() && view.slot != octara_core::model::native::NativeSlot::Media && tree.is_shown(node)
                })
            }),
            text_work: self.text_work(),
            #[cfg(feature = "a11y")]
            accessibility,
            measurements,
            editor_stamp,
            editor_caret,
            editor_geometry,
        });
        CommitOutput { frame: Some(self.frame) }
    }

    fn rollback(&mut self) {
        if let Some(profile) = &mut self.profile {
            profile.discard_pending();
            self.text.take_layout_time();
        }
        self.layout.rollback_stage();
        self.query_cache.finish();
        self.interaction.rollback();
        self.paint.rollback();
        self.pending_animations.transactions.clear();
        self.pending_animations.origins.clear();
        self.text.rollback_stage();
        #[cfg(feature = "a11y")]
        self.accessibility.reset_staging();
        self.native.rollback();
    }

    fn hit_test(&self, tree: &Tree, pos: Point) -> Option<ContactTarget> {
        self.hit_test_at(tree, pos, self.input_time())
    }

    fn hit_test_at(&self, tree: &Tree, pos: Point, time: Duration) -> Option<ContactTarget> {
        if self.uses_logical_input() {
            return self.logical_input(tree, time, |geometry| geometry.hit(pos)).flatten();
        }
        let mut contact = self.submitted()?.1.hit_world().hit_test(pos)?;
        if !tree.contains_target(contact.hit) {
            return None;
        }
        contact.action = contact.action.filter(|&action| tree.contains_target(action));
        Some(contact)
    }

    fn set_interaction_time(&mut self, time: Duration) {
        self.interaction_time = Some(time);
    }

    fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.layout.geometry(node)
    }

    #[cfg(debug_assertions)]
    fn devtools_layout(&self, tree: &Tree, node: NodeId) -> octara_core::model::devtools::LayoutDetails {
        let mut details = self.layout.devtools_details(tree, node);
        self.logical_input(tree, self.input_time(), |geometry| {
            details.tracks.retain_mut(|track| {
                let Some(rect) = geometry.project_rect(node, &self.layout, *track) else { return false };
                *track = rect;
                true
            });
        });
        details
    }

    fn virtual_viewport_size(&self, node: NodeId) -> Option<octara_core::model::geometry::Size> {
        let client = self.layout.local_client(node)?;
        Some(octara_core::model::geometry::Size::new(client.w, client.h))
    }

    fn virtual_row_size(&self, node: NodeId) -> Option<octara_core::model::geometry::Size> {
        self.layout.resolved_virtual_row_size(node)
    }

    fn interaction_bounds(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.bounds(node)).flatten();
        }
        self.submitted()?.1.hit_world().bounds(node)
    }

    fn interaction_local_point(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<Point> {
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.local_point(node, pos)).flatten();
        }
        self.submitted()?.1.hit_world().local_point(node, pos)
    }

    fn inline_attachment_bounds(&self, tree: &Tree, node: NodeId, index: usize) -> Option<Rect> {
        if !self.uses_logical_input() {
            return self.submitted()?.1.attachment_bounds(node, index);
        }
        let bounds = self.text.attachment_bounds(node, index, &self.layout)?;
        self.logical_input(tree, self.input_time(), |geometry| geometry.text_rect(node, &self.layout, bounds)).flatten()
    }

    fn media_bounds(&self, tree: &Tree, node: NodeId, attachment: Option<usize>, at: Duration) -> Option<Rect> {
        self.logical_input(tree, at, |geometry| match attachment {
            Some(index) => {
                let bounds = self.text.attachment_bounds(node, index, &self.layout)?;
                geometry.text_rect(node, &self.layout, bounds)
            }
            None => geometry.bounds(node),
        })
        .flatten()
    }

    fn caret_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        (tree.focus() == Some(node)).then_some(())?;
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.editor_caret(node, &self.layout, &self.text)).flatten();
        }
        let publication = self.submitted()?.1;
        publication
            .editor_stamp
            .filter(|(id, revision)| id.node == node && tree.editor(node).is_some_and(|editor| editor.document_rev() == *revision))
            .and(publication.editor_caret)
    }

    fn selection_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        if self.uses_logical_input() {
            return self
                .logical_input(tree, self.input_time(), |geometry| geometry.selection(node, tree, &self.layout, &self.text))
                .flatten();
        }
        self.submitted()?.1.selection(node)
    }

    fn text_geometry(&self, tree: &Tree, node: NodeId) -> Option<TextGeometry> {
        self.text.editor_geometry(tree, &self.layout, node)
    }

    fn text_pointer_hit(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<(usize, usize)> {
        if self.uses_logical_input() {
            let source =
                self.logical_input(tree, self.input_time(), |geometry| geometry.text_source_point(node, pos, &self.layout, false))??;
            return self.text.hit_text(node, &self.layout, source);
        }
        self.submitted()?.1.text_hit(node, pos)
    }

    fn text_vertical(&self, node: NodeId, byte: usize, direction: i32, column: Option<f32>) -> Option<(usize, f32)> {
        NativeEngine::text_vertical(self, node, byte, direction, column)
    }

    fn clipped_text(&self, _: &Tree) -> Vec<(NodeId, TextClip)> {
        self.text.clipped()
    }

    fn scroll_range(&self, node: NodeId) -> Option<ScrollRange> {
        self.layout.scroll_range(node)
    }

    fn scroll_anchor(&self, _: &Tree, node: NodeId) -> Option<NodeId> {
        self.layout.scroll_anchor(node)
    }

    fn scrollbar_hit(&self, tree: &Tree, position: Point) -> Option<ScrollbarHit> {
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.scrollbar_hit(position)).flatten();
        }
        self.submitted()?.1.scrollbar_hit(position).filter(|hit| tree.is_interactive(hit.key.node))
    }

    fn update_scrollbars(&mut self, hovered: Option<ScrollbarKey>, dragged: Option<ScrollbarKey>) -> bool {
        let focus = sample::ScrollbarFocus { hovered, dragged };
        std::mem::replace(&mut self.scrollbar_focus, focus) != focus
    }

    fn native_reply(&mut self, reply: &HostReply) {
        self.accept_native_reply(reply);
    }

    fn accept_native_reply(&mut self, reply: &HostReply) -> bool {
        let floor = self.geometry_floor.get();
        match reply {
            HostReply::NativeMeasurement { ticket, size } if ticket.epoch >= floor && self.native.accept_measurement(*ticket) => {
                self.layout.set_native_measure(ticket.node, *size);
                true
            }
            _ => false,
        }
    }
}
