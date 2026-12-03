use super::{EditorAction, EditorMirror, EditorProposal, EditorRejection, EditorRichText, EditorRuntimeUpdate, EditorSession, EditorSlot};
use crate::model::identity::{EditorSessionId, TreeId};
use crate::model::input::{EditorCommand, EditorEvent};
use crate::model::text::{
    AtomicRange, CommitKind, InputTraits, KeyboardType, MarkedClause, RichSpan, TextContentType, TextEdit, TextGeometry,
};
use crate::tree::{NodeChange, NodeContent, NodeId, NodeSpec, Retirement, RuntimeOp, Tree};
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};

const TREE: TreeId = TreeId::new([1, 2], 0);

fn session(slot: &EditorSlot) -> EditorSession<'_> {
    EditorSession { id: EditorSessionId { tree: TREE, node: NodeId::default(), session_gen: slot.session_gen() }, slot }
}

fn update(slot: &mut EditorSlot, update: EditorRuntimeUpdate) -> bool {
    slot.apply_update(TREE, NodeId::default(), update)
}

fn route_edit(slot: &EditorSlot, edit: TextEdit) -> Result<EditorAction, EditorRejection> {
    let session = session(slot);
    session.route(EditorEvent::Edit { session: session.id(), expected_rev: slot.document_rev(), edit })
}

fn proposal(slot: &EditorSlot, edit: TextEdit) -> EditorProposal {
    let EditorAction::Propose(proposal) = route_edit(slot, edit).unwrap() else { panic!("expected a proposal") };
    proposal
}

fn history(slot: &EditorSlot, command: EditorCommand) -> Option<EditorProposal> {
    match route_command(slot, command, None) {
        EditorAction::Propose(proposal) => Some(proposal),
        EditorAction::Handled => None,
        _ => panic!("expected a history command"),
    }
}

fn route_command(slot: &EditorSlot, command: EditorCommand, geometry: Option<&TextGeometry>) -> EditorAction {
    let session = session(slot);
    let event = EditorEvent::Command { session: session.id(), expected_rev: slot.document_rev(), command };
    session.route_with_geometry(event, geometry).unwrap()
}

fn select(slot: &mut EditorSlot, selection: (usize, usize)) {
    let session = session(slot);
    let EditorAction::Apply(change) =
        session.route(EditorEvent::Select { session: session.id(), expected_rev: slot.document_rev(), selection }).unwrap()
    else {
        panic!("expected a selection update");
    };
    assert!(update(slot, change));
}

#[test]
fn edit_acceptance_preserves_direction_and_rejects_other_bound_values() {
    let mut slot = EditorSlot::new("éx");
    select(&mut slot, (3, 0));
    let revision = slot.document_rev();
    assert_eq!(slot.value_rev(), 0);
    let edit = TextEdit::Commit { text: "日本".into(), selection: (6, 3), kind: CommitKind::Other };
    let rejected = proposal(&slot, edit.clone()).settle(Some("別"));
    assert!(rejected.is_reconciliation());
    assert!(update(&mut slot, rejected));
    assert_eq!(slot.document_rev(), revision);
    assert_eq!(slot.value_rev(), 0);
    assert_eq!(slot.value(), "éx");
    assert!(history(&slot, EditorCommand::Undo).is_none());

    let accepted = proposal(&slot, edit).settle(Some("日本"));
    assert!(update(&mut slot, accepted));
    assert_eq!(slot.document_rev(), revision + 1);
    assert_eq!(slot.value_rev(), 1);
    assert_eq!(slot.selection(), (6, 3));
    assert_eq!(slot.clipboard_text(), Some("本"));

    let undo = history(&slot, EditorCommand::Undo).unwrap().settle(Some("éx"));
    assert!(update(&mut slot, undo));
    assert_eq!(slot.value(), "éx");
    assert_eq!(slot.selection(), (3, 0));
    let redo = history(&slot, EditorCommand::Redo).unwrap().settle(Some("日本"));
    assert!(update(&mut slot, redo));
    assert_eq!(slot.selection(), (6, 3));
}

