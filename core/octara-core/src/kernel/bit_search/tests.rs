use super::*;
use crate::kernel::test_support::{OracleRng, STEPS};
use alloc::string::String;

fn edit_oracle(pattern: &str, candidate: &str, substring: bool) -> usize {
    let pattern: Vec<_> = pattern.chars().collect();
    let mut current: Vec<_> = (0..=pattern.len()).collect();
    let mut best = pattern.len();
    for (index, character) in candidate.chars().enumerate() {
        let mut diagonal = current[0];
        current[0] = if substring { 0 } else { index + 1 };
        for (column, expected) in pattern.iter().enumerate() {
            let previous = current[column + 1];
            current[column + 1] = (previous + 1).min(current[column] + 1).min(diagonal + usize::from(*expected != character));
            diagonal = previous;
        }
        best = best.min(current[pattern.len()]);
    }
    if substring { best } else { current[pattern.len()] }
}

fn subsequence_oracle(pattern: &str, candidate: &str) -> Option<Range<usize>> {
    let mut candidate = candidate.chars().enumerate();
    let mut start = None;
    let mut end = 0;
    for character in pattern.chars() {
        let (index, _) = candidate.by_ref().find(|(_, current)| *current == character)?;
        start.get_or_insert(index);
        end = index + 1;
    }
    Some(start.unwrap_or(0)..end)
}

fn random_text(rng: &mut OracleRng, len: usize, alphabet: &[char]) -> String {
    (0..len).map(|_| alphabet[rng.index(alphabet.len())]).collect()
}

#[test]
fn matches_dynamic_programming_and_subsequence_oracles() {
    const ASCII: &[char] = &['a', 'a', 'b', 'c', 'A', ' ', '\0'];
    const UNICODE: &[char] = &['a', 'b', 'a', '\u{e9}', '\u{1f984}', '\u{754c}', '\u{1f4a1}'];
    let mut rng = OracleRng::new(0x8af5_8dbc_3fb8_71bc);
    for step in 0..STEPS {
        let alphabet = if step & 1 == 0 { ASCII } else { UNICODE };
        let candidate_len = rng.index(36);
        let pattern_len = if step % 101 == 0 { WORD_BITS } else { rng.index(21) };
        let pattern = random_text(&mut rng, pattern_len, alphabet);
        let mut candidate = random_text(&mut rng, candidate_len, alphabet);
        if step % 4 == 0 {
            candidate.push_str(&pattern);
        }
        let compiled = BitPattern::new(&pattern).unwrap();
        assert_eq!(compiled.edit_distance(&candidate), edit_oracle(&pattern, &candidate, false), "step {step}");
        assert_eq!(compiled.substring_distance(&candidate), edit_oracle(&pattern, &candidate, true), "step {step}");
        assert_eq!(compiled.subsequence_span(&candidate), subsequence_oracle(&pattern, &candidate), "step {step}");
        assert_eq!(compiled.matches_prefix(&candidate), candidate.starts_with(&pattern), "step {step}");
    }
    assert!(BitPattern::new(&"a".repeat(65)).is_none());
    assert!(BitPattern::new(&"\u{e9}".repeat(65)).is_none());
}

#[test]
fn indexed_results_match_order_and_spans_including_partial_blocks() {
    const ALPHABET: &[char] = &['a', 'b', 'c', 'c', 'a', 'C', '\u{1f984}', '\u{754c}'];
    let mut rng = OracleRng::new(0xefb5_934e_20b9_246b);
    let candidates: Vec<_> = (0..3 * ROWS_PER_BLOCK + 13)
        .map(|_| {
            let len = rng.index(31);
            random_text(&mut rng, len, ALPHABET)
        })
        .collect();
    let index = BitSearchIndex::new(candidates.clone());

    for step in 0..STEPS.div_ceil(candidates.len()) {
        let len = rng.index(10);
        let pattern = random_text(&mut rng, len, ALPHABET);
        let expected: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter_map(|(position, candidate)| Some((position, subsequence_oracle(&pattern, candidate)?)))
            .collect();
        let mut actual = Vec::new();
        let compiled = BitPattern::new(&pattern).unwrap();
        index.filter_subsequences(&compiled, |position, span| actual.push((position, span)));
        assert_eq!(actual, expected, "step {step}");

        let expected: Vec<_> =
            candidates.iter().enumerate().filter_map(|(position, text)| text.contains(&pattern).then_some(position)).collect();
        let mut actual = Vec::new();
        index.filter_substrings(&compiled, |position| actual.push(position));
        assert_eq!(actual, expected, "step {step}");
    }
}
