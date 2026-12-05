use super::*;

struct GrowingSlots(Arc<Mutex<Vec<octara_markdown::SlotId>>>);

impl BlockSlotRenderer for GrowingSlots {
    fn render_slot(&self, _: &mut BuildCx<'_>, slot: &BlockSlot) -> Option<El> {
        let (id, body, done, tag) = match slot {
            BlockSlot::Math { id, tex, is_complete, .. } => (id, *tex, *is_complete, "math"),
            BlockSlot::Directive { id, name, attrs, body, is_complete, .. } => {
                assert_eq!(name.as_ref(), "think");
                assert_eq!(attrs[0].0.as_ref(), "model");
                (id, *body, *is_complete, "directive")
            }
            _ => return None,
        };
        self.0.lock().unwrap().push(id.clone());
        Some(text(move |r: &mut ReadCx<'_>| format!("{} {}", r.get(body).trim(), r.get(done))).test_id(tag))
    }
}

#[test]
fn markdown_math_and_directive_slots_keep_mounted_state_on_fence_close() {
    let cases = [("$$\nx", " + y", "\n$$\n", "math", "x + y"), (":::think model=small\none", " two", "\n:::\n", "directive", "one two")];
    for (opening, middle, closing, tag, expected) in cases {
        let mut driver = HeadlessDriver::default();
        let buffer = driver.app_mut().build(|b| b.text_buffer(opening)).unwrap();
        let slots = Arc::new(Mutex::new(Vec::new()));
        let render_slots = slots.clone();
        let mut mounted = Mounted::new(driver, move |b| {
            b.provide_env::<octara_markdown::BlockSlotRendererKey>(Arc::new(GrowingSlots(render_slots)));
            markdown(b, buffer).test_id("markdown")
        });
        let node = mounted.node(tag);
        mounted.update(|w| w.append_text(buffer, middle));
        assert_eq!(mounted.node(tag), node);
        assert_eq!(mounted.tree().text(node).unwrap().text.as_ref(), format!("{expected} false"));
        mounted.update(|w| w.append_text(buffer, closing));
        assert_eq!(mounted.node(tag), node);
        assert_eq!(mounted.tree().text(node).unwrap().text.as_ref(), format!("{expected} true"));
        assert_eq!(slots.lock().unwrap().len(), 1);
    }
}

#[test]
fn markdown_spoilers_reveal_with_keyboard_and_keep_nested_inline_styles() {
    let mut mounted = Mounted::new(HeadlessDriver::default(), |b| {
        markdown(b, "Read ||**first**|| before ||second||.\n\n||**block spoiler**||").test_id("markdown")
    });
    let paragraph = block(&mounted, "b0");
    let shown = |m: &Mounted| m.tree().text(paragraph).unwrap().text.to_string();
    assert_eq!(shown(&mounted), "Read Show spoiler before Show spoiler.");
    let first = mounted.tree().text(paragraph).unwrap().links[0];
    assert!(focus(&mut mounted, first));
    assert!(mounted.key(Key::Enter));
    assert_eq!(shown(&mounted), "Read first before Show spoiler.");
    let span = &mounted.tree().text(paragraph).unwrap().runs[0].1;
    assert_eq!(span.weight, Some(700));
    let second = mounted.tree().text(paragraph).unwrap().links[0];
    assert!(focus(&mut mounted, second));
    assert!(mounted.key(Key::Enter));
    assert_eq!(shown(&mounted), "Read first before second.");

    let block_spoiler = block(&mounted, "b1");
    let button = descendant(&mounted, block_spoiler, |node| {
        mounted.tree().semantics(node).is_some_and(|sem| sem.role == Some(SemanticRole::Button))
    });
    assert!(focus(&mut mounted, button));
    assert!(mounted.key(Key::Space));
    let revealed = descendant(&mounted, block_spoiler, |node| mounted.tree().text(node).is_some());
    let text = mounted.tree().text(revealed).unwrap();
    assert_eq!(text.text.as_ref(), "block spoiler");
    assert_eq!(text.runs[0].1.weight, Some(700));
}

#[test]
fn markdown_reports_code_and_image_presses_and_image_url_context_action() {
    let mut driver = HeadlessDriver::default();
    let (image_pressed, code_pressed, image_menu) =
        driver.app_mut().build(|b| (b.signal(false), b.signal(false), b.signal(false))).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let config = MarkdownConfig::default()
            .on_image_press(move |w, slot| {
                let BlockSlot::Image { url, occurrence_index, .. } = slot else { panic!("expected an image slot") };
                assert_eq!(url.as_ref(), "https://example.test/moon.png");
                assert_eq!(*occurrence_index, 0);
                w.set(image_pressed, true);
            })
            .on_code_block_press(move |w, slot| {
                let BlockSlot::Code { info, code, .. } = slot else { panic!("expected a code slot") };
                assert_eq!(info.lang.as_ref(), "rs");
                assert_eq!(w.read(|r| r.get(*code)).as_ref(), "let n = 1;");
                w.set(code_pressed, true);
            })
            .on_context_menu(move |w, menu| {
                assert!(menu.items.contains(&ContextMenuItem::Copy {
                    format: octara_markdown::SmartCopy::ImageUrl.into(),
                    text: "https://example.test/moon.png".into(),
                }));
                w.set(image_menu, true);
                true
            });
        markdown_with(b, "![Moon](https://example.test/moon.png)\n\n```rs\nlet n = 1;\n```", config).test_id("markdown")
    });
    let image = block(&mounted, "b0");
    let code = block(&mounted, "b1");
    assert!(activate(&mut mounted, image));
    assert!(activate(&mut mounted, code));
    let target = mounted.tree().guard(image);
    assert!(mounted.reply(HostReply::ContextMenuRequested { target }));
    assert!(mounted.update(|w| w.read(|r| r.get(image_pressed) && r.get(code_pressed) && r.get(image_menu))));
}