#[test]
fn composition_remains_tentative_until_the_application_accepts_commit() {
    let mut slot = EditorSlot::new("abc");
    select(&mut slot, (2, 1));
    let old = session(&slot).id();
    let old_rev = slot.document_rev();
    let draft = route_edit(
        &slot,
        TextEdit::Mark { text: "中".into(), selection: Some(Range { start: 3, end: 0 }), replacement: None, clauses: SmallVec::new() },
    )
    .unwrap();
    let EditorAction::Apply(draft) = draft else { panic!("expected a composition update") };
    assert!(update(&mut slot, draft));
    assert_eq!(slot.value(), "abc");
    let composition = slot.composition().unwrap();
    assert_eq!(composition.text(), "a中c");
    assert_eq!(composition.marked(), 1..4);
    assert_eq!(composition.selection(), Some((4, 1)));
    let stale = session(&slot).route(EditorEvent::Edit { session: old, expected_rev: old_rev, edit: TextEdit::Cancel });
    assert_eq!(stale.unwrap_err(), EditorRejection::StaleRevision);

    let commit = proposal(&slot, TextEdit::Unmark);
    assert_eq!(commit.value(), "a中c");
    assert_eq!(commit.selection(), (4, 1));
    assert!(update(&mut slot, commit.settle(None)));
    assert!(slot.composition().is_none());
    assert_eq!(slot.selection(), (2, 1));

    let accepted = proposal(&slot, TextEdit::Insert { text: "中".into(), replacement: None }).settle(Some("a中c"));
    assert!(update(&mut slot, accepted));
    assert_eq!(slot.value(), "a中c");
}

#[test]
fn reset_rejects_delayed_editor_updates_even_with_a_matching_revision() {
    let mut slot = EditorSlot::new("hello");
    let id = session(&slot).id();
    let rev = slot.document_rev();
    let old = proposal(&slot, TextEdit::Insert { text: "!".into(), replacement: Some(5..5) }).settle(Some("hello!"));
    slot.reset_session();
    assert_eq!(slot.document_rev(), rev);
    assert!(!update(&mut slot, old));
    assert_eq!(slot.value(), "hello");
    assert_eq!(
        session(&slot).route(EditorEvent::Edit { session: id, expected_rev: rev, edit: TextEdit::Cancel }).unwrap_err(),
        EditorRejection::WrongSession,
    );
    let id = session(&slot).id();
    assert!(slot.replace_value("new"));
    assert_ne!(session(&slot).id(), id);
}

#[test]
fn secure_values_are_excluded_from_copy_history_and_debug() {
    let mut slot = EditorSlot::new("mypassword");
    assert!(slot.set_secure(true));
    slot.revealed = true;
    select(&mut slot, (10, 0));
    let edit = proposal(&slot, TextEdit::Insert { text: "newpassword".into(), replacement: None });
    assert!(!format!("{slot:?}{edit:?}").contains("password"));
    assert!(update(&mut slot, edit.settle(Some("newpassword"))));
    assert_eq!(slot.reportable_value(), None);
    assert_eq!(slot.clipboard_text(), None);
    assert!(history(&slot, EditorCommand::Undo).is_none());
}

fn accept(slot: &mut EditorSlot, proposal: EditorProposal) {
    let text = proposal.value().to_owned();
    assert!(update(slot, proposal.settle(Some(&text))));
}

#[test]
fn atomic_delete_is_a_separate_undo_step_and_restores_metadata() {
    let mut slot = EditorSlot::new("A @Émile! ✅");
    let atom = AtomicRange { range: 2..9, kind: Arc::from("mention") };
    let decoration = (2..9, RichSpan { underline: true, ..Default::default() });
    slot.set_rich_text(EditorRichText {
        atoms: Arc::from([atom.clone()]),
        decorations: Arc::from([decoration.clone()]),
        ..Default::default()
    });
    select(&mut slot, (9, 9));
    let snapshot = slot.snapshot().unwrap();

    let EditorAction::Propose(deletion) = route_command(&slot, EditorCommand::DeleteBackward, None) else {
        panic!("expected a deletion proposal");
    };
    assert_eq!(deletion.selection(), (2, 2));
    accept(&mut slot, deletion);
    assert_eq!(slot.value(), "A ! ✅");
    assert!(slot.atoms().is_empty());
    let adjacent = proposal(&slot, TextEdit::Insert { text: String::new(), replacement: Some(1..2) });
    accept(&mut slot, adjacent);
    assert_eq!(slot.value(), "A! ✅");

    let undo_adjacent = history(&slot, EditorCommand::Undo).unwrap();
    accept(&mut slot, undo_adjacent);
    assert_eq!(slot.value(), "A ! ✅");
    let undo_atom = history(&slot, EditorCommand::Undo).unwrap();
    accept(&mut slot, undo_atom);
    assert_eq!(slot.value(), snapshot.as_str());
    assert_eq!(slot.atoms(), &[atom]);
    assert_eq!(slot.decorations(), &[decoration]);
    assert_eq!(slot.selection(), (9, 9));

    let redo = history(&slot, EditorCommand::Redo).unwrap();
    accept(&mut slot, redo);
    assert_eq!(slot.value(), "A ! ✅");
    assert!(slot.atoms().is_empty());
}

