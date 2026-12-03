use super::*;
use octara_core::model::identity::{NodeId, TreeId};

fn view(editor: &EditorSlot) -> ActiveEditorView<'_> {
    ActiveEditorView {
        session: EditorSessionId { tree: TreeId::new([19, 4], 1), node: NodeId::default(), session_gen: editor.session_gen() },
        document_rev: editor.document_rev(),
        value: editor.value(),
        selection: editor.selection(),
        composition: editor.composition(),
        editor,
        multiline: editor.multiline,
        secure: editor.is_secure(),
        caret: None,
        geometry: None,
    }
}

fn insert(text: &str) -> TextEdit {
    TextEdit::Insert { text: text.into(), replacement: None }
}

#[test]
fn predictions_keep_the_unsent_suffix_after_an_accepted_prefix() {
    let initial = EditorSlot::new("");
    let mut retained = EditorMirror::new(&initial);
    let mut bridge = HostTextBridge::default();
    bridge.sync(Some(&view(retained.editor())));
    assert!(bridge.edit(insert("A")));
    assert!(bridge.edit(insert("😀")));
    let displayed = |bridge: &HostTextBridge| bridge.session().unwrap().rope().as_str().to_owned();
    assert_eq!(displayed(&bridge), "A😀");
    assert_eq!(bridge.sync(Some(&self::view(retained.editor()))), SyncOutcome::default());
    let Some(Input::Editor(first)) = bridge.take() else { panic!("missing prefix") };
    assert!(bridge.take().is_none());
    assert!(retained.apply_with_geometry(first, None));
    assert_eq!(bridge.sync(Some(&self::view(retained.editor()))), SyncOutcome::default());
    assert_eq!(displayed(&bridge), "A😀");
    let Some(Input::Editor(second)) = bridge.take() else { panic!("missing suffix") };
    assert!(retained.apply_with_geometry(second, None));
    assert_eq!(bridge.sync(Some(&self::view(retained.editor()))), SyncOutcome::default());
    assert_eq!(retained.editor().value(), "A😀");
}

#[test]
fn restyling_an_accepted_edit_preserves_the_queued_native_suffix() {
    use octara::tree::editor::{EditorAction, EditorRichText, EditorSession};
    use octara::tree::{NodeContent, NodeSpec, RuntimeOp, Tree};
    use octara_core::model::text::RichSpan;

    let mut tree = Tree::new(TreeId::new([19, 4], 1), Default::default());
    let root = tree.node_ref(tree.root());
    let mut tx = tree.transaction();
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::default())));
    tx.place(root, 0, editor);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(editor).unwrap();
    tree.apply_runtime(RuntimeOp::SetFocus { node: Some(node), visible: false });
    let editor = EditorSession::active(&tree).unwrap();
    let mut active = view(editor.editor());
    active.session = editor.id();

    let mut bridge = HostTextBridge::default();
    bridge.sync(Some(&active));
    assert!(bridge.edit(insert("A")));
    assert!(bridge.edit(insert("😀")));
    let Some(Input::Editor(first)) = bridge.take() else { panic!("missing first proposal") };
    let EditorAction::Propose(mut first) = editor.route(first).unwrap() else { panic!("expected an edit proposal") };
    first.set_rich_text(EditorRichText {
        decorations: [(0..1, RichSpan { underline: true, ..Default::default() })].into(),
        ..Default::default()
    });
    tree.apply_runtime(RuntimeOp::EditorApply { node, update: first.into_update(true) });

    let editor = EditorSession::active(&tree).unwrap();
    let mut active = view(editor.editor());
    active.session = editor.id();
    assert_eq!(bridge.sync_changes(Some(&active)), SyncOutcome::default());
    assert_eq!(bridge.sync(Some(&active)), SyncOutcome::default());
    let predicted = bridge.session().unwrap().editor();
    assert_eq!(predicted.value(), "A😀");
    assert_eq!(predicted.decorations().len(), 1);
    let Some(Input::Editor(second)) = bridge.take() else { panic!("missing rebased proposal") };
    let EditorAction::Propose(second) = editor.route(second).unwrap() else { panic!("expected an edit proposal") };
    tree.apply_runtime(RuntimeOp::EditorApply { node, update: second.into_update(true) });

    let editor = EditorSession::active(&tree).unwrap();
    let mut active = view(editor.editor());
    active.session = editor.id();
    assert_eq!(bridge.sync(Some(&active)), SyncOutcome::default());
    assert_eq!(active.value, "A😀");
    assert_eq!(active.editor.decorations().len(), 1);
}

