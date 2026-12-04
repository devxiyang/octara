//! Content-addressed Markdown data shared by mounted views and background tasks.

mod lru;

#[cfg(feature = "highlight")]
use crate::ast::Kind;
use crate::ast::{Block, ParseOptions, parse};
use crate::store::{AstOverlay, DocumentStore};
use crate::stream::{StreamingFilter, finished_blocks_end, parse_stream};
use crate::{MarkdownTheme, RowText, plain};
use lru::Lru;
use octara::prelude::*;
use octara::{CachePriority, CacheTrim, ManagedCache};
use std::hash::{DefaultHasher, Hash, Hasher};
#[cfg(feature = "highlight")]
use std::sync::Weak;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// Bounded, shareable cache for immutable Markdown ASTs and rendered code lines.
///
/// A window supplies its own default. Provide a clone to share entries across windows or to
/// give a subtree a dedicated cache. Cloning the handle retains the same entries and counters.
#[derive(Clone)]
pub struct DocumentCache(Arc<CacheInner>);

struct CacheInner {
    documents: Lru<DocumentKey, Arc<CachedAst>>,
    #[cfg(feature = "highlight")]
    code: Lru<CodeKey, CodeLines>,
    parses: AtomicUsize,
    parse_hits: AtomicUsize,
    highlights: AtomicUsize,
    highlight_hits: AtomicUsize,
}

impl ManagedCache for CacheInner {
    fn priority(&self) -> CachePriority {
        CachePriority::Documents
    }

    fn trim(&self, trim: &mut CacheTrim<'_>) {
        self.documents.trim(trim);
        #[cfg(feature = "highlight")]
        self.code.trim(trim);
    }
}

/// Cache lookups and computations, accumulated since the cache was created.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DocumentCacheStats {
    pub parses: usize,
    pub parse_hits: usize,
    pub highlights: usize,
    pub highlight_hits: usize,
}

impl Default for DocumentCache {
    fn default() -> Self {
        Self::new(128, 512)
    }
}

impl DocumentCache {
    /// Sets the maximum number of retained ASTs and highlighted code blocks.
    /// A capacity of zero shares concurrent work but retains no completed entries.
    pub fn new(document_capacity: usize, highlight_capacity: usize) -> Self {
        #[cfg(not(feature = "highlight"))]
        let _ = highlight_capacity;
        Self(Arc::new(CacheInner {
            documents: Lru::new(document_capacity),
            #[cfg(feature = "highlight")]
            code: Lru::new(highlight_capacity),
            parses: AtomicUsize::new(0),
            parse_hits: AtomicUsize::new(0),
            highlights: AtomicUsize::new(0),
            highlight_hits: AtomicUsize::new(0),
        }))
    }

    pub fn for_build(build: &mut BuildCx<'_>) -> Self {
        let cache = build.env_key::<crate::DocumentCacheKey>().unwrap_or_else(|| build.window_resource());
        cache.register(build);
        cache
    }

    /// Enrolls a custom cache in the application's memory pressure policy.
    pub fn register(&self, build: &BuildCx<'_>) {
        build.register_cache(&self.0);
    }

    pub fn stats(&self) -> DocumentCacheStats {
        DocumentCacheStats {
            parses: self.0.parses.load(Ordering::Relaxed),
            parse_hits: self.0.parse_hits.load(Ordering::Relaxed),
            highlights: self.0.highlights.load(Ordering::Relaxed),
            highlight_hits: self.0.highlight_hits.load(Ordering::Relaxed),
        }
    }

    /// Warms the final parse and code highlighting using the default highlighter.
    pub fn prefetch(&self, source: &str, theme: MarkdownTheme, options: ParseOptions) -> CachedDocument {
        DocumentPrefetch::new(self.clone(), theme, options).prepare(source)
    }

    pub(crate) fn ast(
        &self,
        source: &str,
        theme: ThemeKey,
        options: ParseOptions,
        preview: Option<StreamingFilter>,
    ) -> (Arc<CachedAst>, bool) {
        let text = HashedText::new(source);
        let key = DocumentKey { text: text.clone(), theme, options, preview };
        let (ast, hit) = self.0.documents.get_or_insert(key, || {
            self.0.parses.fetch_add(1, Ordering::Relaxed);
            let parsed = match preview {
                Some(filter) => parse_stream(source, 0, options, filter),
                None => parse(source, 0, options),
            };
            let blocks = parsed.blocks.into_iter().map(Arc::new).collect();
            Arc::new(CachedAst::new(text.source, blocks, parsed.starts.into(), preview.is_some()))
        });
        if hit {
            self.0.parse_hits.fetch_add(1, Ordering::Relaxed);
        }
        (ast, hit)
    }