#[test]
fn selection_and_native_commits_respect_atoms_in_repeated_text() {
    let mut slot = EditorSlot::new("aaaaa");
    slot.set_rich_text(EditorRichText { atoms: Arc::from([AtomicRange { range: 1..4, kind: Arc::from("token") }]), ..Default::default() });
    select(&mut slot, (3, 3));
    assert_eq!(slot.selection(), (4, 4));
    select(&mut slot, (5, 2));
    assert_eq!(slot.selection(), (5, 1));
    select(&mut slot, (4, 4));

    let deleted = proposal(&slot, TextEdit::Commit { text: "aaaa".into(), selection: (3, 3), kind: CommitKind::Deleting });
    assert_eq!(deleted.value(), "aa");
    assert_eq!(deleted.selection(), (1, 1));
    accept(&mut slot, deleted);

    let undo = history(&slot, EditorCommand::Undo).unwrap();
    accept(&mut slot, undo);
    select(&mut slot, (1, 1));
    let forward = proposal(&slot, TextEdit::Commit { text: "aaaa".into(), selection: (1, 1), kind: CommitKind::Deleting });
    assert_eq!(forward.value(), "aa");
    assert_eq!(forward.selection(), (1, 1));
}

#[test]
fn native_deletion_does_not_remove_text_outside_an_adjacent_atom() {
    let mut slot = EditorSlot::new("áZ");
    slot.set_rich_text(EditorRichText { atoms: Arc::from([AtomicRange { range: 1..3, kind: Arc::from("mark") }]), ..Default::default() });
    select(&mut slot, (3, 3));
    let deletion = proposal(&slot, TextEdit::Commit { text: "Z".into(), selection: (0, 0), kind: CommitKind::Deleting });
    assert_eq!(deletion.value(), "aZ");
    assert_eq!(deletion.selection(), (1, 1));
}

#[test]
fn composition_remaps_atoms_and_secure_mode_hides_rich_metadata() {
    let mut slot = EditorSlot::new("abc @xyz");
    slot.set_rich_text(EditorRichText { atoms: Arc::from([AtomicRange { range: 4..8, kind: Arc::from("token") }]), ..Default::default() });
    let EditorAction::Apply(draft) =
        route_edit(&slot, TextEdit::Mark { text: "😀".into(), selection: Some(4..4), replacement: Some(1..2), clauses: SmallVec::new() })
            .unwrap()
    else {
        panic!("expected a composition update")
    };
    assert!(update(&mut slot, draft));
    assert_eq!(slot.displayed_rope().as_str(), "a😀c @xyz");
    assert_eq!(slot.atoms()[0].range, 7..11);
    assert_eq!(slot.displayed_rope().byte_to_utf16(7), Some(5));

    assert!(slot.set_rich_text(EditorRichText {
        atoms: Arc::from([AtomicRange { range: 4..8, kind: Arc::from("updated") }]),
        ..Default::default()
    }));
    assert_eq!(slot.composition().unwrap().text(), "a😀c @xyz");
    assert_eq!(slot.atoms()[0].kind.as_ref(), "updated");
    assert_eq!(slot.atoms()[0].range, 7..11);

    assert!(slot.set_secure(true));
    assert!(slot.snapshot().is_none());
    assert!(!slot.is_rich());
    assert!(slot.atoms().is_empty());
    assert!(slot.composition().is_none());
}

#[test]
fn malformed_ranges_cannot_panic_or_split_utf8() {
    let slot = EditorSlot::new("日本");
    for replacement in [Some(1..3), Some(usize::MAX..usize::MAX)] {
        let bad = route_edit(&slot, TextEdit::Insert { text: "き".into(), replacement });
        assert_eq!(bad.unwrap_err(), EditorRejection::InvalidRange);
    }
}

#[test]
fn delete_surrounding_keeps_selected_text_and_expands_atoms_in_one_revision() {
    let mut slot = EditorSlot::new("A @name日本");
    slot.set_rich_text(EditorRichText {
        atoms: Arc::from([AtomicRange { range: 2..7, kind: Arc::from("mention") }]),
        ..Default::default()
    });
    select(&mut slot, (10, 7));
    let rev = slot.document_rev();
    let bad = route_edit(&slot, TextEdit::DeleteSurrounding { before_bytes: 1, after_bytes: 1 });
    assert_eq!(bad.unwrap_err(), EditorRejection::InvalidRange);
    let deletion = proposal(&slot, TextEdit::DeleteSurrounding { before_bytes: 1, after_bytes: 3 });
    assert_eq!(deletion.selection(), (5, 2));
    accept(&mut slot, deletion);
    assert_eq!(slot.value(), "A 日");
    assert_eq!(slot.document_rev(), rev + 1);
    let undo = history(&slot, EditorCommand::Undo).unwrap();
    accept(&mut slot, undo);
    assert_eq!(slot.value(), "A @name日本");
    assert_eq!(slot.selection(), (10, 7));
    assert_eq!(slot.atoms().len(), 1);
}

