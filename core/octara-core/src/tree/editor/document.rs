//! Retained text and composition, speculative edits, and document updates.

use super::{
    EditorAction, EditorProposal, EditorRejection, EditorRichText, EditorRope, EditorRuntimeUpdate, EditorSession, Update,
    rope::EditorText,
    selection::{Column, map_selection, map_splice_selection, ordered, validate_selection},
    undo::{Change, HistoryEdit, UndoHistory},
};
use crate::model::identity::{EditorSessionId, TreeId};
use crate::model::input::EditorEvent;
use crate::model::text::{AtomicRange, CommitKind, InlineAttachment, InputTraits, MarkedClause, RichSpan, TextEdit, TextGeometry};
use crate::tree::NodeId;
use smallvec::SmallVec;
use std::{fmt, ops::Range, sync::Arc};

/// The displayed document and its marked range during an input-method composition.
#[derive(Clone, PartialEq)]
pub struct Composition {
    text: EditorRope,
    rich: EditorRichText,
    marked: Range<usize>,
    clauses: SmallVec<[MarkedClause; 4]>,
    selection: Option<(usize, usize)>,
}

impl Composition {
    pub fn text(&self) -> &str {
        self.text.as_str()
    }

    pub fn marked(&self) -> Range<usize> {
        self.marked.clone()
    }

    /// Styled UTF-8 ranges relative to the marked text.
    pub fn clauses(&self) -> &[MarkedClause] {
        &self.clauses
    }

    /// Byte offsets in the displayed text, with the anchor first. `None` hides the cursor.
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selection
    }
}

/// Retained editable state. Text and history are kept out of debug output.
pub struct EditorSlot {
    value: EditorRope,
    rich: EditorRichText,
    value_rev: u64,
    document_rev: u64,
    session_gen: u64,
    composition: Option<Composition>,
    selection: (usize, usize),
    undo: Arc<UndoHistory>,
    pub(super) column: Option<Column>,
    secure: bool,
    pub placeholder: Arc<str>,
    pub multiline: bool,
    pub rows: (u16, u16),
    pub submit_on_enter: bool,
    pub revealed: bool,
    pub input_traits: InputTraits,
}

impl fmt::Debug for EditorSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorSlot")
            .field("document_rev", &self.document_rev)
            .field("session_gen", &self.session_gen)
            .field("secure", &self.secure)
            .finish_non_exhaustive()
    }
}

impl Default for EditorSlot {
    fn default() -> Self {
        Self::new(String::new())
    }
}

