//! Directional UTF-8 selections and caret movement with optional layout geometry.

use super::{EditorAction, EditorRejection, EditorRope, EditorSession, Update};
use crate::model::text::{TextGeometry, TextLine};
use crate::tree::selection::{paragraph_at, word_edge};
use std::{cmp::Ordering, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy)]
pub(super) enum Destination {
    Grapheme(bool),
    Word(bool),
    Vertical(bool),
    Line(bool),
    Document(bool),
}

#[derive(Clone, Copy)]
pub(super) enum Column {
    Visual(f32),
    Logical(usize),
}

impl EditorSession<'_> {
    pub(super) fn select(&self, proposed: (usize, usize), column: Option<Column>) -> Result<EditorAction, EditorRejection> {
        validate_selection(self.slot.displayed_rope(), proposed)?;
        let selection = self.slot.rich_text().map_or(proposed, |rich| rich.snap_selection(proposed));
        Ok(self.update(Update::Select { selection, snapped: proposed != selection, column }))
    }

    pub(super) fn navigate(
        &self,
        destination: Destination,
        extend: bool,
        geometry: Option<&TextGeometry>,
    ) -> Result<EditorAction, EditorRejection> {
        let (anchor, caret) = self.slot.selection();
        let rope = self.slot.rope();
        let lines = geometry.map_or(&[][..], |geometry| &*geometry.lines);
        let located = line_at(lines, caret);
        let mut column = None;
        let next = match destination {
            Destination::Grapheme(left) if !extend && anchor != caret => {
                let order = line_at(lines, anchor).zip(located).map_or_else(
                    || anchor.cmp(&caret),
                    |((a, a_line), (b, b_line))| {
                        a.cmp(&b).then_with(|| visual_order(caret_x(a_line, anchor), anchor, caret_x(b_line, caret), caret))
                    },
                );
                if order.is_lt() == left { anchor } else { caret }
            }
            Destination::Grapheme(left) => {
                if located.is_some() {
                    visual_edge(lines, located, caret, left, |_| true).unwrap_or(caret)
                } else {
                    rope.grapheme_edge(caret, left).unwrap_or(caret)
                }
            }
            Destination::Word(left) => {
                if located.is_none() {
                    word_edge(rope.as_str(), caret, left)
                } else {
                    let words: Vec<_> = rope.as_str().unicode_word_indices().map(|(start, word)| start..start + word.len()).collect();
                    visual_edge(lines, located, caret, left, |(byte, rtl)| {
                        let start = left != rtl;
                        if start {
                            words.binary_search_by_key(&byte, |word| word.start).is_ok()
                        } else {
                            words.binary_search_by_key(&byte, |word| word.end).is_ok()
                        }
                    })
                    .or_else(|| visual_limit(lines, left))
                    .unwrap_or(caret)
                }
            }
            Destination::Vertical(up) => {
                let (next, goal) = self.vertical(caret, lines, located, up);
                column = Some(goal);
                next
            }
            Destination::Line(start) => {
                let line = line_range(rope.as_str(), located, caret);
                if start { line.start } else { line.end }
            }
            Destination::Document(start) => {
                if start {
                    0
                } else {
                    rope.len()
                }
            }
        };
        // Layout may be older than a speculative edit. Keep all resulting offsets valid.
        let next = if rope.is_char_boundary(next) { next } else { caret };
        let next = self.slot.rich_text().map_or(next, |rich| match destination {
            Destination::Vertical(_) => next,
            _ => rich.snap_movement(next, next < caret),
        });
        self.select((if extend { anchor } else { next }, next), column)
    }

    fn vertical(&self, caret: usize, lines: &[TextLine], located: Option<(usize, &TextLine)>, up: bool) -> (usize, Column) {
        let text = self.slot.value();
        let document_edge = || if up { 0 } else { text.len() };
        if let Some((index, line)) = located {
            let x = match self.slot.column {
                Some(Column::Visual(x)) => x,
                _ => caret_x(line, caret),
            };
            let next = index
                .checked_add_signed(if up { -1 } else { 1 })
                .and_then(|index| lines.get(index))
                .map_or_else(document_edge, |line| line_at_x(line, x));
            (next, Column::Visual(x))
        } else {
            let line = paragraph_at(text, caret);
            let column = match self.slot.column {
                Some(Column::Logical(column)) => column,
                _ => text[line.start..caret].graphemes(true).count(),
            };
            let target = if up {
                line.start.checked_sub(1).map(|byte| paragraph_at(text, byte))
            } else {
                text[line.end..].find('\n').map(|index| paragraph_at(text, line.end + index + 1))
            };
            let next = target.map_or_else(document_edge, |line| {
                text[line.clone()].grapheme_indices(true).nth(column).map_or(line.end, |(index, _)| line.start + index)
            });
            (next, Column::Logical(column))
        }
    }
}

pub(super) fn ordered((anchor, caret): (usize, usize)) -> Range<usize> {
    anchor.min(caret)..anchor.max(caret)
}

pub(super) fn validate_selection(text: &EditorRope, (anchor, caret): (usize, usize)) -> Result<(), EditorRejection> {
    if text.is_char_boundary(anchor) && text.is_char_boundary(caret) { Ok(()) } else { Err(EditorRejection::InvalidRange) }
}

