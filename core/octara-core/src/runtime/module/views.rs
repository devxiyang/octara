//! Host surfaces and mounting for registered native views.

use super::ModuleDispatcher;
use crate::model::geometry::{Size, WindowViewport};
use crate::model::identity::{NativeId, WindowId};
use crate::model::module::{CallTicket, HostSurfaceKind, ModuleError};
use crate::model::native::{NativeChange, NativeMeasureRequest, NativePlacement, NativeSlot, TypedNativeCommand, TypedNativeEvent};
use serde_json::Value;
use std::any::Any;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Weak};

/// Raw host handles. A host lends these handles for the duration of the SPI call.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum RawNativeSurface {
    AppKit { ns_window: NonNull<c_void>, ns_view: NonNull<c_void> },
    UiKit { ui_view: NonNull<c_void>, ui_view_controller: NonNull<c_void> },
    Win32 { hwnd: NonNull<c_void>, hinstance: Option<NonNull<c_void>> },
    Wayland { display: NonNull<c_void>, surface: NonNull<c_void> },
    Xlib { display: NonNull<c_void>, window: u64 },
}

/// A Wayland child surface placed beneath the renderer. The owner destroys the child and its role.
pub trait WaylandUnderlay {
    /// Borrow the live `wl_surface` for attaching a native provider's buffers.
    fn surface(&self) -> NonNull<c_void>;

    /// Set the logical position relative to the window's primary surface.
    fn set_position(&self, x: i32, y: i32);
}

pub trait WaylandUnderlayFactory {
    fn create(&self) -> Result<Box<dyn WaylandUnderlay>, ModuleError>;
}

/// Target-neutral access to a window's host surface.
#[derive(Clone, Copy)]
pub struct HostSurface<'a> {
    kind: HostSurfaceKind,
    window: Option<WindowId>,
    native: Option<RawNativeSurface>,
    opaque: Option<&'a dyn Any>,
    wayland_underlays: Option<&'a dyn WaylandUnderlayFactory>,
}

impl<'a> HostSurface<'a> {
    pub fn new(kind: HostSurfaceKind, window: Option<WindowId>) -> Self {
        Self { kind, window, native: None, opaque: None, wayland_underlays: None }
    }

    /// Attach handles supplied by the platform host.
    ///
    /// # Safety
    /// The handles must identify live platform objects of the indicated types
    /// on their owning UI thread and remain valid for this surface's lifetime.
    pub unsafe fn with_raw_native(mut self, native: RawNativeSurface) -> Self {
        self.native = Some(native);
        self
    }

    pub fn with_opaque(mut self, opaque: &'a dyn Any) -> Self {
        self.opaque = Some(opaque);
        self
    }

    pub fn with_wayland_underlays(mut self, factory: &'a dyn WaylandUnderlayFactory) -> Self {
        self.wayland_underlays = Some(factory);
        self
    }

    /// Create a child surface under the GPU canvas for a native provider.
    pub fn create_wayland_underlay(&self) -> Result<Box<dyn WaylandUnderlay>, ModuleError> {
        self.wayland_underlays.ok_or(ModuleError::Unavailable)?.create()
    }

    pub fn kind(&self) -> HostSurfaceKind {
        self.kind
    }

    pub fn window(&self) -> Option<WindowId> {
        self.window
    }

    pub fn raw_native(&self) -> Option<RawNativeSurface> {
        self.native
    }

    pub fn downcast_ref<T: 'static>(&self) -> Option<&'a T> {
        self.opaque?.downcast_ref()
    }
}

/// Sends callbacks from a native view to its owning window and node.
#[derive(Clone)]
pub struct NativeViewEmitter {
    window: WindowId,
    id: NativeId,
    dispatcher: ModuleDispatcher,
    mount: Weak<()>,
}

impl NativeViewEmitter {
    /// Publish the latest immutable frame for this mounted media node.
    pub fn publish_media_frame(&self, frame: Option<crate::model::image::ExternalTextureHandle>) -> Result<(), ModuleError> {
        self.dispatcher.publish_media_frame(self.window, self.id, frame, self.mount.clone())
    }

    pub fn emit<E: Send + 'static>(&self, name: &'static str, payload: E, inspect: Option<Value>) -> Result<(), ModuleError> {
        self.dispatcher.emit_mounted_event(self.window, self.id, TypedNativeEvent::new(name, payload, inspect), self.mount.clone())
    }
}

pub trait NativeViewFactory: 'static {
    fn kind(&self) -> &'static str;

    fn supports_slot(&self, _surface: HostSurfaceKind, _slot: NativeSlot) -> bool {
        true
    }

    fn create(
        &mut self,
        surface: HostSurface<'_>,
        id: NativeId,
        slot: NativeSlot,
        props: Box<dyn Any>,
        emitter: NativeViewEmitter,
    ) -> Result<Box<dyn NativeViewInstance>, ModuleError>;
}