impl EditorSlot {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: EditorRope::new(value),
            rich: EditorRichText::default(),
            value_rev: 0,
            document_rev: 0,
            session_gen: 0,
            composition: None,
            selection: (0, 0),
            undo: Arc::default(),
            column: None,
            secure: false,
            placeholder: Arc::from(""),
            multiline: false,
            rows: (1, 1),
            submit_on_enter: false,
            revealed: false,
            input_traits: InputTraits::default(),
        }
    }

    /// Internal editing value, including when secure. Use `reportable_value` for observations.
    pub fn value(&self) -> &str {
        self.value.as_str()
    }

    /// The committed editor buffer.
    pub fn rope(&self) -> &EditorRope {
        &self.value
    }

    /// The displayed buffer including any marked input-method text.
    pub fn displayed_rope(&self) -> &EditorRope {
        self.composition.as_ref().map_or(&self.value, |c| &c.text)
    }

    /// Shares the committed text for a background reader.
    pub fn snapshot(&self) -> Option<EditorRope> {
        (!self.secure).then(|| self.value.clone())
    }

    fn displayed_rich(&self) -> &EditorRichText {
        self.composition.as_ref().map_or(&self.rich, |c| &c.rich)
    }

    /// Rich styling and atoms in displayed UTF-8 coordinates.
    pub fn rich_text(&self) -> Option<&EditorRichText> {
        (!self.secure).then(|| self.displayed_rich())
    }

    pub fn is_rich(&self) -> bool {
        !self.secure && (!self.rich.is_empty() || !self.displayed_rich().is_empty())
    }

    pub fn decorations(&self) -> &[(Range<usize>, RichSpan)] {
        self.rich_text().map_or(&[], |rich| &rich.decorations)
    }

    pub fn attachments(&self) -> &[InlineAttachment] {
        self.rich_text().map_or(&[], |rich| &rich.attachments)
    }

    pub fn atoms(&self) -> &[AtomicRange] {
        self.rich_text().map_or(&[], |rich| &rich.atoms)
    }

    pub fn committed_decorations(&self) -> &[(Range<usize>, RichSpan)] {
        if self.secure { &[] } else { &self.rich.decorations }
    }

    pub fn committed_attachments(&self) -> &[InlineAttachment] {
        if self.secure { &[] } else { &self.rich.attachments }
    }

    /// Updates rich styling and token ranges for the current committed value.
    pub fn set_rich_text(&mut self, rich: EditorRichText) -> bool {
        let rich = rich.validated(&self.value);
        if self.rich == rich {
            return false;
        }
        self.rich = rich;
        self.advance_value();
        if !self.secure {
            self.selection = self.rich.snap_selection(self.selection);
        }
        if let Some(composition) = &mut self.composition {
            let (start, old_end, new_end) = change_bounds(self.value.as_str(), composition.text());
            composition.rich = self.rich.after_replace(start..old_end, new_end - start);
            if !self.secure {
                composition.selection = composition.selection.map(|selection| composition.rich.snap_selection(selection));
            }
        }
        self.end_navigation();
        self.advance_document();
        true
    }

    pub fn reportable_value(&self) -> Option<&str> {
        (!self.secure).then(|| self.value())
    }

    pub fn clipboard_text(&self) -> Option<&str> {
        let value = self.reportable_value()?;
        let range = ordered(self.selection);
        (!range.is_empty()).then(|| &value[range])
    }

    pub fn document_rev(&self) -> u64 {
        self.document_rev
    }

    /// The committed text and styling revision. Selection and composition updates leave it unchanged.
    pub fn value_rev(&self) -> u64 {
        self.value_rev
    }

    pub fn session_gen(&self) -> u64 {
        self.session_gen
    }

    /// Directional, committed byte offsets `(anchor, caret)`.
    pub fn selection(&self) -> (usize, usize) {
        self.selection
    }

    /// Directional selection in the displayed buffer, if the cursor is visible.
    pub fn displayed_selection(&self) -> Option<(usize, usize)> {
        match &self.composition {
            Some(composition) => composition.selection,
            None => Some(self.selection),
        }
    }

    pub fn composition(&self) -> Option<&Composition> {
        self.composition.as_ref()
    }

    pub fn is_secure(&self) -> bool {
        self.secure
    }

    pub fn set_secure(&mut self, secure: bool) -> bool {
        if self.secure == secure {
            return false;
        }
        self.secure = secure;
        if !secure {
            self.selection = self.rich.snap_selection(self.selection);
        }
        self.undo = Arc::default();
        self.composition = None;
        self.invalidate_session();
        self.advance_document();
        true
    }

    pub(crate) fn reset_session(&mut self) {
        self.invalidate_session();
        if self.composition.take().is_some() {
            self.advance_document();
        }
    }

    /// Apply an authored value change outside the controlled edit path.
    pub(crate) fn replace_value(&mut self, value: impl Into<String>) -> bool {
        let value = EditorText(value.into());
        if self.value() == value.0 {
            return false;
        }
        let (start, old_end, new_end) = change_bounds(self.value(), &value.0);
        let selection = map_selection(&value.0, self.selection, start, old_end, new_end);
        self.rich = self.rich.after_replace(start..old_end, new_end - start);
        self.selection = if self.secure { selection } else { self.rich.snap_selection(selection) };
        let rope = self.value.replaced(start..old_end, &value.0[start..new_end]).expect("diff uses valid UTF-8 ranges");
        self.set_value(rope);
        self.composition = None;
        self.undo = Arc::default();
        self.invalidate_session();
        self.advance_document();
        true
    }

    fn invalidate_session(&mut self) {
        self.session_gen = self.session_gen.checked_add(1).expect("editor session generations exhausted");
        self.end_navigation();
    }

    fn end_navigation(&mut self) {
        self.column = None;
        UndoHistory::end_merge(&mut self.undo);
    }

    fn advance_document(&mut self) {
        self.document_rev = self.document_rev.checked_add(1).expect("editor document revisions exhausted");
    }

    fn set_value(&mut self, value: EditorRope) {
        self.value = value;
        self.advance_value();
    }

    fn advance_value(&mut self) {
        self.value_rev = self.value_rev.checked_add(1).expect("editor value revisions exhausted");
    }

    /// Returns whether the host needs an editor projection, including rejected edits.
    pub(crate) fn apply_update(&mut self, tree: TreeId, node: NodeId, update: EditorRuntimeUpdate) -> bool {
        if update.stamp.session != (EditorSessionId { tree, node, session_gen: self.session_gen }) || update.stamp.rev != self.document_rev
        {
            return false;
        }
        let changed = match update.kind {
            Update::Select { selection, snapped, column } => {
                self.end_navigation();
                self.column = column;
                let changed = if let Some(composition) = &mut self.composition {
                    composition.selection.replace(selection) != Some(selection)
                } else {
                    std::mem::replace(&mut self.selection, selection) != selection
                };
                if snapped && !changed {
                    return true;
                }
                changed
            }
            Update::Compose(composition) => {
                self.end_navigation();
                let changed = match (&self.composition, &composition) {
                    (Some(old), Some(new)) => {
                        !old.text.shares_storage(&new.text)
                            || old.marked != new.marked
                            || old.clauses != new.clauses
                            || old.selection != new.selection
                            || old.rich != new.rich
                    }
                    _ => self.composition.is_some() != composition.is_some(),
                };
                self.composition = composition;
                changed
            }
            Update::Accept { mut next, history } => {
                self.column = None;
                if !self.secure {
                    next.selection = next.rich.snap_selection(next.selection);
                }
                let changed_value = !self.value.shares_storage(&next.value);
                let changed_rich = self.rich != next.rich;
                if changed_value {
                    if !self.secure {
                        let before =
                            EditorVersion { value: self.value.without_flattened(), rich: self.rich.clone(), selection: self.selection };
                        Arc::make_mut(&mut self.undo).accept(history, before, &next);
                    }
                    self.set_value(next.value);
                } else if next.selection != self.selection || changed_rich {
                    self.end_navigation();
                }
                if changed_rich && !changed_value {
                    self.advance_value();
                }
                self.rich = next.rich;
                let changed_selection = std::mem::replace(&mut self.selection, next.selection) != next.selection;
                let composing = self.composition.take().is_some();
                changed_value || changed_rich || changed_selection || composing
            }
            Update::Reconcile => {
                self.end_navigation();
                if self.composition.take().is_some() {
                    self.advance_document();
                }
                return true;
            }
        };
        if changed {
            self.advance_document();
        }
        changed
    }
}

