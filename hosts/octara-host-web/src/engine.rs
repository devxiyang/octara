//! Incremental, rollback-capable publication of the retained tree into one DOM surface.

mod assets;
mod editor;
mod exit;
mod flip;
mod geometry;
mod host;
mod layers;
mod paint;
mod projection;
mod reveal;

use crate::dom::{self, DomHandle};
use crate::image::CanvasSize;
use crate::measure::{Geometry, MeasureBuffer, MeasureMode};
use crate::undo::{self, DomUndoLog, InputState};
use octara::runtime::engine::{CommitOutput, HostEngine, ProjectError, ProjectFeedback, ScrollRange};
use octara::tree::{DirtyBitmap, NodeFlags, NodeId, Tree, TreeDelta};
use octara_core::model::capture::{PaintOutcome, PaintReceipt};
use octara_core::model::geometry::{LayoutBox, Point, Rect, WindowViewport};
use octara_core::model::input::ContactTarget;
use octara_core::model::overlay::FocusTrapFeatures;
use octara_core::model::paint::{NodeIcon, Sample};
use octara_core::model::scroll::ScrollAxes;
use octara_core::model::semantics::TextClip;
use octara_core::model::style::State;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Document, Element, HtmlCanvasElement, HtmlElement};

#[derive(Clone, Default)]
struct EntryState {
    geometry: Option<Geometry>,
    parent: Option<NodeId>,
    virtual_extent: Option<VirtualExtentDom>,
    virtual_slot: bool,
    text_rev: Option<(u64, u64, u64)>,
    rich_editor_rev: Option<(u64, u64, u64)>,
    rich_placeholder: Option<Arc<str>>,
    rich_selection: Option<(usize, usize)>,
    inline_images: bool,
    image: Option<Sample>,
    media: Option<assets::MediaFrame>,
    inline_media: Option<Box<FxHashMap<usize, assets::MediaFrame>>>,
    icon: Option<(Arc<NodeIcon>, web_sys::Element)>,
    canvas: Option<CanvasFrame>,
    overlay_visible: Option<bool>,
    affordance: Option<projection::Affordance>,
    relates: bool,
    bounds_demand: bool,
    scrollport: bool,
    feathering: bool,
    text_clip: Option<TextClip>,
    inert: bool,
    sensitive_root: bool,
    sensitive: bool,
}

impl EntryState {
    fn mounted_external_media(&self) -> impl Iterator<Item = &HtmlElement> {
        self.media
            .iter()
            .chain(self.inline_media.iter().flat_map(|inline| inline.values()))
            .filter_map(assets::MediaFrame::mounted_external)
    }
}

#[derive(Clone)]
struct VirtualExtentDom {
    element: HtmlElement,
    axes: ScrollAxes,
}

#[derive(Clone)]
struct CanvasFrame {
    canvas: HtmlCanvasElement,
    size: CanvasSize,
    paint_rev: u32,
    images: Vec<(u64, u64)>,
}

#[derive(Default)]
struct Pending {
    undo: DomUndoLog,
    entries: FxHashMap<NodeId, Option<EntryState>>,
    actions: FxHashMap<NodeId, Option<NodeId>>,
    created: FxHashSet<NodeId>,
    retired: FxHashSet<NodeId>,
    exits: FxHashMap<NodeId, exit::ExitPlan>,
    reentries: FxHashMap<NodeId, exit::ReentryPose>,
    scroll_edges: FxHashMap<NodeId, geometry::ScrollEdges>,
    observed: FxHashSet<NodeId>,
    full_measure: bool,
    reveals: Option<(FxHashMap<NodeId, octara_core::model::motion::TextRevealTrack>, js_sys::Array)>,
    flips: Option<flip::FlipProjection>,
    viewport: Option<WindowViewport>,
    modal: Option<NodeId>,
    focus: Option<NodeId>,
    active_before: Option<Element>,
    focused_in_modal: bool,
    preserve_dom_focus: bool,
    modal_scope: Option<layers::ModalScope>,
    inert_dirty: bool,
    keyboard_focus: Option<NodeId>,
    reduced_motion: Option<bool>,
    inline_pixel_generation: Option<u64>,
    paint_receipts: FxHashMap<NodeId, Option<PaintOutcome>>,
    #[cfg(feature = "webgpu")]
    gpu: FxHashMap<NodeId, Option<crate::gpu::Plan>>,
}

