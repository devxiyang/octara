//! Unified and side-by-side diffs with grapheme-safe word emphasis.

use crate::{BorderStyle, BorderTitle, TitleAlignment, TuiTheme, panel};
use octara::prelude::*;
use octara::tui::TuiCapabilitiesKey;
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffLayout {
    Unified,
    #[default]
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffSource {
    Patch(Arc<str>),
    Pair { old: Arc<str>, new: Arc<str> },
}

#[derive(Clone, Debug)]
pub struct DiffOptions {
    pub title: Arc<str>,
    pub layout: DiffLayout,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self { title: "Diff".into(), layout: DiffLayout::Split }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Context,
    Removed,
    Added,
    Hunk,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    text: Arc<str>,
    number: Option<usize>,
    change: Change,
    emphasis: Vec<Range<usize>>,
}

type DiffRow = (Option<Line>, Option<Line>);

pub fn diff_view(build: &mut BuildCx<'_>, source: DiffSource, options: DiffOptions) -> El {
    let search = crate::SearchState::automatic(build);
    let caps = build.env_key::<TuiCapabilitiesKey>();
    let split = move |read: &mut ReadCx<'_>| {
        let columns = caps.map_or(100, |caps| read.get(caps).columns);
        effective_layout(options.layout, columns) == DiffLayout::Split
    };
    let diff = Arc::new(match source {
        DiffSource::Patch(patch) => parse_patch(&patch),
        DiffSource::Pair { old, new } => compare(&old, &new),
    });
    let title = BorderTitle { text: options.title, alignment: TitleAlignment::Left };
    let width = diff
        .iter()
        .filter_map(|(left, right)| left.iter().chain(right).filter_map(|line| line.number).max())
        .max()
        .unwrap_or(1)
        .max(1)
        .ilog10() as usize
        + 1;
    let unified = diff.clone();
    let rows = diff.len();
    let label = title.text.clone();
    let find = search.clone();
    let panel = if title.text.is_empty() { vstack().fill_width() } else { panel(BorderStyle::Rounded, Some(title)) };
    panel
        .semantic_role(SemanticRole::Diff)
        .semantic_label(label)
        .semantic_data(move |read| {
            let layout = if split(read) { "split" } else { "unified" };
            crate::semantic::object([("rows", rows.into()), ("layout", layout.into())])
        })
        .semantic_action("find", "find(query)", move |write, args| find.find(write, args))
        .child(search.view(vstack().child(keyed(split, move |_, split| {
            let mut content = vstack().fill_width().min_width(0);
            if *split {
                for (left, right) in diff.iter() {
                    if let Some(hunk) = left.as_ref().filter(|line| line.change == Change::Hunk) {
                        content = content.child(line_view(Some(hunk), width));
                    } else {
                        content = content.child(
                            hstack()
                                .fill_width()
                                .min_width(0)
                                .child(line_view(left.as_ref(), width).basis(0).grow(1.0).min_width(0))
                                .child(text("│").width(1).shrink(0.0).selectable(false).decorative())
                                .child(line_view(right.as_ref(), width).basis(0).grow(1.0).min_width(0)),
                        );
                    }
                }
            } else {
                for (left, right) in unified.iter() {
                    if let Some(line) = left {
                        content = content.child(line_view(Some(line), width));
                    }
                    if let Some(line) = right
                        && left.as_ref().is_none_or(|left| left.change != Change::Context)
                    {
                        content = content.child(line_view(Some(line), width));
                    }
                }
            }
            content
        }))))
}

fn effective_layout(preferred: DiffLayout, columns: u16) -> DiffLayout {
    if columns < 100 { DiffLayout::Unified } else { preferred }
}