impl EditorSession<'_> {
    pub(super) fn history_proposal(&self, undo: bool) -> Option<EditorProposal> {
        if self.slot.secure {
            return None;
        }
        self.slot.undo.proposal(self.stamp(), undo)
    }

    pub(super) fn route_edit(&self, edit: &TextEdit) -> Result<EditorAction, EditorRejection> {
        match edit {
            TextEdit::Mark { text, selection, replacement, clauses } => {
                self.compose(text, selection.as_ref().map(|range| (range.start, range.end)), replacement.clone(), clauses)
            }
            TextEdit::Insert { text, replacement } => {
                let kind = if text.is_empty() { CommitKind::Deleting } else { CommitKind::Typing };
                self.insert(text, replacement.clone(), kind)
            }
            TextEdit::DeleteSurrounding { before_bytes, after_bytes } => self.delete_surrounding(*before_bytes, *after_bytes),
            TextEdit::Commit { text, selection, kind } => self.commit(text, *selection, *kind),
            TextEdit::Unmark => {
                let composition = self.slot.composition.as_ref().ok_or(EditorRejection::NoComposition)?;
                let end = composition.marked.end;
                let selection = composition.selection.unwrap_or((end, end));
                Ok(self.propose(composition.text.clone(), composition.rich.clone(), selection, None))
            }
            TextEdit::Cancel => Ok(self.update(Update::Compose(None))),
        }
    }

    fn compose(
        &self,
        text: &str,
        selection: Option<(usize, usize)>,
        replacement: Option<Range<usize>>,
        clauses: &[MarkedClause],
    ) -> Result<EditorAction, EditorRejection> {
        if text.is_empty() {
            return Ok(self.update(Update::Compose(None)));
        }
        if selection.is_some_and(|(a, b)| !text.is_char_boundary(a) || !text.is_char_boundary(b)) {
            return Err(EditorRejection::InvalidRange);
        }
        let range = self.replacement(replacement)?;
        let (value, rich) = self.replace(range.clone(), text)?;
        let marked = range.start..range.start + text.len();
        let selection = selection.map(|(anchor, caret)| (marked.start + anchor, marked.start + caret));
        let clauses = normalize_clauses(text, clauses);
        Ok(self.update(Update::Compose(Some(Composition { text: value, rich, marked, clauses, selection }))))
    }

    pub(super) fn insert(&self, text: &str, replacement: Option<Range<usize>>, kind: CommitKind) -> Result<EditorAction, EditorRejection> {
        let range = self.replacement(replacement)?;
        let (value, rich) = self.replace(range.clone(), text)?;
        let end = range.start + text.len();
        Ok(self.propose(value, rich, (end, end), self.change(range, text.len(), kind)))
    }

    fn delete_surrounding(&self, before: usize, after: usize) -> Result<EditorAction, EditorRejection> {
        if self.slot.composition.is_some() {
            return Err(EditorRejection::Composing);
        }
        if before == 0 && after == 0 {
            return Ok(EditorAction::Handled);
        }
        let selected = ordered(self.slot.selection);
        let start = selected.start.checked_sub(before).ok_or(EditorRejection::InvalidRange)?;
        let end = selected.end.checked_add(after).ok_or(EditorRejection::InvalidRange)?;
        validate_selection(self.slot.rope(), (start, end))?;
        if selected.is_empty() {
            return self.insert("", Some(start..end), CommitKind::Deleting);
        }
        let before = self.replacement(Some(start..selected.start))?;
        let after = self.replacement(Some(selected.end..end))?;
        let (value, rich) = self.replace(after, "")?;
        let value = value.replaced(before.clone(), "").ok_or(EditorRejection::InvalidRange)?;
        let rich = if before.is_empty() { rich } else { rich.after_replace(before.clone(), 0) };
        let selection = (self.slot.selection.0 - before.len(), self.slot.selection.1 - before.len());
        Ok(self.propose(value, rich, selection, None))
    }

    fn commit(&self, text: &str, selection: (usize, usize), kind: CommitKind) -> Result<EditorAction, EditorRejection> {
        if !text.is_char_boundary(selection.0) || !text.is_char_boundary(selection.1) {
            return Err(EditorRejection::InvalidRange);
        }
        let old = self.slot.displayed_rope().as_str();
        let old_selection = self.slot.composition.as_ref().and_then(Composition::selection).unwrap_or(self.slot.selection);
        let (start, old_end, new_end) = committed_change(old, text, old_selection, selection, kind);
        if kind == CommitKind::Deleting && start == new_end && start < old_end && old_selection.0 == old_selection.1 {
            let caret = old_selection.1;
            let backward = old_end == caret;
            if (backward || start == caret)
                && let Some(atom) = self.slot.rich_text().and_then(|rich| rich.adjacent_atom(caret, backward))
            {
                return self.insert("", Some(atom.range.clone()), CommitKind::Deleting);
            }
        }
        let range = self.replacement(Some(start..old_end))?;
        let insert = &text[start..new_end];
        let selection = map_splice_selection(selection, start..old_end, new_end - start, &range);
        let (value, rich) = self.replace(range.clone(), insert)?;
        Ok(self.propose(value, rich, selection, self.change(range, insert.len(), kind)))
    }

    fn replacement(&self, explicit: Option<Range<usize>>) -> Result<Range<usize>, EditorRejection> {
        let range =
            explicit.unwrap_or_else(|| self.slot.composition.as_ref().map_or_else(|| ordered(self.slot.selection), Composition::marked));
        validate_selection(self.slot.displayed_rope(), (range.start, range.end))?;
        if range.start > range.end {
            return Err(EditorRejection::InvalidRange);
        }
        Ok(self.slot.rich_text().map_or_else(|| range.clone(), |rich| rich.expand_replacement(range.clone())))
    }

    fn replace(&self, range: Range<usize>, text: &str) -> Result<(EditorRope, EditorRichText), EditorRejection> {
        let previous = self.slot.displayed_rope();
        let value = previous.replaced(range.clone(), text).ok_or(EditorRejection::InvalidRange)?;
        let rich = self.slot.displayed_rich();
        let rich = if previous.shares_storage(&value) { rich.clone() } else { rich.after_replace(range, text.len()) };
        Ok((value, rich))
    }

    fn change(&self, range: Range<usize>, inserted: usize, kind: CommitKind) -> Option<Change> {
        (self.slot.composition.is_none()
            && kind != CommitKind::Other
            && self.slot.rich_text().is_none_or(|rich| !rich.intersects_atom(&range)))
        .then_some(Change { range, inserted, kind })
    }

    fn propose(&self, value: EditorRope, rich: EditorRichText, selection: (usize, usize), change: Option<Change>) -> EditorAction {
        let (value, rich) = if self.slot.composition.is_some() && value == self.slot.value {
            (self.slot.value.clone(), self.slot.rich.clone())
        } else {
            (value, rich)
        };
        let selection = if self.slot.secure { selection } else { rich.snap_selection(selection) };
        let next = EditorVersion { value, rich, selection };
        EditorAction::Propose(EditorProposal { stamp: self.stamp(), next, history: HistoryEdit::Record(change) })
    }
}

