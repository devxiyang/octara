use super::*;

/// Incremental source state for one active Markdown document or part.
///
/// Immutable row snapshots can outlive this store and are safe to use on workers.
pub struct StreamingDocumentStore {
    pub(super) profile: DocumentPrefetch,
    pub(super) store: DocumentStore,
    pub(super) snapshot: Option<CachedDocument>,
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

    /// Finalizes a source and returns a standalone paragraph when the final
    /// parse can be rendered directly with this store's theme.
    pub fn finish_paragraph(&mut self, source: &str) -> Option<Rich> {
        if self.store.finish_live_paragraph(source) {
            self.snapshot = None;
        }
        if self.profile.recognizer.is_some() {
            return None;
        }
        let [block] = self.store.blocks() else { return None };
        let crate::Kind::Paragraph(inline) = &block.kind else { return None };
        crate::render::prefetch_rich(inline, self.profile.theme.theme())
    }

    /// Captures the completed blocks from the most recent incremental parse.
    pub fn completed_blocks(&self) -> impl Iterator<Item = CachedBlock> + '_ {
        let end = self.store.finished_end();
        let count = self.store.starts().partition_point(|&start| start < end);
        let document = (count != 0).then(|| CachedDocument {
            ast: Arc::new(self.store.cached_ast()),
            profile: self.profile.clone(),
            custom_overlay: Some(Arc::new(OnceLock::from(Arc::new(self.store.overlay())))),
        });
        (0..count).filter_map(move |index| document.as_ref()?.block(index))
    }

    /// Returns the completed source boundary and a retained text preview of
    /// the trailing block. Complex blocks use the full Markdown renderer.
    pub fn update_preview(&mut self, source: &str) -> (usize, Option<Rich>) {
        if self.store.update_live_preview(source) {
            self.snapshot = None;
        }
        let starts = self.store.starts();
        let blocks = self.store.blocks();
        let boundary = crate::stream::finished_blocks_end(source, blocks, starts);
        let first = starts.partition_point(|&start| start < boundary);
        let preview = match &blocks[first..] {
            [] => Some(Rich::default()),
            [block] => match &block.kind {
                crate::Kind::Paragraph(inline) => crate::render::prefetch_rich(inline, self.profile.theme.theme()),
                crate::Kind::Code { text, .. } => Some(rich().span(text, Span { mono: true, ..Span::default() })),
                _ => None,
            },
            _ => None,
        };
        (boundary, preview)
    }
}

impl Drop for StreamingDocumentStore {
    fn drop(&mut self) {
        self.store.retain_preview();
    }
}

impl CachedDocument {
    /// Byte boundary before the live trailing block in an unfinished document.
    pub fn finished_prefix_end(&self) -> usize {
        crate::stream::finished_blocks_end(self.source(), &self.ast.blocks, &self.ast.starts)
    }
}

impl CachedBlock {
    /// A paragraph suitable for committing without mounting a Markdown document.
    pub fn rich_paragraph(&self) -> Option<Rich> {
        let crate::Kind::Paragraph(inline) = &self.ast().kind else { return None };
        if self.profile.recognizer.is_some() {
            return None;
        }
        crate::render::prefetch_rich(inline, self.profile.theme.theme())
    }
}

/// Renders a finalized terminal history block from an already parsed snapshot.
pub fn terminal_history(block: CachedBlock) -> View {
    if let Some(paragraph) = block.rich_paragraph() {
        return text(paragraph).fill_width().min_width(0).into_view();
    }
    scoped(move |build| {
        // A scoped renderer stays on the authoring thread.
        #[allow(clippy::arc_with_non_send_sync)]
        let renderer = Arc::new(crate::MarkdownConfig::compact());
        build.provide_env::<crate::MarkdownRendererKey>(renderer);
        crate::markdown_block(build, move |_| Some(block.clone()))
    })
}
