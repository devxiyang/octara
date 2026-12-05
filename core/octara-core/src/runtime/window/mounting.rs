//! Build and stage authored window content.

use super::*;

impl MountCx<'_> {
    pub fn scope(&self) -> ScopeId {
        self.scope
    }
    pub fn tree_id(&self) -> TreeId {
        self.window.tree.id()
    }
    pub fn root(&self) -> NodeRef {
        self.window.tree.node_ref(self.window.tree.root())
    }
    pub fn overlay_root(&self) -> NodeRef {
        self.window.tree.node_ref(self.window.tree.overlay_root())
    }

    /// Resolve a mounted node that will survive the current transaction.
    pub fn live_node(&self, id: NodeId) -> Option<NodeRef> {
        let node = self.window.tree.node_ref(id);
        (self.window.tree.is_live(id) && !self.window.is_retiring(node)).then_some(node)
    }

    pub fn build<R>(&mut self, f: impl FnOnce(&mut BuildCx<'_>) -> R) -> R {
        let mut cx = self
            .world
            .build(self.scope, Some(self.window.id))
            .with_tasks(self.tasks.clone())
            .with_viewport(self.window.viewport_source.read_only())
            .with_window_metrics(self.window.chrome_source.read_only(), self.window.geometry_source.read_only())
            .with_interaction(self.window.interaction)
            .with_window_resources(self.window.scope, &self.window.tree, self.window.engine.text_pre_shaper())
            .with_authoring(&mut self.window.authoring);
        f(&mut cx)
    }

    pub fn with_scope<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> (ScopeId, R) {
        let child = self.world.new_scope(self.scope);
        self.in_scope(child, f)
    }

    pub fn with_named_scope<R>(&mut self, key: &str, f: impl FnOnce(&mut Self) -> R) -> (ScopeId, R) {
        let child = self.world.new_keyed_scope(self.scope, key);
        self.in_scope(child, f)
    }

    fn in_scope<R>(&mut self, child: ScopeId, f: impl FnOnce(&mut Self) -> R) -> (ScopeId, R) {
        let outer = std::mem::replace(&mut self.scope, child);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.scope = outer;
        match result {
            Ok(value) => (child, value),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    pub fn retire_scope(&mut self, scope: ScopeId) {
        self.window.work.retire_scopes.push(scope);
    }

    #[doc(hidden)]
    pub fn with_element_scope(&mut self, mount: impl FnOnce(&mut Self) -> NodeRef) -> NodeRef {
        let (scope, node) = self.with_scope(mount);
        let NodeRef::Pending(pending) = node else { unreachable!("an element scope owns a newly mounted node") };
        self.window.work.element_scopes.push((scope, pending));
        node
    }

    #[doc(hidden)]
    pub fn configure_element_environment(&mut self, overrides: crate::runtime::EnvOverrides) -> crate::runtime::Env {
        self.build(|build| build.override_env(overrides))
    }

    #[doc(hidden)]
    pub fn configure_element_theme(&mut self, configure: impl FnMut(&mut ReadCx<'_>, &mut Theme) + 'static) -> crate::runtime::Env {
        self.build(|build| build.derive_theme(configure))
    }

    #[doc(hidden)]
    pub fn configure_element_disabled(&mut self, condition: impl FnMut(&mut ReadCx<'_>) -> bool + 'static) -> crate::runtime::Env {
        self.build(|build| build.inherit_disabled(condition))
    }

    pub fn create(&mut self, spec: NodeSpec) -> PendingNode {
        let node = self.window.tx.create(spec);
        if let Some(animation) = crate::runtime::animation::current() {
            self.window.tx.animate(node.into(), animation);
        }
        self.window.work.created.push((self.scope, node));
        node
    }

    pub fn place(&mut self, parent: impl Into<NodeRef>, index: usize, child: impl Into<NodeRef>) {
        let (parent, child) = (parent.into(), child.into());
        let work = &mut self.window.work;
        work.parked.remove(&child);
        if work.parents.insert(child, parent) != Some(parent) {
            work.retirement_cache.get_mut().changed_ancestry(child);
        }
        if let Some(&position) = work.place_by_child.get(&child) {
            work.places[position] = (parent, index, child);
        } else {
            work.place_by_child.insert(child, work.places.len());
            work.places.push((parent, index, child));
        }
    }

    pub fn change(&mut self, node: impl Into<NodeRef>, change: NodeChange) {
        self.window.stage_change(node.into(), change);
    }

    /// Retain a mounted virtual slot if it can leave the active platform topology.
    pub fn can_park(&self, node: NodeRef) -> bool {
        matches!(node, NodeRef::Existing { tree, id }
            if tree == self.tree_id() && self.window.tree.can_park(id) && !self.window.is_retiring(node))
    }

    /// Detach a virtual slot without disposing the building scope.
    pub fn park(&mut self, node: NodeRef) {
        debug_assert!(self.can_park(node));
        self.window.work.parked.insert(node);
    }

    /// Preserve a virtual viewport's anchor as its slot coordinates change.
    pub fn adjust_virtual_scroll(&mut self, node: impl Into<NodeRef>, delta: Vec2) {
        self.window.work.virtual_scroll_shifts.entry(node.into()).or_default().0 = delta;
    }

    /// Restore a saved position and whether it should continue following the tail.
    pub fn restore_virtual_scroll(&mut self, node: impl Into<NodeRef>, delta: Vec2, follow_tail: bool) {
        self.window.work.virtual_scroll_shifts.insert(node.into(), (delta, Some(follow_tail)));
    }

    /// Own the virtual viewport for the lifetime of the current building scope.
    pub fn own_virtual_viewport(&mut self, node: impl Into<NodeRef>) {
        self.window.virtual_viewports.push((self.scope, node.into()));
    }

    /// The cadence for this window's frame-budgeted work.
    pub fn frame_interval(&self) -> Duration {
        self.window.frame_interval()
    }

    /// Identifies budget periods on the app clock.
    pub fn frame_time(&self) -> Duration {
        if let Some(frame) = self.window.display_frame {
            return frame;
        }
        let now = self.tasks.now();
        let remainder = now.as_nanos() % self.frame_interval().as_nanos();
        now - Duration::new((remainder / 1_000_000_000) as u64, (remainder % 1_000_000_000) as u32)
    }

    /// Notify a scoped observer on the next display frame or simulation deadline.
    pub fn request_next_frame(&mut self, trigger: Trigger) {
        if self.window.display_frame.is_some() {
            self.window.frame_requests.insert(trigger);
            return;
        }
        let deadline = self.frame_time().saturating_add(self.frame_interval());
        self.build(|build| {
            build.spawn("Virtual viewport mount", move |task| async move {
                task.sleep_until(deadline).await;
                task.write(|write| write.notify(trigger));
            });
        });
    }

    pub fn set_if_changed<T: PartialEq + 'static>(&mut self, signal: Signal<T>, value: T) -> bool {
        self.world.write(self.scope, Some(self.window.id)).set_if_changed(signal, value)
    }

    pub fn retire(&mut self, node: impl Into<NodeRef>, mode: Retirement) {
        let node = node.into();
        let work = &mut self.window.work;
        let inserted = work.retire_nodes.insert(node);
        if inserted {
            work.retirement_cache.get_mut().clear();
        }
        if inserted || mode == Retirement::Destroy {
            let mut mode = mode;
            if let Some(animation) = crate::runtime::animation::current() {
                if animation.animation == crate::model::motion::Animation::None {
                    mode = Retirement::Destroy;
                } else {
                    self.window.tx.animate(node, animation);
                }
            }
            self.window.tx.retire(node, mode);
        }
    }

    pub fn cancel_exit(&mut self, node: NodeRef) {
        let exiting = matches!(node, NodeRef::Existing { tree, id }
            if tree == self.window.tree.id() && self.window.tree.node(id).is_some_and(|core| core.flags.contains(crate::tree::NodeFlags::EXITING)));
        if exiting || self.window.work.retire_nodes.contains(&node) {
            self.retire(node, Retirement::Destroy);
        }
    }

    #[doc(hidden)]
    pub fn register_semantics(&mut self, node: NodeRef, mut semantics: AgentSemantics) {
        for action in &mut semantics.actions {
            action.in_scope(self.scope);
        }
        self.window.work.agent_semantics.push((node, semantics));
    }

    pub fn bind(&mut self, node: impl Into<NodeRef>, mut read: impl FnMut(&mut ReadCx<'_>) -> NodeChange + 'static) {
        self.bind_changes(node, move |cx| vec![read(cx)]);
    }

    pub fn bind_changes(&mut self, node: impl Into<NodeRef>, read: impl FnMut(&mut ReadCx<'_>) -> Vec<NodeChange> + 'static) {
        self.window.work.bindings.push((self.scope, ScopedBinding { node: node.into(), call: Box::new(read) }));
    }

    pub fn structure<S: PartialEq + 'static>(
        &mut self,
        read: impl FnMut(&mut ReadCx<'_>) -> S + 'static,
        build: impl FnMut(&mut MountCx<'_>, &S) + 'static,
    ) {
        self.window.work.structures.push((self.scope, Box::new(Region { previous: None, read, build })));
    }

    /// Make a structural source subscribe to reactive values allocated by its current build.
    pub fn refresh_current_structure(&mut self) {
        if let Some(observer) = self.current_structure {
            self.world.invalidate_observer(observer);
        }
    }

    pub fn before_commit(&mut self, f: impl FnOnce(&mut MountCx<'_>) + 'static) {
        self.before_commit_in(self.scope, f);
    }

    pub fn before_commit_in(&mut self, owner: ScopeId, f: impl FnOnce(&mut MountCx<'_>) + 'static) {
        self.window.work.before.push((owner, Box::new(f)));
    }

    pub fn after_commit(&mut self, f: impl FnOnce(&TreeReceipt) + 'static) {
        self.window.work.after.push(Box::new(f));
    }

    pub fn handle(
        &mut self,
        node: impl Into<NodeRef>,
        kind: HandlerKind,
        call: impl Fn(&mut WriteCx<'_>, &HandlerEvent<'_>) -> HandlerOutcome + 'static,
    ) -> HandlerId {
        let node = node.into();
        let id = self.window.next_handler();
        self.window.handlers.insert(id, ScopedHandler { node, kind, scope: self.scope, call: Box::new(call) });
        self.change(node, NodeChange::Handler { kind, id: Some(id) });
        id
    }

    pub fn on(
        &mut self,
        node: impl Into<NodeRef>,
        kind: HandlerKind,
        call: impl Fn(&mut WriteCx<'_>, &HandlerEvent<'_>) + 'static,
    ) -> HandlerId {
        self.handle(node, kind, move |write, event| {
            call(write, event);
            HandlerOutcome::default()
        })
    }

    pub fn on_command(
        &mut self,
        node: impl Into<NodeRef>,
        name: impl Into<Arc<str>>,
        call: impl Fn(&mut WriteCx<'_>) + 'static,
    ) -> HandlerId {
        self.handle_command(node, name, move |write| {
            call(write);
            HandlerOutcome { consumed: true, ..Default::default() }
        })
    }

    /// Registers a named command whose handler reports whether it consumed the invocation.
    pub fn handle_command(
        &mut self,
        node: impl Into<NodeRef>,
        name: impl Into<Arc<str>>,
        call: impl Fn(&mut WriteCx<'_>) -> HandlerOutcome + 'static,
    ) -> HandlerId {
        let node = node.into();
        let name = name.into();
        let id = self.window.next_handler();
        self.window
            .handlers
            .insert(id, ScopedHandler { node, scope: self.scope, kind: HandlerKind::Command, call: Box::new(move |write, _| call(write)) });
        let slot = self.window.work.commands.entry(node).or_default();
        slot.commands.retain(|(candidate, _)| *candidate != name);
        slot.commands.push((name, id));
        id
    }

    pub fn key_context(&mut self, node: impl Into<NodeRef>, name: impl Into<Arc<str>>) {
        self.window.work.commands.entry(node.into()).or_default().key_context = Some(name.into());
    }

    pub fn observe_geometry(&mut self, node: impl Into<NodeRef>, signal: Signal<Option<LayoutBox>>) {
        let node = node.into();
        self.change(node, NodeChange::DemandBounds);
        self.window.feedback.push(ScopedFeedback { node, scope: self.scope, signal: FeedbackSignal::Geometry(signal) });
    }

    pub fn observe_layout_bounds(&mut self, node: impl Into<NodeRef>, signal: Signal<Option<Rect>>) {
        let node = node.into();
        self.change(node, NodeChange::DemandBounds);
        self.window.feedback.push(ScopedFeedback { node, scope: self.scope, signal: FeedbackSignal::LayoutBounds(signal) });
    }

    pub fn observe_image_state(&mut self, node: impl Into<NodeRef>, signal: Signal<crate::model::image::ImageState>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::Media(signal) });
    }

    pub fn observe_composition(&mut self, node: impl Into<NodeRef>, signal: Signal<bool>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::Composition(signal) });
    }

    pub fn observe_editor(&mut self, node: impl Into<NodeRef>, signal: Signal<Option<EditorState>>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::Editor(signal) });
    }

    pub fn observe_scroll(&mut self, node: impl Into<NodeRef>, signal: Signal<Vec2>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::Scroll(signal) });
    }

    #[doc(hidden)]
    pub fn observe_virtual_viewport(&mut self, node: NodeRef, signal: Signal<Option<VirtualViewportSample>>) {
        self.change(node, NodeChange::DemandBounds);
        self.window.feedback.push(ScopedFeedback { node, scope: self.scope, signal: FeedbackSignal::VirtualViewport(signal) });
    }

    #[doc(hidden)]
    pub fn observe_virtual_row_size(&mut self, node: NodeRef, signal: Signal<Option<Size>>) {
        self.change(node, NodeChange::DemandBounds);
        self.window.feedback.push(ScopedFeedback { node, scope: self.scope, signal: FeedbackSignal::VirtualRowSize(signal) });
    }

    /// Publish scroll state when the logical offset leaves the authored window.
    pub fn observe_scroll_window(
        &mut self,
        node: impl Into<NodeRef>,
        window: impl Into<ReadSignal<ScrollWindow>>,
        signal: Signal<crate::model::scroll::ScrollState>,
    ) {
        let signal = FeedbackSignal::ScrollWindow(ScrollWindowSubscription { window: window.into(), signal });
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal });
        self.window.force_project = true;
    }

    /// Retain the latest reconciled scroll sample without scheduling reactive work.
    pub fn observe_scroll_snapshot(&mut self, node: impl Into<NodeRef>, snapshot: ScopedState<ScrollSnapshot>) {
        let node = node.into();
        if let NodeRef::Existing { id, .. } = node
            && let Some(state) = self.window.scroll_snapshot_at(id, self.tasks.now())
        {
            *self.scoped_state_mut(snapshot).expect("live scroll snapshot") = state;
        }
        let signal = FeedbackSignal::ScrollSnapshot(snapshot);
        self.window.feedback.push(ScopedFeedback { node, scope: self.scope, signal });
        self.window.force_project = true;
    }

    pub fn observe_scroll_state(&mut self, node: impl Into<NodeRef>, signal: Signal<ScrollState>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::ScrollState(signal) });
        self.window.force_project = true;
    }

    pub fn observe_scroll_anchor(&mut self, node: impl Into<NodeRef>, signal: Signal<Option<NodeId>>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::ScrollAnchor(signal) });
    }

    pub fn observe_pinned(&mut self, node: impl Into<NodeRef>, signal: Signal<bool>) {
        self.window.feedback.push(ScopedFeedback { node: node.into(), scope: self.scope, signal: FeedbackSignal::Pinned(signal) });
    }

    /// Register a virtual section's ordered interior rows for document selection copy.
    /// Return `None` when the endpoints belong to another section, or an error when
    /// any unmounted interior row has no copy source.
    pub fn on_copy_rows(
        &mut self,
        node: impl Into<NodeRef>,
        markdown: bool,
        copy: impl Fn(&mut ReadCx<'_>, NodeId, NodeId, bool) -> Option<Result<Vec<CopyRow>, ()>> + 'static,
    ) {
        self.window.copy_rows.push(ScopedCopyRows { node: node.into(), scope: self.scope, markdown, call: Box::new(copy) });
    }

    pub fn on_copy_selection(
        &mut self,
        node: impl Into<NodeRef>,
        format: impl Fn(&mut ReadCx<'_>, &[CopiedText]) -> Option<String> + 'static,
    ) {
        self.on_copy_format(node, None, format);
    }

    pub fn on_copy_format(
        &mut self,
        node: impl Into<NodeRef>,
        kind: Option<crate::model::input::CopyFormat>,
        format: impl Fn(&mut ReadCx<'_>, &[CopiedText]) -> Option<String> + 'static,
    ) {
        self.window.copy_formats.push(ScopedCopyFormat { node: node.into(), scope: self.scope, kind, format: Box::new(format) });
    }

    pub fn on_reveal<K: 'static>(&mut self, node: impl Into<NodeRef>, reveal: impl Fn(&mut WriteCx<'_>, &K, Vec2) + 'static) {
        let call = Box::new(move |write: &mut WriteCx<'_>, key: &dyn std::any::Any, offset| {
            if let Some(key) = key.downcast_ref::<K>() {
                reveal(write, key, offset);
            }
        });
        self.window.reveal.push(ScopedReveal { node: node.into(), scope: self.scope, call });
    }
}
