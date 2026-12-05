use super::*;

struct ChangeCount(Arc<Mutex<Vec<Arc<str>>>>);

impl BlockSlotRenderer for ChangeCount {
    fn render_slot(&self, _: &mut BuildCx<'_>, slot: &BlockSlot) -> Option<El> {
        let BlockSlot::Code { info, code, is_complete, .. } = slot else { return None };
        self.0.lock().unwrap().push(info.lang.clone());
        let (code, is_complete) = (*code, *is_complete);
        (info.lang.as_ref() == "diff").then(|| {
            text(move |r: &mut ReadCx<'_>| {
                let changes = r.with(code, |value| value.lines().count());
                let status = if r.get(is_complete) { "complete" } else { "streaming" };
                format!("{changes} changes ({status})")
            })
            .test_id("diff")
        })
    }
}

#[test]
fn markdown_custom_code_view_follows_streaming_and_preserves_source_copy() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("Before\n\n```diff\n+ a")).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let render_calls = calls.clone();
    let mut mounted = Mounted::new(driver, move |b| {
        b.provide_env::<octara_markdown::BlockSlotRendererKey>(Arc::new(ChangeCount(render_calls)));
        let options = MarkdownConfig::default().theme(MarkdownTheme {
            code_block: CodeBlockStyle { show_header: false, show_copy: false, ..CodeBlockStyle::default() },
            ..MarkdownTheme::default()
        });
        markdown_with(b, source, options).test_id("markdown")
    });
    let before = block(&mounted, "b0");
    let code = block(&mounted, "b1");
    let diff = mounted.node("diff");
    assert_eq!(mounted.tree().text(diff).unwrap().text.as_ref(), "1 changes (streaming)");
    mounted.update(|w| w.append_text(source, "\n- b\n```\n\nAfter\n"));
    assert_eq!(block(&mounted, "b1"), code);
    assert_eq!(mounted.node("diff"), diff);
    assert_eq!(mounted.tree().text(diff).unwrap().text.as_ref(), "2 changes (complete)");
    assert_eq!(calls.lock().unwrap().iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["diff"]);
    let after = block(&mounted, "b2");
    assert_copied(
        &mut mounted,
        TextPosition { node: before, offset: 0 },
        TextPosition { node: after, offset: 5 },
        "Before\n\n```diff\n+ a\n- b\n```\n\nAfter\n",
    );
    assert!(mounted.update(|w| w.splice_text(source, TextBufferEdit::Splice { range: 11..15, insert: "text".into() })));
    assert_eq!(block(&mounted, "b1"), code);
    assert!(mounted.tree().test_ids("diff").is_empty());
    assert_eq!(calls.lock().unwrap().iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["diff", "text"]);
    let first = code_line(&mounted, "b1", "l0");
    assert_eq!(mounted.tree().text(first).unwrap().text.as_ref(), "+ a");
    assert_eq!(mounted.tree().children(code).len(), 1);
    assert_eq!(mounted.tree().children(mounted.tree().children(code)[0]).len(), 1, "fallback only renders the body");
    let second = code_line(&mounted, "b1", "l1");
    assert!(mounted.update(|w| w.splice_text(source, TextBufferEdit::Splice { range: 11..15, insert: "data".into() })));
    assert_eq!(calls.lock().unwrap().iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["diff", "text", "data"]);
    assert_eq!(code_line(&mounted, "b1", "l0"), first);
    assert_eq!(code_line(&mounted, "b1", "l1"), second);
}

struct CodeSummary;

impl BlockSlotRenderer for CodeSummary {
    fn render_slot(&self, _: &mut BuildCx<'_>, slot: &BlockSlot) -> Option<El> {
        let BlockSlot::Code { info, .. } = slot else { return None };
        match info.lang.as_ref() {
            "summary" => Some(text("Summary")),
            "split" => Some(vstack().child(text("One").test_id("one")).child(text("Two").test_id("two"))),
            _ => None,
        }
    }
}