#[test]
fn markdown_streaming_effect_tracks_rendered_text_instead_of_markdown_delimiters() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("**猫")).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let renderer = MarkdownConfig::default().streaming_effects(octara_markdown::StreamingEffects::Fade { duration_secs: 0.25 });
        markdown_with(b, source, renderer).test_id("markdown")
    });
    let first = block(&mounted, "b0");
    let reveal = mounted.tree().text_reveal(first).unwrap();
    assert_eq!(reveal.revealed_bytes, "猫".len());
    assert!(!reveal.finished);
    mounted.update(|w| w.append_text(source, "**\n\n犬"));
    assert_eq!(block(&mounted, "b0"), first);
    let next = block(&mounted, "b1");
    assert!(mounted.tree().text_reveal(first).unwrap().finished);
    assert_eq!(mounted.tree().text_reveal(next).unwrap().revealed_bytes, "犬".len());
}

#[test]
fn markdown_inline_images_report_occurrences_and_preserve_wrapping_links() {
    let mut driver = HeadlessDriver::default();
    let seen = driver.app_mut().build(|b| b.signal(Vec::<String>::new())).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let config = MarkdownConfig::default()
            .on_image_press(move |w, slot| {
                let BlockSlot::Image { url, occurrence_index, .. } = slot else { panic!("expected an image slot") };
                w.update(seen, |seen| seen.push(format!("{occurrence_index}: {url}")));
            })
            .on_link(move |w, event| {
                if event.kind == LinkEventKind::Press {
                    w.update(seen, |seen| seen.push(event.href.to_string()));
                    return true;
                }
                false
            });
        markdown_with(
            b,
            "See ![Moon](https://example.test/moon.png) and [![Sun](https://example.test/sun.png)](https://example.test/view).",
            config,
        )
        .test_id("markdown")
    });
    let paragraph = block(&mounted, "b0");
    let links = mounted.tree().text(paragraph).unwrap().links.clone();
    assert_eq!(links.len(), 2);
    for link in links {
        assert!(focus(&mut mounted, link));
        assert!(mounted.key(Key::Enter));
    }
    assert_eq!(mounted.update(|w| w.read(|r| r.get(seen))), ["0: https://example.test/moon.png", "https://example.test/view"],);
}

