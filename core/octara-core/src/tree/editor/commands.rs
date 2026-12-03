//! Semantic editor command routing and key conversion.

use super::{
    EditorAction, EditorRejection, EditorSession,
    selection::{Destination, line_at, line_range, ordered},
};
use crate::model::{
    input::{EditorCommand, Key, KeyEvent, Modifiers},
    text::{CommitKind, TextGeometry},
};
use crate::tree::selection::word_edge;

/// Translate a normalized key when the platform supplies no editing selector.
pub fn command_for_key(key: KeyEvent) -> Option<EditorCommand> {
    use EditorCommand::*;
    let extend = key.modifiers.contains(Modifiers::SHIFT);
    let modifiers = key.modifiers - Modifiers::SHIFT;
    let primary = matches!(modifiers, Modifiers::CTRL | Modifiers::META);
    let word = matches!(modifiers, Modifiers::CTRL | Modifiers::ALT);
    let select = |move_to, select_to| if extend { select_to } else { move_to };
    Some(match key.key {
        Key::Char(c) if primary => match (c.to_ascii_lowercase(), extend) {
            ('a', false) => SelectAll,
            ('c', false) => Copy,
            ('x', false) => Cut,
            ('v', false) => Paste,
            ('z', false) => Undo,
            ('z', true) | ('y', false) => Redo,
            _ => return None,
        },
        Key::Left if modifiers.is_empty() => select(MoveLeft, SelectLeft),
        Key::Right if modifiers.is_empty() => select(MoveRight, SelectRight),
        Key::Up if modifiers.is_empty() => select(MoveUp, SelectUp),
        Key::Down if modifiers.is_empty() => select(MoveDown, SelectDown),
        Key::Left if word => select(MoveWordLeft, SelectWordLeft),
        Key::Right if word => select(MoveWordRight, SelectWordRight),
        Key::Home if primary => select(MoveDocumentStart, SelectDocumentStart),
        Key::End if primary => select(MoveDocumentEnd, SelectDocumentEnd),
        Key::Home if modifiers.is_empty() => select(MoveLineStart, SelectLineStart),
        Key::End if modifiers.is_empty() => select(MoveLineEnd, SelectLineEnd),
        Key::Left if modifiers == Modifiers::META => select(MoveLineStart, SelectLineStart),
        Key::Right if modifiers == Modifiers::META => select(MoveLineEnd, SelectLineEnd),
        Key::Up if modifiers == Modifiers::META => select(MoveDocumentStart, SelectDocumentStart),
        Key::Down if modifiers == Modifiers::META => select(MoveDocumentEnd, SelectDocumentEnd),
        Key::Backspace if modifiers.is_empty() => DeleteBackward,
        Key::Delete if modifiers.is_empty() => DeleteForward,
        Key::Backspace if word => DeleteWordBackward,
        Key::Delete if word => DeleteWordForward,
        Key::Backspace if modifiers == Modifiers::META => DeleteToLineStart,
        Key::Delete if modifiers == Modifiers::META => DeleteToLineEnd,
        Key::Enter if modifiers.is_empty() => InsertNewline,
        _ => return None,
    })
}

impl EditorSession<'_> {
    pub(super) fn route_command(&self, command: EditorCommand, geometry: Option<&TextGeometry>) -> Result<EditorAction, EditorRejection> {
        use Destination::*;
        use EditorCommand::*;
        if self.slot.composition().is_some() {
            return Err(EditorRejection::Composing);
        }
        let (destination, extend) = match command {
            MoveLeft | SelectLeft => (Grapheme(true), command == SelectLeft),
            MoveRight | SelectRight => (Grapheme(false), command == SelectRight),
            MoveWordLeft | SelectWordLeft => (Word(true), command == SelectWordLeft),
            MoveWordRight | SelectWordRight => (Word(false), command == SelectWordRight),
            MoveUp | SelectUp => (Vertical(true), command == SelectUp),
            MoveDown | SelectDown => (Vertical(false), command == SelectDown),
            MoveLineStart | SelectLineStart => (Line(true), command == SelectLineStart),
            MoveLineEnd | SelectLineEnd => (Line(false), command == SelectLineEnd),
            MoveDocumentStart | SelectDocumentStart => (Document(true), command == SelectDocumentStart),
            MoveDocumentEnd | SelectDocumentEnd => (Document(false), command == SelectDocumentEnd),
            SelectAll => return self.select((0, self.slot.rope().len()), None),
            DeleteBackward => return self.delete(Grapheme(true), geometry),
            DeleteForward => return self.delete(Grapheme(false), geometry),
            DeleteWordBackward => return self.delete(Word(true), geometry),
            DeleteWordForward => return self.delete(Word(false), geometry),
            DeleteToLineStart => return self.delete(Line(true), geometry),
            DeleteToLineEnd => return self.delete(Line(false), geometry),
            InsertNewline if self.slot.multiline => return self.insert("\n", None, CommitKind::Typing),
            InsertNewline => return Ok(EditorAction::Unhandled),
            Undo | Redo => {
                return Ok(self.history_proposal(command == Undo).map_or(EditorAction::Handled, EditorAction::Propose));
            }
            Copy | Cut if self.slot.clipboard_text().is_none() => return Ok(EditorAction::Handled),
            Copy | Cut | Paste => return Ok(EditorAction::Clipboard(command)),
        };
        self.navigate(destination, extend, geometry)
    }

    fn delete(&self, destination: Destination, geometry: Option<&TextGeometry>) -> Result<EditorAction, EditorRejection> {
        let selection = ordered(self.slot.selection());
        let caret = selection.start;
        let rope = self.slot.rope();
        let range = if selection.is_empty() {
            let byte = match destination {
                Destination::Grapheme(backward) => {
                    if let Some(atom) = self.slot.rich_text().and_then(|rich| rich.adjacent_atom(caret, backward)) {
                        return self.insert("", Some(atom.range.clone()), CommitKind::Deleting);
                    }
                    rope.grapheme_edge(caret, backward).unwrap_or(caret)
                }
                Destination::Word(backward) => word_edge(rope.as_str(), caret, backward),
                Destination::Line(start) => {
                    let line = line_range(rope.as_str(), geometry.and_then(|geometry| line_at(&geometry.lines, caret)), caret);
                    if start { line.start } else { line.end }
                }
                _ => unreachable!(),
            };
            ordered((caret, byte))
        } else {
            selection
        };
        if range.is_empty() {
            return self.select(self.slot.selection(), None);
        }
        self.insert("", Some(range), CommitKind::Deleting)
    }
}
