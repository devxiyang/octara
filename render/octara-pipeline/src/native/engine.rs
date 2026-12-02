//! Native engine projection and input through the host interface.

use super::*;

impl HostEngine for NativeEngine {
    fn register_caches(&mut self, caches: &Arc<octara_runtime::memory::CacheCoordinator>) {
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
        let publication = &self.publication.accessibility;
        publication.set_active(consumer, active);
        if active && self.frame != 0 && self.staged.is_none() && !publication.has_tree() {
            self.accessibility.activate(
                tree,
                &self.layout,
                &self.text,
                self.committed_scale,
                self.config.check_a11y_cache,
                &self.input_projection(self.input_time()),
            );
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
        self.text.begin_stage();
        self.text.retire(delta);
        let retire = retire.and_then(CpuTimer::elapsed).unwrap_or_default();
        let layout_viewport = WindowViewport { size: viewport.unobscured_size(), keyboard_inset: 0.0, ..viewport };
        let sampled_at = Duration::from_secs_f64(now);
        self.layout.gpu_anchor_motion = self.publication.world_reader.borrow().is_some();
        self.layout.begin_resize_reconciliation(sampled_at);
        let oracle = (self.config.check_layout_cache && !self.layout.live_resize).then(|| {
            let mut cold = LayoutKernel::default();
            self.layout.copy_measure_inputs_to(tree, &mut cold);
            (cold, self.text.fork_for_layout_check())
        });
        let layout_time = self.profile.is_some().then(CpuTimer::start);
        let updates = self.layout.project_with_shaping(tree, delta, layout_viewport, &mut self.text);
        let layout_time = layout_time.and_then(CpuTimer::elapsed);
        if let (Some(profile), Some(layout_time)) = (&mut self.profile, layout_time) {
            let text = self.text.take_layout_time();
            profile.record_layout(layout_time.saturating_sub(text), retire.saturating_add(text));
        }
        let semantic_time = (!self.config.reduced_motion && self.publication.read_world(|_| ()).is_none()).then_some(now);
        let motion_deadline = self.flat.project(tree, delta, &self.layout, semantic_time);
        #[cfg(feature = "a11y")]
        self.accessibility.project(tree, delta, &self.layout, &self.text, viewport.scale, self.config.check_a11y_cache);
        let editor = tree.focus().filter(|&node| tree.editor(node).is_some());
        #[cfg(feature = "a11y")]
        let access_active = self.publication.accessibility.active();
        #[cfg(not(feature = "a11y"))]
        let access_active = false;
        let paint_time = self.profile.is_some().then(CpuTimer::start);
        let emitted = {
            let publication = self.publication.state.lock().expect("native publication");
            self.emitter
                .project(
                    &publication.projection,
                    tree,
                    delta,
                    &self.layout,
                    &mut self.text,
                    BuildOptions {
                        viewport,
                        now,
                        window_active: self.window_active,
                        transparent: self.config.transparent_window || self.vibrant_window,
                        reduced_motion: self.config.reduced_motion,
                        hovered: None,
                        dragged: None,
                    },
                )
                .map_err(|error| ProjectError(error.to_string()))?
        };
        if let (Some(profile), Some(paint_time)) = (&mut self.profile, paint_time.and_then(CpuTimer::elapsed)) {
            profile.record_paint(paint_time);
        }
        if let Some((mut cold, mut text)) = oracle.filter(|_| self.layout.allows_cold_layout_check()) {
            cold.project_with_shaping(tree, delta, layout_viewport, &mut text);
            self.check_layout(tree, &cold, &text);
        }
        let editor_caret = if editor.is_some() || access_active {
            let sample = self.flat.projection(&self.layout, now);
            #[cfg(feature = "a11y")]
            self.accessibility.project_visual_bounds(&self.layout, &sample);
            editor.filter(|_| self.window_active).and_then(|node| sample.rect(node, self.text.caret(node, &self.layout)?, true))
        } else {
            None
        };
        self.native.project(tree, &self.layout, viewport);
        self.staged = Some(StagedFrame {
            viewport,
            sampled_at,
            editor_stamp: octara_tree::editor::EditorSession::active(tree).map(|session| (session.id(), session.editor().document_rev())),
            editor_caret,
            editor_geometry: editor.and_then(|node| self.text.geometry(node, &self.layout)),
        });
        let interval = self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667));
        let resize_deadline = self.layout.resize_reconciliation_deadline(sampled_at, interval);
        let next_deadline = resize_deadline.into_iter().chain(emitted.deadline).chain(motion_deadline).min();
        Ok(ProjectFeedback { updates, replies: emitted.replies, next_deadline })
    }

    fn commit(&mut self) -> CommitOutput {
        let staged = self.staged.take().expect("native publication requires a projected frame");
        self.frame = self.frame.checked_add(1).expect("native frame identity exhausted");
        self.committed_scale = staged.viewport.scale;
        self.committed_at = staged.sampled_at;
        self.layout.commit_stage();
        self.flat.commit();
        self.text.commit_stage();
        #[cfg(feature = "a11y")]
        let accessibility = self.accessibility.commit(self.frame);
        let mut publication = self.publication.state.lock().expect("native publication");
        let epoch = self.publication.clock.advance();
        let (native_changes, measurements) = self.native.commit(epoch);
        if let Some(pending) = &mut publication.pending_native_changes {
            pending.extend(native_changes.iter().cloned());
        }
        publication.projection.sampled_at = staged.sampled_at.as_secs_f64();
        self.emitter.commit(&mut publication.projection, self.frame);
        if let Some(mut profile) = self.profile.take() {
            profile.commit(self.work_counters());
            self.profile = Some(profile);
        }
        let frame = self.frame_pool.store(NativeFrame {
            number: self.frame,
            epoch,
            sampled_at: staged.sampled_at,
            viewport: staged.viewport,
            scene_revision: publication.projection.revision(),
            text_work: self.text_work(),
            #[cfg(feature = "a11y")]
            accessibility,
            native_changes,
            measurements,
            editor_stamp: staged.editor_stamp,
            editor_caret: staged.editor_caret,
            editor_geometry: staged.editor_geometry,
        });
        publication.frame = Some(frame);
        CommitOutput { frame: Some(self.frame) }
    }

    fn rollback(&mut self) {
        if let Some(profile) = &mut self.profile {
            profile.discard_pending();
            self.text.take_layout_time();
        }
        self.layout.rollback_stage();
        self.flat.rollback();
        self.text.rollback_stage();
        self.emitter.rollback();
        #[cfg(feature = "a11y")]
        self.accessibility.reset_staging();
        self.native.rollback();
        self.staged = None;
    }

    fn hit_test(&self, tree: &Tree, pos: Point) -> Option<ContactTarget> {
        self.hit_test_at(tree, pos, self.input_time())
    }

    fn hit_test_at(&self, tree: &Tree, pos: Point, time: Duration) -> Option<ContactTarget> {
        let hit = match self.publication.read_world(|world| self.flat.hit_in_world(&self.layout, tree, &self.text, pos, world)) {
            Some(hit) => hit,
            None => self.input_projection(time).hit(tree, &self.text, pos),
        }?;
        let action = std::iter::successors(Some(hit), |&node| tree.logical_parent(node)).find(|&node| {
            let kind = tree.node(node).map(|core| core.kind);
            matches!(kind, Some(NodeKind::TextInput | NodeKind::Link)) || tree.has_activation_handler(node) || tree.is_focusable(node)
        });
        Some(ContactTarget { hit: tree.guard(hit), action: action.map(|node| tree.guard(node)) })
    }

    fn set_interaction_time(&mut self, time: Duration) {
        self.interaction_time = Some(time);
    }

    fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.layout.geometry(node)
    }

    #[cfg(debug_assertions)]
    fn devtools_layout(&self, tree: &Tree, node: NodeId) -> octara_model::devtools::LayoutDetails {
        let mut details = self.layout.devtools_details(tree, node);
        let projection = self.input_projection(self.input_time());
        if projection.affects_bounds(node) {
            details.tracks.retain_mut(|track| {
                let Some(projected) = projection.rect(node, *track, false) else { return false };
                *track = projected;
                true
            });
        }
        details
    }

    fn virtual_viewport_size(&self, node: NodeId) -> Option<octara_model::geometry::Size> {
        let client = self.layout.local_client(node)?;
        Some(octara_model::geometry::Size::new(client.w, client.h))
    }

    fn virtual_row_size(&self, node: NodeId) -> Option<octara_model::geometry::Size> {
        self.layout.resolved_virtual_row_size(node)
    }

    fn interaction_bounds(&self, node: NodeId) -> Option<Rect> {
        let bounds = self.layout.bounds(node)?;
        if let Some(bounds) = self
            .publication
            .read_world(|world| {
                let spatial = world.get(node.index() as usize)?;
                Some(world_rect(spatial, Rect::new(0.0, 0.0, bounds.w, bounds.h)))
            })
            .flatten()
        {
            return Some(bounds);
        }
        let projection = self.input_projection(self.input_time());
        if projection.affects_bounds(node) { projection.rect(node, bounds, false) } else { Some(bounds) }
    }

    fn interaction_local_point(&self, node: NodeId, pos: Point) -> Option<Point> {
        if let Some(local) = self.publication.read_world(|world| source_point(world.get(node.index() as usize)?, pos)).flatten() {
            return Some(local);
        }
        let bounds = self.layout.bounds(node)?;
        let pos = self.input_projection(self.input_time()).source_point(node, pos)?;
        Some(Point::new(pos.x - bounds.x, pos.y - bounds.y))
    }

    fn inline_attachment_bounds(&self, node: NodeId, index: usize) -> Option<Rect> {
        self.input_projection(self.input_time()).rect(node, self.text.attachment_bounds(node, index, &self.layout)?, true)
    }

    fn caret_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        (tree.focus() == Some(node)).then_some(())?;
        self.input_projection(self.input_time()).rect(node, self.text.caret(node, &self.layout)?, true)
    }

    fn selection_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        self.input_projection(self.input_time()).rect(node, self.text.selection_rect(tree, &self.layout, node)?, true)
    }

    fn text_geometry(&self, tree: &Tree, node: NodeId) -> Option<TextGeometry> {
        self.text.editor_geometry(tree, &self.layout, node)
    }

    fn text_pointer_hit(&self, node: NodeId, pos: Point) -> Option<(usize, usize)> {
        self.text.hit_text(node, &self.layout, self.text_source_point(node, pos, false)?)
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
        let projection = self.input_projection(self.input_time());
        let hit = projection.hit(tree, &self.text, position)?;
        // A parent's scrollbar paints over its descendants.
        std::iter::successors(Some(hit), |&node| tree.physical_parent(node))
            .filter_map(|node| {
                self.layout.scroll_range(node)?;
                let position = projection.scrollbar_point(tree, node, position)?;
                self.emitter.scrollbar_hit(tree, &self.layout, node, position)
            })
            .last()
    }

    fn update_scrollbars(&mut self, hovered: Option<ScrollbarKey>, dragged: Option<ScrollbarKey>) -> bool {
        self.emitter.set_scrollbar_focus(hovered, dragged)
    }

    fn native_reply(&mut self, reply: &HostReply) {
        self.accept_native_reply(reply);
    }

    fn accept_native_reply(&mut self, reply: &HostReply) -> bool {
        let publication = self.publication.state.lock().expect("native publication");
        let floor = publication.geometry_floor;
        match reply {
            HostReply::NativeMeasurement { ticket, size } if ticket.epoch >= floor && self.native.accept_measurement(*ticket) => {
                self.layout.set_native_measure(ticket.node, *size);
                true
            }
            _ => false,
        }
    }
}
