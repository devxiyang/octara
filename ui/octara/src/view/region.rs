//! Scoped sibling ordering for static and structural children.

use super::{Component, Kind, NodeHandle, TemplateChild, View, el::build_el};
use octara_core::runtime::{MountCx, ScopeId, ScopedState};
use octara_core::tree::{NodeRef, Retirement, reconcile::stationary_indices};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

pub(super) fn mount_children(
    cx: &mut MountCx<'_>,
    parent: NodeRef,
    index: usize,
    children: SmallVec<[View; 4]>,
    component: Option<Component>,
) {
    if children.iter().any(View::has_region) {
        let target = Target::new(cx, parent, index, component);
        for view in children {
            target.mount(cx, view);
        }
    } else {
        let mut index = index;
        for view in children {
            mount_static(cx, parent, &mut index, view, component);
        }
    }
}

pub(super) fn mount_template_children(
    cx: &mut MountCx<'_>,
    parent: NodeRef,
    children: &[TemplateChild],
    component: Option<Component>,
    caller: Option<&'static std::panic::Location<'static>>,
    patches: &mut [View],
) {
    let target = children
        .iter()
        .any(|child| matches!(child, TemplateChild::Patch(slot) if patches[*slot].has_region()))
        .then(|| Target::new(cx, parent, 0, component));
    let mut index = 0;
    for child in children {
        match *child {
            TemplateChild::Node(blueprint) => {
                let node = blueprint.mount(cx, component, caller, patches);
                if let Some(target) = target {
                    target.mount_node(cx, node);
                } else {
                    cx.place(parent, index, node);
                    index += 1;
                }
            }
            TemplateChild::Patch(slot) => {
                let view = std::mem::replace(&mut patches[slot], View::empty());
                if let Some(target) = target {
                    target.mount(cx, view);
                } else {
                    mount_static(cx, parent, &mut index, view, component);
                }
            }
        }
    }
}

fn mount_static(cx: &mut MountCx<'_>, parent: NodeRef, index: &mut usize, view: View, component: Option<Component>) {
    match view.kind {
        Kind::Element(element) => {
            let node = build_el(cx, element, component, None, None);
            cx.place(parent, *index, node);
            *index += 1;
        }
        Kind::Template(blueprint, caller) => {
            let node = blueprint.mount(cx, component, caller, &mut []);
            cx.place(parent, *index, node);
            *index += 1;
        }
        Kind::PatchedTemplate(blueprint, mut patches) => {
            let node = blueprint.mount(cx, component, patches.caller, &mut patches.slots);
            cx.place(parent, *index, node);
            *index += 1;
        }
        Kind::Fragment(views) => {
            for view in views {
                mount_static(cx, parent, index, view, component);
            }
        }
        Kind::Component(view) => {
            let (component, view) = *view;
            mount_static(cx, parent, index, view, Some(component));
        }
        Kind::Region(_) => unreachable!("dynamic regions require ordered slots"),
    }
}

#[derive(Clone, Copy)]
struct SlotList(ScopedState<Vec<Slot>>);

#[derive(Clone, Copy)]
enum Slot {
    Node(NodeHandle),
    Group(SlotList),
}

impl SlotList {
    fn new(cx: &mut MountCx<'_>) -> Self {
        Self(cx.alloc_scoped_state(Vec::new()))
    }

