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
            self.accessibility.activate(
                tree,
                &self.layout,
                &self.text,
                self.committed_scale,
                self.config.check_a11y_cache,
                &self.input_projection(tree, self.input_time()),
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
        self.layout.gpu_anchor_motion = self.world_reader.is_some();
        self.layout.begin_resize_reconciliation(sampled_at);
        let oracle = (self.config.check_layout_cache && !self.layout.live_resize).then(|| {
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
        let semantic_time = (!self.config.reduced_motion && (self.direct.is_some() || self.read_world(|_| ()).is_none())).then_some(now);
        let motion_deadline = self.interaction.project(tree, delta, &self.layout, semantic_time);
        if let Some(direct) = self.direct.as_mut() {
            direct.stage(delta, &self.layout, &self.text);
        }
        let paint_time = self.profile.is_some().then(CpuTimer::start);
        let emitted = if self.direct_rendering {
            let submitted = self.submitted.as_deref().map(|(_, frame)| frame).filter(|frame| frame.stamp.tree == tree.id());
            self.direct.as_mut().expect("direct paint state").stage_retirement(
                tree,
                delta,
                submitted,
                sampled_at,
                self.config.reduced_motion,
            )
        } else {
            self.scene_stage_deferred |= self.scene_writes_pending || !self.projection.scene.pages_writable();
            if self.scene_stage_deferred {
                self.staged_scene_inputs.accumulate_scene_inputs(delta);
                self.staged_scene_inputs.scroll_dirty.union_with(self.layout.scroll_changed());
                for (node, change) in self.layout.paint_changes() {
                    self.staged_scene_inputs.scroll_dirty.insert(node);
                    if change.local {
                        self.staged_scene_inputs.paint_color.remove(node);
                        self.staged_scene_inputs.spatial_only.remove(node);
                        self.staged_scene_inputs.paint_dirty.insert(node);
                    }
                }
                for node in self.text.changed().iter() {
                    self.staged_scene_inputs.paint_color.remove(node);
                    self.staged_scene_inputs.spatial_only.remove(node);
                    self.staged_scene_inputs.paint_dirty.insert(node);
                }
            }
            let options = self.scene_options(viewport, now);
            self.emitter
                .project(&self.projection, tree, delta, &self.layout, &mut self.text, options)
                .map_err(|error| ProjectError(error.to_string()))?
        };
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
            let direct_rendering = self.direct_rendering;
            let accessibility = &mut self.accessibility;
            let layout = &self.layout;
            let text = &mut self.text;
            let verify = self.config.check_a11y_cache;
            let sample = self.interaction.projection(tree, layout, now);
            let mut project = move || {
                accessibility.project(tree, delta, layout, text, viewport.scale, verify);
                if access_active && !direct_rendering {
                    accessibility.project_visual_bounds(layout, &sample);
                }
            };
            if access_active {
                workers.run_scoped(WorkerQos::Utility, project);
            } else {
                project();
            }
        }
        self.native.project(tree, &self.layout, viewport);
        let interval = self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667));
        let resize_deadline = self.layout.resize_reconciliation_deadline(sampled_at, interval);
        let next_deadline = resize_deadline.into_iter().chain(emitted.deadline).chain(motion_deadline).min();
        Ok(ProjectFeedback { updates, replies: emitted.replies, next_deadline })
    }

    fn commit(&mut self, tree: &mut Tree, viewport: WindowViewport, now: Duration) -> CommitOutput {
        self.frame = self.frame.checked_add(1).expect("native frame identity exhausted");
        self.committed_scale = viewport.scale;
        self.committed_at = now;
        self.layout.publish_geometry(tree);
        self.layout.commit_stage();
        self.interaction.commit();
        if let Some(direct) = self.direct.as_mut() {
            if self.latest.as_ref().is_some_and(|latest| latest.tree != tree.id()) {
                **direct = sample::SampleCache::default();
            } else {
                direct.commit();
            }
        }
        self.text.commit_stage();
        #[cfg(feature = "a11y")]
        let accessibility = self.accessibility.commit(self.frame, !self.direct_rendering);
        let epoch = self.advance_epoch();
        let (native_changes, measurements) = self.native.commit(epoch);
        self.pending_native_changes.extend(native_changes);
        if !self.direct_rendering {
            self.projection.sampled_at = now.as_secs_f64();
            if self.scene_stage_deferred {
                self.pending_scene_inputs.accumulate_scene_inputs(&self.staged_scene_inputs);
                self.scene_writes_pending = true;
                self.emitter.rollback();
            } else {
                self.emitter.commit(&mut self.projection, tree, self.frame);
            }
        }
        self.scene_stage_deferred = false;
        self.staged_scene_inputs.clear_scene_inputs();
        if let Some(mut profile) = self.profile.take() {
            profile.commit(self.work_counters());
            self.profile = Some(profile);
        }
        let editor = octara_core::tree::editor::EditorSession::active(tree);
        let editor_stamp = editor.as_ref().map(|session| (session.id(), session.editor().document_rev()));
        let editor_caret = editor.as_ref().filter(|_| self.window_active).and_then(|session| {
            let node = session.id().node;
            self.input_projection(tree, now).rect(node, self.text.caret(node, &self.layout)?, true)
        });
        let editor_geometry = editor.as_ref().and_then(|session| self.text.geometry(session.id().node, &self.layout));
        self.latest = Some(NativeFrame {
            tree: tree.id(),
            number: self.frame,
            epoch,
            sampled_at: now,
            viewport,
            scene_revision: if self.direct_rendering { self.frame } else { self.projection.revision() },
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
        self.scene_stage_deferred = false;
        self.staged_scene_inputs.clear_scene_inputs();
        self.layout.rollback_stage();
        self.interaction.rollback();
        if let Some(direct) = self.direct.as_mut() {
            direct.rollback();
        }
        self.text.rollback_stage();
        self.emitter.rollback();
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
        if self.direct_rendering {
            let mut contact = self.submitted()?.1.hit_world().hit_test(pos)?;
            if !tree.contains_target(contact.hit) {
                return None;
            }
            contact.action = contact.action.filter(|&action| tree.contains_target(action));
            return Some(contact);
        }
        let hit = match self.read_world(|world| self.interaction.hit_in_world(&self.layout, tree, &self.text, pos, world)) {
            Some(hit) => hit,
            None => self.input_projection(tree, time).hit(tree, &self.text, pos),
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
    fn devtools_layout(&self, tree: &Tree, node: NodeId) -> octara_core::model::devtools::LayoutDetails {
        let mut details = self.layout.devtools_details(tree, node);
        let projection = self.input_projection(tree, self.input_time());
        if projection.affects_bounds(node) {
            details.tracks.retain_mut(|track| {
                let Some(projected) = projection.rect(node, *track, false) else { return false };
                *track = projected;
                true
            });
        }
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
        if self.direct_rendering {
            return self.submitted()?.1.hit_world().bounds(node);
        }
        let bounds = self.layout.bounds(node)?;
        if let Some(bounds) = self
            .read_world(|world| {
                let spatial = world.get(node.index() as usize)?;
                Some(world_rect(spatial, Rect::new(0.0, 0.0, bounds.w, bounds.h)))
            })
            .flatten()
        {
            return Some(bounds);
        }
        let projection = self.input_projection(tree, self.input_time());
        if projection.affects_bounds(node) { projection.rect(node, bounds, false) } else { Some(bounds) }
    }

    fn interaction_local_point(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<Point> {
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.local_point(node, pos)).flatten();
        }
        if self.direct_rendering {
            return self.submitted()?.1.hit_world().local_point(node, pos);
        }
        if let Some(local) = self.read_world(|world| source_point(world.get(node.index() as usize)?, pos)).flatten() {
            return Some(local);
        }
        let bounds = self.layout.bounds(node)?;
        let pos = self.input_projection(tree, self.input_time()).source_point(node, pos)?;
        Some(Point::new(pos.x - bounds.x, pos.y - bounds.y))
    }

    fn inline_attachment_bounds(&self, tree: &Tree, node: NodeId, index: usize) -> Option<Rect> {
        let bounds = self.text.attachment_bounds(node, index, &self.layout)?;
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.project_rect(node, &self.layout, bounds)).flatten();
        }
        self.input_projection(tree, self.input_time()).rect(node, bounds, true)
    }

    fn caret_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        (tree.focus() == Some(node)).then_some(())?;
        if self.uses_logical_input() {
            return self.logical_input(tree, self.input_time(), |geometry| geometry.editor_caret(node, &self.layout, &self.text)).flatten();
        }
        if self.direct_rendering {
            let publication = self.submitted()?.1;
            return publication
                .editor_stamp
                .filter(|(id, revision)| id.node == node && tree.editor(node).is_some_and(|editor| editor.document_rev() == *revision))
                .and(publication.editor_caret);
        }
        self.input_projection(tree, self.input_time()).rect(node, self.text.caret(node, &self.layout)?, true)
    }

    fn selection_rect(&self, tree: &Tree, node: NodeId) -> Option<Rect> {
        if self.uses_logical_input() {
            return self
                .logical_input(tree, self.input_time(), |geometry| geometry.selection(node, tree, &self.layout, &self.text))
                .flatten();
        }
        if self.direct_rendering {
            return self.submitted()?.1.selection(node);
        }
        self.input_projection(tree, self.input_time()).rect(node, self.text.selection_rect(tree, &self.layout, node)?, true)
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
        if self.direct_rendering {
            return self.submitted()?.1.text_hit(node, pos);
        }
        self.text.hit_text(node, &self.layout, self.text_source_point(tree, node, pos, false)?)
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
        if self.direct_rendering {
            return self.submitted()?.1.scrollbar_hit(position).filter(|hit| tree.is_interactive(hit.key.node));
        }
        let projection = self.input_projection(tree, self.input_time());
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
        let focus = sample::ScrollbarFocus { hovered, dragged };
        let changed = std::mem::replace(&mut self.scrollbar_focus, focus) != focus;
        if self.direct_rendering { changed } else { self.emitter.set_scrollbar_focus(hovered, dragged) }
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