// Maps a native selection when its proposed splice is expanded to atom edges.
pub(super) fn map_splice_selection(
    selection: (usize, usize),
    original: Range<usize>,
    inserted: usize,
    replaced: &Range<usize>,
) -> (usize, usize) {
    if original == *replaced {
        return selection;
    }
    let original_end = original.start + inserted;
    let map = |byte| {
        if (original.start..=original_end).contains(&byte) {
            return replaced.start + (byte - original.start);
        }
        let old = if byte < original.start { byte } else { original.end + (byte - original_end) };
        if old <= replaced.start {
            old
        } else if old >= replaced.end {
            replaced.start + inserted + (old - replaced.end)
        } else {
            replaced.start
        }
    };
    (map(selection.0), map(selection.1))
}

pub(super) fn map_selection(new: &str, (anchor, caret): (usize, usize), start: usize, old_end: usize, new_end: usize) -> (usize, usize) {
    let map = |offset| {
        let mapped = if offset <= start {
            offset
        } else if offset >= old_end {
            new_end + (offset - old_end)
        } else {
            new_end
        };
        if mapped == new.len() {
            return mapped;
        }
        new.grapheme_indices(true).take_while(|(offset, _)| *offset <= mapped).last().map_or(0, |(offset, _)| offset)
    };
    (map(anchor), map(caret))
}

pub(super) fn line_at(lines: &[TextLine], caret: usize) -> Option<(usize, &TextLine)> {
    lines.iter().enumerate().rfind(|(_, line)| line.range.start <= caret && caret <= line.range.end)
}

pub(super) fn line_range(text: &str, located: Option<(usize, &TextLine)>, caret: usize) -> Range<usize> {
    if let Some((_, line)) = located
        && let Some(segment) = text.get(line.range.clone())
    {
        return line.range.start..line.range.start + segment.trim_end_matches(['\r', '\n']).len();
    }
    paragraph_at(text, caret)
}

fn caret_x(line: &TextLine, byte: usize) -> f32 {
    let fragment = line
        .fragments
        .iter()
        .find(|fragment| fragment.range.contains(&byte))
        .or_else(|| line.fragments.iter().filter(|fragment| fragment.range.end <= byte).max_by_key(|fragment| fragment.range.end))
        .or_else(|| line.fragments.iter().min_by_key(|fragment| fragment.range.start));
    fragment.map_or(
        line.rect.x,
        |fragment| {
            if (byte >= fragment.range.end) != fragment.rtl { fragment.rect.right() } else { fragment.rect.x }
        },
    )
}

fn caret_stops(line: &TextLine) -> impl Iterator<Item = (f32, usize, bool)> {
    let starts = line.fragments.iter().map(|fragment| {
        let x = if fragment.rtl { fragment.rect.right() } else { fragment.rect.x };
        (x, fragment.range.start, fragment.rtl)
    });
    let end = line.fragments.iter().max_by_key(|fragment| fragment.range.end).map(|fragment| {
        let x = if fragment.rtl { fragment.rect.x } else { fragment.rect.right() };
        (x, fragment.range.end, fragment.rtl)
    });
    starts.chain(end).chain(line.fragments.is_empty().then_some((line.rect.x, line.range.start, false)))
}

fn visual_order(a: f32, a_byte: usize, b: f32, b_byte: usize) -> Ordering {
    a.total_cmp(&b).then_with(|| a_byte.cmp(&b_byte))
}

fn visual_edge(
    lines: &[TextLine],
    located: Option<(usize, &TextLine)>,
    caret: usize,
    left: bool,
    eligible: impl Fn((usize, bool)) -> bool,
) -> Option<usize> {
    let (index, line) = located?;
    // Use the primary caret position at each logical offset. A stable order at
    // shared positions makes movement reversible across directional boundaries.
    let best = |line: &TextLine, current: Option<f32>| {
        caret_stops(line)
            .filter(|&(x, byte, rtl)| {
                byte != caret
                    && current.is_none_or(|current_x| {
                        let order = visual_order(x, byte, current_x, caret);
                        if left { order.is_lt() } else { order.is_gt() }
                    })
                    && eligible((byte, rtl))
            })
            .min_by(|&(ax, a, _), &(bx, b, _)| {
                let order = visual_order(ax, a, bx, b);
                if left { order.reverse() } else { order }
            })
            .map(|(_, byte, _)| byte)
    };
    best(line, Some(caret_x(line, caret))).or_else(|| {
        if left {
            lines[..index].iter().rev().find_map(|line| best(line, None))
        } else {
            lines[index + 1..].iter().find_map(|line| best(line, None))
        }
    })
}

fn visual_limit(lines: &[TextLine], left: bool) -> Option<usize> {
    let line = if left { lines.first()? } else { lines.last()? };
    caret_stops(line)
        .min_by(|&(ax, a, _), &(bx, b, _)| {
            let order = visual_order(ax, a, bx, b);
            if left { order } else { order.reverse() }
        })
        .map(|(_, byte, _)| byte)
}

fn line_at_x(line: &TextLine, x: f32) -> usize {
    caret_stops(line).min_by(|(a, ..), (b, ..)| (x - a).abs().total_cmp(&(x - b).abs())).map_or(line.range.start, |(_, byte, _)| byte)
}