    pub(crate) fn retain(&self, ast: CachedAst, theme: ThemeKey, options: ParseOptions, preview: Option<StreamingFilter>) {
        let key = DocumentKey { text: HashedText::from_arc(ast.source.clone()), theme, options, preview };
        self.0.documents.insert(key, Arc::new(ast));
    }

    pub(crate) fn record_tail_parse(&self) {
        self.0.parses.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(feature = "highlight")]
    pub(crate) fn code_lines(&self, theme: ThemeKey, highlighter: HighlighterKey, language: &str, text: &str) -> CodeLines {
        let key = CodeKey {
            language: language.into(),
            text: HashedText::new(text),
            theme,
            highlighter: HighlighterId(highlighter.0.as_ref().map(Arc::downgrade)),
        };
        let (lines, hit) = self.0.code.get_or_insert(key, || {
            self.0.highlights.fetch_add(1, Ordering::Relaxed);
            crate::highlight::highlight_code(highlighter.0.as_deref(), language, text).map(|lines| {
                lines
                    .into_iter()
                    .map(|line| Arc::new(if line.as_str().is_empty() { crate::render::selectable_line("").into() } else { line }))
                    .collect()
            })
        });
        if hit {
            self.0.highlight_hits.fetch_add(1, Ordering::Relaxed);
        }
        lines
    }
}

#[derive(Clone, PartialEq, Eq)]
struct HashedText {
    hash: u64,
    source: Arc<str>,
}

impl HashedText {
    fn new(source: &str) -> Self {
        Self::from_arc(source.into())
    }

    fn from_arc(source: Arc<str>) -> Self {
        Self { hash: hash(&source), source }
    }
}

impl Hash for HashedText {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// The stylesheet is compared structurally. Only its hashable fields feed the bucket hash,
/// since dimension and color values use floating-point equality.
#[derive(Clone)]
pub(crate) struct ThemeKey(Arc<MarkdownTheme>);

impl ThemeKey {
    pub(crate) fn theme(&self) -> &MarkdownTheme {
        &self.0
    }
}

impl From<MarkdownTheme> for ThemeKey {
    fn from(theme: MarkdownTheme) -> Self {
        Self(Arc::new(theme))
    }
}

impl PartialEq for ThemeKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Eq for ThemeKey {}

impl Hash for ThemeKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let theme = &self.0;
        theme.strong_weight.hash(state);
        theme.link.underline.hash(state);
        theme.list.bullet.hash(state);
        theme.list.ordered_suffix.hash(state);
        theme.code_block.wrap_lines.hash(state);
        theme.code_block.show_header.hash(state);
        theme.code_block.show_copy.hash(state);
        theme.code_block.line_numbers.hash(state);
        for heading in theme.headings {
            heading.weight.hash(state);
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct DocumentKey {
    text: HashedText,
    theme: ThemeKey,
    options: ParseOptions,
    preview: Option<StreamingFilter>,
}

#[cfg(feature = "highlight")]
type CodeLines = Option<Arc<[Arc<Rich>]>>;

#[cfg(feature = "highlight")]
#[derive(Clone, Default)]
pub(crate) struct HighlighterKey(Option<Arc<dyn crate::CodeHighlighter>>);

#[cfg(feature = "highlight")]
impl HighlighterKey {
    pub(crate) fn for_build(build: &BuildCx<'_>) -> Self {
        Self(build.env_key::<crate::CodeHighlighterKey>())
    }
}

#[cfg(feature = "highlight")]
struct HighlighterId(Option<Weak<dyn crate::CodeHighlighter>>);

#[cfg(feature = "highlight")]
impl PartialEq for HighlighterId {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Weak::ptr_eq(a, b),
            _ => self.0.is_none() && other.0.is_none(),
        }
    }
}

#[cfg(feature = "highlight")]
impl Eq for HighlighterId {}

#[cfg(feature = "highlight")]
impl Hash for HighlighterId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ref().map(|value| value.as_ptr().cast::<()>()).hash(state);
    }
}

#[cfg(feature = "highlight")]
#[derive(PartialEq, Eq, Hash)]
struct CodeKey {
    language: Arc<str>,
    text: HashedText,
    theme: ThemeKey,
    highlighter: HighlighterId,
}

pub(crate) struct CachedAst {
    source: Arc<str>,
    pub(crate) blocks: Arc<[Arc<Block>]>,
    pub(crate) starts: Arc<[usize]>,
    finished_end: usize,
    overlay: OnceLock<Arc<AstOverlay>>,
}

