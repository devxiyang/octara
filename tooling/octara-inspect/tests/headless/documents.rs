use super::*;
use octara_core::model::{ask::ServiceRequest, semantics::TextPosition};

#[test]
fn virtual_reveal_and_offscreen_copy_preserve_exact_utf8_and_document_order() {
    let mut driver = driver();
    let list = driver.app_mut().build(|cx| cx.list::<u64, String>()).unwrap();
    driver
        .app_mut()
        .update(|w| {
            for key in 0..80 {
                w.push_row(list, key, format!("文{key:02}"));
            }
        })
        .unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack()
                .test_id("document")
                .height(60)
                .focusable()
                .overflow_y(Overflow::Scroll)
                .selectable(true)
                .child(virtual_each_with_copy(
                    list,
                    VirtualOptions { estimated_row_height: 20.0, prefetch_viewports: 0.0, ..Default::default() },
                    |_, key, item| text(bind(move |r| r.try_get(item).unwrap_or_default())).height(20).test_id(format!("line-{key}")),
                    |_, value| VirtualRowText { plain: value.clone(), markdown: None },
                ))
                .on_command("reveal-42", |w| w.reveal_row("document", 42_u64))
                .on_command("reveal-40", |w| w.reveal_row("document", 40_u64))
                .on_command("reveal-75", |w| w.reveal_row("document", 75_u64))
        })
        .unwrap();
    let before = observe(&mut driver, id);
    assert!(!before.nodes.iter().any(|node| node.test_id.as_deref() == Some("line-42")));
    for key in [42, 40] {
        let receipt = act(&mut driver, id, before.target, AgentAction::MenuCommand { name: format!("reveal-{key}") });
        assert_eq!(receipt.handled, Some(true), "{receipt:?}");
        assert!(target(&driver, id, &format!("line-{key}")).node().is_some());
    }
    let document = target(&driver, id, "document");
    let line = |driver: &HeadlessDriver, key| target(driver, id, &format!("line-{key}")).node().unwrap();
    let anchor = TextPosition { node: line(&driver, 42), offset: 3 };
    let focus = TextPosition { node: line(&driver, 40), offset: 3 };
    handled(&mut driver, id, document, AgentAction::Focus);
    handled(&mut driver, id, document, AgentAction::DocumentSelection { positions: Some([anchor, focus]) });
    let reveal = act(&mut driver, id, before.target, AgentAction::MenuCommand { name: "reveal-75".into() });
    assert_eq!(reveal.handled, Some(true), "{reveal:?}");
    let runtime = driver.app().runtime().window(id).unwrap();
    assert!(runtime.tree().test_ids("line-41").is_empty(), "the intermediate row must actually be unmounted");
    assert!(runtime.tree().scroll(document.node().unwrap()).unwrap().offset.y >= 1400.0);
    assert_eq!(line(&driver, 40), focus.node);
    assert_eq!(line(&driver, 42), anchor.node);
    handled(&mut driver, id, document, AgentAction::Key { event: KeyEvent::new(Key::Char('c'), Modifiers::CTRL) });
    let clipboard = driver.take_host_commands().into_iter().find_map(|command| match command {
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. } => Some(items),
        _ => None,
    });
    assert_eq!(clipboard.unwrap(), [ClipboardItem::Text("40\n文41\n文".into())]);
}

