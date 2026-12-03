//! Accessibility, focus, and semantic properties.

use super::super::{
    bind,
    prop::{IntoProp, Prop},
};
use super::{El, RareProps, ReadSemantics};
use octara_core::model::{
    input::CursorStyle,
    semantics::{Checked, Live, NumericRange, Orientation, Role, SortDirection},
};
use octara_core::runtime::ReadCx;
use octara_core::tree::{NodeFlags, focus::FocusGroup, tables::SemanticsSlot};
use std::sync::Arc;

impl RareProps {
    #[inline(never)]
    fn static_semantics(&mut self) -> &mut SemanticsSlot {
        &mut self.semantics.get_or_insert_with(Box::default).authored
    }

    #[inline(never)]
    fn push_semantic_binding(&mut self, read: ReadSemantics) {
        self.semantics.get_or_insert_with(Box::default).dynamic.push(read);
    }
}

macro_rules! string_properties {
    ($($name:ident),* $(,)?) => {$ (
        pub fn $name(self, value: impl IntoProp<Arc<str>>) -> Self {
            self.semantic_prop(value.into_prop(), |slot, value| slot.$name = Some(value))
        }
    )*};
}

macro_rules! bool_properties {
    ($($name:ident),* $(,)?) => {$ (
        pub fn $name(self, value: impl IntoProp<bool>) -> Self {
            self.semantic_prop(value.into_prop(), |slot, value| slot.$name = Some(value))
        }
    )*};
}

impl<C> El<C> {
    pub fn role(self, role: Role) -> Self {
        self.semantic_prop(Prop::Static(role), |slot, role| slot.role = Some(role))
    }

    string_properties!(label, description, tooltip, a11y_value);
    bool_properties!(selected, required, invalid, expanded);

    pub fn expanded_state(self, expanded: impl IntoProp<Option<bool>>) -> Self {
        self.semantic_prop(expanded.into_prop(), |slot, expanded| slot.expanded = expanded)
    }

    pub fn multi_selectable(self, value: impl IntoProp<bool>) -> Self {
        self.semantic_prop(value.into_prop(), |slot, value| slot.multiselectable = Some(value))
    }

    pub fn checked(self, checked: impl IntoProp<Checked>) -> Self {
        self.semantic_prop(checked.into_prop(), |slot, checked| slot.checked = Some(checked))
    }

    /// Adds a validation condition to those already authored on the control.
    pub fn invalid_when(self, condition: impl FnMut(&mut ReadCx<'_>) -> bool + 'static) -> Self {
        self.semantic_prop(condition.into_prop(), |slot, invalid| {
            slot.invalid = Some(slot.invalid.unwrap_or(false) || invalid);
        })
    }

    pub fn described_by(self, id: impl IntoProp<Option<String>>) -> Self {
        self.semantic_prop(id.into_prop(), |slot, id| slot.relations.described_by = id.map(Into::into))
    }

    /// Supplies a description when no description has been authored.
    pub fn described_by_fallback(self, id: impl FnMut(&mut ReadCx<'_>) -> Option<String> + 'static) -> Self {
        self.semantic_prop(bind(id), |slot, id| {
            if slot.relations.described_by.is_none() {
                slot.relations.described_by = id.map(Into::into);
            }
        })
    }

    pub fn labelled_by(self, id: impl IntoProp<Option<String>>) -> Self {
        self.semantic_prop(id.into_prop(), |slot, id| slot.relations.labelled_by = id.map(Into::into))
    }

    pub fn controls(self, id: impl IntoProp<Option<String>>) -> Self {
        self.semantic_prop(id.into_prop(), |slot, id| slot.relations.controls = id.map(Into::into))
    }

    pub fn active_descendant(self, id: impl IntoProp<Option<String>>) -> Self {
        self.semantic_prop(id.into_prop(), |slot, id| slot.relations.active_descendant = id.map(Into::into))
    }

    pub fn numeric_range(self, range: impl IntoProp<NumericRange>) -> Self {
        self.semantic_prop(range.into_prop(), |slot, range| slot.numeric_range = Some(range))
    }

    pub fn orientation(self, orientation: Orientation) -> Self {
        self.semantic_prop(Prop::Static(orientation), |slot, orientation| slot.orientation = Some(orientation))
    }

    pub fn sort_direction(self, direction: impl IntoProp<Option<SortDirection>>) -> Self {
        self.semantic_prop(direction.into_prop(), |slot, direction| slot.sort_direction = direction)
    }

    pub fn cursor(self, cursor: CursorStyle) -> Self {
        self.semantic_prop(Prop::Static(cursor), |slot, cursor| slot.cursor = Some(cursor))
    }

    pub fn live(self, live: Live) -> Self {
        self.semantic_prop(Prop::Static(live), |slot, live| slot.live = Some(live))
    }

    pub fn level(self, level: impl IntoProp<u8>) -> Self {
        self.semantic_prop(level.into_prop(), |slot, level| slot.level = Some(level))
    }

    pub fn tab_index(self, index: i32) -> Self {
        self.semantic_prop(Prop::Static(index), |slot, index| slot.tab_index = index)
    }

    pub fn focus_group(self, group: FocusGroup) -> Self {
        self.semantic_prop(Prop::Static(group), |slot, group| slot.focus_group = Some(group))
    }

    /// Prefers this element as the Tab entry when it belongs to a focus group.
    pub fn focus_preferred(self, value: impl IntoProp<bool>) -> Self {
        self.semantic_prop(value.into_prop(), |slot, preferred| slot.focus_preferred = preferred)
    }

    pub fn focusable(self) -> Self {
        self.flags(NodeFlags::FOCUSABLE)
    }

    pub fn autofocus(self) -> Self {
        self.flags(NodeFlags::AUTOFOCUS)
    }

    pub fn a11y_hidden(self) -> Self {
        self.flags(NodeFlags::HIDDEN)
    }

    /// Excludes this subtree from interaction and focus.
    pub fn inert(self) -> Self {
        self.flags(NodeFlags::INERT)
    }

    fn semantic_prop<T: 'static>(mut self, value: Prop<T>, apply: fn(&mut SemanticsSlot, T)) -> Self {
        set_semantic_prop(self.props.rare_mut(), value, apply);
        self
    }
}

#[inline(never)]
fn set_semantic_prop<T: 'static>(props: &mut RareProps, prop: Prop<T>, apply: fn(&mut SemanticsSlot, T)) {
    match prop {
        Prop::Static(value) => apply(props.static_semantics(), value),
        Prop::Dyn(mut read) => props.push_semantic_binding(Box::new(move |r, slot| apply(slot, read(r)))),
    }
}