fn line_view(line: Option<&Line>, digits: usize) -> El {
    let Some(line) = line.cloned() else { return hstack().height(1) };
    if line.change == Change::Hunk {
        return text(line.text)
            .height(1)
            .selectable(false)
            .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted));
    }
    let number = line.number.unwrap_or_default();
    let marker = match line.change {
        Change::Added => '+',
        Change::Removed => '−',
        _ => ' ',
    };
    let change = line.change;
    hstack()
        .height(1)
        .min_width(0)
        .style_in_env(move |read, env, patch| {
            let theme = TuiTheme::read(read, env);
            let color = match change {
                Change::Added => theme.diff_added_bg,
                Change::Removed => theme.diff_removed_bg,
                _ => return patch,
            };
            patch.background(color)
        })
        .child(text(format!("{number:>digits$} {marker} ")).width((digits + 3) as f32).shrink(0.0).selectable(false).decorative())
        .child(scoped(move |build| {
            let env = build.env();
            text(move |read: &mut ReadCx<'_>| {
                let theme = TuiTheme::read(read, env);
                let color = if change == Change::Added { theme.diff_added_word } else { theme.diff_removed_word };
                let mut rich = rich();
                let mut cursor = 0;
                for range in &line.emphasis {
                    rich = rich.text(&line.text[cursor..range.start]).span(
                        &line.text[range.clone()],
                        Span { color: Some(color.into()), weight: Some(700), underline: true, ..Span::default() },
                    );
                    cursor = range.end;
                }
                rich.text(&line.text[cursor..])
            })
            .grow(1.0)
            .min_width(0)
            .text_overflow(TextOverflow::Ellipsis)
        }))
}

fn numbered(text: &str, number: &mut usize, change: Change) -> Line {
    let line = Line { text: text.into(), number: Some(*number), change, emphasis: Vec::new() };
    *number += 1;
    line
}

fn parse_patch(patch: &str) -> Vec<DiffRow> {
    let mut result = Vec::new();
    let (mut old, mut new) = (0, 0);
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@ ") {
            flush(&mut result, &mut removed, &mut added);
            let mut ranges = header.split_whitespace();
            let mut start = || ranges.next().and_then(|range| range.get(1..)?.split(',').next()?.parse().ok());
            (old, new) = (start().unwrap_or(1), start().unwrap_or(1));
            result.push((Some(Line { text: line.into(), number: None, change: Change::Hunk, emphasis: Vec::new() }), None));
            in_hunk = true;
        } else if line.starts_with("diff --git ") {
            flush(&mut result, &mut removed, &mut added);
            in_hunk = false;
        } else if in_hunk {
            match line.as_bytes().first() {
                Some(b'-') => removed.push(numbered(&line[1..], &mut old, Change::Removed)),
                Some(b'+') => added.push(numbered(&line[1..], &mut new, Change::Added)),
                Some(b' ') => {
                    flush(&mut result, &mut removed, &mut added);
                    result.push((
                        Some(numbered(&line[1..], &mut old, Change::Context)),
                        Some(numbered(&line[1..], &mut new, Change::Context)),
                    ));
                }
                _ => {}
            }
        }
    }
    flush(&mut result, &mut removed, &mut added);
    result
}

fn compare(old: &str, new: &str) -> Vec<DiffRow> {
    let (left, right) = (old.lines().collect::<Vec<_>>(), new.lines().collect::<Vec<_>>());
    let mut result = Vec::new();
    let (mut old, mut new) = (1, 1);
    for (a, b) in common(&left, &right).into_iter().chain([(left.len(), right.len())]) {
        let mut removed = left[old - 1..a].iter().map(|line| numbered(line, &mut old, Change::Removed)).collect();
        let mut added = right[new - 1..b].iter().map(|line| numbered(line, &mut new, Change::Added)).collect();
        flush(&mut result, &mut removed, &mut added);
        if a < left.len() && b < right.len() {
            result.push((Some(numbered(left[a], &mut old, Change::Context)), Some(numbered(right[b], &mut new, Change::Context))));
        }
    }
    result
}

