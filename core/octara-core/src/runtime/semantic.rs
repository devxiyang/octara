//! Pull-only semantics of a mounted window.

use crate::model::identity::{NodeId, TargetGuard, WindowId};
use crate::model::semantic::{
    REDACTED, SEMANTIC_PROTOCOL, SemanticActionHint, SemanticNode, SemanticRole, SemanticSnapshot, SemanticValue,
};
use crate::model::style::State;
use crate::runtime::{AppRuntime, ReadCx, ScopeId, WindowRuntime, WriteCx};
use crate::tree::{NodeKind, Tree, tables::HandlerKind};
use std::{cell::RefCell, fmt, sync::Arc};

type ReadData = dyn Fn(&mut ReadCx<'_>) -> SemanticValue;
type ReadLabel = dyn FnMut(&mut ReadCx<'_>) -> Arc<str>;
type Invoke = dyn Fn(&mut WriteCx<'_>, Option<&SemanticValue>) -> bool;

#[doc(hidden)]
pub enum SemanticLabel {
    Static(Arc<str>),
    Dynamic(RefCell<Box<ReadLabel>>),
}

impl SemanticLabel {
    pub fn dynamic(read: Box<ReadLabel>) -> Self {
        Self::Dynamic(RefCell::new(read))
    }

    fn read(&self, cx: &mut ReadCx<'_>) -> Arc<str> {
        match self {
            Self::Static(label) => label.clone(),
            Self::Dynamic(read) => (read.borrow_mut())(cx),
        }
    }
}

impl fmt::Debug for SemanticLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("SemanticLabel").finish_non_exhaustive()
    }
}

#[doc(hidden)]
#[derive(Debug, Default)]
pub struct AgentSemantics {
    pub key: Option<Arc<str>>,
    pub label: Option<SemanticLabel>,
    pub data: Option<SemanticData>,
    pub actions: Vec<NamedSemanticAction>,
}

#[doc(hidden)]
pub struct SemanticData(Box<ReadData>);

impl SemanticData {
    pub fn new(read: impl Fn(&mut ReadCx<'_>) -> SemanticValue + 'static) -> Self {
        Self(Box::new(read))
    }
}

impl fmt::Debug for SemanticData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("SemanticData").finish_non_exhaustive()
    }
}

#[doc(hidden)]
pub struct NamedSemanticAction {
    pub name: String,
    pub hint: String,
    pub(crate) invoke: Box<Invoke>,
    pub(crate) scope: Option<ScopeId>,
}

impl NamedSemanticAction {
    pub fn new(name: String, hint: String, invoke: impl Fn(&mut WriteCx<'_>, Option<&SemanticValue>) -> bool + 'static) -> Self {
        Self { name, hint, invoke: Box::new(invoke), scope: None }
    }

    pub fn in_scope(&mut self, scope: ScopeId) {
        self.scope = Some(scope);
    }
}

impl fmt::Debug for NamedSemanticAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("NamedSemanticAction").field("name", &self.name).finish_non_exhaustive()
    }
}

impl AppRuntime {
    /// Observe the current retained UI. Semantic data is evaluated only by this pull.
    pub fn semantic_snapshot(&mut self, id: WindowId) -> Option<SemanticSnapshot> {
        let window = self.windows.get(&id)?;
        let snapshot = project(window, &mut self.world.read());
        Some(snapshot)
    }
}

fn project(window: &WindowRuntime, read: &mut ReadCx<'_>) -> SemanticSnapshot {
    let tree = window.tree();
    let modal = tree.front_modal();
    let target = TargetGuard::for_window(tree.id());
    let mut nodes = Vec::new();
    let mut pending = vec![(tree.root(), None)];
    while let Some((node, parent)) = pending.pop() {
        if !tree.is_locally_accessible(node) || tree.is_semantically_decorative(node) {
            continue;
        }
        let mut next_parent = parent;
        if (node == tree.root() || modal.is_none_or(|modal| tree.is_in_modal_scope(node, modal)))
            && let Some(projected) = project_node(window, node, parent, read, modal)
        {
            let sensitive = projected.sensitive;
            next_parent = Some(projected.target);
            nodes.push(projected);
            if sensitive {
                continue;
            }
        }
        pending.extend(tree.children(node).iter().rev().map(|&child| (child, next_parent)));
    }
    SemanticSnapshot { protocol: SEMANTIC_PROTOCOL.into(), target, revision: window.observation_revision(), nodes }
}

