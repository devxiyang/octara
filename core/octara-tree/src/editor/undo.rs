//! Undo and redo history for accepted document edits.

use super::{EditorProposal, Stamp, document::EditorVersion};
use octara_model::text::CommitKind;
use std::{ops::Range, sync::Arc};

const UNDO_LIMIT: usize = 128;

pub(super) enum HistoryEdit {
    Record(Option<Change>),
    Undo,
    Redo,
}

#[derive(Clone)]
pub(super) struct Change {
    pub(super) range: Range<usize>,
    pub(super) inserted: usize,
    pub(super) kind: CommitKind,
}

impl Change {
    fn merge(&mut self, next: &Self) -> bool {
        if self.kind != next.kind {
            return false;
        }
        if self.range.is_empty() && next.range.is_empty() && self.range.start + self.inserted == next.range.start {
            self.inserted += next.inserted;
        } else if self.inserted == 0 && next.inserted == 0 && next.range.end == self.range.start {
            self.range.start = next.range.start;
        } else if self.inserted == 0 && next.inserted == 0 && self.range.start == next.range.start {
            self.range.end += next.range.len();
        } else {
            return false;
        }
        true
    }
}

#[derive(Clone, Default)]
pub(super) struct UndoHistory {
    undo: Vec<Step>,
    redo: Vec<Step>,
    merge: bool,
}

impl UndoHistory {
    pub(super) fn end_merge(history: &mut Arc<Self>) {
        if history.merge {
            Arc::make_mut(history).merge = false;
        }
    }

    pub(super) fn proposal(&self, stamp: Stamp, undo: bool) -> Option<EditorProposal> {
        let step = if undo { self.undo.last()? } else { self.redo.last()? };
        let (next, history) = if undo { (step.before.clone(), HistoryEdit::Undo) } else { (step.after.clone(), HistoryEdit::Redo) };
        Some(EditorProposal { stamp, next, history })
    }

    pub(super) fn accept(&mut self, history: HistoryEdit, before: EditorVersion, after: &EditorVersion) {
        match history {
            HistoryEdit::Undo => {
                self.redo.extend(self.undo.pop());
                self.merge = false;
            }
            HistoryEdit::Redo => {
                self.undo.extend(self.redo.pop());
                self.merge = false;
            }
            HistoryEdit::Record(change) => {
                let merged = self.merge
                    && self.undo.last_mut().is_some_and(|last| {
                        if last.after.selection != before.selection
                            || !last.change.as_mut().zip(change.as_ref()).is_some_and(|(previous, next)| previous.merge(next))
                        {
                            return false;
                        }
                        last.after = after.for_history();
                        true
                    });
                self.merge = change.is_some();
                if !merged {
                    if self.undo.len() == UNDO_LIMIT {
                        self.undo.remove(0);
                    }
                    self.undo.push(Step { before, after: after.for_history(), change });
                }
                self.redo.clear();
            }
        }
    }
}

#[derive(Clone)]
struct Step {
    before: EditorVersion,
    after: EditorVersion,
    change: Option<Change>,
}
