//! Asynchronously renders committed custom paint onto browser WebGPU canvases.

mod paint;

use crate::dom::DomHandle;
use octara::tree::tables::CustomPaintBinding;
use octara_core::model::capture::{PaintFallback, PaintOutcome};
use octara_core::model::geometry::{LayoutBox, Rect};
use octara_core::model::identity::NodeId;
use paint::{DeviceLoss, ErrorScopes, Paint, Painter, error_message};
pub use paint::{WebGpuPass, WebGpuPassEncoder, WebGpuRenderer, WebGpuRendererFactory};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::time::Duration;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    GpuCanvasAlphaMode, GpuCanvasConfiguration, GpuCanvasContext, GpuDevice, GpuDeviceDescriptor, GpuQueue, GpuTextureFormat,
    GpuTextureView, HtmlCanvasElement, HtmlElement,
};

pub(crate) struct Plan {
    element: HtmlElement,
    frame: Paint,
    animated: bool,
}

pub(crate) const HIDE_FALLBACK_DECLARATIONS: &str = "--octara-gpu-background:transparent;--octara-gpu-background-image:none;";

impl Plan {
    pub(crate) fn new(
        paint: &CustomPaintBinding,
        element: &HtmlElement,
        layout: LayoutBox,
        radius: [f32; 4],
        scale: f32,
        now: Duration,
    ) -> Result<Self, PaintFallback> {
        if matches!(element.local_name().as_str(), "input" | "textarea" | "canvas" | "img") {
            return Err(PaintFallback::UnsupportedRegion);
        }
        let rect = layout.rect;
        let border = layout.border;
        let inner =
            Rect::new(rect.x + border.left, rect.y + border.top, rect.w - border.left - border.right, rect.h - border.top - border.bottom);
        if inner.is_empty() {
            return Err(PaintFallback::InvalidSize);
        }
        let frame = Paint::new(paint, inner, radius, scale, now).ok_or(PaintFallback::UnsupportedProgram)?;
        let animated = frame.uses_time();
        Ok(Self { element: element.clone(), frame, animated })
    }
}

pub(crate) struct Canvases {
    dom: DomHandle,
    state: RefCell<State>,
    surface_renderer: Option<WebGpuRendererFactory>,
}

#[derive(Default)]
struct State {
    mounts: FxHashMap<NodeId, Target>,
    animated: FxHashSet<NodeId>,
    pending: VecDeque<NodeId>,
    sampled_at: Option<Duration>,
    device: Option<Device>,
    running: bool,
    unavailable: bool,
    recovering: bool,
    pressure: Option<octara::MemoryPressure>,
}

impl Canvases {
    pub(crate) fn new(surface_renderer: Option<WebGpuRendererFactory>, dom: DomHandle) -> Rc<Self> {
        Rc::new(Self { dom, state: RefCell::default(), surface_renderer })
    }

    pub(crate) fn set_memory_pressure(self: &Rc<Self>, pressure: octara::MemoryPressure) {
        self.state.borrow_mut().pressure = Some(pressure);
        self.schedule();
    }

    pub(crate) fn animating(&self) -> bool {
        let state = self.state.borrow();
        !state.unavailable && !state.animated.is_empty()
    }

    pub(crate) fn sample(self: &Rc<Self>, now: Duration) {
        {
            let mut state = self.state.borrow_mut();
            if state.unavailable || state.animated.is_empty() {
                return;
            }
            let State { animated, pending, sampled_at, .. } = &mut *state;
            *sampled_at = Some(now);
            for &node in animated.iter() {
                if !pending.contains(&node) {
                    pending.push_back(node);
                }
            }
        }
        self.schedule();
    }

