//! Committed window state, geometry and interaction queries.

use super::*;

impl WindowRuntime {
    pub(crate) fn environment_scope(&self, node: NodeId) -> Option<ScopeId> {
        self.tree.is_live(node).then(|| self.node_scopes.get(&node).copied().unwrap_or(self.scope))
    }

    /// Whether the host is currently tracking an interactive size change.
    pub fn in_live_resize(&self) -> bool {
        self.live_resize
    }

    pub(crate) fn write<'a>(
        &'a self,
        world: &'a mut ReactiveWorld,
        scope: ScopeId,
        tasks: TaskSpawner,
        commands: &'a mut AppCommands,
    ) -> WriteCx<'a> {
        let mut write = world.write(scope, Some(self.id)).with_tasks(tasks).with_commands(commands);
        write.tree = Some(&self.tree);
        write.pointer = self.pointer_motion;
        write.engine = Some(&*self.engine);
        write
    }

    pub(crate) fn new(
        world: &mut ReactiveWorld,
        id: WindowId,
        tree_id: TreeId,
        options: WindowOptions,
        restored: Option<WindowGeometry>,
        engine: Box<dyn HostEngine>,
        root: WindowRoot,
    ) -> Self {
        let app_scope = world.root_scope();
        let root_env: crate::runtime::env::EnvSignals = world.context(app_scope).expect("the application did not install its environment");
        let scope = world.new_scope(app_scope);
        let mut build = world.build(scope, Some(id));
        let breakpoint_value = options.presentation.theme.breakpoint_of(options.viewport.size.width);
        let viewport_source = build.signal(options.viewport.clone());
        let geometry = restored.unwrap_or_else(|| options.initial_geometry());
        let geometry_source = build.signal(geometry);
        let chrome_source = build.signal(WindowChrome::default());
        let interaction = InteractionSignals::new(&mut build);
        let env = root_env.install_window(&mut build, &options.presentation.theme, &options.viewport, options.touch);
        let mut tree = Tree::new(tree_id, options.presentation.theme.clone());
        let mut pending = tree.initial_delta();
        pending.merge(tree.apply_runtime(RuntimeOp::SetViewportScale(options.viewport.scale)));
        pending.merge(tree.apply_runtime(RuntimeOp::SetViewportContext {
            breakpoint: breakpoint_value,
            width: options.viewport.size.width,
            touch: options.touch,
        }));
        Self {
            id,
            pending_presentation: None,
            presentation_published: false,
            options,
            scope,
            tx: tree.transaction(),
            transaction_delta: TreeDelta::default(),
            tree,
            shortcut_modifier: engine.shortcut_modifier(),
            frame_telemetry: None,
            frame_timings: Default::default(),
            engine,
            authoring: WindowAuthoring::default(),
            root: Some(root),
            work: MountWork::default(),
            arbiter: InteractionArbiter::default(),
            tooltip: HoverTooltip::default(),
            interaction,
            env,
            scrollbar_hovered: None,
            pointer_motion: None,
            viewport_rev: ViewportRev::default(),
            viewport_source,
            chrome_source,
            geometry_source,
            geometry,
            handlers: FxHashMap::default(),
            structures: FxHashMap::default(),
            bindings: FxHashMap::default(),
            node_scopes: FxHashMap::default(),
            element_scopes: FxHashMap::default(),
            agent_semantics: FxHashMap::default(),
            node_handles: FxHashMap::default(),
            feedback: Vec::new(),
            virtual_viewports: Vec::new(),
            frame_interval: Duration::ZERO,
            has_host_frame_interval: false,
            display_frame: None,
            frame_requests: FxHashSet::default(),
            reveal: Vec::new(),
            copy_rows: Vec::new(),
            copy_formats: Vec::new(),
            pending,
            staged: TreeDelta::default(),
            projection_open: false,
            force_project: true,
            live_resize: false,
            next_deadline: None,
            settled: None,
            last_commit: None,
            committed_at: None,
            observation_rev: 0,
            transaction_count: 0,
            handler_seq: 0,
            keyboard_open: false,
            scroll_engine: ScrollEngine::default(),
            text: TextInteraction::default(),
            back: None,
            edit: None,
        }
    }

    /// Whether a key has an authored shortcut in the settled window.
    pub fn has_shortcut(&self, event: KeyEvent) -> bool {
        self.settled.is_some() && self.authoring.has_shortcut(event, self.shortcut_modifier)
    }

    /// Register a window-owned handler for host close requests.
    pub fn on_close_request(&self, run: impl Fn(&mut WriteCx<'_>) -> bool + 'static) {
        self.authoring.set_close_request(self.scope, run);
    }

    pub fn id(&self) -> WindowId {
        self.id
    }
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    pub fn options(&self) -> &WindowOptions {
        &self.options
    }
    pub fn presentation(&self) -> &WindowPresentation {
        &self.options.presentation
    }
    pub fn window_geometry(&self) -> WindowGeometry {
        self.geometry
    }
    pub fn settled(&self) -> Option<WindowRev> {
        self.settled
    }
    pub fn observation_revision(&self) -> u64 {
        self.observation_rev
    }
    pub fn transaction_count(&self) -> u64 {
        self.transaction_count
    }
    pub fn back_target(&self) -> Option<TargetGuard> {
        self.named_command("navigation.back").map(|(node, _)| self.tree.guard(node))
    }

    pub(crate) fn named_command(&self, name: &str) -> Option<(NodeId, HandlerId)> {
        let command = |node| {
            let (_, handler) = self.tree.commands(node)?.commands.iter().find(|(candidate, _)| candidate.as_ref() == name)?;
            self.tree.is_shown(node).then_some((node, *handler))
        };
        let tree = &self.tree;
        std::iter::successors(tree.focus(), |&node| tree.logical_parent(node))
            .find_map(command)
            .or_else(|| std::iter::successors(tree.menu_command_opener(), |&node| tree.logical_parent(node)).find_map(command))
            .or_else(|| tree.subtree(tree.front_modal().unwrap_or(tree.root())).find_map(command))
    }

    pub fn handler_count(&self) -> usize {
        self.handlers.len()
    }
    /// Check that attached and parked tree handlers match their scope-owned closures.
    pub fn validate_handler_integrity(&self, world: &ReactiveWorld) -> bool {
        let mut count = 0;
        for (node, _) in self.tree.nodes().filter(|(node, _)| self.tree.is_live(*node) || self.tree.is_parked(*node)) {
            let handlers = self.tree.handlers(node).chain(
                self.tree.commands(node).into_iter().flat_map(|slot| slot.commands.iter()).map(|(_, id)| (HandlerKind::Command, *id)),
            );
            for (kind, id) in handlers {
                count += 1;
                if !self.handlers.get(&id).is_some_and(|handler| {
                    self.tree.node_ref(node) == handler.node && handler.kind == kind && world.is_scope_alive(handler.scope)
                }) {
                    return false;
                }
            }
        }
        count == self.handlers.len()
    }

    pub fn last_commit(&self) -> Option<&CommitOutput> {
        self.last_commit.as_ref()
    }

    pub fn committed_at(&self) -> Option<Duration> {
        self.committed_at
    }

    pub fn hit_test(&self, at: Point) -> Option<ContactTarget> {
        self.settled?;
        self.engine.hit_test(&self.tree, at)
    }

    pub fn hit_test_at(&self, at: Point, time: Duration) -> Option<ContactTarget> {
        self.settled?;
        self.engine.hit_test_at(&self.tree, at, time)
    }

    /// Whether analytic motion can change the answer to a host-side hit test.
    pub fn has_scroll_tracks(&self) -> bool {
        !self.scroll_engine.tracks.is_empty()
    }

    /// Whether a raw pointer move can cross the threshold for system drag-out.
    pub fn will_start_drag_out(&self, id: crate::model::input::PointerId, pos: Point) -> bool {
        self.arbiter.will_start_drag_out(&self.tree, id, pos)
    }

    /// Whether a burst at a fixed point can share one wheel hit test.
    pub fn can_coalesce_wheel(&self, pos: Point) -> bool {
        let Some(hit) = self.hit_test(pos).and_then(|target| target.hit.node()) else { return false };
        let tree = &self.tree;
        let mut chain = std::iter::successors(Some(hit), |&node| tree.physical_parent(node)).filter(|&node| tree.scroll(node).is_some());
        let Some(port) = chain.next() else { return true };
        // Nested scrollports can move under the pointer or receive different portions of each delta.
        if chain.next().is_some() || tree.scroll_nodes().any(|node| node != port && tree.is_within(node, port)) {
            return false;
        }
        // Feedback within the port, including virtual row measurements, settles at the net offset.
        // External geometry can reposition the port or change which port owns the hit.
        !self.feedback.iter().any(|binding| {
            matches!(
                binding.signal,
                FeedbackSignal::Geometry(_)
                    | FeedbackSignal::LayoutBounds(_)
                    | FeedbackSignal::VirtualViewport(_)
                    | FeedbackSignal::VirtualRowSize(_)
            ) && matches!(binding.node, NodeRef::Existing { id, .. } if tree.is_live(id) && !tree.is_within(id, port))
        })
    }

    /// Find the nearest interactive drop receiver at a point in window coordinates.
    /// Use its guard when dispatching a host file drop.
    pub fn file_drop_target(&self, at: Point) -> Option<TargetGuard> {
        let hit = self.hit_test(at)?.hit;
        let node = hit.node().filter(|_| self.tree.contains_target(hit))?;
        std::iter::successors(Some(node), |&node| self.tree.logical_parent(node))
            .map(|node| self.tree.guard(node))
            .find(|&target| self.file_drop_handler(target).is_some())
    }

    pub(crate) fn file_drop_handler(&self, target: TargetGuard) -> Option<HandlerId> {
        self.settled?;
        let node = target.node().filter(|_| self.tree.contains_target(target))?;
        self.tree.handler(node, HandlerKind::FileDrop).filter(|_| self.tree.is_interactive(node))
    }

    pub fn caret_rect(&self, node: NodeId) -> Option<crate::model::geometry::Rect> {
        self.settled?;
        self.engine.caret_rect(&self.tree, node)
    }

    pub fn selection_rect(&self, node: NodeId) -> Option<crate::model::geometry::Rect> {
        self.settled?;
        self.engine.selection_rect(&self.tree, node)
    }

    pub fn geometry(&self, node: NodeId) -> Option<LayoutBox> {
        self.settled?;
        self.engine.geometry(node)
    }

    /// Text truncation reported by the current settled host layout.
    pub fn clipped_text(&self) -> Vec<(NodeId, TextClip)> {
        self.settled.map_or_else(Vec::new, |_| self.engine.clipped_text(&self.tree))
    }

    /// Resolve context for a live node and identify the scope that provided the value.
    pub fn node_env<K: crate::runtime::EnvKey>(&self, world: &ReactiveWorld, node: NodeId) -> Option<(ScopeId, K::Value)> {
        if !self.tree.is_live(node) {
            return None;
        }
        let node = self.tree.link(node).and_then(|_| self.tree.physical_parent(node)).unwrap_or(node);
        let scope = self.node_scopes.get(&node).copied().unwrap_or(self.scope);
        crate::runtime::env::custom_source::<K>(world, scope)
    }

    pub(crate) fn stage_change(&mut self, node: NodeRef, change: NodeChange) {
        if let NodeChange::Overlay(overlay) = &change {
            let owner = overlay.mount.map(|(owner, _)| owner);
            if self.work.portal_owners.insert(node, owner) != Some(owner) {
                self.work.retirement_cache.get_mut().changed_ancestry(node);
            }
        }
        if let NodeRef::Existing { id, .. } = node
            && let Some(edit) = &mut self.edit
            && edit.node == id
        {
            match change {
                NodeChange::EditorValue(value) => {
                    edit.staged = Some(value);
                    return;
                }
                NodeChange::EditorRichText(rich) => {
                    edit.rich = Some(rich);
                    return;
                }
                _ => {}
            }
        }
        if matches!(change, NodeChange::Style(_))
            && let Some(animation) = crate::runtime::animation::current()
        {
            self.tx.animate(node, animation);
        }
        self.tx.change(node, change);
    }

    pub(crate) fn propose_edit(&mut self, node: NodeId, proposal: EditorProposal) {
        self.edit = Some(PendingEdit { node, proposal, staged: None, rich: None });
    }

    pub(crate) fn is_retiring(&self, node: NodeRef) -> bool {
        if self.work.retire_nodes.is_empty() {
            return false;
        }
        self.work
            .retirement_cache
            .borrow_mut()
            .find(
                node,
                |node| self.work.retire_nodes.contains(&node),
                |node| {
                    let physical = match node {
                        NodeRef::Existing { id, .. } => {
                            self.tree.physical_parent(id).or_else(|| self.tree.parked_owner(id)).map(|id| self.tree.node_ref(id))
                        }
                        NodeRef::Pending(_) => None,
                    };
                    let owner = self.work.portal_owners.get(&node).copied().unwrap_or_else(|| match node {
                        NodeRef::Existing { id, .. } => {
                            self.tree.overlay(id).and_then(|slot| slot.mount).map(|mount| self.tree.node_ref(mount.owner))
                        }
                        NodeRef::Pending(_) => None,
                    });
                    [self.work.parents.get(&node).copied().or(physical), owner]
                },
            )
            .is_some()
    }

    pub(crate) fn scope_is_retiring(&self, world: &ReactiveWorld, scope: ScopeId) -> bool {
        self.work.retire_scopes.iter().any(|&ancestor| world.scope_is_within(scope, ancestor))
    }

    pub(crate) fn discard_retiring_allocations(&mut self, world: &ReactiveWorld) {
        self.retire_virtual_viewports(world);
        let preview_root =
            self.authoring.has_input_mode_previews && world.context::<crate::runtime::env::InputModePreview>(self.scope).is_some();
        let mut created = std::mem::take(&mut self.work.created);
        created.retain(|&(scope, node)| {
            let retiring_node = self.is_retiring(node.into());
            if retiring_node || self.scope_is_retiring(world, scope) {
                self.tx.discard(node);
                if self.work.retire_nodes.insert(node.into()) && !retiring_node {
                    self.work.retirement_cache.get_mut().clear();
                }
                return false;
            }
            preview_root || scope != self.scope
        });
        self.work.created = created;
    }

    fn retire_virtual_viewports(&mut self, world: &ReactiveWorld) {
        if self.virtual_viewports.is_empty() || (self.work.retire_scopes.is_empty() && self.work.retire_nodes.is_empty()) {
            return;
        }
        let mut live = Vec::new();
        let mut ending = Vec::new();
        for (scope, node) in std::mem::take(&mut self.virtual_viewports) {
            if self.scope_is_retiring(world, scope) || self.is_retiring(node) {
                ending.push(node);
            } else {
                live.push((scope, node));
            }
        }
        ending.sort_unstable_by_key(|node| match node {
            NodeRef::Existing { id, .. } => Some(*id),
            NodeRef::Pending(_) => None,
        });
        ending.dedup();
        for node in ending {
            let NodeRef::Existing { id, .. } = node else { continue };
            if self.is_retiring(node) {
                continue;
            }
            for &child in self.tree.parked_children(id) {
                let child = self.tree.node_ref(child);
                self.work.retire_nodes.insert(child);
                self.tx.retire(child, Retirement::Destroy);
                self.work.retirement_cache.get_mut().clear();
            }
            if !live.iter().any(|&(_, active)| active == node) {
                self.tx.change(node, NodeChange::VirtualExtent(None));
            }
        }
        self.virtual_viewports = live;
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        self.force_project
            || self.projection_open
            || !self.pending.is_empty()
            || !self.pending.diagnostics.is_empty()
            || self.pending_presentation.is_some()
            || self.root.is_some()
            || !self.tx.is_empty()
            || !self.work.before.is_empty()
            || !self.work.after.is_empty()
            || !self.work.retire_scopes.is_empty()
            || !self.work.bindings.is_empty()
            || !self.work.structures.is_empty()
    }

    pub(crate) fn apply(&mut self, op: RuntimeOp) {
        let delta = self.tree.apply_runtime(op);
        self.merge_delta(delta);
    }

    pub(crate) fn finish_exit(&mut self, world: &mut ReactiveWorld, ticket: crate::model::identity::ExitTicket) {
        let delta = self.tree.apply_runtime(RuntimeOp::FinishExit(ticket));
        self.invalidate_node_handles(world, &delta);
        self.merge_delta(delta);
    }

    pub(crate) fn set_style_preferences(&mut self, preferences: &SystemPreferences) {
        let delta = self.tree.set_system_preferences(preferences);
        self.merge_delta(delta);
    }

    fn merge_delta(&mut self, mut delta: TreeDelta) {
        self.merge_delta_from(&mut delta);
    }

    pub(super) fn merge_delta_from(&mut self, delta: &mut TreeDelta) {
        for retired in &delta.retired {
            if let RetiredNode::Destroyed(node) = retired {
                self.node_scopes.remove(node);
                if !self.agent_semantics.is_empty() {
                    self.agent_semantics.remove(node);
                }
                if let Some(scope) = self.element_scopes.remove(node) {
                    self.work.retire_scopes.push(scope);
                }
            }
        }
        delta.release_retired_values();
        self.pending.merge_from(delta);
    }

    pub(super) fn next_handler(&mut self) -> HandlerId {
        self.handler_seq = self.handler_seq.checked_add(1).expect("handler id exhausted");
        HandlerId(self.handler_seq)
    }
}
