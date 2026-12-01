//! Window-managed dismissal, focus, and placement for caller-authored surfaces.

use octara::prelude::*;

/// Controls how a layer takes, confines, and restores keyboard focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusScope(FocusTrapFeatures);

impl FocusScope {
    pub const INITIAL_AND_RESTORE: Self = Self::new(FocusTrapFeatures::INITIAL_FOCUS.union(FocusTrapFeatures::RESTORE_FOCUS));

    pub const fn new(features: FocusTrapFeatures) -> Self {
        Self(features)
    }
}

/// Registers a surface with the window's layer stack for dismissal and focus arbitration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DismissableLayer(LayerPolicy);

impl DismissableLayer {
    /// Makes other content inert and traps focus until the layer closes.
    pub const fn modal() -> Self {
        Self(LayerPolicy::modal())
    }

    /// Dismisses when focus or an outside press leaves the layer's logical scope.
    pub const fn non_modal() -> Self {
        Self(LayerPolicy::non_modal())
    }

    pub const fn focus_scope(mut self, scope: FocusScope) -> Self {
        self.0.focus_trap = scope.0;
        self
    }

    pub const fn dismiss_on_escape(mut self, dismiss: bool) -> Self {
        self.0.dismiss_on_escape = dismiss;
        self
    }

    pub const fn dismiss_on_outside_press(mut self, dismiss: bool) -> Self {
        self.0.dismiss_on_outside_press = dismiss;
        self
    }

    pub const fn dismiss_on_focus_leave(mut self, dismiss: bool) -> Self {
        self.0.dismiss_on_focus_leave = dismiss;
        self
    }

    pub const fn in_group(mut self, group: LayerGroupId) -> Self {
        self.0.group = Some(group);
        self
    }

    /// Includes the element and its logical descendants in the layer's group, if configured.
    pub fn group_member<C>(self, element: El<C>) -> El<C> {
        match self.0.group {
            Some(group) => element.layer_group(group),
            None => element,
        }
    }

    /// Binds a dismissal action to the caller's surface. The window routes dismissal to the top eligible layer.
    pub fn bind<C>(self, element: El<C>, dismiss: impl Fn(&mut WriteCx<'_>) + 'static) -> El<C> {
        element.layer(self.0, dismiss)
    }
}

/// Configures a portaled surface to follow its owner or a tracked anchor in the window.
/// Placement flips or fits within the usable viewport according to the supplied [`Placement`].
#[derive(Clone, Copy)]
pub struct AnchorPosition<T = Option<AnchorTarget>> {
    placement: Placement,
    target: Option<T>,
}

impl AnchorPosition {
    /// Places the surface relative to its owner.
    pub const fn new(placement: Placement) -> Self {
        Self { placement, target: None }
    }
}

impl<T: IntoProp<Option<AnchorTarget>>> AnchorPosition<T> {
    /// Uses another anchor when the target is present and the owner otherwise.
    pub fn with_target<A: IntoProp<Option<AnchorTarget>>>(self, target: A) -> AnchorPosition<A> {
        AnchorPosition { placement: self.placement, target: Some(target) }
    }

    pub fn attach<C>(
        self,
        owner: El<C>,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> El<C> {
        match self.target {
            Some(target) => owner.overlay_target(self.placement, target, open, content),
            None => owner.overlay_part(self.placement, open, content),
        }
    }
}

pub(crate) fn close_scope(
    close: impl Fn(&mut WriteCx<'_>) + Copy + 'static,
    mut content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
) -> impl FnMut(&mut BuildCx<'_>) -> El + 'static {
    move |build| {
        build.provide_close(close);
        content(build)
    }
}