#[cfg(feature = "media")]
#[test]
fn markdown_inline_media_keeps_outer_images_and_trailing_decorative_images() {
    let mounted = Mounted::new(HeadlessDriver::default(), |b| {
        markdown(
            b,
            "before ![foo ![inner](https://example.test/inner.png)](https://example.test/outer.png) ![](https://example.test/decorative.png)",
        )
        .test_id("markdown")
    });
    let paragraph = block(&mounted, "b0");
    let text = mounted.tree().text(paragraph).unwrap();
    let [outer, decorative] = text.attachments.as_slice() else { panic!("expected the outer and decorative images") };
    assert_eq!(&text.text[outer.range.clone()], "foo inner");
    assert_eq!(decorative.range, text.text.len()..text.text.len());
}

#[cfg(feature = "highlight")]
#[test]
fn worker_and_route_remounts_share_the_window_document_cache() {
    use octara_markdown::{CodeHighlighter, DocumentCache, DocumentCacheStats, DocumentPrefetch};

    struct ScopedHighlighter;

    impl CodeHighlighter for ScopedHighlighter {
        fn highlight(&self, _: &str, code: &str) -> Option<Vec<Rich>> {
            Some(code.split('\n').map(|line| rich().span(line, Span { italic: true, ..Span::default() })).collect())
        }
    }

    const MARKDOWN: &str = "# Topic\n\nFirst **strong**\n\n```rust\nlet a = 1;\n\nlet b = 2;\n```";
    let capture = Arc::new(Mutex::new(None));
    let other = capture.clone();
    let mut mounted = Mounted::new(HeadlessDriver::default(), move |b| {
        b.provide_env::<octara_markdown::CodeHighlighterKey>(Arc::new(ScopedHighlighter));
        let cache = DocumentCache::for_build(b);
        let profile = DocumentPrefetch::for_build(b, MarkdownTheme::default(), ParseOptions::default());
        let route = b.signal(false);
        *other.lock().unwrap() = Some((cache, profile, route));
        vstack().child(show(move |r| r.get(route), move |b| markdown(b, MARKDOWN).test_id("markdown")))
    });
    let (cache, profile, route) = capture.lock().unwrap().take().unwrap();
    let cached = std::thread::spawn(move || profile.prepare(MARKDOWN)).join().unwrap();
    assert_eq!(cache.stats(), DocumentCacheStats { parses: 1, highlights: 1, ..DocumentCacheStats::default() });

    for _ in 0..2 {
        mounted.update(|w| w.set(route, true));
        let heading = block(&mounted, "b0");
        let paragraph = block(&mounted, "b1");
        let code = code_line(&mounted, "b2", "l0");
        let empty_code = code_line(&mounted, "b2", "l1");
        assert_eq!(mounted.tree().text(empty_code).unwrap().text.as_ref(), " ");
        let expected = [heading, paragraph, code, empty_code];
        for (node, description) in expected.into_iter().zip((0..3).flat_map(|i| cached.block(i).unwrap().text_descriptions())) {
            let request = description.request(TextStyle::default(), &Theme::default(), None);
            let displayed = mounted.tree().text(node).unwrap();
            assert_eq!(request.text, displayed.text);
            assert_eq!(request.spans.as_ref(), displayed.runs);
            assert_eq!(request.style, mounted.tree().text_style(node));
        }
        let end = code_line(&mounted, "b2", "l2");
        assert_copied(
            &mut mounted,
            TextPosition { node: heading, offset: 0 },
            TextPosition { node: end, offset: "let b = 2;".len() },
            MARKDOWN,
        );
        mounted.update(|w| w.set(route, false));
        assert!(mounted.tree().test_ids("markdown").is_empty());
    }
    let stats = cache.stats();
    assert_eq!((stats.parses, stats.highlights, stats.parse_hits), (1, 1, 2));
    // Two worker-description reads and two mounts all reused the same highlighted block.
    assert_eq!(stats.highlight_hits, 4);
}

