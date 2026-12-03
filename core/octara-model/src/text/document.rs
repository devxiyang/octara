//! Logical editor text, selections, and input-method composition.

use super::TextEdit;
use serde::{Deserialize, Serialize};
use std::{fmt, ops::Range};

/// An owned editing document for synchronous platform queries.
/// The committed value stays intact while composition edits its displayed draft.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
pub struct TextDocument {
    value: String,
    anchor: usize,
    caret: usize,
    composition: Option<Composition>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Composition {
    text: String,
    marked: Range<usize>,
    selection: Option<(usize, usize)>,
}

impl fmt::Debug for TextDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextDocument")
            .field("selection", &self.selection_endpoints())
            .field("marked", &self.marked())
            .finish_non_exhaustive()
    }
}

impl<'de> Deserialize<'de> for TextDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Document {
            value: String,
            anchor: usize,
            caret: usize,
            composition: Option<Composition>,
        }

        let Document { value, anchor, caret, composition } = Document::deserialize(deserializer)?;
        let valid_selection = |text: &str, (a, b)| text.is_char_boundary(a) && text.is_char_boundary(b);
        let valid_composition = composition.as_ref().is_none_or(|c| {
            c.marked.start <= c.marked.end
                && valid_selection(&c.text, (c.marked.start, c.marked.end))
                && c.selection.is_none_or(|selection| valid_selection(&c.text, selection))
        });
        if !valid_selection(&value, (anchor, caret)) || !valid_composition {
            return Err(serde::de::Error::custom("invalid UTF-8 ranges in a text document"));
        }
        Ok(Self { value, anchor, caret, composition })
    }
}

impl TextDocument {
    /// A committed value with its UTF-8 byte selection, ordered as anchor then caret.
    pub fn new(value: String, anchor: usize, caret: usize) -> Self {
        let anchor = value.floor_char_boundary(anchor);
        let caret = value.floor_char_boundary(caret);
        Self { value, anchor, caret, composition: None }
    }

    /// The complete displayed text, including any marked draft.
    pub fn text(&self) -> &str {
        self.composition.as_ref().map_or(&self.value, |c| &c.text)
    }

    /// The displayed selection in ascending UTF-8 byte order.
    pub fn selection(&self) -> Option<Range<usize>> {
        self.selection_endpoints().map(|(anchor, caret)| anchor.min(caret)..anchor.max(caret))
    }

    /// The displayed anchor and caret in UTF-8 bytes, if the cursor is visible.
    pub fn selection_endpoints(&self) -> Option<(usize, usize)> {
        match &self.composition {
            Some(composition) => composition.selection,
            None => Some((self.anchor, self.caret)),
        }
    }

    /// Updates the directional selection in the displayed document.
    pub fn set_selection(&mut self, (anchor, caret): (usize, usize)) -> bool {
        let text = self.text();
        let selection = (text.floor_char_boundary(anchor), text.floor_char_boundary(caret));
        if self.selection_endpoints() == Some(selection) {
            return false;
        }
        if let Some(composition) = &mut self.composition {
            composition.selection = Some(selection);
        } else {
            (self.anchor, self.caret) = selection;
        }
        true
    }

    /// The input method's marked range in displayed UTF-8 bytes.
    pub fn marked(&self) -> Option<Range<usize>> {
        self.composition.as_ref().map(|c| c.marked.clone())
    }

    /// Installs an authoritative draft and its UTF-8 ranges for native text queries.
    pub fn sync_composition(&mut self, text: &str, marked: Range<usize>, selection: Option<(usize, usize)>) -> bool {
        if marked.is_empty()
            || !text.is_char_boundary(marked.start)
            || !text.is_char_boundary(marked.end)
            || selection.is_some_and(|(a, b)| !text.is_char_boundary(a) || !text.is_char_boundary(b))
        {
            return false;
        }
        self.composition = Some(Composition { text: text.to_owned(), marked, selection });
        true
    }