struct ParkedEditor {
    node: NodeId,
    element: HtmlElement,
    stand_in: HtmlElement,
    retained_focus: bool,
}

struct FocusSnapshot {
    element: HtmlElement,
    input: Option<InputState>,
    rich_selection: Option<(usize, usize)>,
    composing: Option<NodeId>,
}

pub struct DomEngine {
    document: Document,
    surface: HtmlElement,
    parking: HtmlElement,
    dom: DomHandle,
    root: Option<NodeId>,
    entries: FxHashMap<NodeId, EntryState>,
    demands: FxHashSet<NodeId>,
    scrollports: FxHashSet<NodeId>,
    images: FxHashSet<NodeId>,
    canvas_images: FxHashSet<NodeId>,
    inline_images: FxHashSet<NodeId>,
    inline_pixel_generation: u64,
    relations: FxHashSet<NodeId>,
    sensitive_roots: FxHashSet<NodeId>,
    clipped: FxHashMap<NodeId, TextClip>,
    measure: MeasureBuffer,
    exits: FxHashMap<NodeId, exit::ExitAnimation>,
    parked: Option<ParkedEditor>,
    fallback_focus: Option<FocusSnapshot>,
    pending: Option<Pending>,
    viewport: Option<WindowViewport>,
    modal: Option<NodeId>,
    layer_dom: layers::LayerDom,
    focus: Option<NodeId>,
    authored_inert: FxHashSet<NodeId>,
    keyboard_focus: Option<NodeId>,
    frame: u64,
    browser_display_ticks: bool,
    reveals: FxHashMap<NodeId, octara_core::model::motion::TextRevealTrack>,
    flips: FxHashMap<NodeId, flip::DomFlip>,
    flip_sampled_at: f64,
    flip_animator: Option<flip::BrowserFlipAnimator>,
    reduced_motion: bool,
    published_reduced_motion: bool,
    frame_interval: Duration,
    backdrop_property: Option<&'static str>,
    #[cfg(feature = "webgpu")]
    gpu: std::rc::Rc<crate::gpu::Canvases>,
}

impl DomEngine {
    pub fn new(surface: HtmlElement) -> Result<Self, JsValue> {
        Self::new_for_host(
            surface,
            #[cfg(feature = "webgpu")]
            None,
        )
    }

    #[cfg(feature = "webgpu")]
    pub(crate) fn with_gpu_renderer(surface: HtmlElement, factory: crate::gpu::WebGpuRendererFactory) -> Result<Self, JsValue> {
        Self::new_for_host(surface, Some(factory))
    }

    fn new_for_host(
        surface: HtmlElement,
        #[cfg(feature = "webgpu")] surface_renderer: Option<crate::gpu::WebGpuRendererFactory>,
    ) -> Result<Self, JsValue> {
        let document = surface.owner_document().ok_or_else(|| JsValue::from_str("Octara's DOM surface requires an owning document"))?;
        let parking = dom::html(&document, "div")?;
        parking.set_attribute("data-octara-editor-parking", "")?;
        parking.set_attribute("style", "position:fixed;top:0;left:-100000px;width:1px;height:1px;overflow:hidden;pointer-events:none;")?;
        surface.append_child(&parking)?;
        let dom = DomHandle::default();
        Ok(Self {
            document,
            surface,
            parking,
            #[cfg(feature = "webgpu")]
            gpu: crate::gpu::Canvases::new(surface_renderer, dom.clone()),
            dom,
            root: None,
            entries: FxHashMap::default(),
            demands: FxHashSet::default(),
            scrollports: FxHashSet::default(),
            images: FxHashSet::default(),
            canvas_images: FxHashSet::default(),
            inline_images: FxHashSet::default(),
            inline_pixel_generation: 0,
            relations: FxHashSet::default(),
            sensitive_roots: FxHashSet::default(),
            clipped: FxHashMap::default(),
            measure: MeasureBuffer::default(),
            exits: FxHashMap::default(),
            parked: None,
            fallback_focus: None,
            pending: None,
            viewport: None,
            modal: None,
            layer_dom: layers::LayerDom::default(),
            focus: None,
            authored_inert: FxHashSet::default(),
            keyboard_focus: None,
            frame: 0,
            browser_display_ticks: false,
            reveals: FxHashMap::default(),
            flips: FxHashMap::default(),
            flip_sampled_at: 0.0,
            flip_animator: None,
            reduced_motion: false,
            published_reduced_motion: false,
            frame_interval: Duration::ZERO,
            backdrop_property: ["backdrop-filter", "-webkit-backdrop-filter"].into_iter().find(|property| {
                web_sys::css::supports_with_value(property, "blur(0px) saturate(1) contrast(1) brightness(1)").unwrap_or(false)
            }),
        })
    }

