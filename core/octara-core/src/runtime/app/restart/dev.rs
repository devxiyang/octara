//! Capture and apply transient state for a debug app's development restart.

use super::{DevRestartState, FocusState, NodeIdentity, RestartState, ScrollState, SelectionState, WindowState};
use crate::model::input::{EditorEvent, HostReply};
use crate::model::style::State;
use crate::model::text::TextContentType;
use crate::runtime::app::{AppCommand, AppRuntime, Input};
use crate::runtime::cycle::AppError;
use crate::runtime::window::{WindowId, WindowRuntime};
use crate::tree::editor::{EditorSession, EditorState};
use crate::tree::{NodeId, Tree};
use std::time::Duration;

impl AppRuntime {
    /// Export persisted state, geometry, and transient UI state for a development restart.
    pub fn export_dev_restart(&self) -> RestartState {
        let mut state = self.export_persisted();
        let mut dev = DevRestartState::default();
        for window in self.windows.values() {
            let key = window.options.persistence_key.as_deref();
            if self.restart_window(key).is_none() {
                continue;
            }
            let saved = WindowState::capture(window, self.now());
            if saved.scroll.is_empty() && saved.focus.is_none() {
                continue;
            }
            if let Some(key) = key {
                dev.windows.insert(key.to_owned(), saved);
            } else {
                dev.single_window = Some(saved);
            }
        }
        if !dev.windows.is_empty() || dev.single_window.is_some() {
            state.dev = Some(Box::new(dev));
        }
        state
    }

    /// Import persisted values before startup and return the dev handoff for the mounted windows.
    #[doc(hidden)]
    pub fn prepare_dev_restart(&mut self, mut saved: RestartState) -> Option<Box<DevRestartState>> {
        let dev = saved.dev.take();
        if !self.import_persisted(saved) {
            return None;
        }
        dev
    }

    /// Apply a prepared development handoff after the startup windows have mounted.
    #[doc(hidden)]
    pub fn apply_dev_restart(&mut self, saved: DevRestartState) -> Result<(), AppError> {
        let windows: Vec<_> = saved
            .windows
            .iter()
            .map(|(key, state)| (Some(key.as_str()), state))
            .chain(saved.single_window.as_ref().map(|state| (None, state)))
            .filter_map(|(key, state)| Some((self.restart_window(key)?.id, state)))
            .collect();

        // Restoring the scrollports first can mount a focused row in a virtual list.
        self.restore_scrolls(&windows)?;
        for &(window, state) in &windows {
            if let Some(focus) = &state.focus {
                self.restore_focus(window, focus)?;
            }
        }
        // Projection may reveal keyboard focus. Preserve the captured scroll position.
        self.restore_scrolls(&windows)
    }

    fn restart_window(&self, key: Option<&str>) -> Option<&WindowRuntime> {
        if key.is_none() && self.windows.len() != 1 {
            return None;
        }
        let mut matches = self.windows.values().filter(|window| window.options.persistence_key.as_deref() == key);
        let window = matches.next()?;
        matches.next().is_none().then_some(window)
    }

    fn restore_scrolls(&mut self, windows: &[(WindowId, &WindowState)]) -> Result<(), AppError> {
        let mut changed = false;
        for &(window, saved) in windows {
            let Some(runtime) = self.windows.get(&window) else { continue };
            for scroll in &saved.scroll {
                let Some(node) = scroll.node.resolve(&runtime.tree) else { continue };
                if scroll.offset.x.is_finite()
                    && scroll.offset.y.is_finite()
                    && runtime.scroll_state_at(node, self.now()).is_some_and(|current| current.offset != scroll.offset)
                {
                    self.commands.queued.push_back(AppCommand::Scroll { window, node, offset: scroll.offset });
                    changed = true;
                }
            }
        }
        if changed {
            self.run_cycle(None)?;
        }
        Ok(())
    }

    fn restore_focus(&mut self, window: WindowId, saved: &FocusState) -> Result<(), AppError> {
        let Some(runtime) = self.windows.get(&window) else { return Ok(()) };
        let tree = &runtime.tree;
        let Some(node) = saved.node.resolve(tree).filter(|&node| tree.is_focusable(node)) else { return Ok(()) };
        let target = Some(tree.guard(node));
        self.dispatch(window, Input::Host(HostReply::FocusChanged { target, visible: saved.visible }))?;

        let Some(selection) = saved.selection else { return Ok(()) };
        let Some(tree) = self.windows.get(&window).map(|runtime| &runtime.tree) else { return Ok(()) };
        let Some(session) =
            EditorSession::active(tree).filter(|session| session.id().node == node && saved.node.resolve(tree) == Some(node))
        else {
            return Ok(());
        };
        let Some(editor) = restartable_editor(&session).filter(|_| session.editor().rope().len() == selection.bytes) else {
            return Ok(());
        };
        let event = EditorEvent::Select { session: editor.session, expected_rev: editor.revision, selection: selection.offsets };
        self.dispatch(window, Input::Editor(event))?;
        Ok(())
    }
}

impl WindowState {
    fn capture(window: &WindowRuntime, now: Duration) -> Self {
        let tree = &window.tree;
        let mut scroll: Vec<_> = tree
            .scroll_nodes()
            .filter_map(|node| {
                let node_identity = NodeIdentity::capture(tree, node)?;
                let offset = window.scroll_state_at(node, now)?.offset;
                (offset.x.is_finite() && offset.y.is_finite()).then_some(ScrollState { node: node_identity, offset })
            })
            .collect();
        scroll.sort_unstable_by(|a, b| a.node.cmp(&b.node));
        let focus = tree.focus().and_then(|node| {
            let identity = NodeIdentity::capture(tree, node)?;
            let visible = tree.node(node)?.state.contains(State::FOCUS_VISIBLE);
            let selection = EditorSession::active(tree).and_then(|session| {
                let editor = restartable_editor(&session)?;
                Some(SelectionState { bytes: session.editor().rope().len(), offsets: editor.selection })
            });
            Some(FocusState { node: identity, visible, selection })
        });
        Self { scroll, focus }
    }
}

impl NodeIdentity {
    fn capture(tree: &Tree, node: NodeId) -> Option<Self> {
        let provenance = tree.provenance(node)?;
        provenance
            .id
            .as_ref()
            .map(|id| Self::Id(id.to_string()))
            .filter(|id| id.resolve(tree) == Some(node))
            .or_else(|| provenance.test_id.as_ref().map(|id| Self::TestId(id.to_string())).filter(|id| id.resolve(tree) == Some(node)))
    }

    fn resolve(&self, tree: &Tree) -> Option<NodeId> {
        let node = match self {
            Self::Id(id) => {
                let [node] = tree.named_nodes(id) else { return None };
                (tree.provenance(*node)?.id.as_deref() == Some(id)).then_some(*node)?
            }
            Self::TestId(id) => {
                let [node] = tree.test_ids(id) else { return None };
                *node
            }
        };
        tree.is_shown(node).then_some(node)
    }
}

fn restartable_editor(session: &EditorSession<'_>) -> Option<EditorState> {
    let state = session.state()?;
    let content = session.editor().input_traits.content_type;
    (!state.composing && !matches!(content, TextContentType::Password | TextContentType::NewPassword | TextContentType::OneTimeCode))
        .then_some(state)
}
