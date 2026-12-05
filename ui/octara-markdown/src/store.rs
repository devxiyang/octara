//! Incremental parsing and document-order metadata kept outside the parsed AST.

mod overlay;
mod update;

use overlay::OverlayBuilder;
pub use overlay::{AstOverlay, CollectedBlocks, ImageOccurrence, LinkOccurrence};
pub(crate) use overlay::{inline_images, standalone_link};

use crate::MarkdownTheme;
use crate::ast::{Block, ParseOptions, parse};
use crate::cache::{CachedAst, DocumentCache, ThemeKey};
use crate::pills::TextRecognizer;
use crate::stream::{StreamingFilter, finished_blocks_end, may_define_link_reference, parse_stream};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// An immutable, independently owned document snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedDocument {
    pub blocks: Arc<[Arc<Block>]>,
    pub starts: Arc<[usize]>,
    pub collected: CollectedBlocks,
}

/// Borrowed view of an unchanged prefix. Constructing it never walks the blocks.
#[derive(Clone, Copy, Debug)]
pub struct FinishedBlocks<'a> {
    pub blocks: &'a [Arc<Block>],
    pub starts: &'a [usize],
}

impl FinishedBlocks<'_> {
    pub fn len(self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(self) -> bool {
        self.blocks.is_empty()
    }
}

pub struct DocumentStore {
    source: String,
    blocks: Vec<Arc<Block>>,
    starts: Vec<usize>,
    options: ParseOptions,
    filter: StreamingFilter,
    streaming: bool,
    finished: bool,
    has_reference: bool,
    boundary: usize,
    shared: usize,
    full_parses: u64,
    parsed_bytes: u64,
    overlay: Mutex<OverlayBuilder>,
    snapshot: OnceLock<ParsedDocument>,
    cache: Option<(DocumentCache, ThemeKey)>,
    preview_needs_retaining: bool,
    literal_verified: bool,
}

impl Default for DocumentStore {
    fn default() -> Self {
        Self::new(false, ParseOptions::default())
    }
}

impl DocumentStore {
    pub fn new(streaming: bool, options: ParseOptions) -> Self {
        Self {
            source: String::new(),
            blocks: Vec::new(),
            starts: Vec::new(),
            options,
            filter: StreamingFilter::default(),
            streaming,
            finished: false,
            has_reference: false,
            boundary: 0,
            shared: 0,
            full_parses: 0,
            parsed_bytes: 0,
            overlay: Mutex::default(),
            snapshot: OnceLock::new(),
            cache: None,
            preview_needs_retaining: false,
            literal_verified: false,
        }
    }

    /// Shares full parses with mounted documents and prefetch workers.
    pub fn with_cache(mut self, cache: DocumentCache, theme: MarkdownTheme) -> Self {
        self.cache = Some((cache, theme.into()));
        self
    }

    pub(crate) fn retain_preview(&self) {
        if self.preview_needs_retaining {
            self.retain(Some(self.filter));
        }
    }

    fn retain(&self, preview: Option<StreamingFilter>) {
        if let Some((cache, theme)) = &self.cache {
            cache.retain(self.cached_ast(), theme.clone(), self.options, preview);
        }
    }

    pub(crate) fn cached_ast(&self) -> CachedAst {
        CachedAst::new(
            self.source.as_str().into(),
            self.blocks.as_slice().into(),
            self.starts.as_slice().into(),
            self.streaming && !self.finished,
        )
    }

    pub fn with_streaming_filter(mut self, filter: StreamingFilter) -> Self {
        if self.filter != filter {
            self.filter = filter;
            self.refresh();
        }
        self
    }

    pub fn with_text_recognizer(mut self, recognizer: TextRecognizer) -> Self {
        self.overlay = Mutex::new(OverlayBuilder::with_recognizer(recognizer));
        self.snapshot.take();
        self
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn blocks(&self) -> &[Arc<Block>] {
        &self.blocks
    }

    pub fn starts(&self) -> &[usize] {
        &self.starts
    }

    /// End of the finished prefix that can survive an append.
    pub fn finished_end(&self) -> usize {
        self.boundary
    }

    pub fn shared_leading_blocks(&self) -> FinishedBlocks<'_> {
        FinishedBlocks { blocks: &self.blocks[..self.shared], starts: &self.starts[..self.shared] }
    }

    pub fn full_parses(&self) -> u64 {
        self.full_parses
    }

    pub fn parsed_bytes(&self) -> u64 {
        self.parsed_bytes
    }