    pub(crate) fn dom(&self) -> DomHandle {
        self.dom.clone()
    }

    #[cfg(feature = "webgpu")]
    pub(crate) fn gpu(&self) -> std::rc::Weak<crate::gpu::Canvases> {
        std::rc::Rc::downgrade(&self.gpu)
    }

    /// Returns the latest outcomes of committed author paint sites.
    pub fn paint_receipts(&self) -> Vec<PaintReceipt> {
        self.dom.paint_receipts()
    }

    pub(crate) fn with_browser_display_ticks(mut self, clock_start: f64) -> Self {
        self.browser_display_ticks = true;
        self.flip_animator = self.document.default_view().map(|window| flip::BrowserFlipAnimator::new(window, clock_start));
        self
    }

    pub fn set_measure_mode(&self, mode: MeasureMode) {
        self.dom.set_measure_mode(mode);
    }

    fn projected_element(&self, node: NodeId) -> Option<HtmlElement> {
        self.parked.as_ref().filter(|parked| parked.node == node).map(|parked| parked.stand_in.clone()).or_else(|| self.dom.element(node))
    }

    fn element_bounds(&self, element: &HtmlElement) -> Option<Rect> {
        if !element.is_connected() || element.get_client_rects().length() == 0 {
            return None;
        }
        let origin = self.surface.get_bounding_client_rect();
        let rect = element.get_bounding_client_rect();
        Some(Rect::new((rect.x() - origin.x()) as f32, (rect.y() - origin.y()) as f32, rect.width() as f32, rect.height() as f32))
    }

    fn pending(&mut self) -> &mut Pending {
        self.pending.as_mut().expect("an open DOM projection")
    }

    fn remember(&mut self, node: NodeId) {
        let pending = self.pending.as_mut().expect("an open DOM projection");
        pending.entries.entry(node).or_insert_with(|| self.entries.get(&node).cloned());
    }

    fn expand_sensitive_semantics(&self, tree: &Tree, delta: &TreeDelta, moved: bool, semantics: &mut DirtyBitmap) {
        let changed = semantics
            .iter()
            .chain(delta.editor_dirty.iter())
            .any(|node| tree.is_semantically_sensitive_root(node) != self.sensitive_roots.contains(&node));
        // Portal ownership and physical ancestry can both propagate a private marker.
        let ancestry_changed =
            !self.sensitive_roots.is_empty() && (moved || !delta.topology_dirty.is_empty() || !delta.overlay_dirty.is_empty());
        if changed || ancestry_changed {
            semantics.extend(tree.subtree(tree.root()));
        }
    }

    fn remember_semantic_indexes(&mut self, tree: &Tree, node: NodeId, element: &HtmlElement) -> Result<(), JsValue> {
        let Some(entry) = self.entries.get(&node) else { return Ok(()) };
        let inert = tree.is_inert(node);
        let sensitive_root = tree.is_semantically_sensitive_root(node);
        let sensitive = tree.is_semantically_sensitive(node);
        let inert_changed = entry.inert != inert;
        let sensitivity_changed = entry.sensitive != sensitive;
        let indexes_changed = inert_changed || sensitivity_changed || entry.sensitive_root != sensitive_root;
        if sensitivity_changed && (tree.editor(node).is_some() || tree.text(node).is_some()) {
            crate::rich::update_attachment_privacy(&mut self.pending().undo, element, sensitive)?;
        }
        if indexes_changed {
            self.remember(node);
            let entry = self.entries.get_mut(&node).expect("retained semantics");
            entry.inert = inert;
            entry.sensitive_root = sensitive_root;
            entry.sensitive = sensitive;
            self.register_indexes(node);
            self.pending().inert_dirty |= inert_changed;
        }
        Ok(())
    }