fn project_node(
    window: &WindowRuntime,
    node: NodeId,
    parent: Option<TargetGuard>,
    read: &mut ReadCx<'_>,
    modal: Option<NodeId>,
) -> Option<SemanticNode> {
    let tree = window.tree();
    let core = tree.node(node)?;
    let slot = tree.semantics(node);
    let agent = window.agent_semantics.get(&node);
    let editor = tree.editor(node);
    let role = slot.and_then(|slot| slot.role).unwrap_or_else(|| match core.kind {
        NodeKind::Root => SemanticRole::Window,
        NodeKind::Text => SemanticRole::Text,
        NodeKind::TextInput => SemanticRole::Input,
        NodeKind::Link => SemanticRole::Link,
        NodeKind::Image | NodeKind::Media => SemanticRole::Media,
        _ if activation_handler(tree, node).is_some() => SemanticRole::Button,
        _ if tree.scroll(node).is_some() => SemanticRole::Region,
        _ => SemanticRole::Container,
    });
    let target = tree.guard(node);
    if tree.is_semantically_sensitive(node) {
        // Keep a placeholder only for the sensitive root. Portal descendants
        // may be physically outside it but still inherit its privacy.
        if !tree.is_semantically_sensitive_root(node) {
            return None;
        }
        return Some(SemanticNode {
            target,
            parent,
            role,
            key: None,
            label: None,
            text: Some(REDACTED.into()),
            data: None,
            actions: Vec::new(),
            sensitive: true,
        });
    }
    let key = agent.and_then(|slot| slot.key.as_deref()).map(str::to_owned);
    let label = agent
        .and_then(|slot| slot.label.as_ref())
        .map(|label| label.read(read).to_string())
        .or_else(|| slot.and_then(|slot| slot.label.as_deref()).map(str::to_owned))
        .or_else(|| {
            let reference = slot?.relations.labelled_by.as_deref()?;
            referenced_label(tree, modal, reference).map(str::to_owned)
        });
    let text = editor
        .and_then(|editor| editor.reportable_value())
        .or_else(|| tree.text(node).map(|slot| slot.text.as_ref()))
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    let mut actions = Vec::new();
    let busy = tree.is_busy(node);
    if tree.interactive_in(node, modal) {
        let mut add = |name: &str| actions.push(SemanticActionHint { name: name.into(), hint: String::new() });
        if !busy && (activation_handler(tree, node).is_some() || tree.link(node).is_some()) {
            add("activate");
        }
        if editor.is_some() {
            add("set_text");
        }
        if tree.scroll(node).is_some() {
            add("scroll_to");
        }
        if let Some(slot) = agent {
            actions.extend(slot.actions.iter().map(|action| SemanticActionHint { name: action.name.clone(), hint: action.hint.clone() }));
        }
    }
    let state = core.state;
    let data = agent.and_then(|slot| slot.data.as_ref()).map(|data| (data.0)(read)).or_else(|| {
        let mut values = serde_json::Map::new();
        if let Some(slot) = slot {
            if let Some(checked) = slot.checked {
                values.insert("checked".into(), serde_json::to_value(checked).expect("a plain enum"));
            }
            if let Some(expanded) = slot.expanded {
                values.insert("expanded".into(), expanded.into());
            }
            if let Some(selected) = slot.selected {
                values.insert("selected".into(), selected.into());
            }
            if let Some(value) = &slot.value {
                values.insert("value".into(), value.as_ref().into());
            }
        }
        if state.contains(State::DISABLED) {
            values.insert("disabled".into(), true.into());
        }
        if busy {
            values.insert("busy".into(), true.into());
        }
        if tree.focus() == Some(node) {
            values.insert("focused".into(), true.into());
        }
        (!values.is_empty()).then_some(SemanticValue::Object(values))
    });
    if role == SemanticRole::Container && key.is_none() && label.is_none() && text.is_none() && data.is_none() && actions.is_empty() {
        return None;
    }
    Some(SemanticNode { target, parent, role, key, label, text, data, actions, sensitive: false })
}

fn referenced_label<'a>(tree: &'a Tree, modal: Option<NodeId>, name: &str) -> Option<&'a str> {
    let [reference] = tree.named_nodes(name) else { return None };
    tree.subtree(*reference)
        .filter(|&node| {
            tree.is_accessible_without_modal(node)
                && modal.is_none_or(|modal| tree.is_in_modal_scope(node, modal))
                && !tree.is_semantically_decorative(node)
                && !tree.is_semantically_sensitive(node)
        })
        .find_map(|node| {
            tree.semantics(node).and_then(|slot| slot.label.as_deref()).or_else(|| tree.text(node).map(|slot| slot.text.as_ref()))
        })
}

pub(crate) fn activation_handler(tree: &Tree, node: NodeId) -> Option<(HandlerKind, crate::tree::tables::HandlerId)> {
    [HandlerKind::Press, HandlerKind::Toggle].into_iter().find_map(|kind| tree.handler(node, kind).map(|id| (kind, id)))
}
