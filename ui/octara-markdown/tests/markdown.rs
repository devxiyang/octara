#![cfg(not(target_arch = "wasm32"))]

//! Markdown rendering and interaction through the mounted native-layout harness.

use octara::{HostCommand, HostReply, Input, InteractionEvent, NodeId, PointerId, PointerKind, Tree, WindowRuntime, prelude::*};
use octara_inspect::{AgentAction, AgentCommand, AgentRequest, HeadlessDriver};
use octara_markdown::{
    BlockSlot, BlockSlotRenderer, CodeBlockStyle, HeadingStyle, InlineCodeStyle, LinkStyle, MarkdownConfig, MarkdownLocale,
    MarkdownRenderer, MarkdownTheme, ParseOptions, QuoteStyle, RenderBlock, RuleStyle, Style, TableStyle, default_heading, markdown,
    markdown_with,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "math")]
#[path = "markdown/math.rs"]
mod math;

struct Mounted {
    driver: HeadlessDriver,
    id: WindowId,
}

impl Mounted {
    fn new(mut driver: HeadlessDriver, view: impl FnOnce(&mut BuildCx<'_>) -> El + 'static) -> Self {
        let id = driver.app_mut().open_window(WindowOptions::default(), view).unwrap();
        Self { driver, id }
    }

    fn window(&self) -> &WindowRuntime {
        self.driver.app().runtime().window(self.id).unwrap()
    }

    fn tree(&self) -> &Tree {
        self.window().tree()
    }

    fn node(&self, name: &str) -> NodeId {
        let [node] = self.tree().test_ids(name) else { panic!("expected one node named {name}") };
        *node
    }

    fn update<R>(&mut self, update: impl FnOnce(&mut WriteCx<'_>) -> R) -> R {
        self.driver.app_mut().update_window(self.id, update).unwrap()
    }

    fn select(&mut self, anchor: TextPosition, focus: TextPosition) -> bool {
        let target = self.tree().guard(self.node("markdown"));
        self.reply(HostReply::DocumentSelection { selection: Some((target, [anchor, focus])) })
    }

    fn copy(&mut self) -> bool {
        let event = InteractionEvent::Key(KeyEvent::new(Key::Char('c'), Modifiers::CTRL));
        self.driver.dispatch(self.id, Input::Interaction(event)).unwrap().handled
    }

    fn reply(&mut self, reply: HostReply) -> bool {
        self.driver.dispatch(self.id, Input::Host(reply)).unwrap().handled
    }

    fn key(&mut self, key: Key) -> bool {
        self.driver.dispatch(self.id, Input::Interaction(InteractionEvent::Key(KeyEvent::new(key, Modifiers::empty())))).unwrap().handled
    }
}

fn block(mounted: &Mounted, key: &str) -> NodeId {
    let root = mounted.node("markdown");
    mounted
        .tree()
        .children(root)
        .iter()
        .copied()
        .find(|&node| mounted.tree().provenance(node).and_then(|origin| origin.row_key.as_ref()).is_some_and(|row| row.to_string() == key))
        .unwrap_or_else(|| panic!("missing block {key}"))
}

fn descendant(mounted: &Mounted, root: NodeId, predicate: impl Fn(NodeId) -> bool) -> NodeId {
    mounted.tree().subtree(root).find(|&node| predicate(node)).unwrap()
}

fn code_line(mounted: &Mounted, block_key: &str, line_key: &str) -> NodeId {
    let row = descendant(mounted, block(mounted, block_key), |node| {
        mounted.tree().provenance(node).and_then(|origin| origin.row_key.as_ref()).is_some_and(|row| row.to_string() == line_key)
    });
    descendant(mounted, row, |node| mounted.tree().text(node).is_some() && mounted.tree().user_select(node) != Some(UserSelect::None))
}

fn activate(mounted: &mut Mounted, node: NodeId) -> bool {
    let target = mounted.tree().guard(node);
    mounted.reply(HostReply::SemanticAction { target, action: SemanticAction::Activate })
}

fn focus(mounted: &mut Mounted, node: NodeId) -> bool {
    let target = Some(mounted.tree().guard(node));
    mounted.reply(HostReply::FocusChanged { target, visible: true })
}

fn assert_copied(mounted: &mut Mounted, anchor: TextPosition, focus: TextPosition, want: &str) {
    assert!(mounted.select(anchor, focus));
    assert!(mounted.copy());
    assert!(mounted.driver.take_host_commands().iter().any(|out| matches!(out,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. } if items.as_slice() == [ClipboardItem::Text(want.into())]
    )));
}

#[test]
fn markdown_pointer_selection_copies_source_in_tree_order() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("# Title\n\nFirst **strong**")).unwrap();
    let mut mounted = Mounted::new(driver, move |b| markdown(b, source).test_id("markdown"));
    let [title, paragraph] = [block(&mounted, "b0"), block(&mounted, "b1")];
    let point = |node| {
        let rect = mounted.window().geometry(node).unwrap().rect;
        Point::new(rect.x + 2.0, rect.y + rect.h / 2.0)
    };
    let [start, end] = [point(title), point(paragraph)];
    let target = mounted.window().hit_test(end).unwrap();
    let title_hit = mounted.window().hit_test(start).unwrap();
    assert_eq!(target.hit.node(), Some(paragraph));
    assert_eq!(title_hit.hit.node(), Some(title));
    let pointer = PointerId(1);
    for click in 0..3 {
        let down = InteractionEvent::PointerDown {
            id: pointer,
            kind: PointerKind::Mouse,
            target,
            pos: end,
            button: Button::Primary,
            mods: Modifiers::empty(),
        };
        let (pos, hit) = if click == 2 { (start, title_hit) } else { (end, target) };
        let up = InteractionEvent::PointerUp { id: pointer, target: Some(hit), pos, mods: Modifiers::empty() };
        mounted.driver.dispatch(mounted.id, Input::Interaction(down)).unwrap();
        mounted.driver.dispatch(mounted.id, Input::Interaction(up)).unwrap();
    }
    let selection = mounted.tree().doc_selection(mounted.node("markdown"));
    assert_eq!(selection, Some([(paragraph, "First strong".len()), (title, 0)]));
    let event = InteractionEvent::Key(KeyEvent::new(Key::Char('c'), Modifiers::CTRL));
    assert!(mounted.driver.dispatch(mounted.id, Input::Interaction(event)).unwrap().handled);
    assert!(mounted.driver.take_host_commands().iter().any(|out| matches!(out,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. }
            if items.as_slice() == [ClipboardItem::Text("# Title\n\nFirst **strong**".into())]
    )));
}