#[test]
fn clause_changes_advance_the_document_only_and_normalize_to_utf8() {
    use crate::model::text::ClauseStyle::{ActiveClause, Clause};

    let mut slot = EditorSlot::new("prefix");
    let mark = |slot: &mut EditorSlot, active| {
        let edit = TextEdit::Mark {
            text: "日本語".into(),
            selection: None,
            replacement: None,
            clauses: SmallVec::from_buf([
                MarkedClause { range: 4..20, style: active },
                MarkedClause { range: 0..8, style: Clause },
                MarkedClause { range: 8..9, style: Clause },
                MarkedClause { range: usize::MAX..usize::MAX, style: Clause },
            ]),
        };
        let EditorAction::Apply(draft) = route_edit(slot, edit).unwrap() else { panic!("expected a draft") };
        assert!(update(slot, draft));
    };
    mark(&mut slot, ActiveClause);
    assert_eq!(
        slot.composition().unwrap().clauses(),
        &[MarkedClause { range: 0..6, style: Clause }, MarkedClause { range: 6..9, style: ActiveClause },],
    );
    // Style-only updates use the same text, marked range, and selection.
    let rev = slot.document_rev();
    let edit = TextEdit::Mark {
        text: "日本語".into(),
        selection: None,
        replacement: None,
        clauses: [MarkedClause { range: 0..6, style: Clause }, MarkedClause { range: 6..9, style: Clause }].into_iter().collect(),
    };
    let EditorAction::Apply(draft) = route_edit(&slot, edit.clone()).unwrap() else { panic!("expected a draft") };
    assert!(update(&mut slot, draft));
    assert_eq!(slot.document_rev(), rev + 1);
    assert_eq!(slot.value_rev(), 0);
    let EditorAction::Apply(draft) = route_edit(&slot, edit).unwrap() else { panic!("expected a draft") };
    assert!(!update(&mut slot, draft));
}

#[test]
fn consecutive_typing_and_deletion_coalesce_through_mirror_predictions() {
    let mut slot = EditorSlot::new("");
    let id = session(&slot).id();
    let mut mirror = EditorMirror::new(&slot);
    for text in ["é", "🚀"] {
        let edit = TextEdit::Insert { text: text.into(), replacement: None };
        assert!(mirror.apply(EditorEvent::Edit { session: id, expected_rev: slot.document_rev(), edit: edit.clone() }));
        let typing = proposal(&slot, edit);
        accept(&mut slot, typing);
    }
    for (command, expected) in [
        (EditorCommand::DeleteBackward, "é"),
        (EditorCommand::DeleteBackward, ""),
        (EditorCommand::Undo, "é🚀"),
        (EditorCommand::Undo, ""),
        (EditorCommand::Redo, "é🚀"),
        (EditorCommand::Redo, ""),
    ] {
        assert!(mirror.apply(EditorEvent::Command { session: id, expected_rev: slot.document_rev(), command }));
        let EditorAction::Propose(edit) = route_command(&slot, command, None) else { panic!("expected an edit proposal") };
        accept(&mut slot, edit);
        assert_eq!(slot.value(), expected);
        assert_eq!(mirror.editor().value(), expected);
        assert_eq!(mirror.editor().document_rev(), slot.document_rev());
    }
}

#[test]
fn visual_movement_handles_rtl_and_preserves_the_vertical_goal() {
    use crate::model::geometry::Rect;
    use crate::model::text::{TextFragment, TextLine};

    let mut slot = EditorSlot::new("אבג\nx\n12345");
    slot.multiline = true;
    let line = |range: Range<usize>, fragments: Vec<TextFragment>| TextLine {
        range,
        rect: Rect::new(0.0, 0.0, 5.0, 16.0),
        glyph_top: 0.0,
        glyph_height: 16.0,
        fragments: fragments.into(),
    };
    let fragment = |range, x, rtl| TextFragment { range, rect: Rect::new(x, 0.0, 1.0, 16.0), rtl };
    let geometry = TextGeometry {
        lines: Arc::from([
            line(0..7, vec![fragment(4..6, 0.0, true), fragment(2..4, 1.0, true), fragment(0..2, 2.0, true)]),
            line(7..9, vec![fragment(7..8, 0.0, false)]),
            line(9..14, (0..5).map(|x| fragment(9 + x..10 + x, x as f32, false)).collect()),
        ]),
        ..Default::default()
    };
    for (command, expected) in [
        (EditorCommand::MoveLeft, (2, 2)),
        (EditorCommand::SelectLeft, (2, 4)),
        (EditorCommand::MoveRight, (2, 2)),
        (EditorCommand::MoveDown, (8, 8)),
        (EditorCommand::SelectDown, (8, 11)),
        (EditorCommand::SelectLineEnd, (8, 14)),
    ] {
        let EditorAction::Apply(edit) = route_command(&slot, command, Some(&geometry)) else { panic!("expected a selection") };
        assert!(update(&mut slot, edit));
        assert_eq!(slot.selection(), expected);
    }
}

