//! Run with `cargo run --release -p octara-core --example bit_search_bench`.
//! Pass `-- --check` to enforce the search latency ceiling.

use octara_core::kernel::{BitPattern, BitSearchIndex};
use std::hint::black_box;
use std::ops::Range;
use std::time::{Duration, Instant};

const ACTIONS: [&str; 20] = [
    "archive",
    "close",
    "compare",
    "copy",
    "create",
    "delete",
    "duplicate",
    "edit",
    "export",
    "find",
    "format",
    "import",
    "merge",
    "move",
    "open",
    "pin",
    "preview",
    "rename",
    "restore",
    "share",
];
const OBJECTS: [&str; 20] = [
    "bookmark", "branch", "calendar", "design", "document", "folder", "image", "issue", "json", "layout", "note", "palette", "project",
    "query", "release", "script", "svg", "terminal", "theme", "ticket",
];
const SCOPES: [&str; 10] = [
    "for account",
    "from bookmarks",
    "from clipboard",
    "from history",
    "from inbox",
    "from toolkit",
    "in channel",
    "in panel",
    "in team",
    "in workspace",
];
const QUERIES: [&str; 4] = ["exsvg", "fmtjson", "cmpqry", "rstrtheme"];
const ITEMS: usize = 100_000;
const SAMPLES: usize = 100;
const CEILING: Duration = Duration::from_micros(500);

fn labels() -> Vec<String> {
    (0..ITEMS)
        .map(|index| {
            // A coprime multiplier permutes the corpus without grouping near-identical labels.
            let ordinal = (index as u64 * 79_919 % ITEMS as u64) as usize;
            let action = ACTIONS[ordinal % ACTIONS.len()];
            let object = OBJECTS[ordinal / ACTIONS.len() % OBJECTS.len()];
            let scope = SCOPES[ordinal / (ACTIONS.len() * OBJECTS.len()) % SCOPES.len()];
            let project = ordinal / (ACTIONS.len() * OBJECTS.len() * SCOPES.len()) + 1;
            format!("{action} {object} {scope} {project}")
        })
        .collect()
}

fn reference(query: &str, candidate: &str) -> Option<Range<usize>> {
    let mut characters = candidate.chars().enumerate();
    let mut start = None;
    let mut end = 0;
    for character in query.chars() {
        let (position, _) = characters.by_ref().find(|(_, candidate)| *candidate == character)?;
        start.get_or_insert(position);
        end = position + 1;
    }
    Some(start.unwrap_or(0)..end)
}

fn measure(mut scan: impl FnMut()) -> (Duration, Duration) {
    let mut samples = [Duration::ZERO; SAMPLES];
    for sample in &mut samples {
        let start = Instant::now();
        scan();
        *sample = start.elapsed();
    }
    samples.sort_unstable();
    (samples[SAMPLES / 2], samples[SAMPLES * 99 / 100 - 1])
}

fn main() {
    let mut args = std::env::args().skip(1);
    let check = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some("--check"), None) => true,
        _ => panic!("usage: bit_search_bench [--check]"),
    };
    let labels = labels();
    let index_start = Instant::now();
    let index = BitSearchIndex::new(labels.iter().map(String::as_str));
    println!("Built index for {ITEMS} synthetic command labels in {:.2?}", index_start.elapsed());

    for query in QUERIES {
        let pattern = BitPattern::new(query).unwrap();
        let expected: Vec<_> =
            labels.iter().enumerate().filter_map(|(position, label)| Some((position, reference(query, label)?))).collect();
        assert!(!expected.is_empty());
        let mut matches = Vec::with_capacity(expected.len());

        let (p50, p99) = measure(|| {
            matches.clear();
            black_box(&index).filter_subsequences(black_box(&pattern), |position, span| matches.push((position, span)));
            black_box(&matches);
        });
        assert_eq!(matches, expected);
        if check {
            println!("{query:10} {:5} matches  p50 {p50:>9.2?}  p99 {p99:>9.2?}", matches.len());
            assert!(p99 < CEILING, "{query} exceeded the {CEILING:?} search ceiling at p99 ({p99:?})");
            continue;
        }
        let (baseline, _) = measure(|| {
            matches.clear();
            matches.extend(
                black_box(&labels).iter().enumerate().filter_map(|(position, label)| Some((position, reference(black_box(query), label)?))),
            );
            black_box(&matches);
        });
        assert_eq!(matches, expected);
        println!(
            "{query:10} {:5} matches  p50 {p50:>9.2?}  p99 {p99:>9.2?}  greedy scan p50 {baseline:>9.2?} ({:.1}x)",
            matches.len(),
            baseline.as_secs_f64() / p50.as_secs_f64(),
        );
    }
}