    fn register_indexes(&mut self, node: NodeId) {
        let entry = self.entries.get(&node);
        set_member(&mut self.authored_inert, node, entry.is_some_and(|entry| entry.inert));
        set_member(&mut self.demands, node, entry.is_some_and(|entry| entry.bounds_demand));
        set_member(&mut self.scrollports, node, entry.is_some_and(|entry| entry.scrollport));
        set_member(
            &mut self.images,
            node,
            entry.is_some_and(|entry| {
                entry.image.is_some()
                    || entry.media.as_ref().is_some_and(assets::MediaFrame::is_pixels)
                    || entry.inline_media.as_deref().is_some_and(|inline| inline.values().any(assets::MediaFrame::is_pixels))
            }),
        );
        set_member(
            &mut self.canvas_images,
            node,
            entry.and_then(|entry| entry.canvas.as_ref()).is_some_and(|frame| !frame.images.is_empty()),
        );
        set_member(&mut self.inline_images, node, entry.is_some_and(|entry| entry.inline_images));
        set_member(&mut self.relations, node, entry.is_some_and(|entry| entry.relates));
        set_member(&mut self.sensitive_roots, node, entry.is_some_and(|entry| entry.sensitive_root));
        if let Some(clip) = entry.and_then(|entry| entry.text_clip) {
            self.clipped.insert(node, clip);
        } else {
            self.clipped.remove(&node);
        }
    }

