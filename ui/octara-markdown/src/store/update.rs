use super::*;

impl DocumentStore {
    pub(crate) fn set_cache_theme(&mut self, theme: ThemeKey) {
        if let Some((_, current)) = &mut self.cache {
            *current = theme;
        }
    }

    pub(crate) fn update_live_preview(&mut self, source: &str) -> bool {
        if self.extend_plain_paragraph(source) {
            return true;
        }
        let cache = self.cache.take();
        let changed = self.update_with_completion(source, false, false);
        self.cache = cache;
        changed
    }

    pub(crate) fn finish_live_paragraph(&mut self, source: &str) -> bool {
        if self.literal_verified && source == self.source && !self.finished {
            // The literal continuation has an identical final parse. Only
            // the finished metadata and any materialized snapshot change.
            self.finished = true;
            self.preview_needs_retaining = false;
            self.snapshot.take();
            true
        } else {
            self.update_with_completion(source, false, true)
        }
    }

    fn extend_plain_paragraph(&mut self, source: &str) -> bool {
        let Some(suffix) = source.strip_prefix(self.source.as_str()) else { return false };
        if self.finished || self.has_reference || !suffix.starts_with(' ') || !plain(suffix) || self.starts.as_slice() != [0] {
            return false;
        }

        // Closed leading emphasis followed by a literal tail cannot acquire
        // new inline or block syntax when another literal word is appended.
        // Validate both the source and the existing logical text before reuse.
        let old = self.source.as_str();
        let (strong, body) = if let Some((strong, body)) = old.strip_prefix("**").and_then(|rest| rest.split_once("**")) {
            if strong.is_empty() || !plain(strong) || !body.starts_with(' ') {
                return false;
            }
            (strong, body)
        } else {
            if !old.starts_with(char::is_alphabetic) {
                return false;
            }
            ("", old)
        };
        if !plain(body) {
            return false;
        }
        let Some(block) = self.blocks.first_mut().and_then(Arc::get_mut) else { return false };
        let Kind::Paragraph(inline) = &mut block.kind else { return false };
        let expected_style = if strong.is_empty() {
            inline.styles.is_empty()
        } else {
            matches!(inline.styles.as_slice(), [(range, Style::Strong)] if range.start == 0 && range.end == strong.len())
        };
        if !expected_style || !inline.text.starts_with(strong) || inline.text.get(strong.len()..) != Some(body.trim_end_matches(' ')) {
            return false;
        }

        let end_before_trailing_space = old.trim_end_matches(' ').len();
        inline.text.push_str(source[end_before_trailing_space..].trim_end_matches(' '));
        block.source.end = source.len();
        self.source.push_str(suffix);
        self.shared = 0;
        self.boundary = 0;
        self.literal_verified = true;
        self.snapshot.take();
        self.overlay.get_mut().expect("Markdown overlay lock poisoned").dirty_from = Some(0);
        true
    }

    pub(super) fn replace_tail(blocks: &mut Vec<Arc<Block>>, start: usize, incoming: impl IntoIterator<Item = Arc<Block>>) {
        let mut end = start;
        for block in incoming {
            match blocks.get_mut(end) {
                Some(old) if Arc::ptr_eq(old, &block) || *old == block => {}
                Some(old) => *old = block,
                None => blocks.push(block),
            }
            end += 1;
        }
        blocks.truncate(end);
    }
}

fn plain(text: &str) -> bool {
    !text.as_bytes().iter().any(|byte| {
        matches!(byte, 0..=31 | 127 | b'\\' | b'&' | b'<' | b'>' | b'[' | b']' | b'*' | b'_' | b'`' | b'~' | b':' | b'|' | b'$' | b'!')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_literal_paragraph_matches_full_parsing() {
        for initial in ["ordinary word", "**Analysis** 中 👩‍💻 e\u{301} ", "**nested _styles_** fallback"] {
            let mut store = DocumentStore::new(true, ParseOptions::default());
            let mut source = initial.to_owned();
            store.update_live_preview(&source);
            for (index, fragment) in
                [" next", " with  spaces ", " ✓", " [link](https://example.test)", "\n\n### new block"].into_iter().enumerate()
            {
                source.push_str(fragment);
                store.update_live_preview(&source);
                let mut expected = DocumentStore::new(true, ParseOptions::default());
                expected.update(&source);
                assert_eq!(store.blocks(), expected.blocks(), "{source:?}");
                if !initial.contains("nested") && index < 3 {
                    assert_eq!(store.full_parses(), 1, "{source:?}");
                } else {
                    assert_eq!(store.snapshot().collected, expected.snapshot().collected, "{source:?}");
                }
            }
        }
    }
}
