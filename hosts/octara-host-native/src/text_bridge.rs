//! Shared prediction, document queries, and reconciliation for native text protocols.

use crate::os::ActiveEditorView;
use octara::EditorRope;
use octara::runtime::Input;
use octara::tree::editor::{EditorMirror, EditorSlot};
#[cfg(any(target_os = "macos", target_os = "ios", test))]
use octara_core::model::geometry::Point;
use octara_core::model::geometry::Rect;
use octara_core::model::identity::EditorSessionId;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use octara_core::model::input::EditorCommand;
use octara_core::model::input::EditorEvent;
#[cfg(any(target_os = "macos", target_os = "ios", test))]
use octara_core::model::text::TextLine;
use octara_core::model::text::{InputTraits, TextEdit, TextGeometry};
use std::collections::VecDeque;
use std::ops::Range;

#[derive(Default)]
pub(crate) struct HostTextBridge {
    session: Option<BridgeSession>,
    committed: Option<EditorMirror>,
    pending: VecDeque<Proposal>,
    predicted: VecDeque<(u64, EditorMirror)>,
    submitted: Option<Submitted>,
}

struct Proposal {
    event: EditorEvent,
    prediction: Option<u64>,
}

struct Submitted {
    prediction: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SyncOutcome {
    pub session_changed: bool,
    pub rejected: bool,
    pub text_changed: bool,
    pub selection_changed: bool,
    pub composition_changed: bool,
}

#[derive(Clone, Copy)]
enum Reconcile {
    Keep,
    Accept,
    Restyled,
    Replace,
    Reject,
}

pub(crate) struct BridgeSession {
    pub id: EditorSessionId,
    pub caret: Option<Rect>,
    pub geometry: Option<TextGeometry>,
    pub multiline: bool,
    pub secure: bool,
    pub traits: InputTraits,
    document: EditorMirror,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SelectionBox {
    pub range: Range<usize>,
    pub rect: Rect,
    pub rtl: bool,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SurroundingText<'a> {
    pub text: &'a str,
    pub cursor: usize,
    pub anchor: usize,
    pub start: usize,
}

impl HostTextBridge {
    pub(crate) fn session(&self) -> Option<&BridgeSession> {
        self.session.as_ref()
    }