#[test]
fn markdown_custom_code_copy_uses_mounted_row_boundaries() {
    const SOURCE: &str = "```summary\nalpha\nbeta\n```\n\n```split\nx\n```\n\n```summary\ny\nz\n```\n";
    let mut mounted = Mounted::new(HeadlessDriver::default(), |b| {
        b.provide_env::<octara_markdown::BlockSlotRendererKey>(Arc::new(CodeSummary));
        markdown(b, SOURCE).test_id("markdown")
    });
    let summary = |mounted: &Mounted, key| descendant(mounted, block(mounted, key), |node| mounted.tree().text(node).is_some());
    let first = summary(&mounted, "b0");
    let last = summary(&mounted, "b2");
    let one = mounted.node("one");
    let two = mounted.node("two");
    let pos = |node, offset| TextPosition { node, offset };
    assert_copied(&mut mounted, pos(first, 0), pos(first, 7), "```summary\nalpha\nbeta\n```");
    assert_copied(&mut mounted, pos(first, 0), pos(first, 3), "Sum");
    assert_copied(&mut mounted, pos(one, 0), pos(one, 3), "One");
    assert_copied(&mut mounted, pos(two, 0), pos(two, 3), "Two");
    assert_copied(&mut mounted, pos(one, 0), pos(two, 3), "```split\nx\n```");
    assert_copied(&mut mounted, pos(last, 7), pos(first, 0), SOURCE);
}

struct SharedRenderer {
    compact: ReadSignal<bool>,
    headings: Signal<usize>,
}

impl MarkdownRenderer for SharedRenderer {
    fn theme(&self, read: &mut ReadCx<'_>) -> MarkdownTheme {
        if read.get(self.compact) { MarkdownTheme::compact() } else { MarkdownTheme::chat() }
    }

    fn parse_options(&self) -> ParseOptions {
        ParseOptions { hard_breaks: true, ..ParseOptions::default() }
    }

    fn render_heading(&self, build: &mut BuildCx<'_>, block: &RenderBlock, level: u8) -> El {
        let count = self.headings;
        default_heading(build, block, level).on_tap(move |w| w.update(count, |n| *n += 1))
    }
}

#[test]
fn markdown_shares_renderer_and_reacts_to_density_and_subtree_tokens() {
    let light = rgb(0xf9fbff);
    let bubble = rgb(0x173f9a);
    let mut driver = HeadlessDriver::default();
    let (compact, headings, source) =
        driver.app_mut().build(|b| (b.signal(false), b.signal(0_usize), b.text_buffer("# Heading\n\nOne\nTwo `code`"))).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let renderer: Arc<dyn MarkdownRenderer> = Arc::new(SharedRenderer { compact: compact.read_only(), headings });
        b.provide_env::<octara_markdown::MarkdownRendererKey>(renderer);
        vstack()
            .background(bubble)
            .theme(move |theme| {
                theme.set_color(ColorToken::Label, light);
                theme.set_color(ColorToken::FillPressed, bubble);
            })
            .child(markdown(b, source).test_id("markdown"))
            .child(markdown(b, "# Other").test_id("other"))
    });
    let first = block(&mounted, "b0");
    let paragraph = block(&mounted, "b1");
    let second = descendant(&mounted, mounted.node("other"), |node| mounted.tree().text(node).is_some());
    let before = mounted.tree().text_style(first).font_size;
    assert_eq!(mounted.tree().visual(paragraph).text, light);
    assert_eq!(mounted.tree().text(paragraph).unwrap().text.as_ref(), "One\nTwo code");
    assert_eq!(mounted.tree().text(paragraph).unwrap().runs[0].1.padding_y, Some(1.0));
    assert!(activate(&mut mounted, first));
    assert!(activate(&mut mounted, second));
    assert_eq!(mounted.update(|w| w.read(|r| r.get(headings))), 2);

    mounted.update(|w| w.set(compact, true));
    assert_eq!(block(&mounted, "b0"), first);
    assert!(mounted.tree().text_style(first).font_size < before);
    assert_eq!(mounted.tree().text_style(first).font_size, mounted.tree().text_style(second).font_size);
    assert_eq!(mounted.tree().visual(paragraph).text, light);
    mounted.update(|w| w.append_text(source, " and more"));
    assert_eq!(block(&mounted, "b0"), first);
    assert_eq!(block(&mounted, "b1"), paragraph);
}

