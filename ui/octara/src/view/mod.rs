//! Composable views that stream retained nodes into the current mount transaction.

mod behavior;
mod control;
mod el;
mod external;
pub use external::{ExternalExtentWindow, external_extent_window};
mod list;
mod navigation;
mod pace;
mod prop;
mod region;
mod style;
mod template;
#[doc(hidden)]
pub use octara_core::model::style::{FlexDirection as TemplateFlexDirection, StyleProp};
#[doc(hidden)]
pub use template::{TemplateBlueprint, TemplateChild, TemplateText};
#[cfg(test)]
mod tests;
mod text;
mod tooltip;
mod tuple;

pub use behavior::Behavior;
pub use control::{keyed, keyed_or_else, scope, scoped, show};
pub use el::{
    El, ElementContent, Input, TextInput, canvas, divider, hstack, icon, image, image_source, input, scroll_view, spacer, text, textarea,
    typed_native_view, video, vstack, zstack,
};
pub use list::{
    AnchorState, ExtentCache, ExtentPosition, MeasureHeight, MountBudget, PrefetchHint, VirtualOptions, VirtualRowText, each, virtual_each,
    virtual_each_with_copy,
};
pub use navigation::{RouteMount, route_stack};
pub use octara_core::model::semantics::NumericRange;
pub use octara_core::model::style::CompiledStyle;
pub use octara_core::runtime::window::CopiedText;
pub use octara_core::tree::{
    focus::FocusGroup,
    tables::{Component, HandlerKind},
};
pub use octara_macros::{Store, ui};
pub use pace::paced;
pub use prop::{IntoProp, Prop, bind};
pub use style::{
    FontSize, Length, LineHeight, Radius, Ring, Shadows, State, StyleCondition, StylePatch, Styled, calc, fraction, hairline,
    logical_pixels, spacing_steps,
};
pub use text::{IntoText, Rich, Span, rich};
pub use tooltip::WindowTooltipLayer;

use octara_core::runtime::{MountCx, ReadCx, window::NodeHandle};
use octara_core::tree::NodeRef;
use smallvec::smallvec;

use region::{Target, mount_children};

/// A single-use tree description or structural region.
#[must_use]
pub struct View {
    kind: Kind,
}

type MountRegion = Box<dyn FnOnce(&mut MountCx<'_>, Target)>;

enum Kind {
    Element(El),
    Template(&'static TemplateBlueprint, Option<&'static std::panic::Location<'static>>),
    PatchedTemplate(&'static TemplateBlueprint, Box<template::Patches>),
    Fragment(Vec<View>),
    Region(MountRegion),
    // Elements keep provenance in their rare props. Only structural views need a wrapper.
    Component(Box<(Component, View)>),
}

impl View {
    pub fn empty() -> Self {
        Self { kind: Kind::Fragment(Vec::new()) }
    }

    pub fn fragment(views: impl IntoIterator<Item = impl IntoView>) -> Self {
        Self::fragment_views(&mut views.into_iter().map(IntoView::into_view))
    }

    #[inline(never)]
    fn fragment_views(views: &mut dyn Iterator<Item = View>) -> Self {
        Self { kind: Kind::Fragment(views.collect()) }
    }

    /// Mounts this view into the current window transaction.
    pub fn mount(self, cx: &mut MountCx<'_>, parent: impl Into<NodeRef>, index: usize) {
        self.mount_to(cx, parent.into(), index);
    }

    #[inline(never)]
    fn mount_to(self, cx: &mut MountCx<'_>, parent: NodeRef, index: usize) {
        mount_children(cx, parent, index, smallvec![self], None);
    }

    pub(crate) fn element(element: El) -> Self {
        Self { kind: Kind::Element(element) }
    }

    fn region(mount: impl FnOnce(&mut MountCx<'_>, Target) + 'static) -> Self {
        Self::region_boxed(Box::new(mount))
    }

    #[inline(never)]
    fn region_boxed(mount: MountRegion) -> Self {
        Self { kind: Kind::Region(mount) }
    }

    fn has_region(&self) -> bool {
        match &self.kind {
            Kind::Region(_) => true,
            Kind::Fragment(views) => views.iter().any(Self::has_region),
            Kind::Element(_) | Kind::Template(..) | Kind::PatchedTemplate(..) => false,
            Kind::Component(view) => view.1.has_region(),
        }
    }
}

/// A value that can be authored directly as a child or converted into a view.
pub trait IntoView: Sized {
    fn into_view(self) -> View;

    #[doc(hidden)]
    #[inline(always)]
    fn append_to<C>(self, parent: &mut El<C>) {
        parent.push_child(self.into_view());
    }

    /// Attaches provenance at an ordinary Rust component boundary.
    #[doc(hidden)]
    fn with_component(self, _component: Component) -> Self {
        self
    }
}

impl IntoView for View {
    fn into_view(self) -> View {
        self
    }

    fn with_component(self, component: Component) -> Self {
        match self.kind {
            Kind::Element(element) => element.with_component(component).into_view(),
            Kind::Component(_) => self,
            _ => Self { kind: Kind::Component(Box::new((component, self))) },
        }
    }
}

impl IntoView for &str {
    #[track_caller]
    fn into_view(self) -> View {
        text(self).into_view()
    }
}

impl IntoView for String {
    #[track_caller]
    fn into_view(self) -> View {
        text(self).into_view()
    }
}

impl<T: Into<Rich> + 'static> IntoView for Prop<T> {
    #[track_caller]
    fn into_view(self) -> View {
        text(self).into_view()
    }
}

impl<T: Into<Rich>, F: FnMut(&mut ReadCx<'_>) -> T + 'static> IntoView for F {
    #[track_caller]
    fn into_view(self) -> View {
        text(self).into_view()
    }
}

impl<V: IntoView> IntoView for Option<V> {
    fn into_view(self) -> View {
        self.map_or_else(View::empty, IntoView::into_view)
    }

    #[inline]
    fn append_to<C>(self, parent: &mut El<C>) {
        if let Some(view) = self {
            view.append_to(parent);
        }
    }

    fn with_component(self, component: Component) -> Self {
        self.map(|view| view.with_component(component))
    }
}

impl<T: IntoView> IntoView for Vec<T> {
    fn into_view(self) -> View {
        View::fragment(self)
    }

    fn with_component(mut self, component: Component) -> Self {
        self = self.into_iter().map(|view| view.with_component(component)).collect();
        self
    }
}

impl IntoView for () {
    fn into_view(self) -> View {
        View::empty()
    }

    #[inline(always)]
    fn append_to<C>(self, _: &mut El<C>) {}
}