#[test]
fn document_cache_defaults_are_isolated_by_window() {
    use octara_markdown::DocumentCache;

    let capture = Arc::new(Mutex::new(Vec::new()));
    let mut driver = HeadlessDriver::default();
    for _ in 0..2 {
        let capture = capture.clone();
        driver
            .app_mut()
            .open_window(WindowOptions::default(), move |b| {
                capture.lock().unwrap().push(DocumentCache::for_build(b));
                markdown(b, "Same **document**")
            })
            .unwrap();
    }
    for cache in capture.lock().unwrap().iter() {
        assert_eq!((cache.stats().parses, cache.stats().parse_hits), (1, 0));
    }
}

#[test]
fn remount_of_a_growing_stream_reuses_its_latest_preview() {
    use octara_markdown::{DocumentCache, StreamingOptions, markdown_stream};

    let capture = Arc::new(Mutex::new(None));
    let other = capture.clone();
    let mut mounted = Mounted::new(HeadlessDriver::default(), move |b| {
        let cache = DocumentCache::for_build(b);
        let route = b.signal(true);
        let source = b.text_buffer("# Heading\n\nStable paragraph\n\n**live");
        let finished = b.signal(false);
        *other.lock().unwrap() = Some((cache, route, source, finished));
        vstack().child(show(
            move |r| r.get(route),
            move |b| {
                markdown_stream(b, source, finished.read_only(), StreamingOptions { pace: false, ..StreamingOptions::default() })
                    .test_id("markdown")
            },
        ))
    });
    let (cache, route, source, finished) = capture.lock().unwrap().take().unwrap();
    mounted.update(|w| w.append_text(source, " text"));
    assert_eq!(mounted.tree().text(block(&mounted, "b2")).unwrap().text.as_ref(), "live text");
    let warm = cache.stats();
    mounted.update(|w| w.set(route, false));
    mounted.update(|w| w.set(route, true));
    assert_eq!(mounted.tree().text(block(&mounted, "b2")).unwrap().text.as_ref(), "live text");
    let remounted = cache.stats();
    assert_eq!(remounted.parses, warm.parses);
    assert_eq!(remounted.parse_hits, warm.parse_hits + 1);

    mounted.update(|w| w.set(finished, true));
    assert_eq!(mounted.tree().text(block(&mounted, "b2")).unwrap().text.as_ref(), "**live text");
    let finalized = cache.stats();
    mounted.update(|w| w.set(route, false));
    mounted.update(|w| w.set(route, true));
    assert_eq!(mounted.tree().text(block(&mounted, "b2")).unwrap().text.as_ref(), "**live text");
    let remounted = cache.stats();
    assert_eq!(remounted.parses, finalized.parses);
    assert_eq!(remounted.parse_hits, finalized.parse_hits + 1);
}

#[test]
fn supplied_document_cache_shares_prepared_ast_between_windows() {
    use octara_markdown::DocumentCache;

    let cache = DocumentCache::default();
    let mut driver = HeadlessDriver::default();
    const SOURCE: &str = "Same **document**";
    let prepared = cache.prefetch(SOURCE, MarkdownTheme::default(), ParseOptions::default());
    for _ in 0..2 {
        let cache = cache.clone();
        driver
            .app_mut()
            .open_window(WindowOptions::default(), move |b| {
                b.provide_env::<octara_markdown::DocumentCacheKey>(cache);
                markdown(b, SOURCE)
            })
            .unwrap();
    }
    assert_eq!(prepared.source(), SOURCE);
    assert_eq!((cache.stats().parses, cache.stats().parse_hits), (1, 2));
}