pub trait NativeViewInstance: 'static {
    fn update(&mut self, props: Box<dyn Any>);
    fn place(&mut self, placement: &NativePlacement);
    fn call(&mut self, ticket: CallTicket, command: Box<dyn Any>, reply: ModuleDispatcher);

    fn measure(&mut self, _viewport: WindowViewport) -> Option<Size> {
        None
    }

    /// Whether this producer needs sampling on the native display clock.
    fn wants_display_tick(&self) -> bool {
        false
    }

    fn display_tick(&mut self) {}

    fn set_display_overlay(&mut self, _enabled: bool) {}

    fn busy_reason(&self) -> Option<String> {
        None
    }
}

/// Factories installed by the application's modules, owned by its runtime.
#[derive(Default)]
pub struct NativeViewRegistry {
    factories: BTreeMap<&'static str, Box<dyn NativeViewFactory>>,
}

impl NativeViewRegistry {
    pub fn register(&mut self, factory: impl NativeViewFactory) -> Result<(), ModuleError> {
        let kind = factory.kind();
        match self.factories.entry(kind) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Box::new(factory));
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                Err(ModuleError::InvalidArgs(format!("native view factory {kind:?} is already registered")))
            }
        }
    }

    pub fn contains(&self, kind: &str) -> bool {
        self.factories.contains_key(kind)
    }
}

struct MountedView {
    instance: Box<dyn NativeViewInstance>,
    _mount: Arc<()>,
    placed: bool,
}

/// Host-owned native views for a single window. Dropping a mount releases its instance.
#[derive(Default)]
pub struct NativeViewMounts {
    views: BTreeMap<NativeId, MountedView>,
}

impl NativeViewMounts {
    /// Apply a committed change to the registered native views.
    pub fn apply_change(
        &mut self,
        change: &NativeChange,
        surface: HostSurface<'_>,
        registry: &mut NativeViewRegistry,
        dispatcher: &ModuleDispatcher,
    ) -> Result<(), ModuleError> {
        match change {
            NativeChange::Create { id, kind, slot, props } => {
                let window = surface.window().ok_or(ModuleError::Unavailable)?;
                let factory = registry.factories.get_mut(kind.as_str()).ok_or(ModuleError::Unavailable)?;
                if !factory.supports_slot(surface.kind(), *slot) {
                    return Err(ModuleError::Unavailable);
                }
                if self.contains(*id) {
                    return Ok(());
                }
                let payload = props.boxed_payload().ok_or_else(|| ModuleError::InvalidArgs("missing typed native props".into()))?;
                let mount = Arc::new(());
                let emitter = NativeViewEmitter { window, id: *id, dispatcher: dispatcher.clone(), mount: Arc::downgrade(&mount) };
                let instance = factory.create(surface, *id, *slot, payload, emitter)?;
                self.views.insert(*id, MountedView { instance, _mount: mount, placed: false });
            }
            NativeChange::Update { id, props } => {
                if let Some(view) = self.views.get_mut(id) {
                    let payload = props.boxed_payload().ok_or_else(|| ModuleError::InvalidArgs("missing typed native props".into()))?;
                    view.instance.update(payload);
                }
            }
            NativeChange::Place { placements } => {
                for placement in placements {
                    self.place(placement);
                }
            }
            NativeChange::Destroy { id } => drop(self.retire(*id)),
        }
        Ok(())
    }

    pub fn contains(&self, id: NativeId) -> bool {
        self.views.contains_key(&id)
    }

    /// End command, measurement and event delivery now. The host can keep the
    /// instance mounted until presentation and knows whether it received a placement.
    pub fn retire(&mut self, id: NativeId) -> Option<(Box<dyn NativeViewInstance>, bool)> {
        self.views.remove(&id).map(|view| (view.instance, view.placed))
    }

    /// Apply a placement to its mounted view during host presentation.
    pub fn place(&mut self, placement: &NativePlacement) {
        if let Some(view) = self.views.get_mut(&placement.id) {
            view.instance.place(placement);
            view.placed = true;
        }
    }

    pub fn measure(&mut self, request: &NativeMeasureRequest) -> Option<Size> {
        self.views.get_mut(&request.ticket.id())?.instance.measure(request.viewport.clone())
    }

    pub fn command(&mut self, command: TypedNativeCommand, dispatcher: &ModuleDispatcher) -> bool {
        let Some(view) = self.views.get_mut(&command.id) else { return false };
        view.instance.call(command.ticket, command.payload, dispatcher.clone());
        true
    }

    pub fn set_display_overlay(&mut self, promoted: Option<NativeId>) {
        for (&id, view) in &mut self.views {
            view.instance.set_display_overlay(promoted == Some(id));
        }
    }

    pub fn wants_display_tick(&self) -> bool {
        self.views.values().any(|view| view.instance.wants_display_tick())
    }

    pub fn display_tick(&mut self) {
        for view in self.views.values_mut() {
            if view.instance.wants_display_tick() {
                view.instance.display_tick();
            }
        }
    }

    pub fn busy_reason(&self) -> Option<String> {
        self.views.values().find_map(|view| view.instance.busy_reason())
    }

    pub fn clear(&mut self) {
        self.views.clear();
    }
}