    pub(crate) fn stamp(&self) -> Option<(EditorSessionId, u64)> {
        let session = self.session()?;
        Some((session.id, session.revision()))
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
    pub(crate) fn is_composing(&self) -> bool {
        self.session().is_some_and(|session| session.editor().composition().is_some())
    }

    pub(crate) fn edit(&mut self, edit: TextEdit) -> bool {
        self.stamp().is_some_and(|(session, expected_rev)| self.propose(EditorEvent::Edit { session, expected_rev, edit }, false))
    }

    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    pub(crate) fn select(&mut self, selection: (usize, usize)) -> bool {
        self.stamp().is_some_and(|(session, expected_rev)| self.propose(EditorEvent::Select { session, expected_rev, selection }, false))
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn command(&mut self, command: EditorCommand) -> bool {
        self.stamp().is_some_and(|(session, expected_rev)| self.propose(EditorEvent::Command { session, expected_rev, command }, true))
    }

    fn propose(&mut self, event: EditorEvent, keep_without_prediction: bool) -> bool {
        let Some(session) = &mut self.session else { return false };
        let displayed = session.rope().clone();
        let advanced = session.document.apply_with_geometry(event.clone(), session.geometry.as_ref());
        if !advanced && !keep_without_prediction {
            return false;
        }
        let prediction = advanced.then(|| {
            if session.rope() != &displayed {
                session.geometry = None;
            }
            let revision = session.revision();
            self.predicted.push_back((revision, session.document.clone()));
            revision
        });
        self.pending.push_back(Proposal { event, prediction });
        true
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Submit one event and wait for the retained revision before offering the next.
    pub(crate) fn take(&mut self) -> Option<Input> {
        if self.submitted.is_some() {
            return None;
        }
        let proposal = self.pending.pop_front()?;
        self.submitted = Some(Submitted { prediction: proposal.prediction });
        Some(Input::Editor(proposal.event))
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
    pub(crate) fn drain(&mut self, out: &mut Vec<Input>) {
        out.extend(self.take());
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Preview the notifications before a platform delegate can query the old display.
    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn sync_changes(&self, active: Option<&ActiveEditorView<'_>>) -> SyncOutcome {
        let next = active.map(BridgeSession::new);
        let reconcile = self.reconcile(next.as_ref());
        if matches!(reconcile, Reconcile::Restyled) {
            let rebased = self.rebase(next.expect("restyled active editor"));
            return self.sync_outcome(rebased.session(), false);
        }
        self.sync_outcome(self.visible_after_sync(next.as_ref(), reconcile), matches!(reconcile, Reconcile::Reject))
    }

    pub(crate) fn sync(&mut self, active: Option<&ActiveEditorView<'_>>) -> SyncOutcome {
        let next = active.map(BridgeSession::new);
        let reconcile = self.reconcile(next.as_ref());
        if matches!(reconcile, Reconcile::Restyled) {
            let rebased = self.rebase(next.expect("restyled active editor"));
            let outcome = self.sync_outcome(rebased.session(), false);
            *self = rebased;
            return outcome;
        }
        let outcome = self.sync_outcome(self.visible_after_sync(next.as_ref(), reconcile), matches!(reconcile, Reconcile::Reject));
        self.submitted = None;
        match reconcile {
            Reconcile::Keep | Reconcile::Accept => {
                let next = next.expect("reconciliation keeps an active editor");
                let session = self.session.as_mut().expect("active editor");
                if matches!(reconcile, Reconcile::Accept) {
                    self.predicted.pop_front();
                    self.committed = Some(next.document.clone());
                }
                session.caret = next.caret;
                session.multiline = next.multiline;
                session.secure = next.secure;
                session.traits = next.traits;
                if self.predicted.is_empty() {
                    session.document = next.document;
                    session.geometry = next.geometry;
                }
            }
            Reconcile::Replace | Reconcile::Reject => {
                self.pending.clear();
                self.predicted.clear();
                self.committed = next.as_ref().map(|next| next.document.clone());
                self.session = next;
            }
            Reconcile::Restyled => unreachable!(),
        }
        outcome
    }

    fn rebase(&self, next: BridgeSession) -> Self {
        let committed = Some(next.document.clone());
        let mut rebased = Self { session: Some(next), committed, ..Self::default() };
        let mut predictions = self.predicted.iter().skip(1);
        for proposal in &self.pending {
            let event = &proposal.event;
            if rebased.stamp() != Some((event.session(), event.expected_rev())) {
                break;
            }
            let retained = rebased.propose(event.clone(), matches!(event, EditorEvent::Command { .. }));
            if !retained {
                break;
            }
            if proposal.prediction.is_some() {
                let compatible = predictions
                    .next()
                    .zip(rebased.predicted.back())
                    .is_some_and(|((rev, old), (new_rev, new))| rev == new_rev && old.same_editing_state(new));
                // Later proposals may contain byte offsets into the original speculative document.
                if !compatible {
                    break;
                }
            }
        }
        rebased
    }

    fn reconcile(&self, next: Option<&BridgeSession>) -> Reconcile {
        let (Some(current), Some(next)) = (self.session(), next) else { return Reconcile::Replace };
        if current.id != next.id {
            return Reconcile::Replace;
        }
        if let Some(expected) = self.submitted.as_ref().and_then(|event| event.prediction) {
            let Some((_, predicted)) = self.predicted.front().filter(|(rev, _)| *rev == expected && next.revision() == expected) else {
                return Reconcile::Reject;
            };
            if predicted == &next.document {
                return Reconcile::Accept;
            }
            return if predicted.same_editing_state(&next.document) { Reconcile::Restyled } else { Reconcile::Reject };
        }
        if self.committed.as_ref().is_some_and(|mirror| mirror.editor().document_rev() == next.revision() && mirror == &next.document) {
            Reconcile::Keep
        } else {
            Reconcile::Replace
        }
    }

    fn visible_after_sync<'a>(&'a self, next: Option<&'a BridgeSession>, reconcile: Reconcile) -> Option<&'a BridgeSession> {
        match reconcile {
            Reconcile::Keep | Reconcile::Accept => self.session(),
            Reconcile::Replace | Reconcile::Reject => next,
            Reconcile::Restyled => unreachable!(),
        }
    }

    fn sync_outcome(&self, visible: Option<&BridgeSession>, rejected: bool) -> SyncOutcome {
        let current = self.session();
        SyncOutcome {
            session_changed: current.map(|session| session.id) != visible.map(|session| session.id),
            rejected,
            text_changed: current.map(BridgeSession::rope) != visible.map(BridgeSession::rope),
            selection_changed: current.and_then(BridgeSession::selection) != visible.and_then(BridgeSession::selection),
            composition_changed: current.and_then(BridgeSession::marked_range) != visible.and_then(BridgeSession::marked_range),
        }
    }
}

impl BridgeSession {
    fn new(active: &ActiveEditorView<'_>) -> Self {
        Self {
            id: active.session,
            caret: active.caret,
            geometry: active.geometry.cloned(),
            multiline: active.multiline,
            secure: active.secure,
            traits: active.editor.input_traits,
            document: EditorMirror::new(active.editor),
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.editor().document_rev()
    }

    pub(crate) fn editor(&self) -> &EditorSlot {
        self.document.editor()
    }

    pub(crate) fn rope(&self) -> &EditorRope {
        self.editor().displayed_rope()
    }

    pub(crate) fn selection(&self) -> Option<(usize, usize)> {
        self.editor().displayed_selection()
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn selected_range(&self) -> Option<Range<usize>> {
        self.selection().map(|(anchor, caret)| anchor.min(caret)..anchor.max(caret))
    }

    pub(crate) fn marked_range(&self) -> Option<Range<usize>> {
        self.editor().composition().map(|composition| composition.marked())
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn surrounding_text(&self, max_bytes: usize) -> Option<SurroundingText<'_>> {
        if self.secure {
            return None;
        }
        Some(surrounding(self.editor().rope().as_str(), self.editor().selection(), max_bytes))
    }

    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    pub(crate) fn first_rect(&self, range: Range<usize>) -> Option<(Range<usize>, Rect)> {
        let caret = self.selection().map(|(_, caret)| caret);
        let fallback = || self.caret.map(|rect| (caret.unwrap_or(range.start)..caret.unwrap_or(range.start), rect));
        let measured = || self.geometry.as_ref().and_then(|geometry| first_rect(geometry, range.clone()));
        if range.is_empty() && caret == Some(range.start) { fallback().or_else(measured) } else { measured().or_else(fallback) }
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn selection_rects(&self, range: Range<usize>) -> Vec<SelectionBox> {
        let Some(geometry) = &self.geometry else { return Vec::new() };
        geometry
            .lines
            .iter()
            .flat_map(|line| line.fragments.iter())
            .filter(|fragment| range.start < fragment.range.end && fragment.range.start < range.end)
            .map(|fragment| SelectionBox {
                range: fragment.range.clone(),
                rect: offset_rect(fragment.rect, geometry.origin),
                rtl: fragment.rtl,
            })
            .collect()
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn character_index_at(&self, point: Point) -> Option<usize> {
        self.hit_index(point, false)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn closest_character_index_at(&self, point: Point) -> Option<usize> {
        self.hit_index(point, true)
    }

    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    fn hit_index(&self, point: Point, closest: bool) -> Option<usize> {
        let geometry = self.geometry.as_ref()?;
        let y = point.y - geometry.origin.y;
        let x = point.x - geometry.origin.x;
        let line = if closest {
            let distance = |line: &TextLine| (line.rect.y - y).max(y - line.rect.bottom()).max(0.0);
            geometry.lines.iter().min_by(|left, right| distance(left).total_cmp(&distance(right)))?
        } else {
            geometry.lines.iter().find(|line| line.rect.y <= y && y < line.rect.bottom())?
        };
        Some(
            line.fragments
                .iter()
                .flat_map(|fragment| {
                    let left = (fragment.rect.x, if fragment.rtl { fragment.range.end } else { fragment.range.start });
                    let right = (fragment.rect.right(), if fragment.rtl { fragment.range.start } else { fragment.range.end });
                    [left, right]
                })
                .min_by(|(left, _), (right, _)| (x - left).abs().total_cmp(&(x - right).abs()))
                .map_or(line.range.start, |(_, index)| index),
        )
    }
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn utf16_offset(rope: &EditorRope, offset: usize) -> usize {
    rope.utf16_byte_bounds(offset).map_or_else(|| rope.len(), |(floor, _)| floor)
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
pub(crate) fn utf16_range(rope: &EditorRope, range: Range<usize>) -> Option<Range<usize>> {
    if range.end < range.start {
        return None;
    }
    let (start, _) = rope.utf16_byte_bounds(range.start)?;
    let end = if range.is_empty() { start } else { rope.utf16_byte_bounds(range.end).map_or_else(|| rope.len(), |(_, ceil)| ceil) };
    Some(start..end)
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
pub(crate) fn native_range(rope: &EditorRope, range: Range<usize>) -> Option<Range<usize>> {
    Some(rope.byte_to_utf16(range.start)?..rope.byte_to_utf16(range.end)?)
}

#[cfg(any(target_os = "linux", test))]
fn surrounding(text: &str, (mut anchor, cursor): (usize, usize), max_bytes: usize) -> SurroundingText<'_> {
    let limit = max_bytes.min(4000);
    if anchor.abs_diff(cursor) > limit {
        // Retain trustworthy cursor context when the selection is wider than one protocol message.
        anchor = cursor;
    }
    let low = anchor.min(cursor);
    let high = anchor.max(cursor);
    let center = low + (high - low) / 2;
    let ideal = center.saturating_sub(limit / 2).min(text.len().saturating_sub(limit));
    let start = text.ceil_char_boundary(ideal.clamp(high.saturating_sub(limit), low));
    let end = text.floor_char_boundary(start.saturating_add(limit));
    SurroundingText { text: &text[start..end], cursor: cursor - start, anchor: anchor - start, start }
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
fn first_rect(geometry: &TextGeometry, range: Range<usize>) -> Option<(Range<usize>, Rect)> {
    let line = geometry.lines.iter().rfind(|line| line.range.start <= range.start && range.start <= line.range.end)?;
    let mut covered = range.start..range.start;
    let mut rect = Rect::new(caret_x(line, range.start), line.rect.y, 0.0, line.rect.h);
    if !range.is_empty() {
        let mut fragments = line.fragments.iter().filter(|fragment| range.start < fragment.range.end && fragment.range.start < range.end);
        if let Some(first) = fragments.next() {
            covered = first.range.clone();
            rect = first.rect;
            for fragment in fragments {
                covered = covered.start.min(fragment.range.start)..covered.end.max(fragment.range.end);
                let left = rect.x.min(fragment.rect.x);
                rect = Rect::new(left, line.rect.y, rect.right().max(fragment.rect.right()) - left, line.rect.h);
            }
        }
    }
    Some((covered, offset_rect(rect, geometry.origin)))
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
fn caret_x(line: &TextLine, byte: usize) -> f32 {
    line.fragments
        .iter()
        .find(|fragment| fragment.range.contains(&byte))
        .or_else(|| line.fragments.iter().filter(|fragment| fragment.range.end <= byte).max_by_key(|fragment| fragment.range.end))
        .map_or(line.rect.x, |fragment| if (byte >= fragment.range.end) != fragment.rtl { fragment.rect.right() } else { fragment.rect.x })
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect { x: rect.x + offset.x, y: rect.y + offset.y, ..rect }
}

#[cfg(test)]
mod tests;