fn flush(rows: &mut Vec<DiffRow>, removed: &mut Vec<Line>, added: &mut Vec<Line>) {
    let count = removed.len().max(added.len());
    let (mut removed, mut added) = (removed.drain(..), added.drain(..));
    for _ in 0..count {
        let (mut left, mut right) = (removed.next(), added.next());
        if let (Some(a), Some(b)) = (&mut left, &mut right) {
            let old = words(&a.text);
            let new = words(&b.text);
            let old_words = old.iter().map(|range| &a.text[range.clone()]).collect::<Vec<_>>();
            let new_words = new.iter().map(|range| &b.text[range.clone()]).collect::<Vec<_>>();
            let matched = common(&old_words, &new_words);
            let mut left_matches = matched.iter().map(|&(a, _)| a).peekable();
            let mut right_matches = matched.iter().map(|&(_, b)| b).peekable();
            a.emphasis = old
                .into_iter()
                .enumerate()
                .filter_map(|(index, range)| left_matches.next_if_eq(&index).is_none().then_some(range))
                .collect();
            b.emphasis = new
                .into_iter()
                .enumerate()
                .filter_map(|(index, range)| right_matches.next_if_eq(&index).is_none().then_some(range))
                .collect();
        }
        rows.push((left, right));
    }
}

fn words(text: &str) -> Vec<Range<usize>> {
    // Match whitespace and words as runs. Keep punctuation as separate tokens.
    let mut spans = Vec::new();
    let mut start = 0;
    let mut previous = None;
    for (offset, ch) in text.char_indices() {
        let class = if ch.is_whitespace() {
            0
        } else if ch.is_alphanumeric() || ch == '_' {
            1
        } else {
            2
        };
        if offset != 0 && (previous != Some(class) || class == 2) {
            spans.push(start..offset);
            start = offset;
        }
        previous = Some(class);
    }
    if start < text.len() {
        spans.push(start..text.len());
    }
    spans
}

fn common<T: Eq>(left: &[T], right: &[T]) -> Vec<(usize, usize)> {
    let prefix = left.iter().zip(right).take_while(|(a, b)| a == b).count();
    let suffix = left[prefix..].iter().rev().zip(right[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&left[prefix..left.len() - suffix], &right[prefix..right.len() - suffix]);
    let mut matched = (0..prefix).map(|i| (i, i)).collect::<Vec<_>>();
    let columns = b.len() + 1;
    // Bound the scratch matrix for unusually large patches.
    if !a.is_empty() && !b.is_empty() && (a.len() + 1).saturating_mul(columns) <= 1_000_000 {
        let mut lengths = vec![0_u32; (a.len() + 1) * columns];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                let at = i * columns + j;
                lengths[at] = if a[i] == b[j] { 1 + lengths[at + columns + 1] } else { lengths[at + 1].max(lengths[at + columns]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                matched.push((i + prefix, j + prefix));
                i += 1;
                j += 1;
            } else if lengths[(i + 1) * columns + j] >= lengths[i * columns + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    matched.extend((left.len() - suffix..left.len()).zip(right.len() - suffix..right.len()));
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_layout_and_emphasis_keep_line_numbers_and_utf8() {
        assert_eq!(effective_layout(DiffLayout::Split, 99), DiffLayout::Unified);
        assert_eq!(effective_layout(DiffLayout::Split, 100), DiffLayout::Split);
        let diff = parse_patch("@@ -21,2 +12,2 @@\n first\n-let name = 東京;\n+let name = 京都;");
        let (left, right) = &diff[2];
        let (left, right) = (left.as_ref().unwrap(), right.as_ref().unwrap());
        assert_eq!((left.number, right.number), (Some(22), Some(13)));
        assert_eq!(&right.text[right.emphasis[0].clone()], "京都");
        assert_eq!(compare("one\nold\nlast", "one\nnew\nlast").len(), 3);
    }
}