#[test]
fn reorder_keeps_composition_and_focus_reentry_or_retirement_invalidates_it() {
    let mut tree = Tree::new(TREE, Default::default());
    let root = tree.node_ref(tree.root());
    let mut tx = tree.transaction();
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("note")))));
    let sibling = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(root, 0, editor);
    tx.place(root, 1, sibling);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(editor).unwrap();
    let sibling = receipt.node(sibling).unwrap();
    let node_ref = tree.node_ref(node);
    tree.apply_runtime(RuntimeOp::SetFocus { node: Some(node), visible: false });

    let session = EditorSession::active(&tree).unwrap();
    let id = session.id();
    let EditorAction::Apply(draft) = session
        .route(EditorEvent::Edit {
            session: id,
            expected_rev: session.editor().document_rev(),
            edit: TextEdit::Mark {
                text: "文".into(),
                selection: Some(Range { start: 3, end: 0 }),
                replacement: Some(0..0),
                clauses: SmallVec::new(),
            },
        })
        .unwrap()
    else {
        panic!("expected a composition update");
    };
    assert!(tree.apply_runtime(RuntimeOp::EditorApply { node, update: draft }).editor_dirty.contains(&node));
    let draft_rev = tree.editor(node).unwrap().document_rev();
    let traits = InputTraits { keyboard_type: KeyboardType::Number, content_type: TextContentType::OneTimeCode, ..Default::default() };
    let mut tx = tree.transaction();
    tx.change(node_ref, NodeChange::EditorInputTraits(traits));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(delta.editor_traits_dirty.contains(&node));
    assert!(delta.editor_dirty.is_empty());
    assert!(delta.layout_dirty.is_empty());
    let mut tx = tree.transaction();
    tx.place(root, 1, node_ref);
    tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.children(tree.root()), [sibling, node, tree.overlay_root()]);

    let session = EditorSession::active(&tree).unwrap();
    assert_eq!(session.id(), id);
    assert_eq!(session.editor().document_rev(), draft_rev);
    assert_eq!(session.editor().composition().unwrap().text(), "文note");
    assert_eq!(session.editor().input_traits, traits);
    assert_eq!(EditorMirror::new(session.editor()).editor().input_traits, traits);
    let EditorAction::Propose(commit) = session
        .route(EditorEvent::Edit { session: id, expected_rev: draft_rev, edit: TextEdit::Insert { text: "文".into(), replacement: None } })
        .unwrap()
    else {
        panic!("expected a commit proposal");
    };
    let late = commit.settle(Some("文note"));

    tree.apply_runtime(RuntimeOp::SetFocus { node: None, visible: false });
    tree.apply_runtime(RuntimeOp::SetFocus { node: Some(node), visible: false });
    let session = EditorSession::active(&tree).unwrap();
    assert_ne!(session.id(), id);
    assert!(session.editor().composition().is_none());
    assert!(tree.apply_runtime(RuntimeOp::EditorApply { node, update: late }).editor_dirty.is_empty());
    assert_eq!(tree.editor(node).unwrap().value(), "note");

    let session = EditorSession::active(&tree).unwrap();
    let EditorAction::Apply(late) = session
        .route(EditorEvent::Edit {
            session: session.id(),
            expected_rev: session.editor().document_rev(),
            edit: TextEdit::Mark { text: "文".into(), selection: None, replacement: None, clauses: SmallVec::new() },
        })
        .unwrap()
    else {
        panic!("expected a composition update");
    };
    let mut tx = tree.transaction();
    tx.retire(node_ref, Retirement::Exit);
    tree.apply(tx.finish()).unwrap();
    assert!(EditorSession::active(&tree).is_none());
    assert!(tree.apply_runtime(RuntimeOp::EditorApply { node, update: late }).editor_dirty.is_empty());
}
