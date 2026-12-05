use crate::protocol::{AgentReceipt, EditorSnapshot, NodeSnapshot, TargetRef, TreeSnapshot};
use octara::{App, WindowRuntime, tree::editor::EditorSession};
use octara_core::model::{
    identity::WindowId,
    semantic::{REDACTED, SemanticSnapshot},
    semantics::Relations,
};
use std::collections::HashMap;

pub(crate) fn observe(app: &mut App, id: WindowId, picking: bool, receipt: &mut AgentReceipt) {
    if let Some(semantic) = app.runtime_mut().semantic_snapshot(id) {
        let window = app.runtime().window(id).expect("observed window");
        receipt.snapshot = Some(diagnostics(window, picking, &semantic));
        receipt.semantic = Some(semantic);
    }
}

fn diagnostics(window: &WindowRuntime, picking: bool, semantic: &SemanticSnapshot) -> TreeSnapshot {
    let tree = window.tree();
    let outline: HashMap<_, _> = semantic.nodes.iter().map(|node| (node.target, node)).collect();
    let relation = |name: &str| {
        let [node] = tree.named_nodes(name) else { return None };
        let target = tree.guard(*node);
        outline.get(&target).filter(|node| !node.sensitive).map(|_| target)
    };
    let nodes = tree
        .subtree(tree.root())
        .filter(|&node| tree.is_live(node))
        .map(|node| {
            let target = tree.guard(node);
            let projected = outline.get(&target);
            let sensitive = tree.is_semantically_sensitive(node);
            let metadata = tree.semantics(node).filter(|_| !sensitive);
            let editor = tree.editor(node).filter(|_| !sensitive);
            let label = projected.and_then(|node| node.label.clone()).or_else(|| metadata?.label.as_deref().map(str::to_owned));
            let value = editor
                .and_then(|editor| editor.reportable_value())
                .or_else(|| metadata.and_then(|slot| slot.value.as_deref()))
                .map(str::to_owned);
            NodeSnapshot {
                target,
                parent: tree.physical_parent(node).map(|parent| tree.guard(parent)),
                env_sources: Vec::new(),
                test_id: tree.provenance(node).filter(|_| !sensitive).and_then(|slot| slot.test_id.as_deref()).map(str::to_owned),
                role: projected.map(|node| node.role).or_else(|| metadata?.role),
                label,
                checked: metadata.and_then(|slot| slot.checked),
                relations: metadata.filter(|_| projected.is_some()).map_or_else(Relations::default, |slot| {
                    let links = &slot.relations;
                    Relations {
                        active_descendant: links.active_descendant.as_deref().and_then(relation),
                        labelled_by: links.labelled_by.as_deref().and_then(relation),
                        described_by: links.described_by.as_deref().and_then(relation),
                        controls: links.controls.as_deref().and_then(relation),
                    }
                }),
                value,
                text: if sensitive {
                    Some(REDACTED.into())
                } else {
                    projected.and_then(|node| node.text.clone()).or_else(|| tree.text(node).map(|slot| slot.text.to_string()))
                },
                native_props: tree.native(node).filter(|_| !sensitive).and_then(|view| view.props.as_ref()?.inspect.clone()),
                geometry: window.geometry(node),
                slot_origin: tree.slot_origin(node),
                scroll_offset: tree.scroll(node).map(|slot| slot.offset),
                shown: tree.is_shown(node),
                interactive: tree.is_interactive(node),
            }
        })
        .collect();
    let editor = EditorSession::active(tree).map(|session| {
        let editor = session.editor();
        let secure = tree.is_semantically_sensitive(session.id().node);
        EditorSnapshot {
            session: session.id(),
            document_rev: editor.document_rev(),
            secure,
            value: (!secure).then(|| editor.reportable_value().map(str::to_owned)).flatten(),
            selection: (!secure).then(|| editor.selection()),
            marked: (!secure).then(|| editor.composition().map(|composition| composition.marked())).flatten(),
        }
    });
    TreeSnapshot {
        viewport: window.options().viewport.clone(),
        target: TargetRef::for_window(tree.id()),
        focus: tree.focus().map(|node| tree.guard(node)),
        modal: tree.front_modal().map(|node| tree.guard(node)),
        picking,
        nodes,
        editor,
    }
}
