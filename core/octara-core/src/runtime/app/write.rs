//! App and window commands available to an authoring write capability.

use super::{AppCommand, HostCommand, PresentationUpdate};
use crate::model::ask::{Answer, Ask, PrintDocument, PrintOutcome, ServiceError, ServiceOutcome, ServiceRequest};
use crate::model::geometry::Vec2;
use crate::model::identity::{NativeId, WindowId};
use crate::model::input::{DragItem, EditorCommand, EditorEvent, TextEdit};
use crate::model::native::TypedNativeCommand;
use crate::model::theme::Theme;
use crate::model::window::{StatusBarStyle, UserAttention, WindowGeometryRequest, WindowLevel, WindowMaterial, WindowPresentation};
use crate::runtime::cx::WriteCx;
use crate::runtime::window::{MountCx, WindowOptions};
use crate::tree::NodeId;
use crate::tree::editor::{EditorSession, EditorState};
use std::ops::Range;
use std::sync::Arc;

impl WriteCx<'_> {
    pub fn request_window(&mut self, options: WindowOptions, root: impl FnOnce(&mut MountCx<'_>) + 'static) -> WindowId {
        let commands = self.commands();
        let id = commands.windows.insert(());
        commands.queued.push_back(AppCommand::Open { id, options: Box::new(options), root: Box::new(root) });
        id
    }

    pub fn close_window(&mut self, id: WindowId) {
        self.commands().queued.push_back(AppCommand::Close(id));
    }

    pub fn set_window_title(&mut self, title: impl Into<Arc<str>>) {
        self.update_window_presentation(PresentationUpdate::Title(title.into()));
    }

    pub fn set_window_theme(&mut self, theme: Theme) {
        self.update_window_presentation(PresentationUpdate::Theme(Box::new(theme)));
    }

    pub fn set_window_material(&mut self, material: WindowMaterial) {
        self.update_window_presentation(PresentationUpdate::Material(material));
    }

    /// Set the iOS status bar style for the current window.
    pub fn set_window_status_bar(&mut self, status_bar: StatusBarStyle) {
        self.update_window_presentation(PresentationUpdate::StatusBar(status_bar));
    }

    /// Set the desktop stacking priority of the current window.
    pub fn set_window_level(&mut self, level: WindowLevel) {
        self.update_window_presentation(PresentationUpdate::Level(level));
    }

    #[doc(hidden)]
    pub fn start_drag_out(&mut self, items: Vec<DragItem>, contact: Option<crate::model::input::PointerId>) -> bool {
        if let Some(window) = self.window_id().filter(|_| !items.is_empty()) {
            let command = HostCommand::StartDragOut { window, contact, items };
            self.commands().queued.push_back(AppCommand::WindowControl { window, command });
            true
        } else {
            false
        }
    }

    pub fn set_window_presentation(&mut self, presentation: WindowPresentation) {
        self.update_window_presentation(PresentationUpdate::All(Box::new(presentation)));
    }

    fn update_window_presentation(&mut self, update: PresentationUpdate) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::WindowPresentation { window, update });
        }
    }

    /// Set the application's platform badge label, or clear it with `None`.
    pub fn set_app_badge(&mut self, badge: Option<Arc<str>>) {
        self.commands().queued.push_back(AppCommand::SetAppBadge(badge));
    }

    /// Request platform attention for the current window, or the application's active window.
    pub fn request_user_attention(&mut self, attention: UserAttention) {
        let window = self.window_id();
        self.commands().queued.push_back(AppCommand::RequestUserAttention { window, attention });
    }

    pub fn set_window_geometry(&mut self, geometry: WindowGeometryRequest) {
        self.window_control(|window| HostCommand::SetWindowGeometry { window, geometry });
    }

    pub fn focus_window(&mut self, window: WindowId) {
        self.commands().queued.push_back(AppCommand::WindowControl { window, command: HostCommand::FocusWindow { window } });
    }

    pub fn minimize_window(&mut self) {
        self.window_control(|window| HostCommand::MinimizeWindow { window });
    }

    pub fn toggle_maximize_window(&mut self) {
        self.window_control(|window| HostCommand::ToggleMaximizeWindow { window });
    }

    fn window_control(&mut self, command: impl FnOnce(WindowId) -> HostCommand) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::WindowControl { window, command: command(window) });
        }
    }

    pub fn focus(&mut self, test_id: &str) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::Focus { window, test_id: Some(test_id.into()) });
        }
    }

    pub fn blur(&mut self) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::Focus { window, test_id: None });
        }
    }

    /// Finds source byte ranges within a uniquely identified document region.
    pub fn find_text(&self, container: &str, query: &str, case_sensitive: bool) -> Vec<crate::tree::search::SearchMatch> {
        let Some(tree) = self.tree else { return Vec::new() };
        let [region] = tree.named_nodes(container) else { return Vec::new() };
        tree.find_text(*region, query, case_sensitive)
    }

    /// Updates search marks and centers the active match in its nearest scrollport.
    pub fn mark_search_matches(
        &mut self,
        container: &str,
        matches: &[crate::tree::search::SearchMatch],
        active: Option<usize>,
        colors: [crate::model::theme::Color; 2],
    ) {
        if let Some((port, target)) = self.set_search_marks(container, matches, active, colors) {
            self.scroll_to(port, target);
        }
    }

    /// Publishes marks and returns the scroll target so a host can choose its jump motion.
    pub fn set_search_marks(
        &mut self,
        container: &str,
        matches: &[crate::tree::search::SearchMatch],
        active: Option<usize>,
        colors: [crate::model::theme::Color; 2],
    ) -> Option<(NodeId, Vec2)> {
        let (window, tree) = (self.window_id()?, self.tree?);
        let [region] = tree.named_nodes(container) else { return None };
        let region = *region;
        let scroll = active.and_then(|index| self.search_match_scroll_target(matches.get(index)?));
        let marks = matches
            .iter()
            .enumerate()
            .map(|(index, target)| crate::tree::search::SearchMark {
                target: target.clone(),
                active: Some(index) == active,
                color: colors[usize::from(Some(index) == active)],
            })
            .collect();
        self.commands().queued.push_back(AppCommand::SearchMarks(window, region, marks));
        scroll
    }

    /// Resolves the nearest scrollport and the centered position for a committed match.
    pub fn search_match_scroll_target(&self, target: &crate::tree::search::SearchMatch) -> Option<(NodeId, Vec2)> {
        let tree = self.tree?;
        let engine = self.engine?;
        let port = std::iter::successors(tree.physical_parent(target.node), |&node| tree.physical_parent(node))
            .find(|&node| engine.scroll_range(node).is_some_and(|range| range.max.y > 0.0))?;
        let area = engine.interaction_bounds(tree, port)?;
        let offset = tree.scroll(port)?.offset;
        let center = engine
            .text_geometry(tree, target.node)
            .and_then(|text| {
                let line = text.lines.iter().find(|line| line.range.end > target.bytes.start)?;
                Some(text.origin.y + line.rect.y + line.rect.h * 0.5)
            })
            .or_else(|| engine.interaction_bounds(tree, target.node).map(|rect| rect.y + rect.h * 0.5))?;
        Some((port, Vec2::new(offset.x, offset.y + center - area.y - area.h * 0.5)))
    }

    /// Identifies the focused element when it has an authored test ID.
    pub fn focused_test_id(&self) -> Option<Arc<str>> {
        let tree = self.tree?;
        tree.provenance(tree.focus()?)?.test_id.clone()
    }

    /// Captures the focused editor revision for an authored keyboard controller.
    pub fn focused_editor(&self) -> Option<EditorState> {
        EditorSession::active(self.tree?)?.state()
    }

    /// Queues an editing or movement command against the focused document.
    pub fn editor_command(&mut self, state: EditorState, command: EditorCommand) -> bool {
        let Some(window) = self.window_id() else { return false };
        if state.composing || self.focused_editor() != Some(state) {
            return false;
        }
        let event = EditorEvent::Command { session: state.session, expected_rev: state.revision, command };
        self.commands().queued.push_back(AppCommand::EditorEdit { window, event });
        true
    }

    /// Queues an undoable edit against the current focused editor revision.
    /// The normal controlled input handler receives the resulting value.
    pub fn replace_editor_text(&mut self, state: EditorState, range: Range<usize>, text: impl Into<String>) -> bool {
        let (Some(window), Some(tree)) = (self.window_id(), self.tree) else { return false };
        let Some(editor) = EditorSession::active(tree) else { return false };
        let value = editor.editor().rope();
        if state.composing
            || editor.state() != Some(state)
            || range.start > range.end
            || !value.is_char_boundary(range.start)
            || !value.is_char_boundary(range.end)
        {
            return false;
        }
        let event = EditorEvent::Edit {
            session: state.session,
            expected_rev: state.revision,
            edit: TextEdit::Insert { text: text.into(), replacement: Some(range) },
        };
        self.commands().queued.push_back(AppCommand::EditorEdit { window, event });
        true
    }

    pub fn request_command(&mut self, name: &str) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::Command { window, name: name.into(), after_commit: false });
        }
    }

    /// Queues an in-process command for the unique mounted typed view with this test ID.
    /// The instance may respond by emitting a typed native event.
    pub fn send_typed_native_command<C: 'static>(&mut self, target_test_id: &str, command: C, inspect: Option<serde_json::Value>) -> bool {
        let (Some(window), Some(tree)) = (self.window_id(), self.tree) else { return false };
        let [node] = tree.test_ids(target_test_id) else { return false };
        if !tree.is_live(*node) || !tree.native(*node).is_some_and(|native| native.live && native.props.is_some()) {
            return false;
        }
        let command = TypedNativeCommand {
            id: NativeId::from(*node),
            ticket: self.world.module_work.next_ticket(),
            name: std::any::type_name::<C>(),
            payload: Box::new(command),
            inspect,
        };
        self.commands().queued.push_back(AppCommand::TypedNativeCommand { window, command });
        true
    }

    /// Resolves the command after this update's view and focus changes have committed.
    pub fn request_command_after_commit(&mut self, name: &str) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::Command { window, name: name.into(), after_commit: true });
        }
    }

    /// The unique scrollport associated with an authored ID.
    pub fn scroll_port(&self, name: &str) -> Option<NodeId> {
        let tree = self.tree?;
        let [id] = tree.named_nodes(name) else { return None };
        tree.scroll(*id)?;
        Some(*id)
    }

    /// The committed scroll offset, also available to scheduled tasks.
    pub fn scroll_offset_at(&self, node: NodeId) -> Option<Vec2> {
        Some(self.tree?.scroll(node)?.offset)
    }

    /// The current position and maximum clamped position of a committed scrollport.
    pub fn scroll_position(&self, node: NodeId) -> Option<(Vec2, Vec2)> {
        let position = self.scroll_offset_at(node)?;
        let maximum = self.engine?.scroll_range(node)?.max;
        Some((position, maximum))
    }

    pub fn scroll_to(&mut self, node: NodeId, offset: Vec2) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::Scroll { window, node, offset });
        }
    }

    /// Scrolls the uniquely named container within the current window.
    pub fn scroll_to_id(&mut self, container: &str, offset: Vec2) {
        if let Some([node]) = self.tree.map(|tree| tree.named_nodes(container)) {
            self.scroll_to(*node, offset);
        }
    }

    /// Brings the bottom of a scroll container into view and resumes its authored tail following.
    pub fn scroll_to_end(&mut self, container: &str) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::ScrollEnd { window, container: container.into() });
        }
    }

    pub fn reveal_row<K: 'static>(&mut self, container: &str, key: K) {
        if let Some(window) = self.window_id() {
            self.commands().queued.push_back(AppCommand::Reveal { window, container: container.into(), key: Box::new(key) });
        }
    }

    pub fn ask(&mut self, ask: Ask, done: impl FnOnce(&mut WriteCx<'_>, Answer) + 'static) {
        if let Some(window) = self.window_id() {
            let scope = self.scope();
            self.commands().queued.push_back(AppCommand::Ask { window, scope, ask, done: Box::new(done) });
        }
    }

    pub fn request_service(&mut self, request: ServiceRequest, done: impl FnOnce(&mut WriteCx<'_>, ServiceOutcome) + 'static) {
        if let Some(window) = self.window_id() {
            let scope = self.scope();
            self.commands().queued.push_back(AppCommand::Service { window, scope, request, done: Box::new(done) });
        }
    }

    /// Opens the platform print dialog for an app-supplied text document.
    pub fn print(&mut self, document: PrintDocument, done: impl FnOnce(&mut WriteCx<'_>, Result<PrintOutcome, ServiceError>) + 'static) {
        self.request_service(ServiceRequest::Print { document }, move |cx, outcome| {
            let result = match outcome {
                ServiceOutcome::Print(outcome) => Ok(outcome),
                ServiceOutcome::Error(error) => Err(error),
                _ => Err(ServiceError::Failed),
            };
            done(cx, result);
        });
    }
}