#[test]
fn markdown_callouts_and_code_controls_use_locale_and_theme() {
    let locale = MarkdownLocale { copied: "Copied to the clipboard", ..MarkdownLocale::zh_cn() };
    let mut mounted = Mounted::new(HeadlessDriver::default(), move |b| {
        b.provide_env::<octara_markdown::MarkdownLocaleKey>(locale);
        let mut theme = MarkdownTheme::chat();
        theme.code_block.line_numbers = true;
        theme.code_block.max_height = Some(logical_pixels(70.0));
        markdown_with(b, "> [!WARNING]\n> Look out\n\n```rust example.rs\na\nb\n```", MarkdownConfig::chat().theme(theme))
            .test_id("markdown")
    });
    let quote = block(&mounted, "b0");
    let code = block(&mounted, "b1");
    assert!(mounted.tree().subtree(quote).any(|node| mounted.tree().icon(node).is_some()));
    assert!(mounted.tree().subtree(quote).any(|node| mounted.tree().text(node).is_some_and(|text| text.text.as_ref() == locale.warning)));
    let header = descendant(&mounted, code, |node| mounted.tree().text(node).is_some_and(|text| text.text.as_ref() == "rust example.rs"));
    let header = mounted.tree().physical_parent(header).unwrap();
    assert_eq!(mounted.tree().layout_style(header).border.bottom, LayoutLength::Px(1.0));
    let line = code_line(&mounted, "b1", "l0");
    assert_eq!(mounted.tree().text(line).unwrap().text.as_ref(), "a");
    let number = descendant(&mounted, code, |node| mounted.tree().text(node).is_some_and(|text| text.text.as_ref() == "1"));
    assert!(mounted.tree().text_style(number).tabular_nums);
    assert_eq!(mounted.tree().user_select(number), Some(UserSelect::None));
    let copy = descendant(&mounted, code, |node| mounted.tree().semantics(node).is_some_and(|sem| sem.role == Some(SemanticRole::Button)));
    let label = |mounted: &Mounted| mounted.tree().semantics(copy).unwrap().label.clone();
    assert_eq!(label(&mounted).as_deref(), Some(locale.copy));
    let press_copy = |mounted: &mut Mounted, outcome| {
        assert!(activate(mounted, copy));
        let id = mounted
            .driver
            .take_host_commands()
            .into_iter()
            .find_map(|command| match command {
                HostCommand::Service { id, request: ServiceRequest::WriteClipboard { items }, .. } => {
                    assert_eq!(items, [ClipboardItem::Text("a\nb".into())]);
                    Some(id)
                }
                _ => None,
            })
            .expect("clipboard request");
        mounted.driver.dispatch(mounted.id, Input::Host(HostReply::ServiceReply { id, outcome })).unwrap();
    };
    press_copy(&mut mounted, ServiceOutcome::Error(ServiceError::Denied));
    assert_eq!(label(&mounted).as_deref(), Some(locale.copy));
    press_copy(&mut mounted, ServiceOutcome::ClipboardWritten);
    assert_eq!(label(&mounted).as_deref(), Some(locale.copied));
    mounted.driver.advance_to(Duration::from_millis(750)).unwrap();
    press_copy(&mut mounted, ServiceOutcome::ClipboardWritten);
    mounted.driver.advance_to(Duration::from_millis(1500)).unwrap();
    assert_eq!(label(&mounted).as_deref(), Some(locale.copied));
    mounted.driver.advance_to(Duration::from_millis(2250)).unwrap();
    assert_eq!(label(&mounted).as_deref(), Some(locale.copy));
}

