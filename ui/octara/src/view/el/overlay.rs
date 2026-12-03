//! Layers, overlays, and portals owned by an element.

use super::super::{IntoView, behavior::Handler, control::Portal, prop::IntoProp};
use super::{El, RareProps};
use octara_core::model::geometry::Placement;
use octara_core::runtime::{BuildCx, ReadCx, WriteCx};
use octara_core::tree::{
    overlay::{LayerGroupId, LayerPolicy},
    tables::HandlerKind,
};

impl RareProps {
    prop_setters! {
        set_layer(LayerPolicy) => layer,
        set_layer_group(LayerGroupId) => layer_group,
    }

    #[inline(never)]
    fn push_portal(&mut self, portal: Portal) {
        self.portals.push(portal);
    }
}

impl<C> El<C> {
    pub fn layer(mut self, policy: LayerPolicy, dismiss: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.props.rare_mut().set_layer(policy);
        self.handler(Handler::Action(HandlerKind::Dismiss, Box::new(dismiss)))
    }

    /// Include this element and its owned content in a shared logical layer scope.
    pub fn layer_group(mut self, group: LayerGroupId) -> Self {
        self.props.rare_mut().set_layer_group(group);
        self
    }

    /// Opens content on the window's overlay layer, logically owned by this node.
    pub fn overlay<V: IntoView + 'static>(
        mut self,
        placement: Placement,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> V + 'static,
    ) -> Self {
        self.props.rare_mut().push_portal(Portal::new(Some(placement), open, content));
        self
    }

    /// Mounts a caller-authored element as the anchored overlay root.
    pub fn overlay_part(
        mut self,
        placement: Placement,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> Self {
        self.props.rare_mut().push_portal(Portal::part(Some(placement), None, open, content));
        self
    }

    /// Positions the overlay relative to the target in window coordinates.
    /// An absent target uses the owning node.
    pub fn overlay_target(
        mut self,
        placement: Placement,
        target: impl IntoProp<Option<octara_core::model::overlay::AnchorTarget>>,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> Self {
        self.props.rare_mut().push_portal(Portal::part(Some(placement), Some(target.into_prop()), open, content));
        self
    }

    /// Mounts the actual root element in a portal, with its authored layout.
    pub fn portal_part(
        mut self,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> Self {
        self.props.rare_mut().push_portal(Portal::part(None, None, open, content));
        self
    }

    /// Opens viewport-sized content on the window's overlay layer.
    pub fn portal<V: IntoView + 'static>(
        mut self,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> V + 'static,
    ) -> Self {
        self.props.rare_mut().push_portal(Portal::new(None, open, content));
        self
    }
}