/// A host's speculative view of an editor while synchronous platform queries
/// run ahead of the retained tree. Cloning shares text and rich metadata.
#[doc(hidden)]
pub struct EditorMirror(EditorSlot);

impl EditorMirror {
    pub fn new(slot: &EditorSlot) -> Self {
        Self(EditorSlot {
            value: slot.value.clone(),
            rich: slot.rich.clone(),
            value_rev: slot.value_rev,
            document_rev: slot.document_rev,
            session_gen: slot.session_gen,
            composition: slot.composition.clone(),
            selection: slot.selection,
            undo: slot.undo.clone(),
            column: slot.column,
            secure: slot.secure,
            placeholder: slot.placeholder.clone(),
            multiline: slot.multiline,
            rows: slot.rows,
            submit_on_enter: slot.submit_on_enter,
            revealed: slot.revealed,
            input_traits: slot.input_traits,
        })
    }

    pub fn editor(&self) -> &EditorSlot {
        &self.0
    }

    /// Checks whether a restyled document preserves the coordinates and atomic ranges used by pending edits.
    pub fn same_editing_state(&self, other: &Self) -> bool {
        let left = &self.0;
        let right = &other.0;
        left.selection == right.selection
            && left.value == right.value
            && left.secure == right.secure
            && left.rich.atoms == right.rich.atoms
            && match (&left.composition, &right.composition) {
                (None, None) => true,
                (Some(left), Some(right)) => {
                    left.text == right.text
                        && left.marked == right.marked
                        && left.selection == right.selection
                        && left.clauses == right.clauses
                        && left.rich.atoms == right.rich.atoms
                }
                _ => false,
            }
    }

