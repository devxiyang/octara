//! Search marks over retained text, shared by host renderers.

use super::{NodeId, Tree, TreeDelta};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub node: NodeId,
    pub bytes: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchMark {
    pub target: SearchMatch,
    pub active: bool,
    pub color: crate::model::theme::Color,
}

impl Tree {
    /// Searches mounted, visible text in document order.
    pub fn find_text(&self, region: NodeId, query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
        if query.is_empty() || !self.is_live(region) {
            return Vec::new();
        }
        let query = if case_sensitive { query.to_owned() } else { query.to_lowercase() };
        let mut matches = Vec::new();
        for node in self.subtree(region).filter(|&node| self.is_shown(node)) {
            let Some(text) = self.text(node) else { continue };
            let value = text.text.as_ref();
            if case_sensitive {
                matches.extend(value.match_indices(&query).map(|(start, _)| SearchMatch { node, bytes: start..start + query.len() }));
            } else {
                folded_matches(value, &query, |bytes| matches.push(SearchMatch { node, bytes }));
            }
        }
        matches
    }

    pub fn has_search_marks(&self) -> bool {
        !self.search_marks.is_empty()
    }

    pub fn search_marks(&self, node: NodeId) -> impl Iterator<Item = &SearchMark> {
        self.search_marks.values().flat_map(move |marks| {
            let first = marks.partition_point(|mark| mark.target.node < node);
            marks[first..].iter().take_while(move |mark| mark.target.node == node)
        })
    }

    pub(super) fn update_search_marks(&mut self, region: NodeId, mut marks: Vec<SearchMark>, delta: &mut TreeDelta) {
        if !self.is_live(region) {
            return;
        }
        marks.retain(|mark| self.text(mark.target.node).is_some_and(|text| text.text.get(mark.target.bytes.clone()).is_some()));
        marks.sort_unstable_by_key(|mark| (mark.target.node, mark.target.bytes.start));
        for mark in self.search_marks.get(region).into_iter().flatten().chain(&marks) {
            delta.paint_dirty.insert(mark.target.node);
        }
        if marks.is_empty() {
            self.search_marks.remove(region);
        } else {
            self.search_marks.insert(region, marks);
        }
    }
}

fn folded_matches(value: &str, query: &str, mut matched: impl FnMut(Range<usize>)) {
    if value.is_ascii() {
        for (start, _) in value.to_ascii_lowercase().match_indices(query) {
            matched(start..start + query.len());
        }
        return;
    }
    let mut folded = String::with_capacity(value.len());
    let mut positions = Vec::new();
    for (offset, ch) in value.char_indices() {
        positions.push((folded.len(), offset));
        folded.extend(ch.to_lowercase());
    }
    positions.push((folded.len(), value.len()));
    let mut previous = 0;
    for (start, _) in folded.match_indices(query) {
        let first = positions.partition_point(|&(offset, _)| offset <= start) - 1;
        let last = positions.partition_point(|&(offset, _)| offset < start + query.len());
        let bytes = positions[first].1..positions[last].1;
        if bytes.start >= previous {
            previous = bytes.end;
            matched(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_folding_preserves_source_byte_ranges() {
        let mut result = Vec::new();
        folded_matches("Ab İä 中 À", "i", |range| result.push(range));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], 3..5);
    }
}