    fn project_round(&mut self, tree: &Tree, delta: &TreeDelta, viewport: WindowViewport, now: f64) -> Result<ProjectFeedback, JsValue> {
        if self.pending.is_none() {
            let active_before = self.document.active_element();
            let focused_in_modal = self.modal.is_some()
                && active_before
                    .as_ref()
                    .is_some_and(|active| self.surface.contains(Some(active)) && active.closest("[inert]").ok().flatten().is_none());
            self.pending = Some(Pending { active_before, focused_in_modal, ..Pending::default() });
        }
        let resized = self.dom.take_resized();
        self.pending().observed.extend(resized.iter().copied());

        let modal = tree.front_modal();
        let old_modal = self.pending.as_ref().and_then(|pending| pending.viewport.as_ref().map(|_| pending.modal)).unwrap_or(self.modal);
        let last_viewport = self.pending.as_ref().and_then(|pending| pending.viewport.as_ref()).or(self.viewport.as_ref());
        let scale_changed = last_viewport.is_some_and(|previous| previous.scale != viewport.scale);
        let previous_keyboard_focus = self
            .pending
            .as_ref()
            .filter(|pending| pending.viewport.is_some())
            .map_or(self.keyboard_focus, |pending| pending.keyboard_focus);
        let keyboard_focus = tree.focus().filter(|&node| tree.node(node).is_some_and(|core| core.state.contains(State::FOCUS_VISIBLE)));
        let viewport_changed = last_viewport != Some(&viewport);
        let modal_changed = old_modal != modal;
        self.pending().viewport = Some(viewport.clone());
        self.pending().modal = modal;
        self.pending().focus = tree.focus();
        self.pending().keyboard_focus = keyboard_focus;

        let full_measure = self.dom.take_full_measure();
        self.pending().full_measure |= full_measure;
        let measure_all = full_measure || viewport_changed || self.dom.measure_mode() == MeasureMode::VerifyFullCssom;
        let virtual_slots = self.virtual_slot_changes(tree, delta);
        let mut geometry = self.prepare_geometry(tree, delta, &virtual_slots, &resized, measure_all);
        let mut feedback = ProjectFeedback::default();
        let departures = self.capture_departures(delta, now);
        self.capture_reentries(delta);
        let exits = self.capture_exits(tree, delta, now);
        let (created, moved) = self.patch_structure(tree, delta, exits, &mut feedback)?;
        let replaced_inert = created.iter().any(|node| self.authored_inert.contains(node));
        self.pending().inert_dirty |= replaced_inert;
        let scope_changed = modal_changed
            || (modal.is_some()
                && (!created.is_empty()
                    || !delta.retired.is_empty()
                    || !delta.topology_dirty.is_empty()
                    || !delta.overlay_dirty.is_empty()));
        if scope_changed {
            self.pending().modal_scope = Some(layers::ModalScope::new(tree, modal));
        }
        let preserve_dom_focus = self.pending.as_ref().and_then(|pending| pending.active_before.as_ref()).is_some_and(|active| {
            self.dom.node(active).is_none()
                && self.focus == tree.focus()
                && modal.is_none_or(|modal| {
                    self.dom.owner(active).is_some_and(|owner| {
                        tree.is_in_modal_scope(owner, modal)
                            && !tree.is_inert(owner)
                            && tree
                                .front_focus_layer(FocusTrapFeatures::FOCUS_LOCK)
                                .is_none_or(|lock| tree.is_in_interaction_scope(owner, lock))
                    })
                })
        });
        self.pending().preserve_dom_focus = preserve_dom_focus;
        let mut styles = self.patch_semantics(tree, delta, &created, &moved, modal_changed, &virtual_slots)?;
        let last_reduced_motion = self.pending().reduced_motion.unwrap_or(self.published_reduced_motion);
        if scale_changed {
            styles.extend(self.dom.paint_nodes());
        }
        if last_reduced_motion != self.reduced_motion {
            styles.extend(
                self.entries.keys().copied().filter(|&node| tree.visual(node).animation != octara_core::model::motion::Animation::None),
            );
            self.pending().reduced_motion = Some(self.reduced_motion);
        }
        self.patch_styles(tree, delta, &viewport, viewport_changed, now, &mut styles)?;
        if measure_all || !styles.is_empty() || !resized.is_empty() || !delta.layout_dirty.is_empty() {
            self.patch_concentric_radii(tree)?;
        }
        self.patch_virtual_extents(tree, delta, &created)?;
        self.patch_editors(tree, delta, &created, &styles)?;
        let changed_images = self.patch_images(tree, &styles)?;

        let anchors: Vec<_> = tree.anchored_nodes().collect();
        geometry.include_structure(&created, &moved);
        geometry.include_images(self, tree, changed_images);
        let reveal_focus = keyboard_focus.filter(|&node| Some(node) != previous_keyboard_focus);
        let measured = self.read_geometry(tree, delta, &created, &anchors, reveal_focus, geometry)?;
        self.update_canvases(tree, &viewport, &measured, &delta.paint_dirty)?;
        self.report_feedback(tree, &viewport, &anchors, &measured, &mut feedback);
        self.stage_scroll_edges(tree, measured.iter().copied().chain(styles.iter()));
        self.stage_paints(tree, &styles, &measured, viewport.scale, now);
        self.report_exits(tree, now, &mut feedback);
        let measure_flips = last_reduced_motion != self.reduced_motion
            || measure_all
            || !resized.is_empty()
            || !styles.is_empty()
            || !created.is_empty()
            || !moved.is_empty()
            || !delta.retired.is_empty()
            || !delta.layout_dirty.is_empty()
            || !virtual_slots.is_empty();
        feedback.next_deadline = feedback
            .next_deadline
            .into_iter()
            .chain(self.stage_reveals(tree, now))
            .chain(self.stage_flips(tree, delta, now, measure_flips, departures))
            .min();
        Ok(feedback)
    }
}

impl Drop for DomEngine {
    fn drop(&mut self) {
        self.clear_periodic();
        self.dom.clear_paint();
        reveal::octara_clear_reveals(&self.surface);
        for element in self.entries.values().flat_map(EntryState::mounted_external_media) {
            element.remove();
        }
        if let Some(root) = self.root.and_then(|node| self.dom.element(node)) {
            root.remove();
        }
        self.parking.remove();
    }
}

fn subtrees(tree: &Tree, roots: impl IntoIterator<Item = NodeId>) -> FxHashSet<NodeId> {
    let mut seen = FxHashSet::default();
    let mut pending: Vec<_> = roots.into_iter().collect();
    while let Some(node) = pending.pop() {
        if tree.is_live(node) && seen.insert(node) {
            pending.extend(tree.logical_children(node));
        }
    }
    seen
}

fn set_member(set: &mut FxHashSet<NodeId>, node: NodeId, belongs: bool) {
    if belongs {
        set.insert(node);
    } else {
        set.remove(&node);
    }
}