#[test]
fn markdown_stream_keeps_completed_blocks_and_formats_copy() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("# Title\n\nFirst **strong")).unwrap();
    let mut mounted = Mounted::new(driver, move |b| markdown(b, source).test_id("markdown"));
    let title = block(&mounted, "b0");
    let paragraph = block(&mounted, "b1");
    assert_eq!(mounted.tree().semantics(title).unwrap().role, Some(SemanticRole::Heading));
    assert_eq!(mounted.tree().text(paragraph).unwrap().text.as_ref(), "First strong");
    mounted.update(|w| w.append_text(source, "**\n\n```rs\nlet n = 1;\n```"));
    assert_eq!(block(&mounted, "b0"), title);
    assert_eq!(block(&mounted, "b1"), paragraph);
    let code = block(&mounted, "b2");
    assert_eq!(mounted.tree().semantics(code).unwrap().role, Some(SemanticRole::Code));
    assert!(mounted.tree().subtree(code).any(|node| { mounted.tree().text(node).is_some_and(|text| text.text.as_ref() == "let n = 1;") }));
    let copy = mounted
        .tree()
        .subtree(code)
        .find(|&node| mounted.tree().semantics(node).is_some_and(|sem| sem.role == Some(SemanticRole::Button)))
        .unwrap();
    let target = mounted.tree().guard(copy);
    assert!(
        mounted
            .driver
            .dispatch(mounted.id, Input::Host(HostReply::SemanticAction { target, action: SemanticAction::Activate }),)
            .unwrap()
            .handled
    );
    assert!(mounted.driver.take_host_commands().iter().any(|out| matches!(out,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. }
            if items.as_slice() == [ClipboardItem::Text("let n = 1;".into())]
    )));
    let semantics = mounted.driver.app_mut().semantic_snapshot(mounted.id).unwrap();
    assert!(semantics.nodes.iter().any(|node| node.role == SemanticRole::Status && node.label.as_deref() == Some("First strong")));
    assert!(mounted.select(TextPosition { node: title, offset: 0 }, TextPosition { node: paragraph, offset: "First strong".len() }));
    assert!(mounted.copy());
    assert!(mounted.driver.take_host_commands().iter().any(|out| matches!(out,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. }
            if items.as_slice() == [ClipboardItem::Text("# Title\n\nFirst **strong**".into())]
    )));

    assert!(mounted.select(TextPosition { node: paragraph, offset: 6 }, TextPosition { node: paragraph, offset: "First strong".len() }));
    assert!(mounted.copy());
    assert!(mounted.driver.take_host_commands().iter().any(|out| matches!(out,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. }
            if items.as_slice() == [ClipboardItem::Text("strong".into())]
    )));
}