    pub(crate) fn publish(self: &Rc<Self>, revision: u64, changes: impl IntoIterator<Item = (NodeId, Option<Plan>)>) {
        let mut state = self.state.borrow_mut();
        let mut retired = Vec::new();
        let mut replaced = Vec::new();
        for (id, plan) in changes {
            let was_animated = state.animated.remove(&id);
            let previous = state.mounts.get(&id);
            if previous.is_some_and(|target| plan.as_ref().is_none_or(|plan| !target.element.is_same_node(Some(&plan.element)))) {
                if let Some(mut target) = state.mounts.remove(&id) {
                    target.detach();
                    retired.push(target);
                }
                state.pending.retain(|&key| key != id);
            }
            let Some(Plan { element, frame, animated }) = plan else { continue };
            let State { mounts, pending, unavailable, animated: animation_ids, .. } = &mut *state;
            match mounts.entry(id) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    if let Ok(target) = Target::new(element.clone(), frame, revision) {
                        target.status(if *unavailable { "unavailable" } else { "pending" });
                        entry.insert(target);
                        if animated {
                            animation_ids.insert(id);
                        }
                        if !*unavailable {
                            pending.push_back(id);
                        }
                        self.dom.publish_paint([(id, Some(pending_outcome(*unavailable)))]);
                    } else {
                        let _ = element.set_attribute("data-octara-gpu", "failed");
                        self.dom.publish_paint([(id, Some(PaintOutcome::Fallback { reason: PaintFallback::PreparationFailed }))]);
                    }
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let target = entry.get_mut();
                    if animated && (was_animated || *target.frame != frame) {
                        animation_ids.insert(id);
                    }
                    if *target.frame != frame {
                        target.show(false);
                        self.dom.publish_paint([(id, Some(pending_outcome(*unavailable)))]);
                        replaced.push(std::mem::replace(&mut target.frame, Rc::new(frame)));
                        target.revision = revision;
                        if !*unavailable {
                            target.status("pending");
                            if !pending.contains(&id) {
                                pending.push_back(id);
                            }
                        }
                    }
                }
            }
        }
        let device = if state.mounts.is_empty() {
            state.unavailable = false;
            state.recovering = false;
            state.device.take()
        } else {
            None
        };
        let prune = !retired.is_empty();
        drop(state);
        if prune || !replaced.is_empty() || device.is_some() {
            // Paint program destructors run outside the active runtime cycle.
            spawn_local(async move { drop((retired, replaced, device)) });
        }
        self.schedule();
    }

    fn schedule(self: &Rc<Self>) {
        let mut state = self.state.borrow_mut();
        let lost = state.device.as_ref().is_some_and(Device::lost);
        if state.running || state.unavailable || state.mounts.is_empty() || (state.pending.is_empty() && !lost && state.pressure.is_none())
        {
            return;
        }
        state.running = true;
        let device = state.device.take();
        spawn_local(Self::drive(Rc::downgrade(self), device));
    }

    async fn drive(owner: Weak<Self>, mut device: Option<Device>) {
        loop {
            if let Some(gpu) = &mut device
                && let Some(host) = owner.upgrade()
            {
                let pressure = host.state.borrow_mut().pressure.take();
                if let Some(pressure) = pressure {
                    gpu.renderer.trim_memory(pressure);
                }
            }
            let work = {
                let Some(host) = owner.upgrade() else { return };
                let mut state = host.state.borrow_mut();
                if state.mounts.is_empty() {
                    state.running = false;
                    return;
                }
                if device.as_ref().is_some_and(Device::lost) {
                    state.reset_surfaces(&host.dom);
                    drop(device.take());
                    if state.recovering {
                        state.fail("the replacement WebGPU device was lost before drawing", &host.dom);
                        return;
                    }
                    state.recovering = true;
                }
                if state.pending.is_empty() {
                    state.device = device.take();
                    state.running = false;
                    return;
                }
                device.as_ref().map(|_| {
                    let key = state.pending.pop_front().expect("a pending Canvas");
                    let target = &state.mounts[&key];
                    let sampled_at = state.sampled_at.filter(|_| state.animated.contains(&key));
                    (key, target.frame.clone(), target.revision, sampled_at)
                })
            };
            let Some((key, frame, revision, sampled_at)) = work else {
                match Device::open(&owner).await {
                    Ok(gpu) => device = gpu,
                    Err(error) => {
                        if let Some(host) = owner.upgrade() {
                            host.state.borrow_mut().fail(&error, &host.dom);
                        }
                        return;
                    }
                }
                continue;
            };
            let gpu = device.as_mut().expect("a Canvas has a device");
            let loss = gpu.loss.clone();
            let sampled = sampled_at.map(|now| frame.resampled(now));
            let sample = sampled.as_ref().unwrap_or(&frame);
            if let Some(Some(report)) = loss.until_lost(Self::draw(&owner, gpu, key, &frame, sample, revision)).await
                && let Some(host) = owner.upgrade()
            {
                let mut state = host.state.borrow_mut();
                if let Some(target) = state.current(key, &frame) {
                    let submitted = report.is_ok();
                    let outcome = target.accept(report);
                    host.dom.publish_paint([(key, Some(outcome))]);
                    if submitted {
                        state.recovering = false;
                    } else {
                        state.animated.remove(&key);
                        state.pending.retain(|&id| id != key);
                    }
                }
            }
        }
    }

    async fn draw(
        owner: &Weak<Self>,
        gpu: &mut Device,
        key: NodeId,
        frame: &Rc<Paint>,
        sample: &Paint,
        revision: u64,
    ) -> Option<Result<(), (PaintFallback, String)>> {
        let output = match sample.extent(gpu.device.limits().max_texture_dimension_2d()) {
            Some(size) => gpu.renderer.draw(&gpu.device, &gpu.queue, key, sample, size, revision).await.map(|view| (view, size)),
            None => Err((PaintFallback::InvalidSize, "the Canvas size exceeds this WebGPU device's texture limit".into())),
        };
        let report = match output {
            Ok((view, size)) => {
                let receipt = owner.upgrade().and_then(|host| {
                    let mut state = host.state.borrow_mut();
                    let target = state.current(key, frame)?;
                    if gpu.lost() {
                        return None;
                    }
                    let scopes = ErrorScopes::new(&gpu.device);
                    let presented = target.present(gpu, &view, size);
                    Some((presented, scopes.pop()))
                });
                if let Some((published, validation)) = receipt {
                    match validation.await {
                        Some(error) => Some(Err((PaintFallback::EncodingFailed, format!("composing a local Canvas: {error}")))),
                        None => Some(published.map_err(|error| (PaintFallback::EncodingFailed, error))),
                    }
                } else {
                    None
                }
            }
            Err(error) => Some(Err(error)),
        };
        // A healthy queue retains one attempt even when the DOM has already replaced it.
        gpu.complete().await;
        report
    }
}