    /// The committed value and its anchor and caret in UTF-8 bytes.
    pub fn committed(&self) -> (&str, usize, usize) {
        (&self.value, self.anchor, self.caret)
    }

    /// Takes the committed value and its anchor and caret in UTF-8 bytes.
    pub fn into_committed(self) -> (String, usize, usize) {
        (self.value, self.anchor, self.caret)
    }

    /// Updates the displayed anchor and caret during an active composition.
    pub fn select_marked(&mut self, selection: Range<usize>) -> bool {
        let Some(composition) = &mut self.composition else { return false };
        composition.selection =
            Some((composition.text.floor_char_boundary(selection.start), composition.text.floor_char_boundary(selection.end)));
        true
    }

    /// Applies a platform edit to this document, clamping offsets to UTF-8 boundaries.
    /// Returns whether the value, selection or composition changed.
    pub fn apply(&mut self, edit: &TextEdit) -> bool {
        match edit {
            TextEdit::Cancel => self.composition.take().is_some(),
            TextEdit::Unmark => {
                let Some(composition) = self.composition.take() else { return false };
                let end = composition.marked.end;
                self.value = composition.text;
                (self.anchor, self.caret) = composition.selection.unwrap_or((end, end));
                true
            }
            TextEdit::Commit { text, selection: (anchor, caret), .. } => {
                let anchor = text.floor_char_boundary(*anchor);
                let caret = text.floor_char_boundary(*caret);
                self.commit(text, anchor, caret)
            }
            TextEdit::Mark { text, .. } if text.is_empty() => self.composition.take().is_some(),
            TextEdit::Mark { text, selection, replacement, .. } => {
                let (display, marked) = self.with_replacement(text, replacement.as_ref());
                let selection = selection.as_ref().map(|range| {
                    (marked.start + text.floor_char_boundary(range.start), marked.start + text.floor_char_boundary(range.end))
                });
                let composition = Composition { text: display, marked, selection };
                if self.composition.as_ref() == Some(&composition) {
                    return false;
                }
                self.composition = Some(composition);
                true
            }
            TextEdit::DeleteSurrounding { before_bytes, after_bytes } => {
                if self.composition.is_some() || (*before_bytes == 0 && *after_bytes == 0) {
                    return false;
                }
                let low = self.anchor.min(self.caret);
                let high = self.anchor.max(self.caret);
                let Some(start) = low.checked_sub(*before_bytes) else { return false };
                let Some(end) = high.checked_add(*after_bytes) else { return false };
                if !self.value.is_char_boundary(start) || !self.value.is_char_boundary(end) {
                    return false;
                }
                self.value.replace_range(high..end, "");
                self.value.replace_range(start..low, "");
                self.anchor -= before_bytes;
                self.caret -= before_bytes;
                true
            }
            TextEdit::Insert { text, replacement } => {
                let (display, inserted) = self.with_replacement(text, replacement.as_ref());
                self.commit(&display, inserted.end, inserted.end)
            }
        }
    }

    fn commit(&mut self, text: &str, anchor: usize, caret: usize) -> bool {
        let changed = self.composition.take().is_some() || self.value != text || self.anchor != anchor || self.caret != caret;
        if changed {
            if self.value != text {
                self.value.clear();
                self.value.push_str(text);
            }
            self.anchor = anchor;
            self.caret = caret;
        }
        changed
    }

    fn with_replacement(&self, text: &str, replacement: Option<&Range<usize>>) -> (String, Range<usize>) {
        let displayed = self.text();
        let replacement =
            replacement.cloned().or_else(|| self.marked()).or_else(|| self.selection()).unwrap_or(displayed.len()..displayed.len());
        let a = displayed.floor_char_boundary(replacement.start);
        let b = displayed.floor_char_boundary(replacement.end);
        let start = a.min(b);
        let end = a.max(b);
        (format!("{}{text}{}", &displayed[..start], &displayed[end..]), start..start + text.len())
    }
}
