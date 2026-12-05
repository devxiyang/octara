use super::*;

const SOURCE: &str = "Some ~~deleted~~ text\n\n```rust\nlet value = 1;\n```";

#[test]
fn ast_entries_are_bounded_and_recent_hits_survive() {
    let cache = DocumentCache::new(2, 2);
    let profile = DocumentPrefetch::new(cache.clone(), MarkdownTheme::default(), ParseOptions::default());
    let first = profile.document(SOURCE);
    let second = profile.document("Second");
    assert!(Arc::ptr_eq(&first.ast, &profile.document(SOURCE).ast));
    profile.document("Third");
    assert!(Arc::ptr_eq(&first.ast, &profile.document(SOURCE).ast));
    assert!(!Arc::ptr_eq(&second.ast, &profile.document("Second").ast));
    assert_eq!(cache.stats().parses, 4);
    assert_eq!(cache.stats().parse_hits, 2);
}

#[test]
fn pressure_reclaims_completed_documents_and_recovers_admissions() {
    use octara::MemoryPressure;
    let cache = DocumentCache::new(2, 2);
    let profile = DocumentPrefetch::new(cache.clone(), MarkdownTheme::default(), ParseOptions::default());
    let cold = profile.document("Cold paragraph");
    let current = profile.document(SOURCE);
    cache.0.trim(&mut CacheTrim::new(MemoryPressure::Warning, false));
    assert!(Arc::ptr_eq(&current.ast, &profile.document(SOURCE).ast));
    assert!(!Arc::ptr_eq(&cold.ast, &profile.document("Cold paragraph").ast));
    cache.0.trim(&mut CacheTrim::new(MemoryPressure::Critical, false));
    let transient = profile.document(SOURCE);
    assert!(!Arc::ptr_eq(&transient.ast, &profile.document(SOURCE).ast));
    assert_eq!(current.blocks(), transient.blocks());
    cache.0.trim(&mut CacheTrim::new(MemoryPressure::Normal, false));
    let restored = profile.document(SOURCE);
    assert!(Arc::ptr_eq(&restored.ast, &profile.document(SOURCE).ast));
}

#[test]
fn stylesheet_options_and_preview_are_independent_keys() {
    let cache = DocumentCache::default();
    let theme = MarkdownTheme::default();
    let options = ParseOptions::default();
    let profile = DocumentPrefetch::new(cache.clone(), theme, options);
    let alternate = DocumentPrefetch::new(cache.clone(), theme, ParseOptions { strikethrough: false, ..options });
    let themed = DocumentPrefetch::new(cache.clone(), MarkdownTheme::chat(), options);
    assert_ne!(profile.document(SOURCE).blocks(), alternate.document(SOURCE).blocks());
    themed.document(SOURCE);
    let unfinished = "```rust\nlet value =";
    assert_eq!(profile.document(unfinished).blocks().len(), 1);
    let filter = StreamingFilter { code_blocks: crate::StreamingPolicy::Hidden, ..StreamingFilter::default() };
    assert!(profile.streaming_document(unfinished, filter).blocks().is_empty());
    assert_eq!(cache.stats().parses, 5);
    profile.document(SOURCE);
    profile.streaming_document(unfinished, filter);
    assert_eq!(cache.stats().parse_hits, 2);
}

#[test]
fn live_store_reparses_only_the_tail_and_shares_the_final_snapshot() {
    let cache = DocumentCache::default();
    let profile = DocumentPrefetch::new(cache.clone(), MarkdownTheme::default(), ParseOptions::default());
    let mut store = profile.streaming_store(StreamingFilter::default());
    let mut source = format!("{}\n\n**active", "Stable paragraph\n\n".repeat(200));
    let initial = store.update(&source, false);
    let before_append = store.store.parsed_bytes();
    let boundary = store.store.finished_end();
    source.push_str(" tail");
    let appended = store.update(&source, false);
    assert_eq!(store.store.parsed_bytes() - before_append, (source.len() - boundary) as u64);
    assert!(source.len() - boundary < 64);
    assert_eq!(initial.blocks().len(), appended.blocks().len());
    let last = appended.blocks().len() - 1;
    assert!(initial.blocks()[..last].iter().zip(appended.blocks()).all(|(a, b)| Arc::ptr_eq(a, b)));
    assert!(appended.block(last).unwrap().row_text().text.ends_with("active tail"));

    let finished = store.update(&source, true);
    let counts = cache.stats();
    let remounted = profile.document(&source);
    assert_eq!(finished.blocks(), remounted.blocks());
    assert_eq!(finished.block(last).unwrap().row_text().text, "**active tail");
    assert_eq!(cache.stats().parses, counts.parses);
    assert_eq!(cache.stats().parse_hits, counts.parse_hits + 1);
}

#[cfg(feature = "highlight")]
#[test]
fn concurrent_workers_share_parse_and_highlight_computations() {
    use std::sync::Barrier;

    struct Counting(Arc<AtomicUsize>);

    impl crate::CodeHighlighter for Counting {
        fn highlight(&self, _: &str, _: &str) -> Option<Vec<Rich>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    let cache = DocumentCache::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let profile = DocumentPrefetch {
        highlighter: HighlighterKey(Some(Arc::new(Counting(calls.clone())))),
        ..DocumentPrefetch::new(cache.clone(), MarkdownTheme::default(), ParseOptions::default())
    };
    let start = Barrier::new(8);
    let results = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    profile.prepare(SOURCE)
                })
            })
            .collect();
        tasks.into_iter().map(|task| task.join().unwrap()).collect::<Vec<_>>()
    });
    assert!(results.iter().all(|document| Arc::ptr_eq(&results[0].ast, &document.ast)));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(cache.stats(), DocumentCacheStats { parses: 1, parse_hits: 7, highlights: 1, highlight_hits: 7 });
}