#[test]
fn markdown_links_and_nested_rows_update_in_place() {
    let mut driver = HeadlessDriver::default();
    let source = driver
        .app_mut()
        .build(|b| b.signal("[Example](https://example.com)\n\n- [ ] Task\n\n| Start | End |\n| :-- | --: |\n| A | B |".to_owned()))
        .unwrap();
    let mut mounted = Mounted::new(driver, move |b| {
        let source = move |r: &mut ReadCx<'_>| r.get(source);
        vstack().display(Display::Flex).child(markdown(b, source).test_id("markdown"))
    });
    let link = block(&mounted, "b0");
    let task = block(&mounted, "b1");
    let table = block(&mounted, "b2");
    assert!(mounted.tree().subtree(link).any(|node| mounted.tree().link(node).is_some()));
    mounted.update(|w| w.update(source, |text| *text = text.replace("- [ ]", "- [x]").replace("| A | B |", "| A | C |")));
    assert_eq!(block(&mounted, "b1"), task);
    assert_eq!(block(&mounted, "b2"), table);
    assert!(mounted.tree().subtree(task).any(|id| mounted.tree().semantics(id).is_some_and(|sem| sem.checked == Some(Checked::Checked))));
    assert!(mounted.tree().subtree(table).any(|id| mounted.tree().text(id).is_some_and(|text| text.text.as_ref() == "C")));
}

#[test]
fn markdown_code_lines_retain_nodes_on_append_and_splice() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("```text\nfirst\nlast")).unwrap();
    let mut mounted = Mounted::new(driver, move |b| markdown(b, source).test_id("markdown"));
    let line = |mounted: &Mounted, key: &str| code_line(mounted, "b0", key);
    let first = line(&mounted, "l0");
    let last = line(&mounted, "l1");
    mounted.update(|w| w.append_text(source, " line\n\nend"));
    assert_eq!(line(&mounted, "l0"), first);
    assert_eq!(line(&mounted, "l1"), last);
    assert_eq!(mounted.tree().text(last).unwrap().text.as_ref(), "last line");
    assert_eq!(mounted.tree().text(line(&mounted, "l2")).unwrap().text.as_ref(), " ");
    assert!(mounted.update(|w| w.splice_text(source, TextBufferEdit::Splice { range: 8..13, insert: "rewritten".into() })));
    assert_eq!(line(&mounted, "l0"), first);
    assert_eq!(line(&mounted, "l1"), last);
    assert_eq!(mounted.tree().text(first).unwrap().text.as_ref(), "rewritten");
}