#[test]
fn rejection_restores_authority_and_discards_dependent_edits() {
    let retained = EditorSlot::new("before");
    let mut bridge = HostTextBridge::default();
    let active = view(&retained);
    bridge.sync(Some(&active));
    assert!(bridge.edit(insert("X")));
    assert!(bridge.edit(insert("Y")));
    assert!(bridge.take().is_some());
    let planned = bridge.sync_changes(Some(&active));
    assert!(planned.rejected && planned.text_changed);
    assert_ne!(bridge.session().unwrap().rope().as_str(), "before");
    assert_eq!(bridge.sync(Some(&active)), planned);
    assert_eq!(bridge.session().unwrap().rope().as_str(), "before");
    assert!(bridge.take().is_none());
}

#[test]
fn utf16_ranges_preserve_surrogate_boundaries() {
    let rope = EditorRope::new("A😀界Z");
    assert_eq!(utf16_range(&rope, 1..3), Some(1..5));
    assert_eq!(native_range(&rope, 1..5), Some(1..3));
    assert_eq!(utf16_range(&rope, 2..2), Some(1..1));
    assert_eq!(utf16_range(&rope, 2..3), Some(1..5));
    assert_eq!(utf16_offset(&rope, 3), 5);
    assert_eq!(utf16_offset(&rope, 9), rope.len());
    assert_eq!(utf16_range(&rope, 7..9), None);
}

#[test]
fn shared_geometry_reports_visual_emoji_bounds_and_directional_selection() {
    use octara_core::model::text::TextFragment;

    let retained = EditorSlot::new("😀A");
    let mut active = view(&retained);
    let geometry = TextGeometry {
        origin: Point::new(5.0, 7.0),
        lines: [TextLine {
            range: 0..5,
            rect: Rect::new(0.0, 0.0, 30.0, 12.0),
            glyph_top: 0.0,
            glyph_height: 12.0,
            fragments: [
                TextFragment { range: 0..4, rect: Rect::new(0.0, 0.0, 20.0, 12.0), rtl: false },
                TextFragment { range: 4..5, rect: Rect::new(20.0, 0.0, 10.0, 12.0), rtl: false },
            ]
            .into(),
        }]
        .into(),
    };
    active.geometry = Some(&geometry);
    let mut bridge = HostTextBridge::default();
    bridge.sync(Some(&active));
    let session = bridge.session().unwrap();
    let rect = Rect::new(5.0, 7.0, 20.0, 12.0);
    assert_eq!(session.first_rect(0..4), Some((0..4, rect)));
    assert_eq!(session.selection_rects(0..4), [SelectionBox { range: 0..4, rect, rtl: false }]);
    assert_eq!(session.character_index_at(Point::new(23.0, 12.0)), Some(4));
    assert_eq!(session.closest_character_index_at(Point::new(23.0, -100.0)), Some(4));
    assert_eq!(session.character_index_at(Point::new(23.0, -100.0)), None);
    assert!(bridge.select((4, 0)));
    assert_eq!(bridge.session().and_then(BridgeSession::selection), Some((4, 0)));
}

#[test]
fn surrounding_text_retains_a_valid_bounded_utf8_window() {
    let editor = EditorSlot::new("a😀z");
    let active = view(&editor);
    let session = BridgeSession::new(&active);
    assert!(session.surrounding_text(4000).unwrap().text.len() <= 4000);
    let text = "😀語".repeat(1600);
    for selection in [(0, 0), (4620, 4624), (11_200, 11_200), (11_200, 0), (7700, 3850)] {
        let view = surrounding(&text, selection, usize::MAX);
        assert!(view.text.len() <= 4000);
        assert!(view.text.is_char_boundary(view.cursor) && view.text.is_char_boundary(view.anchor));
        assert_eq!(view.start + view.cursor, selection.1);
        if selection.0.abs_diff(selection.1) <= 4000 {
            assert_eq!(view.start + view.anchor, selection.0);
        } else {
            assert_eq!(view.cursor, view.anchor);
        }
    }
}