    pub fn apply(&mut self, event: EditorEvent) -> bool {
        self.apply_with_geometry(event, None)
    }

    /// Applies a speculative event and reports whether the document revision advanced.
    pub fn apply_with_geometry(&mut self, event: EditorEvent, geometry: Option<&TextGeometry>) -> bool {
        let id = event.session();
        let rev = self.0.document_rev;
        let session = EditorSession { id, slot: &self.0 };
        let update = match session.route_with_geometry(event, geometry) {
            Ok(EditorAction::Apply(update)) => update,
            Ok(EditorAction::Propose(proposal)) => proposal.into_update(true),
            _ => return false,
        };
        self.0.apply_update(id.tree, id.node, update);
        self.0.document_rev != rev
    }
}

impl Clone for EditorMirror {
    fn clone(&self) -> Self {
        Self::new(&self.0)
    }
}

impl PartialEq for EditorMirror {
    fn eq(&self, other: &Self) -> bool {
        self.0.selection == other.0.selection
            && self.0.rich == other.0.rich
            && self.0.value == other.0.value
            && self.0.composition == other.0.composition
    }
}

#[derive(Clone)]
pub(super) struct EditorVersion {
    pub(super) value: EditorRope,
    pub(super) rich: EditorRichText,
    pub(super) selection: (usize, usize),
}