#[test]
fn markdown_styles_cover_inline_and_block_layout() {
    let ink = rgb(0x223344);
    let fill = rgb(0xe1e2e3);
    let accent = rgb(0x334455);
    let mut style = MarkdownTheme {
        block_gap: logical_pixels(8.0),
        text_size: 17.0.into(),
        line_height: Some(LineHeight::Relative(1.5)),
        text_color: ink.into(),
        tight_list_gap: logical_pixels(7.0),
        quote: QuoteStyle { bar_width: logical_pixels(5.0), bar_color: accent.into(), text_color: accent.into(), ..QuoteStyle::default() },
        rule: RuleStyle { height: logical_pixels(3.0), color: accent.into() },
        inline_code: InlineCodeStyle {
            background: Some(fill.into()),
            text_color: Some(ink.into()),
            border_color: Some(accent.into()),
            radius: 6.0,
            padding_x: 5.0,
            padding_y: 2.0,
            font_size: Some(13.0),
        },
        code_block: CodeBlockStyle {
            background: fill.into(),
            header_background: ink.into(),
            border_color: accent.into(),
            radius: 8.0.into(),
            padding: logical_pixels(9.0),
            font_size: 11.0.into(),
            wrap_lines: true,
            show_copy: false,
            ..CodeBlockStyle::default()
        },
        table: TableStyle {
            border_color: accent.into(),
            header_background: ink.into(),
            row_background: fill.into(),
            striped_background: Some(accent.into()),
            cell_padding: [logical_pixels(2.0), logical_pixels(4.0), logical_pixels(6.0), logical_pixels(8.0)].into(),
            radius: 10.0.into(),
        },
        ..MarkdownTheme::default()
    };
    style.headings[5] = HeadingStyle { size: 21.0.into(), weight: 750, top_spacing: logical_pixels(6.0), ..HeadingStyle::default() };
    let mounted = Mounted::new(HeadlessDriver::default(), move |b| {
        vstack()
            .child(markdown(b, "`default`").test_id("defaults"))
            .child(
                markdown_with(
                    b,
                    "###### Heading\n\nParagraph `inline`\n\n- One\n- Two\n\n> Quote\n\n---\n\n```lang\ncode\n```\n\n| Header |\n|---|\n| Row 1 |\n| Row 2 |",
                    MarkdownConfig::default().theme(style),
                )
                .test_id("markdown"),
            )
    });
    let tree = mounted.tree();
    let default_text = descendant(&mounted, mounted.node("defaults"), |node| tree.text(node).is_some());
    let default_span = tree.text(default_text).unwrap().runs[0].1;
    assert_eq!((default_span.radius, default_span.padding_x, default_span.padding_y), (Some(4.0), Some(4.0), Some(1.0)));
    assert_eq!(tree.layout_style(mounted.node("markdown")).gap.height, LayoutLength::Px(8.0));
    let heading = block(&mounted, "b0");
    assert_eq!(tree.layout_style(heading).padding.top, LayoutLength::Px(6.0));
    assert_eq!((tree.text_style(heading).font_size, tree.text_style(heading).weight), (21.0, 750));
    let paragraph = block(&mounted, "b1");
    let typography = tree.text_style(paragraph);
    assert_eq!((typography.font_size, typography.line_height, tree.visual(paragraph).text), (17.0, 25.5, ink));
    let inline = tree.text(paragraph).unwrap().runs[0].1;
    assert_eq!(
        inline,
        Span {
            mono: true,
            size: Some(13.0),
            color: Some(ink.into()),
            background: Some(fill.into()),
            border_color: Some(accent.into()),
            radius: Some(6.0),
            padding_x: Some(5.0),
            padding_y: Some(2.0),
            ..Span::default()
        }
    );
    assert_eq!(tree.layout_style(block(&mounted, "b2")).gap.height, LayoutLength::Px(7.0));
    let quote = block(&mounted, "b3");
    assert_eq!(tree.layout_style(quote).border.left, LayoutLength::Px(5.0));
    assert_eq!(tree.visual(quote).border, accent);
    let quoted = descendant(&mounted, quote, |node| tree.text(node).is_some());
    assert_eq!(tree.visual(quoted).text, accent);
    let rule = block(&mounted, "b4");
    assert_eq!(tree.layout_style(rule).size.height, Some(LayoutLength::Px(3.0)));
    assert_eq!(tree.visual(rule).background, Some(accent));
    let code = block(&mounted, "b5");
    let visual = tree.visual(code);
    assert_eq!((visual.background, visual.border, visual.radius), (Some(fill), accent, [8.0; 4]));
    let code_header = descendant(&mounted, code, |node| tree.text(node).is_some_and(|text| text.text.as_ref() == "lang"));
    assert_eq!(tree.visual(tree.physical_parent(code_header).unwrap()).background, Some(ink));
    assert!(!tree.subtree(code).any(|node| tree.semantics(node).is_some_and(|slot| slot.role == Some(SemanticRole::Button))));
    let line = code_line(&mounted, "b5", "l0");
    assert_eq!((tree.text_style(line).font_size, tree.text_style(line).wrap), (11.0, TextWrap::Words));
    assert_eq!(tree.layout_style(tree.physical_parent(tree.physical_parent(line).unwrap()).unwrap()).padding.left, LayoutLength::Px(9.0));
    let table = block(&mounted, "b6");
    assert_eq!((tree.visual(table).border, tree.visual(table).radius), (accent, [10.0; 4]));
    let rows = tree.children(table);
    assert_eq!(rows.iter().map(|&row| tree.visual(row).background).collect::<Vec<_>>(), [Some(ink), Some(fill), Some(accent)]);
    assert_eq!(tree.layout_style(tree.children(tree.children(rows[1])[0])[0]).padding, [2.0, 4.0, 6.0, 8.0].map(LayoutLength::Px).into());
}

