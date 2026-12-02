//! Direct Core Animation composition of eligible fullscreen videos.

use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_av_foundation::{AVPlayer, AVPlayerLayer};
use objc2_quartz_core::{CALayer, CATransaction};
use octara::module::{HostSurface, RawNativeSurface};

pub(super) struct Overlay {
    layer: Retained<AVPlayerLayer>,
    active: bool,
}

impl Overlay {
    pub(super) fn new(surface: HostSurface<'_>) -> Option<Self> {
        let native_view = match surface.raw_native()? {
            RawNativeSurface::AppKit { ns_view, .. } => ns_view,
            RawNativeSurface::UiKit { ui_view, .. } => ui_view,
            _ => return None,
        };
        // SAFETY: The host lends a live view on the owning UI thread. Both view
        // classes expose superview and layer as read-only Objective-C properties.
        let parent: Option<Retained<AnyObject>> = unsafe { msg_send![native_view.cast::<AnyObject>().as_ref(), superview] };
        let parent = parent?;
        let parent_layer: Option<Retained<CALayer>> = unsafe { msg_send![&*parent, layer] };
        let parent_layer = parent_layer?;
        // SAFETY: The layer is created and installed on the UI thread. It has no current parent.
        let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(None) };
        layer.setHidden(true);
        layer.setZPosition(1024.0);
        parent_layer.addSublayer(&layer);
        Some(Self { layer, active: false })
    }

    pub(super) fn active(&self) -> bool {
        self.active
    }

    pub(super) fn set(&mut self, player: Option<&AVPlayer>) {
        let active = player.is_some();
        if self.active == active {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(parent) = self.layer.superlayer() {
            self.layer.setFrame(parent.bounds());
        }
        // SAFETY: The player and its layer are owned by the same main thread.
        unsafe { self.layer.setPlayer(player) };
        self.layer.setHidden(!active);
        CATransaction::commit();
        self.active = active;
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.set(None);
        self.layer.removeFromSuperlayer();
    }
}