#[test]
fn flattened_smart_copy_keeps_group_source_across_an_unmounted_block() {
    let mut driver = driver();
    let rows = driver
        .app_mut()
        .build(|b| {
            b.list_from((0_u64..2).map(|turn| {
                let blocks = (0_u64..40)
                    .map(|block| {
                        let plain = format!("文{turn}/{block}");
                        let markdown = format!("**{plain}**\n\n\n");
                        (block, VirtualRowText { plain, markdown: Some(markdown) })
                    })
                    .collect::<Vec<_>>();
                (turn, blocks)
            }))
        })
        .unwrap();
    let items = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let captured = items.clone();
    let id = driver
        .app_mut()
        .open_window(options(), move |b| {
            let list = rows.read_only().flat_map(b, |blocks| blocks.clone());
            vstack()
                .test_id("grouped")
                .height(80)
                .scroll(octara::Axis::Vertical)
                .selectable(true)
                .on_context_menu(move |_, menu| {
                    captured.replace(menu.items.clone());
                    true
                })
                .child(virtual_each_with_copy(
                    list,
                    VirtualOptions { estimated_row_height: 20.0, prefetch_viewports: 0.0, ..Default::default() }
                        .logical_group(|(turn, _): &(u64, u64)| LogicalGroupKey(format!("turn-{turn}").into()))
                        .markdown_copy(),
                    |_, &(turn, block), item| {
                        text(bind(move |r| r.try_get(item).map(|row| row.plain).unwrap_or_default()))
                            .height(20)
                            .test_id(format!("block-{turn}-{block}"))
                    },
                    |_, row| row.clone(),
                ))
        })
        .unwrap();
    driver.app_mut().update_window(id, |w| w.reveal_row("grouped", (0_u64, 39_u64))).unwrap();
    let document = target(&driver, id, "grouped");
    let start = target(&driver, id, "block-0-39").node().unwrap();
    let end = target(&driver, id, "block-1-1");
    handled(
        &mut driver,
        id,
        document,
        AgentAction::DocumentSelection {
            positions: Some([TextPosition { node: start, offset: 0 }, TextPosition { node: end.node().unwrap(), offset: "文1/1".len() }]),
        },
    );
    driver.app_mut().update_window(id, |w| w.reveal_row("grouped", (1_u64, 30_u64))).unwrap();
    assert!(driver.app().runtime().window(id).unwrap().tree().test_ids("block-1-0").is_empty());
    handled(&mut driver, id, end, AgentAction::ContextMenu);
    let items = items.borrow();
    assert!(items.contains(&ContextMenuItem::Copy { format: CopyFormat::Plain, text: "文0/39\n文1/0\n文1/1".into() }));
    assert!(
        items.contains(&ContextMenuItem::Copy {
            format: CopyFormat::Markdown,
            text: "**文0/39**\n\n\n**文1/0**\n\n\n**文1/1**\n\n\n".into()
        })
    );
}

#[test]
fn rich_link_dispatches_hover_press_and_secondary_with_context_copy_formats() {
    let mut driver = driver();
    let (links, context) = driver.app_mut().build(|b| (b.signal(Vec::<LinkEvent>::new()), b.signal(None::<ContextMenuEvent>))).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack()
                .selectable(true)
                .test_id("document")
                .on_link(move |w, event| {
                    w.update(links, |links| links.push(event.clone()));
                    event.kind == LinkEventKind::Press
                })
                .on_context_menu(move |w, event| {
                    w.set(context, Some(event.clone()));
                    true
                })
                .copy_format(CopyFormat::Markdown, |_, _| Some("[日本](app:focus)".into()))
                .copy_format(CopyFormat::Custom("reference".into()), |_, _| Some("ref:日本".into()))
                .child(text(rich().link("日本", "app:focus")).test_id("link-text"))
        })
        .unwrap();
    let doc = target(&driver, id, "document");
    let text = target(&driver, id, "link-text").node().unwrap();
    let runtime = driver.app().runtime().window(id).unwrap();
    let link = runtime.tree().children(text)[0];
    let bounds = runtime.geometry(link).unwrap().rect;
    let pos = Point::new(bounds.x + bounds.w / 2.0, bounds.y + bounds.h / 2.0);
    let hit = runtime.hit_test(pos).unwrap();
    assert_eq!(hit.hit.node(), Some(link));

    handled(
        &mut driver,
        id,
        doc,
        AgentAction::DocumentSelection {
            positions: Some([TextPosition { node: text, offset: 0 }, TextPosition { node: text, offset: "日本".len() }]),
        },
    );
    let pointer = PointerId(20);
    for event in [
        InteractionEvent::PointerMove { id: pointer, pos, mods: Modifiers::empty() },
        InteractionEvent::PointerDown {
            id: pointer,
            kind: PointerKind::Mouse,
            target: hit,
            pos,
            button: Button::Secondary,
            mods: Modifiers::empty(),
        },
        InteractionEvent::PointerUp { id: pointer, target: Some(hit), pos, mods: Modifiers::empty() },
        InteractionEvent::PointerLeave,
    ] {
        driver.dispatch(id, Input::Interaction(event)).unwrap();
    }
    handled(&mut driver, id, hit.hit, AgentAction::Semantic { action: SemanticAction::Activate });
    let (links, menu) = driver.app_mut().update(|w| (w.get(links), w.get(context).unwrap())).unwrap();
    assert_eq!(
        links.iter().map(|event| event.kind).collect::<Vec<_>>(),
        [LinkEventKind::Hover(true), LinkEventKind::SecondaryPress, LinkEventKind::Hover(false), LinkEventKind::Press,]
    );
    assert!(links.iter().all(|event| &*event.text == "日本" && &*event.href == "app:focus" && event.rect == bounds));
    assert_eq!(menu.target, link);
    assert_eq!(menu.position, Some(pos));
    assert_eq!(
        menu.items,
        [
            ContextMenuItem::Copy { format: CopyFormat::Plain, text: "日本".into() },
            ContextMenuItem::Copy { format: CopyFormat::Markdown, text: "[日本](app:focus)".into() },
            ContextMenuItem::Copy { format: CopyFormat::Custom("reference".into()), text: "ref:日本".into() },
            ContextMenuItem::CopyLink("app:focus".into()),
        ]
    );
}