    /// Materializes a flat snapshot on demand. Clones of that snapshot share every allocation.
    pub fn snapshot(&self) -> &ParsedDocument {
        self.snapshot.get_or_init(|| ParsedDocument {
            blocks: Arc::from(self.blocks.as_slice()),
            starts: Arc::from(self.starts.as_slice()),
            collected: self.overlay_builder().collected(),
        })
    }

    fn overlay_builder(&self) -> MutexGuard<'_, OverlayBuilder> {
        let mut overlay = self.overlay.lock().expect("Markdown overlay lock poisoned");
        if let Some(kept) = overlay.dirty_from.take() {
            overlay.extend(
                &self.blocks,
                kept,
                #[cfg(feature = "math")]
                &self.source,
            );
        }
        overlay
    }

    pub fn overlay(&self) -> AstOverlay {
        let overlay = self.overlay_builder();
        overlay.overlay(if self.finished || !self.streaming {
            self.source.len()
        } else {
            self.blocks.last().map_or(self.boundary, |block| self.boundary.max(block.source.start))
        })
    }

    pub fn update(&mut self, source: &str) {
        self.update_with_completion(source, false, self.finished);
    }

    /// Appends a fragment without comparing the already stored source prefix.
    pub fn append(&mut self, suffix: &str) {
        if suffix.is_empty() {
            self.shared = self.blocks.len();
            return;
        }
        self.has_reference |= (self.source.ends_with(']') && suffix.starts_with(':')) || may_define_link_reference(suffix);
        self.source.push_str(suffix);
        self.reparse(if self.has_reference { 0 } else { self.boundary });
    }

    /// Switches between progressive filtering and the final source parse.
    pub fn set_finished(&mut self, finished: bool) {
        if self.finished != finished {
            self.finished = finished;
            self.reparse(if self.has_reference { 0 } else { self.boundary });
        }
    }

    pub(crate) fn update_with_completion(&mut self, source: &str, appended: bool, finished: bool) -> bool {
        let old_len = self.source.len();
        if !appended && source == self.source {
            self.shared = self.blocks.len();
            let changed = self.finished != finished;
            self.set_finished(finished);
            return changed;
        }
        let appended = appended || (source.len() > old_len && source.starts_with(&self.source));
        self.finished = finished;
        if appended {
            self.append(&source[old_len..]);
            return true;
        }
        self.has_reference = may_define_link_reference(source);
        self.source.clear();
        self.source.push_str(source);
        self.reparse(0);
        true
    }

    fn refresh(&mut self) {
        if !self.source.is_empty() {
            self.reparse(0);
        }
    }

    fn reparse(&mut self, cut: usize) {
        self.literal_verified = false;
        let kept = self.starts.partition_point(|&at| at < cut);
        self.shared = kept;
        let tail = &self.source[cut..];
        let preview = (self.streaming && !self.finished).then_some(self.filter);
        self.starts.truncate(kept);
        if let Some((cache, theme)) = self.cache.as_ref().filter(|_| cut == 0) {
            let (ast, hit) = cache.ast(tail, theme.clone(), self.options, preview);
            self.full_parses += u64::from(!hit);
            self.parsed_bytes += if hit { 0 } else { tail.len() as u64 };
            Self::replace_tail(&mut self.blocks, kept, ast.blocks.iter().cloned());
            self.starts.extend(ast.starts.iter().copied());
        } else {
            self.full_parses += u64::from(cut == 0);
            self.parsed_bytes += tail.len() as u64;
            if let Some((cache, _)) = &self.cache {
                cache.record_tail_parse();
            }
            let parsed = match preview {
                Some(filter) => parse_stream(tail, cut, self.options, filter),
                None => parse(tail, cut, self.options),
            };
            Self::replace_tail(&mut self.blocks, kept, parsed.blocks.into_iter().map(Arc::new));
            self.starts.extend(parsed.starts);
        }
        let overlay = self.overlay.get_mut().expect("Markdown overlay lock poisoned");
        overlay.dirty_from = Some(overlay.dirty_from.map_or(kept, |pending| pending.min(kept)));
        self.boundary = finished_blocks_end(&self.source, &self.blocks, &self.starts);
        self.snapshot.take();
        self.preview_needs_retaining = cut != 0 && preview.is_some();
        if cut != 0 && preview.is_none() {
            self.retain(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Kind, Style};
    use crate::slots::{BlockPlacement, SlotContent};

    #[test]
    fn append_shares_the_ast_and_overlays_of_the_finished_prefix() {
        let mut store = DocumentStore::new(true, ParseOptions::default());
        let mut source = "[link](/old)\n\n".repeat(2048);
        source.push_str("last paragraph\n");
        store.update(&source);
        let before = store.snapshot().clone();
        let old_overlay = store.overlay();
        let bytes = store.parsed_bytes();
        store.append("extended text");

        let shared = store.shared_leading_blocks();
        assert_eq!(shared.len(), 2048);
        assert!(store.parsed_bytes() - bytes < 64);
        assert!(std::ptr::eq(shared.blocks.as_ptr(), store.blocks().as_ptr()));
        for (old, current) in before.blocks.iter().zip(shared.blocks) {
            assert!(Arc::ptr_eq(old, current));
        }
        let new_overlay = store.overlay();
        assert!(std::ptr::eq(old_overlay.slot(&before.blocks[1]).unwrap(), new_overlay.slot(&before.blocks[1]).unwrap()));
    }

    #[test]
    fn reference_definition_split_at_the_colon_revisits_the_prefix() {
        let mut store = DocumentStore::default();
        store.update("[hello][label]\n\nfoo\n\n[label]");
        let before = store.snapshot().clone();
        store.update("[hello][label]\n\nfoo\n\n[label]: /resolved\n");
        let after = store.snapshot();
        assert!(before.collected.links.is_empty());
        assert_eq!(after.collected.links[0].url.as_ref(), "/resolved");
        assert!(!Arc::ptr_eq(&before.blocks[0], &after.blocks[0]));
    }

    #[test]
    fn slots_and_media_indexes_follow_nested_document_order_without_modifying_ast() {
        let mut store = DocumentStore::new(false, ParseOptions::default())
            .with_text_recognizer(TextRecognizer::new().issues(|label| Some(format!("issue:{}", &label[1..]))));
        store
            .update("[linked](/first)\n\n> [!NOTE]\n> ![alt](/a)\n>\n> ```rust\n> one\n> ```\n\ninline ![tiny](/a) and #128\n\n![alt](/a)");
        let snapshot = store.snapshot();
        let overlay = store.overlay();
        assert_eq!(snapshot.collected.links.iter().map(|link| &*link.url).collect::<Vec<_>>(), ["/first", "issue:128"]);
        assert_eq!(snapshot.collected.images.len(), 3);
        assert_eq!(snapshot.collected.images[0].placement, BlockPlacement::Callout(crate::CalloutKind::Note));
        assert!(snapshot.collected.images[1].inline.is_some());
        assert_eq!(snapshot.collected.images[2].occurrence_index, 2);
        assert_ne!(snapshot.collected.images[0].id, snapshot.collected.images[2].id);
        assert_eq!(
            snapshot.collected.slots.iter().map(|slot| slot.id.0.split(':').next().unwrap()).collect::<Vec<_>>(),
            ["link", "image", "code", "image",]
        );
        let block = &snapshot.blocks[2];
        let Kind::Paragraph(inline) = &block.kind else { panic!("expected inline image paragraph") };
        assert!(!inline.styles.iter().any(|(_, s)| matches!(s, Style::Link(_))));
        assert_eq!(overlay.links(inline)[0].url.as_ref(), "issue:128");
    }

    #[test]
    fn overlapping_alt_spans_collect_only_the_rendered_outer_image() {
        let mut store = DocumentStore::default();
        store.update("before ![foo ![bar](/inner)](/outer) after ![](/empty) ![](/last)");
        let images = &store.snapshot().collected.images;
        assert_eq!(images.iter().map(|image| image.url.as_ref()).collect::<Vec<_>>(), ["/outer", "/empty", "/last"]);
        assert_eq!(images[0].alt.as_ref(), "foo bar");
    }

    #[test]
    fn slot_ids_ignore_growing_bodies_and_fence_closures() {
        for (opening, content, close) in [("```rust\n", "fn x() {}\n", "```"), ("$$\n", "x^2\n", "$$"), (":::think\n", "step one\n", ":::")]
        {
            let mut store = DocumentStore::new(true, ParseOptions::default());
            let mut text = opening.to_owned();
            text.push_str(content);
            store.update(&text);
            let before = store.snapshot().clone();
            text.push_str("more\n");
            store.update(&text);
            assert_eq!(before.collected.slots[0].id, store.snapshot().collected.slots[0].id);
            text.push_str(close);
            store.update(&text);
            assert_eq!(before.collected.slots[0].id, store.snapshot().collected.slots[0].id);
            match &store.snapshot().collected.slots[0].content {
                SlotContent::Code { is_complete, .. }
                | SlotContent::Math { is_complete, .. }
                | SlotContent::Directive { is_complete, .. } => {
                    assert!(*is_complete);
                }
                slot => panic!("unexpected slot {slot:?}"),
            }
        }
    }
}