fn pending_outcome(unavailable: bool) -> PaintOutcome {
    PaintOutcome::Fallback { reason: if unavailable { PaintFallback::PreparationFailed } else { PaintFallback::Pending } }
}

impl State {
    fn current(&mut self, key: NodeId, frame: &Rc<Paint>) -> Option<&mut Target> {
        self.mounts.get_mut(&key).filter(|target| Rc::ptr_eq(&target.frame, frame))
    }

    fn reset_surfaces(&mut self, dom: &DomHandle) {
        self.pending.clear();
        for (&key, target) in &mut self.mounts {
            target.reset();
            target.status("pending");
            self.pending.push_back(key);
            dom.publish_paint([(key, Some(pending_outcome(false)))]);
        }
    }

    fn fail(&mut self, error: &str, dom: &DomHandle) {
        self.running = false;
        self.pending.clear();
        self.unavailable = !self.mounts.is_empty();
        if self.unavailable {
            web_sys::console::warn_1(&format!("Octara WebGPU: {error}").into());
        }
        for (&key, target) in &self.mounts {
            target.show(false);
            target.status("unavailable");
            dom.publish_paint([(key, Some(pending_outcome(true)))]);
        }
    }
}

struct Target {
    element: HtmlElement,
    canvas: HtmlCanvasElement,
    frame: Rc<Paint>,
    revision: u64,
    surface: Option<GpuCanvasContext>,
}

impl Target {
    fn new(element: HtmlElement, frame: Paint, revision: u64) -> Result<Self, JsValue> {
        let document = element.owner_document().ok_or("the canvas mount must belong to a document")?;
        let canvas: HtmlCanvasElement = document.create_element("canvas")?.unchecked_into();
        canvas.set_attribute("aria-hidden", "true")?;
        canvas.set_attribute("data-octara-gpu-layer", "")?;
        canvas.set_attribute("style", "position:absolute;inset:0;width:100%;height:100%;display:block;box-sizing:border-box;border-radius:inherit;z-index:-1;pointer-events:none;visibility:hidden;")?;
        element.append_child(&canvas)?;
        Ok(Self { element, canvas, frame: Rc::new(frame), revision, surface: None })
    }

    fn status(&self, status: &str) {
        let _ = self.element.set_attribute("data-octara-gpu", status);
    }