impl CachedAst {
    pub(crate) fn new(source: Arc<str>, blocks: Arc<[Arc<Block>]>, starts: Arc<[usize]>, preview: bool) -> Self {
        let boundary = finished_blocks_end(&source, &blocks, &starts);
        let finished_end = if preview { blocks.last().map_or(boundary, |block| boundary.max(block.source.start)) } else { source.len() };
        Self { source, blocks, starts, finished_end, overlay: OnceLock::new() }
    }

    pub(crate) fn overlay(&self, recognizer: Option<&crate::TextRecognizer>) -> Arc<AstOverlay> {
        let build = || Arc::new(AstOverlay::for_document(&self.blocks, &self.source, self.finished_end, recognizer));
        if recognizer.is_some() { build() } else { self.overlay.get_or_init(build).clone() }
    }
}

/// Worker-safe inputs captured from a Markdown mount's window and rendering scope.
#[derive(Clone)]
pub struct DocumentPrefetch {
    pub(crate) cache: DocumentCache,
    pub(crate) theme: ThemeKey,
    options: ParseOptions,
    recognizer: Option<crate::TextRecognizer>,
    #[cfg(feature = "highlight")]
    pub(crate) highlighter: HighlighterKey,
}

impl DocumentPrefetch {
    pub fn new(cache: DocumentCache, theme: MarkdownTheme, options: ParseOptions) -> Self {
        Self {
            cache,
            theme: theme.into(),
            options,
            recognizer: None,
            #[cfg(feature = "highlight")]
            highlighter: HighlighterKey::default(),
        }
    }

    pub fn for_build(build: &mut BuildCx<'_>, theme: MarkdownTheme, options: ParseOptions) -> Self {
        Self {
            #[cfg(feature = "highlight")]
            highlighter: HighlighterKey::for_build(build),
            recognizer: crate::scoped_renderer(build).text_recognizer().cloned(),
            ..Self::new(DocumentCache::for_build(build), theme, options)
        }
    }

    /// Resolves the AST without loading code highlights.
    pub fn document(&self, source: &str) -> CachedDocument {
        self.document_with_preview(source, None)
    }

    /// Looks up a finished document without computing or waiting on a cache miss.
    pub fn cached_document(&self, source: &str) -> Option<CachedDocument> {
        let key = DocumentKey { text: HashedText::new(source), theme: self.theme.clone(), options: self.options, preview: None };
        let ast = self.cache.0.documents.get(&key)?;
        self.cache.0.parse_hits.fetch_add(1, Ordering::Relaxed);
        Some(CachedDocument { ast, profile: self.clone(), custom_overlay: self.recognizer.as_ref().map(|_| Arc::new(OnceLock::new())) })
    }

    /// Resolves an unfinished source with the same filtering as a streaming mount.
    pub fn streaming_document(&self, source: &str, filter: StreamingFilter) -> CachedDocument {
        self.document_with_preview(source, Some(filter))
    }

    /// Starts an incremental parse for one live source. Keep the store with the active
    /// document or part, and feed each new source revision to the same store.
    pub fn streaming_store(&self, filter: StreamingFilter) -> StreamingDocumentStore {
        let mut store =
            DocumentStore::new(true, self.options).with_cache(self.cache.clone(), *self.theme.theme()).with_streaming_filter(filter);
        if let Some(recognizer) = &self.recognizer {
            store = store.with_text_recognizer(recognizer.clone());
        }
        StreamingDocumentStore { profile: self.clone(), store, snapshot: None }
    }

    fn document_with_preview(&self, source: &str, preview: Option<StreamingFilter>) -> CachedDocument {
        let (ast, _) = self.cache.ast(source, self.theme.clone(), self.options, preview);
        CachedDocument { ast, profile: self.clone(), custom_overlay: self.recognizer.as_ref().map(|_| Arc::new(OnceLock::new())) }
    }

    /// Warms the final parse and the highlights for all its code blocks.
    pub fn prepare(&self, source: &str) -> CachedDocument {
        let document = self.document(source);
        document.ast.overlay(None);
        #[cfg(feature = "highlight")]
        for block in document.blocks() {
            self.warm_highlights(block);
        }
        document
    }

    #[cfg(feature = "highlight")]
    fn warm_highlights(&self, block: &Block) {
        match &block.kind {
            Kind::Code { lang, text, .. } => {
                self.cache.code_lines(self.theme.clone(), self.highlighter.clone(), lang, text);
            }
            Kind::Quote { blocks, .. } => blocks.iter().for_each(|block| self.warm_highlights(block)),
            Kind::List { items, .. } => items.iter().flat_map(|item| &item.blocks).for_each(|block| self.warm_highlights(block)),
            _ => {}
        }
    }
}

