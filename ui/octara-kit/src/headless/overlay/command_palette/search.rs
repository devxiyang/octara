use std::ops::Range;

use octara::component_search::{BitPattern, BitSearchIndex};

use super::{Command, CommandMatch};

pub(super) struct PaletteIndex {
    rows: Vec<(String, Command)>,
    fields: BitSearchIndex<SearchField>,
}

struct SearchField {
    row: usize,
    penalty: usize,
    text: String,
}

impl AsRef<str> for SearchField {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

#[derive(Default)]
pub(super) struct QueryScratch {
    ranked: Vec<(usize, usize)>,
    matches: Vec<(usize, usize)>,
}

impl PaletteIndex {
    pub(super) fn new(rows: Vec<(String, Command)>) -> Self {
        let fields = BitSearchIndex::new(rows.iter().enumerate().flat_map(|(row, (_, command))| {
            [&command.label, &command.keywords, &command.description, &command.group]
                .into_iter()
                .enumerate()
                .filter(|(_, text)| !text.is_empty())
                .map(move |(position, text)| SearchField { row, penalty: position * 16, text: text.to_lowercase() })
        }));
        Self { rows, fields }
    }

    pub(super) fn matches(&self, query: &str, scratch: &mut QueryScratch) -> Vec<(String, CommandMatch)> {
        let mut tokens = query.split_whitespace();
        if let Some(first) = tokens.next() {
            self.match_token(first, &mut scratch.ranked);
            for token in tokens {
                if scratch.ranked.is_empty() {
                    break;
                }
                self.match_token(token, &mut scratch.matches);
                let mut hits = scratch.matches.iter().peekable();
                scratch.ranked.retain_mut(|(row, cost)| {
                    while hits.next_if(|(matched, _)| matched < row).is_some() {}
                    if let Some((_, next)) = hits.next_if(|(matched, _)| matched == row) {
                        *cost = cost.saturating_add(*next);
                        true
                    } else {
                        false
                    }
                });
            }
            scratch.ranked.sort_unstable_by_key(|&(position, cost)| (cost, position));
        } else {
            scratch.ranked.clear();
            scratch.ranked.extend((0..self.rows.len()).map(|position| (position, 0)));
        }

        // A group's best match sets its position. Its remaining actions stay together.
        let mut groups = Vec::<(&str, Vec<_>)>::new();
        for &(row, _) in &scratch.ranked {
            let (key, command) = &self.rows[row];
            if let Some((_, actions)) = groups.iter_mut().find(|(group, _)| *group == command.group) {
                actions.push((key, command));
            } else {
                groups.push((&command.group, vec![(key, command)]));
            }
        }
        groups
            .into_iter()
            .flat_map(|(group, actions)| {
                actions.into_iter().enumerate().map(move |(index, (key, command))| {
                    let heading = (index == 0 && !group.is_empty()).then(|| group.to_owned());
                    (key.clone(), CommandMatch { command: command.clone(), heading })
                })
            })
            .collect()
    }

    fn match_token(&self, text: &str, matches: &mut Vec<(usize, usize)>) {
        let token = Token::new(text);
        matches.clear();
        self.fields.filter_subsequences(&token.first, |position, span| {
            let field = &self.fields.candidates()[position];
            if let Some(cost) = token.cost(&field.text, span) {
                let cost = cost + field.penalty;
                // Fields are indexed in row order, so a row's hits are consecutive.
                if let Some((_, best)) = matches.last_mut().filter(|(row, _)| *row == field.row) {
                    *best = (*best).min(cost);
                } else {
                    matches.push((field.row, cost));
                }
            }
        });
    }
}

struct Token<'a> {
    text: &'a str,
    first: BitPattern,
    remainder: Vec<BitPattern>,
    len: usize,
}

impl<'a> Token<'a> {
    fn new(text: &'a str) -> Self {
        let mut rest = text;
        let mut chunks = std::iter::from_fn(|| {
            if rest.is_empty() {
                return None;
            }
            let split = rest.char_indices().nth(u64::BITS as usize).map_or(rest.len(), |(index, _)| index);
            let (segment, next) = rest.split_at(split);
            rest = next;
            BitPattern::new(segment)
        });
        let first = chunks.next().expect("nonempty query token");
        Self { text, first, remainder: chunks.collect(), len: text.chars().count() }
    }

    fn cost(&self, field: &str, first: Range<usize>) -> Option<usize> {
        if field == self.text {
            return Some(0);
        }
        if field.starts_with(self.text) {
            return Some(1);
        }
        if let Some(index) = field.find(self.text) {
            let begins_word = field[..index].chars().next_back().is_some_and(|previous| !previous.is_alphanumeric());
            return Some(if begins_word { 2 } else { 4 });
        }

        let mut rest = field;
        let mut advance = first.end;
        let mut end = first.end;
        for pattern in &self.remainder {
            let next = rest.char_indices().nth(advance)?.0;
            rest = &rest[next..];
            advance = pattern.subsequence_span(rest)?.end;
            end += advance;
        }
        Some(6 + (end - first.start - self.len).min(9))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cost(field: &str, token: &str) -> Option<usize> {
        let token = Token::new(token);
        token.cost(field, token.first.subsequence_span(field)?)
    }

    #[test]
    fn keeps_literal_and_subsequence_ranks() {
        assert!(cost("settings", "set") < cost("settings", "stg"));
        assert_eq!(cost("settings", "gts"), None);
        assert_eq!(cost("\u{e9}clair", "\u{e9}lr"), Some(9));
        let index = PaletteIndex::new(vec![
            ("keyword".into(), Command::new("Open folder").keywords("file")),
            ("label".into(), Command::new("Open file")),
            ("missing".into(), Command::new("Open archive")),
        ]);
        let keys: Vec<_> = index.matches("open file", &mut QueryScratch::default()).into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["label", "keyword"]);
    }

    #[test]
    fn matches_across_word_boundaries_in_long_patterns() {
        let token = "ab".repeat(34);
        let label = format!("{} - {}", &token[..64], &token[64..]);
        assert_eq!(cost(&label, &token), Some(9));
        assert_eq!(cost(&label[..label.len() - 1], &token), None);
    }
}
