//! Logical editing and controlled value settlement for the retained tree.

mod commands;
mod document;
mod rich;
mod rope;
mod selection;
mod undo;

pub use commands::command_for_key;
pub use document::{Composition, EditorMirror, EditorSlot};
pub use rich::{EditorBackend, EditorRichText};
pub use rope::EditorRope;

use self::{document::EditorVersion, rope::wipe, selection::Column, undo::HistoryEdit};
use crate::model::identity::EditorSessionId;
use crate::model::input::{EditorCommand, EditorEvent, KeyEvent};
use crate::model::text::{TextEdit, TextGeometry};
use crate::tree::Tree;
use std::fmt;

#[cfg(test)]
mod tests;

/// Revision and selection of a focused, nonsecure editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorState {
    pub session: EditorSessionId,
    pub revision: u64,
    /// Committed UTF-8 byte offsets with the anchor first.
    pub selection: (usize, usize),
    pub composing: bool,
}

/// Read-only view of the currently focused editor. Proposals never mutate the tree.
pub struct EditorSession<'a> {
    id: EditorSessionId,
    slot: &'a EditorSlot,
}

impl<'a> EditorSession<'a> {
    pub fn active(tree: &'a Tree) -> Option<Self> {
        let node = tree.focus()?;
        if !tree.is_focusable(node) {
            return None;
        }
        let slot = tree.editor(node)?;
        Some(Self { id: EditorSessionId { tree: tree.id(), node, session_gen: slot.session_gen() }, slot })
    }

    pub fn id(&self) -> EditorSessionId {
        self.id
    }

    pub fn editor(&self) -> &'a EditorSlot {
        self.slot
    }

    pub fn state(&self) -> Option<EditorState> {
        (!self.slot.is_secure()).then(|| EditorState {
            session: self.id,
            revision: self.slot.document_rev(),
            selection: self.slot.selection(),
            composing: self.slot.composition().is_some(),
        })
    }

    pub fn route(&self, event: EditorEvent) -> Result<EditorAction, EditorRejection> {
        self.route_with_geometry(event, None)
    }

    /// Routes visual commands against the displayed document's current layout when available.
    pub fn route_with_geometry(&self, event: EditorEvent, geometry: Option<&TextGeometry>) -> Result<EditorAction, EditorRejection> {
        self.route_input(event, geometry, crate::model::text::CommitKind::Typing)
    }

    pub(crate) fn route_input(
        &self,
        event: EditorEvent,
        geometry: Option<&TextGeometry>,
        insert_kind: crate::model::text::CommitKind,
    ) -> Result<EditorAction, EditorRejection> {
        let event = EventText(event);
        let event = &event.0;
        if event.session() != self.id {
            return Err(EditorRejection::WrongSession);
        }
        if event.expected_rev() != self.slot.document_rev() {
            return Err(EditorRejection::StaleRevision);
        }
        match event {
            EditorEvent::Edit { edit, .. } => self.route_edit(edit, insert_kind),
            EditorEvent::Select { selection, .. } => self.select(*selection, None),
            EditorEvent::Command { command, .. } => self.route_command(*command, geometry),
            EditorEvent::KeyIntercept { key, .. } if self.slot.composition().is_none() => Ok(EditorAction::KeyIntercept(*key)),
            EditorEvent::KeyIntercept { .. } => Err(EditorRejection::Composing),
        }
    }

    fn stamp(&self) -> Stamp {
        Stamp { session: self.id, rev: self.slot.document_rev() }
    }

    fn update(&self, kind: Update) -> EditorAction {
        EditorAction::Apply(EditorRuntimeUpdate { stamp: self.stamp(), kind })
    }
}

struct EventText(EditorEvent);

impl Drop for EventText {
    fn drop(&mut self) {
        if let EditorEvent::Edit {
            edit: TextEdit::Mark { text, .. } | TextEdit::Insert { text, .. } | TextEdit::Commit { text, .. }, ..
        } = &mut self.0
        {
            wipe(text);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorRejection {
    WrongSession,
    StaleRevision,
    InvalidRange,
    NoComposition,
    Composing,
}

pub enum EditorAction {
    Propose(EditorProposal),
    Apply(EditorRuntimeUpdate),
    KeyIntercept(KeyEvent),
    Clipboard(EditorCommand),
    Handled,
    Unhandled,
}

impl fmt::Debug for EditorAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Propose(proposal) => f.debug_tuple("Propose").field(proposal).finish(),
            Self::Apply(update) => f.debug_tuple("Apply").field(update).finish(),
            Self::KeyIntercept(_) => f.debug_struct("KeyIntercept").finish_non_exhaustive(),
            Self::Clipboard(command) => f.debug_tuple("Clipboard").field(command).finish(),
            Self::Handled => f.write_str("Handled"),
            Self::Unhandled => f.write_str("Unhandled"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Stamp {
    session: EditorSessionId,
    rev: u64,
}

/// A tentative edit to deliver to the application's input handler.
pub struct EditorProposal {
    stamp: Stamp,
    next: EditorVersion,
    history: HistoryEdit,
}

impl fmt::Debug for EditorProposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorProposal").field("stamp", &self.stamp).finish_non_exhaustive()
    }
}

impl EditorProposal {
    pub fn value(&self) -> &str {
        self.next.value.as_str()
    }

    pub fn selection(&self) -> (usize, usize) {
        self.next.selection
    }

    /// Attach styling for this proposal's logical value before settling the edit.
    pub fn set_rich_text(&mut self, rich: EditorRichText) {
        let rich = rich.validated(&self.next.value);
        if self.next.rich.atoms != rich.atoms
            && let HistoryEdit::Record(change) = &mut self.history
        {
            *change = None;
        }
        self.next.rich = rich;
    }

    /// Compares the proposal to a complete value without flattening its rope.
    pub fn matches_value(&self, value: &str) -> bool {
        self.next.value.range_eq(0..self.next.value.len(), value)
    }

    /// Compares to the retained buffer when the controlled value did not publish.
    #[doc(hidden)]
    pub fn matches_retained(&self, slot: &EditorSlot) -> bool {
        self.next.value.shares_storage(slot.rope())
    }

    /// Compare the proposal with the value provided by the application's binding after handling input.
    pub fn settle(self, bound_value: Option<&str>) -> EditorRuntimeUpdate {
        let accepted = bound_value.is_some_and(|value| self.matches_value(value));
        self.into_update(accepted)
    }

    /// Consumes a proposal after comparing its value to the active binding.
    #[doc(hidden)]
    pub fn into_update(self, accepted: bool) -> EditorRuntimeUpdate {
        let kind = if accepted { Update::Accept { next: self.next, history: self.history } } else { Update::Reconcile };
        EditorRuntimeUpdate { stamp: self.stamp, kind }
    }
}

/// A session- and revision-guarded update for `RuntimeOp::EditorApply`.
pub struct EditorRuntimeUpdate {
    stamp: Stamp,
    kind: Update,
}

impl fmt::Debug for EditorRuntimeUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorRuntimeUpdate").field("stamp", &self.stamp).finish_non_exhaustive()
    }
}

impl EditorRuntimeUpdate {
    pub fn session(&self) -> EditorSessionId {
        self.stamp.session
    }

    pub fn expected_rev(&self) -> u64 {
        self.stamp.rev
    }

    pub fn is_reconciliation(&self) -> bool {
        matches!(self.kind, Update::Reconcile)
    }
}

enum Update {
    Select { selection: (usize, usize), snapped: bool, column: Option<Column> },
    Compose(Option<Composition>),
    Accept { next: EditorVersion, history: HistoryEdit },
    Reconcile,
}