/// Incremental source state for one active Markdown document or part.
///
/// Immutable row snapshots can outlive this store and are safe to use on workers.
pub struct StreamingDocumentStore {
    profile: DocumentPrefetch,
    store: DocumentStore,
    snapshot: Option<CachedDocument>,
}

impl StreamingDocumentStore {
    /// Updates the source and returns the current projection. Appends preserve the stable
    /// prefix. Set `finished` to true to apply the final parse and share it with future mounts.
    pub fn update(&mut self, source: &str, finished: bool) -> CachedDocument {
        if self.store.update_with_completion(source, false, finished) {
            self.snapshot = None;
        }
        self.snapshot
            .get_or_insert_with(|| CachedDocument {
                ast: Arc::new(self.store.cached_ast()),
                profile: self.profile.clone(),
                custom_overlay: Some(Arc::new(OnceLock::from(Arc::new(self.store.overlay())))),
            })
            .clone()
    }
}

impl Drop for StreamingDocumentStore {
    fn drop(&mut self) {
        self.store.retain_preview();
    }
}

/// Immutable data for a parsed Markdown document, usable independently of its cache residency.
#[derive(Clone)]
pub struct CachedDocument {
    ast: Arc<CachedAst>,
    profile: DocumentPrefetch,
    custom_overlay: Option<Arc<OnceLock<Arc<AstOverlay>>>>,
}

impl CachedDocument {
    pub fn source(&self) -> &str {
        &self.ast.source
    }

    pub fn blocks(&self) -> &[Arc<Block>] {
        &self.ast.blocks
    }

    pub fn block(&self, index: usize) -> Option<CachedBlock> {
        let block = self.ast.blocks.get(index)?.clone();
        let start = if index == 0 { 0 } else { self.ast.starts[index] };
        let end = self.ast.starts.get(index + 1).copied().unwrap_or(self.source().len());
        let source = if start == 0 && end == self.source().len() { self.ast.source.clone() } else { self.source()[start..end].into() };
        let overlay = match &self.custom_overlay {
            Some(overlay) => overlay.get_or_init(|| self.ast.overlay(self.profile.recognizer.as_ref())).clone(),
            None => self.ast.overlay(None),
        };
        Some(CachedBlock { block, source, overlay: Arc::new(overlay.for_row(index)), profile: self.profile.clone() })
    }
}

/// A top-level Markdown block with its original source and document-order metadata.
#[derive(Clone)]
pub struct CachedBlock {
    block: Arc<Block>,
    source: Arc<str>,
    overlay: Arc<AstOverlay>,
    profile: DocumentPrefetch,
}

impl CachedBlock {
    /// Uses the current Markdown style when preparing this block's text.
    pub fn with_theme(mut self, theme: &MarkdownTheme) -> Self {
        if self.profile.theme.theme() != theme {
            self.profile.theme = (*theme).into();
        }
        self
    }

    pub fn ast(&self) -> &Block {
        &self.block
    }

    pub fn row_text(&self) -> RowText {
        RowText { text: plain(self.ast()), markdown: self.markdown().to_owned() }
    }

    /// Warms syntax highlighting for this block and any nested code blocks.
    pub fn warm_highlights(&self) {
        #[cfg(feature = "highlight")]
        self.profile.warm_highlights(self.ast());
    }

    /// Original Markdown for this selection row, with its trailing block separator trimmed.
    pub fn markdown(&self) -> &str {
        self.source_segment().trim_end()
    }

    /// Original source from the start of this block to the start of its successor.
    pub fn source_segment(&self) -> &str {
        &self.source
    }

    pub(crate) fn block_arc(&self) -> Arc<Block> {
        self.block.clone()
    }

    pub(crate) fn overlay(&self) -> Arc<AstOverlay> {
        self.overlay.clone()
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.overlay.is_finished(self.ast())
    }

    pub(crate) fn profile(&self) -> &DocumentPrefetch {
        &self.profile
    }
}

impl PartialEq for CachedBlock {
    fn eq(&self, other: &Self) -> bool {
        self.profile.theme == other.profile.theme
            && (Arc::ptr_eq(&self.block, &other.block) || self.block == other.block)
            && self.source == other.source
            && self.overlay.same_row(self.ast(), &other.overlay, other.ast())
    }
}

#[cfg(test)]
mod tests {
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
}