    fn flatten(self, cx: &MountCx<'_>, nodes: &mut Vec<NodeHandle>) {
        if let Some(slots) = cx.scoped_state(self.0) {
            for &slot in slots {
                match slot {
                    Slot::Node(node) => nodes.push(node),
                    Slot::Group(children) => children.flatten(cx, nodes),
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Siblings(ScopedState<SiblingOrder>);

struct SiblingOrder {
    parent: NodeHandle,
    owner: ScopeId,
    index: usize,
    root: SlotList,
    order: Vec<NodeHandle>,
    scheduled: bool,
}

impl Siblings {
    fn schedule(self, cx: &mut MountCx<'_>) {
        let siblings = cx.scoped_state_mut(self.0).expect("live sibling order");
        if std::mem::replace(&mut siblings.scheduled, true) {
            return;
        }
        let owner = siblings.owner;
        cx.before_commit_in(owner, move |cx| self.reconcile(cx));
    }

    fn reconcile(self, cx: &mut MountCx<'_>) {
        let siblings = cx.scoped_state(self.0).expect("live sibling order");
        let parent = cx.resolve_node(siblings.parent).expect("mounted sibling parent");
        let base = siblings.index;
        let mut next = Vec::new();
        siblings.root.flatten(cx, &mut next);
        next.retain(|&node| cx.resolve_node(node).is_some());
        let ranks: FxHashMap<_, _> = siblings.order.iter().enumerate().map(|(rank, &node)| (node, rank)).collect();
        let stationary = stationary_indices(next.iter().map(|node| ranks.get(node).copied()));
        // The tree detaches all placed children before inserting them in final rank order.
        for (index, (&node, stationary)) in next.iter().zip(stationary).enumerate() {
            if !stationary {
                let node = cx.resolve_node(node).expect("mounted sibling");
                cx.place(parent, base + index, node);
            }
        }
        let siblings = cx.scoped_state_mut(self.0).expect("live sibling order");
        siblings.scheduled = false;
        siblings.order = next;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Target {
    siblings: Siblings,
    slots: SlotList,
    pub(super) component: Option<Component>,
}

impl Target {
    fn new(cx: &mut MountCx<'_>, parent: NodeRef, index: usize, component: Option<Component>) -> Self {
        let parent = cx.retain_node(parent);
        let root = SlotList::new(cx);
        let siblings =
            Siblings(cx.alloc_scoped_state(SiblingOrder { parent, owner: cx.scope(), index, root, order: Vec::new(), scheduled: false }));
        Self { slots: root, siblings, component }
    }

    fn mount_node(self, cx: &mut MountCx<'_>, node: NodeRef) {
        let node = cx.retain_node(node);
        self.push(cx, Slot::Node(node));
        self.siblings.schedule(cx);
    }

    pub(super) fn parent_handle(self, cx: &MountCx<'_>) -> NodeHandle {
        cx.scoped_state(self.siblings.0).expect("live sibling order").parent
    }

    pub(super) fn mount(self, cx: &mut MountCx<'_>, view: View) {
        match view.kind {
            Kind::Element(element) => {
                let node = build_el(cx, element, self.component, None, None);
                self.mount_node(cx, node);
            }
            Kind::Template(blueprint, caller) => {
                let node = blueprint.mount(cx, self.component, caller, &mut []);
                self.mount_node(cx, node);
            }
            Kind::PatchedTemplate(blueprint, mut patches) => {
                let node = blueprint.mount(cx, self.component, patches.caller, &mut patches.slots);
                self.mount_node(cx, node);
            }
            Kind::Fragment(views) => {
                for view in views {
                    self.mount(cx, view);
                }
            }
            Kind::Region(mount) => {
                let group = Self { slots: SlotList::new(cx), ..self };
                self.push(cx, Slot::Group(group.slots));
                mount(cx, group);
            }
            Kind::Component(view) => {
                let (component, view) = *view;
                Self { component: Some(component), ..self }.mount(cx, view);
            }
        }
    }

    fn push(self, cx: &mut MountCx<'_>, slot: Slot) {
        cx.scoped_state_mut(self.slots.0).expect("live mount slots").push(slot);
    }

    pub(super) fn remove(self, cx: &mut MountCx<'_>, mode: Retirement) -> Vec<NodeRef> {
        let mut handles = Vec::new();
        self.slots.flatten(cx, &mut handles);
        cx.scoped_state_mut(self.slots.0).expect("live mount slots").clear();

        let mut exiting = Vec::new();
        for handle in handles {
            if let Some(node) = cx.resolve_node(handle) {
                cx.retire(node, mode);
                // A pending node is discarded by the transaction and cannot animate out.
                if mode == Retirement::VisibleExit && matches!(node, NodeRef::Existing { .. }) {
                    exiting.push(node);
                }
            }
        }
        self.siblings.schedule(cx);
        exiting
    }

    pub(super) fn set_nodes(self, cx: &mut MountCx<'_>, nodes: impl IntoIterator<Item = NodeHandle>) {
        self.replace_slots(cx, &mut nodes.into_iter().map(Slot::Node));
    }

    #[inline(never)]
    fn replace_slots(self, cx: &mut MountCx<'_>, slots: &mut dyn Iterator<Item = Slot>) {
        let current = cx.scoped_state_mut(self.slots.0).expect("live mount slots");
        current.clear();
        current.extend(slots);
        self.siblings.schedule(cx);
    }
}
