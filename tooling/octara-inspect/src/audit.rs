//! Rules over the settled window, evaluated in retained tree order.

use octara::{
    runtime::{ReactiveWorld, WindowRuntime},
    tree::{NodeFlags, NodeKind, Tree, tables::SemanticsSlot},
};
use octara_core::model::{
    diagnostics::{Severity, codes},
    identity::NodeId,
    semantic::SemanticRole,
    semantics::TextClip,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

pub use octara_core::model::audit::{AuditFinding, AuditNode, AuditProvenance};

/// Inspect a deterministic preorder slice of settled nodes and append findings.
/// A rule registered in build context receives only the nodes selecting that rule.
pub struct AuditRuleKey;
impl octara_core::runtime::EnvKey for AuditRuleKey {
    type Value = Arc<dyn AuditRule>;
}

pub trait AuditRule: Send + Sync {
    fn check(&self, nodes: &[AuditNode<'_>], findings: &mut Vec<AuditFinding>);
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ClippedText;

impl AuditRule for ClippedText {
    fn check(&self, nodes: &[AuditNode<'_>], findings: &mut Vec<AuditFinding>) {
        let code = &codes::CLIPPED_TEXT;
        for node in nodes.iter().filter(|node| node.shown) {
            let message = match node.text_clip {
                Some(TextClip::Ellipsis) => "Text is truncated with an ellipsis.".into(),
                Some(TextClip::LineClamp(lines)) => format!("Text is truncated at its {lines}-line limit."),
                None => continue,
            };
            findings.push(node.finding(code.id, code.severity, message));
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MissingSemantics;

impl AuditRule for MissingSemantics {
    fn check(&self, nodes: &[AuditNode<'_>], findings: &mut Vec<AuditFinding>) {
        let code = &codes::MISSING_SEMANTICS;
        findings.extend(
            nodes
                .iter()
                .filter(|node| node.authored_interactive && exposes_semantics(node) && node.accessible_name.is_none())
                .map(|node| node.finding(code.id, code.severity, code.summary)),
        );
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DeadFocusTarget;

impl AuditRule for DeadFocusTarget {
    fn check(&self, nodes: &[AuditNode<'_>], findings: &mut Vec<AuditFinding>) {
        let code = &codes::DEAD_FOCUS_TARGET;
        for node in nodes.iter().filter(|node| node.authored_focusable || node.focused) {
            let message = if !node.shown || node.decorative {
                "The focus target is hidden."
            } else if node.inert {
                "The focus target is inert."
            } else if !node.in_modal_scope {
                "The focus target is outside the active modal."
            } else if node.geometry.is_some_and(|geometry| geometry.rect.is_empty()) {
                "The focus target has empty bounds."
            } else {
                continue;
            };
            let severity = if node.focused { Severity::Error } else { code.severity };
            findings.push(node.finding(code.id, severity, message));
        }
    }
}

pub(crate) fn run(window: &WindowRuntime, world: &ReactiveWorld, rules: &[Arc<dyn AuditRule>]) -> Vec<AuditFinding> {
    let tree = window.tree();
    let modal = tree.front_modal();
    let mut tree_flags = NodeFlags::empty();
    for (id, core) in tree.nodes() {
        tree_flags |= core.flags;
        if !tree_flags.contains(NodeFlags::SENSITIVE) && tree.editor(id).is_some_and(|editor| editor.is_secure()) {
            tree_flags.insert(NodeFlags::SENSITIVE);
        }
    }
    let is_sensitive = |node| tree_flags.contains(NodeFlags::SENSITIVE) && tree.is_semantically_sensitive(node);
    let focus = tree.focus();
    let clips: BTreeMap<_, _> = window.clipped_text().into_iter().collect();
    let mut nodes = Vec::new();
    let mut scoped_rules: Vec<(Arc<dyn AuditRule>, Vec<AuditNode<'_>>)> = Vec::new();
    let mut rule_indices = HashMap::new();

    for id in tree.subtree(tree.root()).filter(|&id| tree.is_live(id)) {
        let core = tree.node(id).expect("live node");
        let semantics = tree.semantics(id);
        let activation = tree.has_activation_handler(id);
        let role = role(core.kind, semantics, activation);
        let sensitive = is_sensitive(id);
        let focusable = core.flags.contains(NodeFlags::FOCUSABLE);
        let authored_interactive = !sensitive && (focusable || activation || role.is_some_and(interactive_role));
        let authored_focusable = focusable || tree.is_layer_focus_container(id);
        let focused = focus == Some(id);
        let text_clip = clips.get(&id).copied();
        let scoped_rule = window.node_env::<AuditRuleKey>(world, id);
        // Built-in rules only read nodes that can report clipping, a missing name, or a focus problem.
        if rules.is_empty() && scoped_rule.is_none() && text_clip.is_none() && !(authored_interactive || authored_focusable || focused) {
            continue;
        }
        let parent = tree.physical_parent(id);
        let provenance = tree.provenance(id);
        let source = provenance.or_else(|| parent.and_then(|parent| tree.provenance(parent)));
        let mut node = AuditNode {
            node: tree.guard(id),
            parent: parent.map(|parent| tree.guard(parent)),
            test_id: provenance.filter(|_| !sensitive).and_then(|provenance| provenance.test_id.as_deref()),
            provenance: source.map(|provenance| provenance.origin),
            role,
            accessible_name: None,
            text: tree.text(id).filter(|_| !sensitive).map(|text| text.text.as_ref()),
            geometry: window.geometry(id),
            text_clip,
            shown: tree.is_shown(id),
            decorative: tree_flags.contains(NodeFlags::DECORATIVE) && decorative(tree, id),
            inert: tree_flags.contains(NodeFlags::INERT) && tree.is_inert(id),
            in_modal_scope: modal.is_none_or(|modal| tree.is_in_modal_scope(id, modal)),
            authored_interactive,
            authored_focusable,
            focused,
        };
        if exposes_semantics(&node) && !sensitive {
            node.accessible_name = accessible_name(tree, id, role, modal, is_sensitive);
        }
        if let Some((scope, rule)) = scoped_rule {
            let index = *rule_indices.entry(scope).or_insert_with(|| {
                let index = scoped_rules.len();
                scoped_rules.push((rule, Vec::new()));
                index
            });
            scoped_rules[index].1.push(node);
        }
        nodes.push(node);
    }

    let mut findings = Vec::new();
    for rule in [&ClippedText as &dyn AuditRule, &MissingSemantics, &DeadFocusTarget] {
        rule.check(&nodes, &mut findings);
    }
    for rule in rules {
        rule.check(&nodes, &mut findings);
    }
    for (rule, nodes) in scoped_rules {
        rule.check(&nodes, &mut findings);
    }
    findings
}

fn exposes_semantics(node: &AuditNode<'_>) -> bool {
    node.shown && !node.decorative && !node.inert && node.in_modal_scope
}

fn decorative(tree: &Tree, node: NodeId) -> bool {
    std::iter::successors(Some(node), |&node| tree.physical_parent(node))
        .chain(std::iter::successors(tree.logical_parent(node), |&node| tree.logical_parent(node)))
        .any(|node| tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::DECORATIVE)))
}

fn role(kind: NodeKind, semantics: Option<&SemanticsSlot>, activation: bool) -> Option<SemanticRole> {
    semantics.and_then(|semantics| semantics.role).or_else(|| match kind {
        NodeKind::Root => Some(SemanticRole::Window),
        NodeKind::Text => Some(SemanticRole::Text),
        NodeKind::Link => Some(SemanticRole::Link),
        NodeKind::TextInput => Some(SemanticRole::Input),
        NodeKind::Image | NodeKind::Icon | NodeKind::Media | NodeKind::Native => Some(SemanticRole::Media),
        _ if activation => Some(SemanticRole::Button),
        _ => None,
    })
}

fn interactive_role(role: SemanticRole) -> bool {
    matches!(
        role,
        SemanticRole::Button
            | SemanticRole::Toggle
            | SemanticRole::Input
            | SemanticRole::Select
            | SemanticRole::Tree
            | SemanticRole::Tab
            | SemanticRole::Link
            | SemanticRole::Splitter
    )
}

fn accessible_name(
    tree: &Tree,
    id: NodeId,
    node_role: Option<SemanticRole>,
    modal: Option<NodeId>,
    is_sensitive: impl Fn(NodeId) -> bool,
) -> Option<&str> {
    let read_inline_link = || {
        let link = tree.link(id)?;
        let parent = tree.physical_parent(id)?;
        if is_sensitive(parent) {
            return None;
        }
        tree.text(parent)?.text.get(link.range.clone()).filter(|label| !label.trim().is_empty())
    };
    if let Some(name) = own_name(tree, id).or_else(read_inline_link) {
        return Some(name);
    }
    if let Some(name) = tree.semantics(id).and_then(|slot| slot.relations.labelled_by.as_deref()) {
        // A named relationship replaces the implicit caption in the native projection.
        let [target] = tree.named_nodes(name) else { return None };
        if *target != id && !is_sensitive(*target) && exposes_node(tree, *target, modal) {
            return own_name(tree, *target);
        }
        return None;
    }
    match node_role? {
        SemanticRole::Button | SemanticRole::Toggle | SemanticRole::Link | SemanticRole::Item | SemanticRole::Tab => {}
        _ => return None,
    }
    let mut remaining = tree.children(id).iter().rev().copied().collect::<Vec<_>>();
    while let Some(child) = remaining.pop() {
        if is_sensitive(child) || !tree.is_locally_accessible(child) || modal.is_some_and(|modal| !tree.is_in_modal_scope(child, modal)) {
            continue;
        }
        let core = tree.node(child).expect("locally accessible node");
        match role(core.kind, tree.semantics(child), tree.has_activation_handler(child)) {
            Some(SemanticRole::Text | SemanticRole::Media) => {
                if let Some(name) = own_name(tree, child) {
                    return Some(name);
                }
            }
            Some(SemanticRole::Container) | None => remaining.extend(tree.children(child).iter().rev().copied()),
            _ => {}
        }
    }
    None
}

fn own_name(tree: &Tree, id: NodeId) -> Option<&str> {
    let label = tree.semantics(id).and_then(|slot| slot.label.as_deref());
    let text = || tree.text(id).map(|text| text.text.as_ref()).filter(|text| !text.trim().is_empty());
    label.filter(|label| !label.trim().is_empty()).or_else(text)
}

fn exposes_node(tree: &Tree, node: NodeId, modal: Option<NodeId>) -> bool {
    tree.is_accessible_without_modal(node) && !decorative(tree, node) && modal.is_none_or(|modal| tree.is_in_modal_scope(node, modal))
}
