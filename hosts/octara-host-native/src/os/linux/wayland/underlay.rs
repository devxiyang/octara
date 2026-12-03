//! Wayland child surfaces that sit beneath the Vulkan canvas.

use super::{Shared, input_region::InputRegion};
use octara::module::{ModuleError, WaylandUnderlay, WaylandUnderlayFactory};
use octara_core::model::identity::FrameStamp;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use wayland_client::Proxy;
use wayland_client::protocol::{wl_subsurface, wl_surface};

pub(super) struct Factory {
    shared: Rc<Shared>,
    parent: wl_surface::WlSurface,
    mounted: RefCell<Vec<Weak<Layer>>>,
    synchronized: Cell<Option<FrameStamp>>,
    input: RefCell<InputRegion>,
}

impl Factory {
    pub(super) fn new(shared: Rc<Shared>, parent: wl_surface::WlSurface) -> Self {
        Self { shared, parent, mounted: RefCell::default(), synchronized: Cell::default(), input: RefCell::default() }
    }

    pub(super) fn synchronize(&self, stamp: FrameStamp, changed: bool) {
        if let Some(current) = self.synchronized.get() {
            if current != stamp {
                self.synchronized.set(Some(stamp));
            }
        } else if changed {
            self.synchronized.set(Some(stamp));
            self.for_each(|layer| layer.placement.set_sync());
        }
    }

    pub(super) fn resume(&self, stamp: FrameStamp) {
        if self.synchronized.get() == Some(stamp) {
            self.synchronized.set(None);
            self.for_each(|layer| layer.placement.set_desync());
        }
    }

    pub(super) fn update_input(&self, projection: &octara_pipeline::GpuProjection, world: &[octara_render::abi::WorldSpatial]) {
        let mut input = self.input.borrow_mut();
        if self.mounted.borrow().iter().any(|layer| layer.strong_count() != 0) {
            input.update(&self.shared.compositor, &self.parent, projection, world);
        } else {
            input.clear(&self.parent);
        }
    }

    fn for_each(&self, visit: impl Fn(&Layer)) {
        self.mounted.borrow_mut().retain(|layer| {
            let Some(layer) = layer.upgrade() else { return false };
            visit(&layer);
            true
        });
    }
}

impl WaylandUnderlayFactory for Factory {
    fn create(&self) -> Result<Box<dyn WaylandUnderlay>, ModuleError> {
        let surface = self.shared.compositor.create_surface(&self.shared.queue);
        let Some(raw) = NonNull::new(surface.id().as_ptr().cast()) else {
            surface.destroy();
            return Err(ModuleError::Unavailable);
        };
        let placement = self.shared.subcompositor.get_subsurface(&surface, &self.parent, &self.shared.queue, ());
        placement.place_below(&self.parent);
        if self.synchronized.get().is_none() {
            placement.set_desync();
        }
        let layer = Rc::new(Layer { surface, placement, raw });
        self.mounted.borrow_mut().push(Rc::downgrade(&layer));
        Ok(Box::new(Underlay(layer)))
    }
}

struct Underlay(Rc<Layer>);

impl WaylandUnderlay for Underlay {
    fn surface(&self) -> NonNull<c_void> {
        self.0.raw
    }

    fn set_position(&self, x: i32, y: i32) {
        self.0.placement.set_position(x, y);
    }
}

struct Layer {
    surface: wl_surface::WlSurface,
    placement: wl_subsurface::WlSubsurface,
    raw: NonNull<c_void>,
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.placement.destroy();
        self.surface.destroy();
    }
}