#[test]
fn rich_links_receive_modifiers_except_when_shift_extends_document_selection() {
    let mut driver = driver();
    let modifiers = driver.app_mut().build(|b| b.signal(Vec::<Modifiers>::new())).unwrap();
    let id = driver
        .app_mut()
        .open_window(options(), move |_| {
            vstack()
                .selectable(true)
                .test_id("document")
                .on_link(move |write, event| {
                    if event.kind == LinkEventKind::Press {
                        write.update(modifiers, |mods| mods.push(event.modifiers));
                        return true;
                    }
                    false
                })
                .child(text(rich().link("Follow link", "app:focus")).test_id("link-text"))
        })
        .unwrap();
    let doc = target(&driver, id, "document");
    let text = target(&driver, id, "link-text").node().unwrap();
    let runtime = driver.app().runtime().window(id).unwrap();
    let link = runtime.tree().children(text)[0];
    let bounds = runtime.geometry(link).unwrap().rect;
    let pos = Point::new(bounds.x + bounds.w * 0.75, bounds.y + bounds.h * 0.5);
    let hit = runtime.hit_test(pos).unwrap();
    assert_eq!(hit.hit.node(), Some(link));
    let click = |driver: &mut HeadlessDriver, mods| {
        let id_pointer = PointerId(1);
        for event in [
            InteractionEvent::PointerDown { id: id_pointer, kind: PointerKind::Mouse, target: hit, pos, button: Button::Primary, mods },
            InteractionEvent::PointerUp { id: id_pointer, target: Some(hit), pos, mods },
        ] {
            driver.dispatch(id, Input::Interaction(event)).unwrap();
        }
    };
    let expected = [Modifiers::SHIFT, Modifiers::META, Modifiers::CTRL, Modifiers::ALT | Modifiers::META];
    for mods in expected {
        click(&mut driver, mods);
    }

    handled(
        &mut driver,
        id,
        doc,
        AgentAction::DocumentSelection {
            positions: Some([TextPosition { node: text, offset: 0 }, TextPosition { node: text, offset: 2 }]),
        },
    );
    click(&mut driver, Modifiers::SHIFT);
    let runtime = driver.app().runtime().window(id).unwrap();
    let selection = runtime.tree().doc_selection(doc.node().unwrap()).unwrap();
    assert_eq!(selection[0], (text, 0));
    assert!(selection[1].1 > 2);
    assert_eq!(driver.app_mut().update(|write| write.get(modifiers)).unwrap(), expected);
}
