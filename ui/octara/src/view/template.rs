//! Constant node descriptions emitted by the UI macro.

use super::{Component, Kind, View, region::mount_template_children};
use octara_core::model::{
    semantics::Role,
    style::{CompiledStyle, StyleProp},
};
use octara_core::runtime::MountCx;
use octara_core::tree::{
    NodeChange, NodeContent, NodeFlags, NodeRef, NodeSpec,
    tables::{AuthoredStyle, SemanticsSlot},
};
use std::{
    panic::Location,
    sync::{Arc, LazyLock, OnceLock},
};

#[doc(hidden)]
pub struct TemplateBlueprint {
    pub origin: &'static Location<'static>,
    pub text: Option<TemplateText>,
    pub compiled: Option<&'static CompiledStyle>,
    pub base: &'static [StyleProp],
    pub id: Option<TemplateText>,
    pub test_id: Option<TemplateText>,
    pub role: Option<Role>,
    pub label: Option<TemplateText>,
    pub children: &'static [TemplateChild],
}

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TemplateText {
    pub value: &'static str,
    pub retained: &'static OnceLock<Arc<str>>,
}

impl TemplateText {
    fn retain(self) -> Arc<str> {
        self.retained.get_or_init(|| self.value.into()).clone()
    }
}

#[doc(hidden)]
pub enum TemplateChild {
    Node(&'static TemplateBlueprint),
    Patch(usize),
}

pub(super) struct Patches {
    pub(super) caller: Option<&'static Location<'static>>,
    pub(super) slots: Box<[View]>,
}

impl TemplateBlueprint {
    #[doc(hidden)]
    pub fn view(&'static self, caller: &'static Location<'static>, patches: Box<[View]>) -> View {
        let caller = (caller != self.origin).then_some(caller);
        let kind = if patches.is_empty() {
            Kind::Template(self, caller)
        } else {
            Kind::PatchedTemplate(self, Box::new(Patches { caller, slots: patches }))
        };
        View { kind }
    }

    pub(super) fn mount(
        &self,
        cx: &mut MountCx<'_>,
        component: Option<Component>,
        caller: Option<&'static Location<'static>>,
        patches: &mut [View],
    ) -> NodeRef {
        static EMPTY: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));
        let content = if self.text.is_some() { NodeContent::Text(EMPTY.clone()) } else { NodeContent::Box };
        let node = cx.create(NodeSpec { content, origin: caller.unwrap_or(self.origin), component, row_key: None }).into();
        if let Some(text) = self.text {
            cx.change(node, NodeChange::Text(text.retain()));
        }
        if self.compiled.is_some() || !self.base.is_empty() {
            cx.change(
                node,
                NodeChange::Style(Box::new(AuthoredStyle {
                    compiled: self.compiled,
                    base: self.base.iter().cloned().collect(),
                    ..Default::default()
                })),
            );
        }
        if let Some(id) = self.id {
            cx.change(node, NodeChange::Id(Some(id.retain())));
        }
        if let Some(id) = self.test_id {
            cx.change(node, NodeChange::TestId(Some(id.retain())));
        }
        if self.text.is_none() && self.children.is_empty() && self.role == Some(Role::CheckBox) {
            cx.change(node, NodeChange::Flags(NodeFlags::NATIVE_CHECKBOX));
        }
        if self.role.is_some() || self.label.is_some() {
            cx.change(
                node,
                NodeChange::Semantics(Box::new(SemanticsSlot {
                    role: self.role,
                    label: self.label.map(TemplateText::retain),
                    ..Default::default()
                })),
            );
        }
        mount_template_children(cx, node, self.children, component, caller, patches);
        node
    }
}