#[test]
fn markdown_links_keep_one_target_and_intercept_activation_before_host_navigation() {
    let mut driver = HeadlessDriver::default();
    let opened = driver.app_mut().build(|b| b.signal(String::new())).unwrap();
    let tint = rgb(0x445566);
    let mut mounted = Mounted::new(driver, move |b| {
        let options = MarkdownConfig::default()
            .theme(MarkdownTheme { link: LinkStyle { color: Some(tint.into()), underline: false }, ..MarkdownTheme::default() })
            .style_inline(|style, label, span| {
                if let Style::Link(href) = style
                    && href.starts_with("app:")
                {
                    assert_eq!(label, "View one");
                    span.radius = Some(3.0);
                    span.padding_x = Some(2.0);
                    span.background = Some(ColorToken::FillPressed.into());
                }
            })
            .on_link(move |w, event| {
                if event.kind == LinkEventKind::Press && event.href.starts_with("app:") {
                    assert_eq!(event.text.as_ref(), "View one");
                    assert!(event.rect.w > 0.0);
                    w.set(opened, event.href.to_string());
                    true
                } else {
                    false
                }
            });
        vstack()
            .child(markdown_with(b, "[View **one**](app:one) and [docs](https://example.com)", options).test_id("markdown"))
            .child(text(move |r: &mut ReadCx<'_>| r.get(opened)).test_id("opened"))
    });
    let paragraph = block(&mounted, "b0");
    let slot = mounted.tree().text(paragraph).unwrap();
    let [internal, external] = slot.links.as_slice() else { panic!("one accessible target per Markdown link") };
    let (internal, external) = (*internal, *external);
    let [(_, first), (_, strong), (_, docs)] = slot.runs.as_slice() else { panic!("expected individual inline runs") };
    assert_eq!((first.radius, strong.radius, strong.weight), (Some(3.0), Some(3.0), Some(700)));
    assert_eq!((docs.underline, docs.color), (false, Some(tint.into())));
    let internal_bounds = mounted.window().geometry(internal).unwrap().rect;
    let target = mounted.tree().guard(internal);
    let pos = point(internal_bounds.x + 2.0, internal_bounds.y + internal_bounds.h / 2.0);
    let receipt = mounted.driver.execute(AgentRequest::new(
        Some(mounted.id),
        AgentCommand::Act { target, action: AgentAction::Tap { pos, modifiers: Modifiers::empty() } },
    ));
    assert!(receipt.ok && receipt.handled == Some(true), "{receipt:?}");
    assert_eq!(mounted.tree().text(mounted.node("opened")).unwrap().text.as_ref(), "app:one");
    assert!(!mounted.driver.take_host_commands().iter().any(|command| matches!(command, HostCommand::OpenUrl { .. })));
    assert!(focus(&mut mounted, external));
    assert!(mounted.key(Key::Enter));
    assert!(
        mounted
            .driver
            .take_host_commands()
            .iter()
            .any(|command| matches!(command, HostCommand::OpenUrl { url } if url == "https://example.com"))
    );
}

#[cfg(feature = "highlight")]
struct RecordingHighlighter(Arc<Mutex<Vec<(String, String)>>>);

#[cfg(feature = "highlight")]
impl octara_markdown::CodeHighlighter for RecordingHighlighter {
    fn highlight(&self, lang: &str, code: &str) -> Option<Vec<Rich>> {
        self.0.lock().unwrap().push((lang.to_owned(), code.to_owned()));
        Some(code.split('\n').map(|line| rich().span(line, Span { weight: Some(700), ..Span::default() })).collect())
    }
}

#[cfg(feature = "highlight")]
#[test]
fn markdown_highlighter_receives_normalized_code_and_keeps_mixed_line_styles() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let highlighter_calls = calls.clone();
    let mounted = Mounted::new(HeadlessDriver::default(), move |b| {
        b.provide_env::<octara_markdown::CodeHighlighterKey>(Arc::new(RecordingHighlighter(highlighter_calls)));
        markdown(b, "```rust\r\nlet first = 1;\r\nsecond\rthird\nlast\r\n```").test_id("markdown")
    });
    let expected = ["let first = 1;", "second", "third", "last"];
    assert_eq!(*calls.lock().unwrap(), [("rust".to_owned(), expected.join("\n"))]);
    for (index, expected) in expected.into_iter().enumerate() {
        let node = code_line(&mounted, "b0", &format!("l{index}"));
        let line = mounted.tree().text(node).unwrap();
        assert_eq!(line.text.as_ref(), expected);
        assert_eq!(line.runs[0].1.weight, Some(700));
    }
}

#[cfg(feature = "highlight")]
#[test]
fn markdown_highlighter_only_revisits_changed_code_and_keeps_selectable_lines() {
    let mut driver = HeadlessDriver::default();
    let source = driver.app_mut().build(|b| b.text_buffer("Before\n\n```rust\nlet n = 1;\n```\n\n```js\nfirst\nlast")).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let highlighter_calls = calls.clone();
    let mut mounted = Mounted::new(driver, move |b| {
        b.provide_env::<octara_markdown::CodeHighlighterKey>(Arc::new(RecordingHighlighter(highlighter_calls)));
        markdown(b, source).test_id("markdown")
    });
    let before = block(&mounted, "b0");
    let rust = code_line(&mounted, "b1", "l0");
    let first = code_line(&mounted, "b2", "l0");
    let last = code_line(&mounted, "b2", "l1");
    assert_eq!(calls.lock().unwrap().len(), 2);
    let revision = mounted.tree().text(first).unwrap().text_rev;
    mounted.update(|w| w.append_text(source, " line"));
    assert_eq!(calls.lock().unwrap().last().unwrap(), &("js".to_owned(), "first\nlast line".to_owned()));
    assert_eq!(calls.lock().unwrap().len(), 3);
    assert_eq!(code_line(&mounted, "b1", "l0"), rust);
    assert_eq!(code_line(&mounted, "b2", "l0"), first);
    assert_eq!(code_line(&mounted, "b2", "l1"), last);
    assert_eq!(mounted.tree().text(first).unwrap().text_rev, revision);
    assert_eq!(mounted.tree().text(last).unwrap().runs[0].1.weight, Some(700));
    mounted.update(|w| w.append_text(source, "\n```\n\nAfter\n"));
    assert_eq!(calls.lock().unwrap().len(), 3, "closing a fence leaves its code snapshot equal");
    let after = block(&mounted, "b3");
    assert_copied(
        &mut mounted,
        TextPosition { node: before, offset: 0 },
        TextPosition { node: after, offset: 5 },
        "Before\n\n```rust\nlet n = 1;\n```\n\n```js\nfirst\nlast line\n```\n\nAfter\n",
    );
    let js = "Before\n\n```rust\nlet n = 1;\n```\n\n```".len();
    assert!(mounted.update(|w| w.splice_text(source, TextBufferEdit::Splice { range: js..js + 2, insert: "ts".into() })));
    assert_eq!(calls.lock().unwrap().last().unwrap(), &("ts".to_owned(), "first\nlast line".to_owned()));
    assert_eq!(calls.lock().unwrap().len(), 4);
    assert_eq!(code_line(&mounted, "b2", "l1"), last);
}

#[path = "markdown/rendered.rs"]
mod rendered;
#[path = "markdown/streaming.rs"]
mod streaming;