#[test]
fn markdown_table_uses_aligned_intrinsic_columns_and_scrolls() {
    let mut driver = HeadlessDriver::default();
    let wide = driver.app_mut().build(|b| b.signal(true)).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        vstack().width(200).child(
            markdown(b, move |r: &mut ReadCx<'_>| {
                let description = if r.get(wide) { "long column description ".repeat(12) } else { "small".into() };
                format!("| N | Description |\n| --: | :-- |\n| 1 | {description} |\n| 2 | short |")
            })
            .test_id("markdown"),
        )
    });
    let table = block(&mounted, "b0");
    let rows = mounted.tree().children(table).to_vec();
    let cells: Vec<_> = rows.iter().map(|&row| mounted.tree().children(row).to_vec()).collect();
    let rect = |mounted: &Mounted, node| mounted.window().geometry(node).unwrap().rect;
    let columns = |mounted: &Mounted| [rect(mounted, cells[0][0]), rect(mounted, cells[0][1])];
    let [narrow, description] = columns(&mounted);
    assert_eq!(mounted.tree().layout_style(table).overflow_x, Overflow::Scroll);
    assert!(narrow.w < description.w);
    assert!(description.w > rect(&mounted, table).w);
    for row in &cells[1..] {
        for (&cell, column) in row.iter().zip([narrow, description]) {
            let bounds = rect(&mounted, cell);
            assert!((bounds.w - column.w).abs() < 0.5 && (bounds.x - column.x).abs() < 0.5);
        }
    }
    let viewport = rect(&mounted, table);
    let wheel = InteractionEvent::Wheel {
        pos: point(viewport.x + viewport.w / 2.0, viewport.y + viewport.h / 2.0),
        delta: Vec2::new(120.0, 0.0),
        phase: octara::WheelPhase::Discrete,
        mods: Modifiers::empty(),
    };
    assert!(mounted.driver.dispatch(mounted.id, Input::Interaction(wheel)).unwrap().handled);
    let settled = mounted.driver.app().runtime().now() + std::time::Duration::from_millis(200);
    mounted.driver.advance_to(settled).unwrap();
    assert!(mounted.tree().scroll(table).unwrap().offset.x > 0.0);

    mounted.update(|w| w.set(wide, false));
    assert_eq!(block(&mounted, "b0"), table);
    assert_eq!(mounted.tree().children(table), rows);
    let [after_narrow, after_description] = columns(&mounted);
    assert_eq!(after_narrow.w, narrow.w);
    assert!(after_description.w < description.w);
}

#[test]
fn markdown_task_toggle_reports_the_current_source_range() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("Before\n\n- [ ] Task")).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let config = MarkdownConfig::document().on_task_toggle(move |w, range, checked| {
            assert!(checked);
            assert!(w.splice_text(source, TextBufferEdit::Splice { range, insert: "[x]".into() }));
        });
        markdown_with(b, source, config).test_id("markdown")
    });
    let list = block(&mounted, "b1");
    let marker =
        descendant(&mounted, list, |node| mounted.tree().semantics(node).is_some_and(|sem| sem.role == Some(SemanticRole::Toggle)));
    mounted.update(|w| w.splice_text(source, TextBufferEdit::Splice { range: 0..6, insert: "Updated preface".into() }));
    assert!(mounted.key(Key::Tab));
    assert_eq!(mounted.tree().focus(), Some(marker));
    assert!(mounted.key(Key::Space));
    assert_eq!(mounted.tree().semantics(marker).unwrap().checked, Some(Checked::Checked));
    assert_eq!(mounted.update(|w| w.read(|r| r.with_text(source, str::to_owned))), "Updated preface\n\n- [x] Task");
}

#[test]
fn markdown_without_a_link_callback_inherits_an_ancestor_handler() {
    let mut driver = HeadlessDriver::default();
    let seen = driver.app_mut().build(|b| b.signal(String::new())).unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        vstack()
            .on_link(move |w, link| {
                if link.kind != LinkEventKind::Press {
                    return false;
                }
                assert_eq!(&*link.text, "Open");
                assert!(link.rect.w > 0.0);
                w.set(seen, link.href.to_string());
                true
            })
            .child(markdown(b, "[Open](app:panel)").test_id("markdown"))
    });
    let link = mounted.tree().text(block(&mounted, "b0")).unwrap().links[0];
    assert!(focus(&mut mounted, link));
    assert!(mounted.key(Key::Enter));
    assert_eq!(mounted.update(|w| w.read(|r| r.get(seen))), "app:panel");
}

#[cfg(not(feature = "media"))]
#[test]
fn markdown_images_and_math_have_accessible_selectable_defaults() {
    let mut mounted =
        Mounted::new(HeadlessDriver::default(), |b| markdown(b, "![Chart](image.png \"Title\")\n\n$$x+1$$").test_id("markdown"));
    let image = block(&mounted, "b0");
    let math = descendant(&mounted, block(&mounted, "b1"), |node| mounted.tree().text(node).is_some());
    let formula = if cfg!(feature = "math") { "$$x+1$$" } else { "x+1" };
    let semantics = mounted.tree().semantics(image).unwrap();
    assert_eq!(semantics.role, Some(SemanticRole::Media));
    assert_eq!(semantics.label.as_deref(), Some("Chart"));
    assert_eq!(mounted.tree().text(math).unwrap().text.as_ref(), formula);
    assert_copied(
        &mut mounted,
        TextPosition { node: image, offset: 0 },
        TextPosition { node: math, offset: formula.len() },
        "![Chart](image.png \"Title\")\n\n$$x+1$$",
    );
}