    fn show(&self, visible: bool) {
        let _ = self.canvas.style().set_property("visibility", if visible { "visible" } else { "hidden" });
        let style = self.element.style();
        let _ = style.set_property("--octara-gpu-background", if visible { "transparent" } else { "initial" });
        let _ = style.set_property("--octara-gpu-background-image", if visible { "none" } else { "initial" });
    }

    fn reset(&mut self) {
        if let Some(surface) = self.surface.take() {
            surface.unconfigure();
        }
        self.show(false);
    }

    fn detach(&mut self) {
        self.reset();
        self.canvas.remove();
        let _ = self.element.remove_attribute("data-octara-gpu");
    }

    fn accept(&mut self, report: Result<(), (PaintFallback, String)>) -> PaintOutcome {
        match report {
            Ok(()) => {
                self.show(true);
                self.status("submitted");
                PaintOutcome::Rendered
            }
            Err((reason, error)) => {
                self.reset();
                self.status("failed");
                web_sys::console::warn_1(&format!("Octara WebGPU: {error}").into());
                PaintOutcome::Fallback { reason }
            }
        }
    }

    fn present(&mut self, gpu: &mut Device, source: &GpuTextureView, [width, height]: [u32; 2]) -> Result<(), String> {
        if self.canvas.width() != width {
            self.canvas.set_width(width);
        }
        if self.canvas.height() != height {
            self.canvas.set_height(height);
        }
        let surface = match &self.surface {
            Some(surface) => surface,
            None => {
                let context = self
                    .canvas
                    .get_context("webgpu")
                    .map_err(error_message)?
                    .ok_or("could not open a WebGPU canvas context")?
                    .dyn_into::<GpuCanvasContext>()
                    .map_err(|_| "the canvas returned an unexpected WebGPU context")?;
                let config = GpuCanvasConfiguration::new(&gpu.device, gpu.format);
                config.set_alpha_mode(GpuCanvasAlphaMode::Premultiplied);
                context.configure(&config).map_err(error_message)?;
                self.surface.insert(context)
            }
        };
        let view = surface.get_current_texture().and_then(|target| target.create_view()).map_err(error_message)?;
        let commands = gpu.renderer.resolve(&gpu.device, source, &view, gpu.format).map_err(error_message)?;
        gpu.queue.submit(&[commands]);
        Ok(())
    }
}

struct Device {
    device: GpuDevice,
    queue: GpuQueue,
    format: GpuTextureFormat,
    renderer: Painter,
    loss: Rc<DeviceLoss>,
}

impl Device {
    async fn open(owner: &Weak<Canvases>) -> Result<Option<Self>, String> {
        let gpu = web_sys::window().ok_or("WebGPU requires a browser window")?.navigator().gpu();
        if gpu.is_undefined() || gpu.is_null() {
            return Err("the browser does not expose WebGPU".into());
        }
        let adapter =
            gpu.request_adapter().await.map_err(error_message)?.into_option().ok_or("the browser did not provide a WebGPU adapter")?;
        if owner.upgrade().is_none_or(|host| host.state.borrow().mounts.is_empty()) {
            return Ok(None);
        }
        let descriptor = GpuDeviceDescriptor::new();
        descriptor.set_label("Octara WebGPU");
        let device = adapter.request_device_with_descriptor(&descriptor).await.map_err(error_message)?;
        let queue = device.queue();
        let format = gpu.get_preferred_canvas_format();
        let loss = Rc::new(DeviceLoss::default());
        let live = Rc::downgrade(&loss);
        let lost = device.lost();
        let owner_ref = owner.clone();
        spawn_local(async move {
            let _ = lost.await;
            if let Some(loss) = live.upgrade()
                && loss.record()
                && let Some(host) = owner_ref.upgrade()
            {
                host.schedule();
            }
        });
        let factory = owner.upgrade().and_then(|host| host.surface_renderer.clone());
        let renderer = Painter::new(factory.map(|factory| factory(&device)));
        Ok(Some(Self { device, queue, format, renderer, loss }))
    }

    fn lost(&self) -> bool {
        self.loss.is_lost()
    }

    async fn complete(&self) {
        let _ = self.queue.on_submitted_work_done().await;
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.device.destroy();
    }
}

impl Drop for Canvases {
    fn drop(&mut self) {
        for target in self.state.get_mut().mounts.values_mut() {
            target.detach();
        }
    }
}