impl EditorVersion {
    pub(super) fn for_history(&self) -> Self {
        Self { value: self.value.without_flattened(), rich: self.rich.clone(), selection: self.selection }
    }
}

// IMEs may send overlapping or out-of-bounds attribute spans. Give the
// earlier span ownership of an overlap and keep every endpoint valid UTF-8.
fn normalize_clauses(text: &str, clauses: &[MarkedClause]) -> SmallVec<[MarkedClause; 4]> {
    let mut clauses: SmallVec<[_; 4]> = clauses
        .iter()
        .filter_map(|clause| {
            let start = text.ceil_char_boundary(clause.range.start);
            let end = text.floor_char_boundary(clause.range.end);
            (start < end).then_some(MarkedClause { range: start..end, style: clause.style })
        })
        .collect();
    clauses.sort_by_key(|clause| clause.range.start);
    let mut previous_end = 0;
    clauses.retain_mut(|clause| {
        clause.range.start = clause.range.start.max(previous_end);
        if clause.range.is_empty() {
            return false;
        }
        previous_end = clause.range.end;
        true
    });
    clauses
}

// Native controls can send a whole document. Use the previous and new selections
// to disambiguate edits in repeated text before falling back to a common prefix/suffix.
fn committed_change(old: &str, new: &str, before: (usize, usize), after: (usize, usize), kind: CommitKind) -> (usize, usize, usize) {
    if old == new {
        return (old.len(), old.len(), old.len());
    }
    let selection = ordered(before);
    if after.0 == after.1 {
        let caret = after.1;
        let start = if selection.is_empty() && kind == CommitKind::Deleting { caret.min(selection.start) } else { selection.start };
        if caret >= start
            && let Some(old_end) = old.len().checked_sub(new.len() - caret)
            && old_end >= selection.end
            && old.get(..start) == new.get(..start)
            && old.get(old_end..) == new.get(caret..)
        {
            return (start, old_end, caret);
        }
    }
    change_bounds(old, new)
}

fn change_bounds(old: &str, new: &str) -> (usize, usize, usize) {
    let start = old.bytes().zip(new.bytes()).take_while(|(old, new)| old == new).count();
    let start = old.floor_char_boundary(start).min(new.floor_char_boundary(start));
    let mut suffix = old[start..].bytes().rev().zip(new[start..].bytes().rev()).take_while(|(old, new)| old == new).count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    (start, old.len() - suffix, new.len() - suffix)
}
