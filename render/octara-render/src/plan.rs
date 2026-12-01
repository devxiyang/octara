//! Device-free target geometry and painter-order draw planning.

use crate::glyphs::{GlyphImage, GlyphKey};
use crate::paths;
use crate::shape::{ClipAxes, ClipGeometry, raster_offsets};
use batch::{NO_CLIP, clip_envelope, custom_quad, external, image, quad, shadow, xywh};
use octara_model::backdrop::BackdropFilter;
use octara_model::capture::{PaintFallback, PaintOutcome, PaintReceipt, PaintSample};
use octara_model::custom::{BackdropEffect, CustomPass, CustomPassMode, ShaderMaterial};
use octara_model::geometry::{Rect, Vec2};
pub use octara_model::image::{ExternalTextureHandle, ExternalTextureKind};
use octara_model::paint::{FrameScene, GlyphRun, ImagePaint, Item, PathPaint, PlacedItem, Quad, TransitionPaint};
use octara_model::theme::Color;
use paint::can_retain_custom_pass;
use rustc_hash::FxHashSet;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Weak;

pub mod atlas;
pub(crate) mod batch;
mod bindless;
mod chunk_cache;
mod compaction;
mod compositor;
mod damage;
pub(crate) mod glyph_instance;
pub(crate) mod instances;
mod metrics;
mod output;
pub(crate) mod packing;
pub(crate) mod paint;
mod planner;
mod profile;
pub(crate) mod projective;
mod retained;
mod schedule;
pub mod transition;

pub use crate::cpu::CpuRenderer;
pub use crate::glyphs::GlyphCache;
pub use crate::image_mips::{IMAGE_ATLAS_EDGE, ImageLevel, ImageMips, PACKED_IMAGE_MAX_LOD, full_lod, packed_image_layout};
pub use crate::shape::{ClipNode, ClipStack, ClipState};
pub use batch::{Batch, Draw, Paint, Pass, PlannedBatch, Shape};
pub use bindless::{BINDLESS_ARRAY, MAX_TEXTURE_INDICES, TextureIndices};
use chunk_cache::ChunkInstance;
#[doc(hidden)]
pub use chunk_cache::SampleHints;
pub use chunk_cache::{ChunkHeader, ChunkPlanCache, ScheduledChunk};
#[doc(hidden)]
pub use compaction::{CompactionMask, CompactionPlan};
pub use compositor::{CompositorSlot, CompositorTable, CompositorWrite};
pub use damage::{DamageRect, DamageRegion, Raster, SceneSnapshot};
pub use glyph_instance::GlyphInst;
pub use instances::{
    DrawInst, FRACTIONAL_CLIP, GlyphClip, GlyphDraw, GradientInst, ImageInst, Instances, MaterialInst, QuadInst, SPATIAL_CLIP,
    SPATIAL_SHIFT, ShadowInst,
};
pub use metrics::{TextFrameMetrics, TextFramePlanner};
pub use output::OutputColor;
pub use packing::{ArrayId, Region};
pub use paint::CustomPassPaint;
pub(crate) use planner::plan_frame_reference;
pub use planner::{PlannerScratch, plan_frame, plan_frame_cached, plan_frame_chunked};
pub use profile::{FrameProfile, GpuPassKind, GpuPassTiming, GpuTimings};
pub use retained::{PacketRange, RetainedSamples, RetainedSpan};
pub use schedule::{DrawScheduler, fallback_draw};
#[doc(hidden)]
pub use {bytemuck, color};

/// A pass's pixel bounds in window coordinates, before rounding its allocation up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassBounds {
    pub origin: [i32; 2],
    pub size: [u32; 2],
}

impl PassBounds {
    pub fn from_rect(rect: Rect) -> Self {
        if rect.is_empty() {
            return Self::default();
        }
        let [x, y] = [rect.x.floor() as i32, rect.y.floor() as i32];
        let [right, bottom] = [rect.right().ceil() as i32, rect.bottom().ceil() as i32];
        Self { origin: [x, y], size: [right.abs_diff(x), bottom.abs_diff(y)] }
    }

    pub fn rect(self) -> [f32; 4] {
        [self.origin[0] as f32, self.origin[1] as f32, self.size[0] as f32, self.size[1] as f32]
    }

    pub fn allocation(self, window: [u32; 2]) -> [u32; 2] {
        std::array::from_fn(|axis| {
            let size = self.size[axis].max(1);
            if size > window[axis] { size } else { size.next_multiple_of(64).min(window[axis]) }
        })
    }

    pub fn is_empty(self) -> bool {
        self.size.contains(&0)
    }
}

/// Texture dimensions and compositing requirements supplied by the caller.
#[derive(Clone, Copy, Debug)]
pub struct TargetInfo {
    /// Size of the output attachment in device pixels.
    pub extent: [u32; 2],
    pub scale: f32,
    /// Limit for an individual resource, supplied as a number independent of any device handle.
    pub max_texture_dimension: u32,
    pub copyable: bool,
    pub encode_output: bool,
}

pub struct CustomPassRequest {
    pub pass: usize,
    pub paint: CustomPassPaint,
    pub fallback: Paint,
    pub receipt: usize,
    pub retained_mount: Option<Weak<()>>,
}

pub struct BackdropRequest {
    pub content: BackdropContent,
    pub fallback: Paint,
    pub receipt: usize,
    pub target: usize,
}

pub enum BackdropContent {
    Shader { paint: CustomPassPaint, material: ShaderMaterial, mount: Weak<()>, exiting: bool },
    Filter(BackdropFilter),
}

impl BackdropRequest {
    pub fn filter(&self) -> Option<BackdropFilter> {
        match &self.content {
            BackdropContent::Filter(filter) => Some(*filter),
            BackdropContent::Shader { .. } => None,
        }
    }
}

#[derive(Clone)]
pub struct TransitionRequest {
    pub paint: TransitionPaint,
    pub receipt: Option<usize>,
    pub clip: ClipState,
    pub clip_scope: usize,
}

#[derive(Default)]
pub struct PaintRequests {
    pub custom_passes: Vec<CustomPassRequest>,
    pub backdrops: Vec<BackdropRequest>,
    pub skipped_transitions: Vec<(Weak<()>, u64)>,
    pub receipts: Vec<PaintReceipt>,
}

/// Device-independent pass geometry in painter order. Each child is composited at its
/// original position in its parent. Active transitions can expand these bounds with
/// accepted history when the encoder prepares the frame.
#[derive(Default)]
pub struct FramePlan {
    /// Painter-order passes, with the output at index zero and descendants later.
    pub passes: Vec<Pass>,
    pub requests: PaintRequests,
    pub clips: ClipStack,
    pub resources: ResourcePlan,
    pub spatial: CompositorTable,
    pub bounds: Vec<PassBounds>,
    pub resolve_output: bool,
    pub backdrop_inputs: Vec<BackdropInput>,
}

impl FramePlan {
    /// Recompute the pass graph after selecting the old endpoints of active transitions.
    pub fn plan_transitions(
        &mut self,
        target: TargetInfo,
        mut plan: impl FnMut(usize, &TransitionRequest, PassBounds, Rect, Option<&mut PaintReceipt>) -> PassBounds,
    ) {
        if !self.passes.iter().any(|pass| pass.transition.is_some()) {
            return;
        }
        bound_passes_into(&mut self.passes, &self.spatial, target.extent, &mut self.bounds, |index, request, current, visible| {
            let receipt = request.receipt.map(|index| &mut self.requests.receipts[index]);
            plan(index, request, current, visible, receipt)
        });
        self.resolve_output = backdrop_inputs_into(&self.requests.backdrops, &self.bounds, target, &mut self.backdrop_inputs);
    }

    /// Pixel bounds in window coordinates, visiting child targets before their parents.
    pub fn pass_bounds(&self) -> impl Iterator<Item = [i32; 4]> + '_ {
        self.bounds.iter().rev().map(|b| [b.origin[0], b.origin[1], b.size[0] as i32, b.size[1] as i32])
    }

    /// Backdrop reads in painter order.
    pub fn backdrop_inputs(&self) -> &[BackdropInput] {
        &self.backdrop_inputs
    }

    /// Current bounds of transition regions in painter order.
    pub fn transitions(&self) -> impl Iterator<Item = (octara_model::identity::NodeId, [i32; 4])> + '_ {
        self.passes.iter().zip(&self.bounds).filter_map(|(pass, bounds)| {
            let request = pass.transition.as_ref()?;
            Some((request.paint.source, [bounds.origin[0], bounds.origin[1], bounds.size[0] as i32, bounds.size[1] as i32]))
        })
    }

    /// Root output needs an intermediate attachment for encoding or a visible backdrop read.
    pub fn resolves_output(&self) -> bool {
        self.resolve_output
    }
}

#[derive(Default)]
pub struct ResourcePlan {
    pub samples: Vec<DrawSample>,
    pub hints: SampleHints,
    pub materials: Vec<MaterialRequest>,
    pub external_textures: Vec<ExternalTextureHandle>,
}

impl ResourcePlan {
    pub fn atlas_hints(&self, atlas: atlas::AtlasIdentity) -> Vec<Option<atlas::AtlasHandle>> {
        self.hints.load(atlas, &self.samples)
    }

    /// Populates predicted atlas bindings in recycled storage.
    pub fn atlas_hints_into(&self, atlas: atlas::AtlasIdentity, hints: &mut Vec<Option<atlas::AtlasHandle>>) {
        self.hints.load_into(atlas, &self.samples, hints);
    }

    pub fn retain_atlas_handles(&self, atlas: atlas::AtlasIdentity, handles: &[Option<atlas::AtlasHandle>]) {
        self.hints.store(atlas, handles);
    }
}

pub struct MaterialRequest {
    pub material: ShaderMaterial,
    pub fallback: Paint,
    pub receipt: usize,
}

pub enum DrawSample {
    Image(ImagePaint),
    Glyph(GlyphRequest),
    Path(PathPaint, paths::Placed),
}

#[derive(Clone)]
pub struct GlyphRequest {
    pub key: GlyphKey,
    pub image: GlyphImage,
    pub pos: [f32; 2],
    pub vector_scale: f32,
    pub outline_size: Option<[u16; 2]>,
    pub color: u32,
    pub byte_end: u32,
    pub reveal_slot: u32,
}

impl GlyphRequest {
    pub(crate) fn instance(&self, region: Region) -> GlyphInst {
        GlyphInst::new(self.pos, region, self.color, self.image.color)
            .with_vector(self.outline_size, self.vector_scale)
            .with_reveal(self.byte_end, self.reveal_slot)
    }
}

/// Builds a render graph without a GPU device or access to presentation history.
pub(crate) fn unscale(r: Rect, scale: f32) -> Rect {
    Rect::new(r.x / scale, r.y / scale, r.w / scale, r.h / scale)
}

pub fn backdrop_inputs(backdrops: &[BackdropRequest], bounds: &[PassBounds], output: TargetInfo) -> (Vec<BackdropInput>, bool) {
    let mut inputs = Vec::new();
    let resolve = backdrop_inputs_into(backdrops, bounds, output, &mut inputs);
    (inputs, resolve)
}

fn backdrop_inputs_into(backdrops: &[BackdropRequest], bounds: &[PassBounds], output: TargetInfo, inputs: &mut Vec<BackdropInput>) -> bool {
    let mut reads_output = false;
    inputs.clear();
    inputs.extend(backdrops.iter().map(|request| {
        let target = bounds[request.target];
        let at_output = request.target == 0;
        let extent = if at_output { output.extent } else { target.allocation(bounds[0].size) };
        let BackdropContent::Shader { paint, exiting, .. } = &request.content else { return BackdropInput::Unavailable };
        if *exiting {
            BackdropInput::Accepted
        } else if let Some(region) = BackdropRegion::crop(extent, target, request.fallback, paint.size) {
            reads_output |= at_output;
            BackdropInput::Prefix(region)
        } else {
            BackdropInput::Unavailable
        }
    }));
    output.encode_output || (reads_output && !output.copyable)
}

/// A cropped copy expressed in target and canvas coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackdropRegion {
    /// Origin in the current target.
    pub origin: [u32; 2],
    /// Dimensions in device pixels.
    pub size: [u32; 2],
    /// Offset of the cropped sample within the requested canvas.
    pub offset: [i32; 2],
}

impl BackdropRegion {
    fn crop(extent: [u32; 2], bounds: PassBounds, fallback: Paint, [width, height]: [u32; 2]) -> Option<Self> {
        let [x, y, _, _] = fallback.rect;
        let [x, y] = [x.floor(), y.floor()];
        let canvas = Rect::new(x, y, width as f32, height as f32);
        let [cx, cy, cw, ch] = fallback.clip;
        let [tx, ty, tw, th] = bounds.rect();
        let target = Rect::new(tx, ty, tw.min(extent[0] as f32), th.min(extent[1] as f32));
        let crop = canvas.intersect(&Rect::new(cx, cy, cw, ch)).intersect(&target);
        if crop.is_empty() {
            return None;
        }
        let [left, top] = [crop.x.floor(), crop.y.floor()];
        Some(Self {
            origin: [(left - tx) as u32, (top - ty) as u32],
            size: [(crop.right().ceil() - left) as u32, (crop.bottom().ceil() - top) as u32],
            offset: [(left - x) as i32, (top - y) as i32],
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackdropInput {
    /// End the current pass, copy the painter prefix, then resume with Load.
    Prefix(BackdropRegion),
    /// An exiting effect reads its last accepted pixels.
    Accepted,
    /// The copy is fully clipped or falls outside the target.
    Unavailable,
}

/// Ranges into the scheduled batches for one opaque-core and blended draw sequence.
pub struct DrawSegment {
    pub cores: Range<usize>,
    pub blended: Range<usize>,
}

/// Visit layers before the parent passes that read them. The root is last.
pub fn pass_order(pass_count: usize) -> impl Iterator<Item = usize> {
    (0..pass_count).rev()
}

/// Size the inner layers first, then use their composite bounds in the parent.
pub fn bound_passes(
    passes: &mut [Pass],
    spatial: &CompositorTable,
    size: [u32; 2],
    transition_bounds: impl FnMut(usize, &TransitionRequest, PassBounds, Rect) -> PassBounds,
) -> Vec<PassBounds> {
    let mut bounds = Vec::new();
    bound_passes_into(passes, spatial, size, &mut bounds, transition_bounds);
    bounds
}

fn bound_passes_into(
    passes: &mut [Pass],
    spatial: &CompositorTable,
    size: [u32; 2],
    bounds: &mut Vec<PassBounds>,
    mut transition_bounds: impl FnMut(usize, &TransitionRequest, PassBounds, Rect) -> PassBounds,
) {
    let window = Rect::new(0.0, 0.0, size[0] as f32, size[1] as f32);
    bounds.clear();
    // Children keep both their source and composite bounds while parents are sized.
    // The upper half of the buffer is scratch and stays available for the next plan.
    bounds.resize(passes.len() * 2, PassBounds::default());
    let (source_bounds, composites) = bounds.split_at_mut(passes.len());
    source_bounds[0].size = size;
    for index in pass_order(passes.len()) {
        let (current, children) = passes.split_at_mut(index + 1);
        let pass = &mut current[index];
        for batch in &pass.batches {
            if let Draw::Layer(layer) = batch.draw {
                let source = composites[layer].rect();
                let rect = children[layer - index - 1]
                    .projection
                    .map_or(source, |index| xywh(projective::bounds(batch::rect(source), spatial.projection(index))));
                pass.paints[batch.instances.start].rect = rect;
            }
        }
        if index == 0 {
            break;
        }
        let visible = pass.visible_window(&window);
        let covered = pass.paints.iter().map(|inst| inst.visible_bounds(&visible)).fold(Rect::default(), union);
        let source = PassBounds::from_rect(covered);
        source_bounds[index] = source;
        composites[index] = pass.transition.as_ref().map_or(source, |request| transition_bounds(index, request, source, visible));
    }
    bounds.truncate(passes.len());
}

pub fn transition_composite_bounds(
    current: PassBounds,
    visible: Rect,
    previous: PassBounds,
    previous_scale: f32,
    scale: f32,
) -> PassBounds {
    let [x, y, w, h] = previous.rect().map(|px| px / previous_scale * scale);
    let [nx, ny, nw, nh] = current.rect();
    let output = union(Rect::new(x, y, w, h), Rect::new(nx, ny, nw, nh)).intersect(&visible);
    PassBounds::from_rect(output)
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

/// An independent native surface cannot be drawn into an Octara layer.
#[cfg(test)]
mod tests {
    use super::*;
    use octara_model::identity::NodeId;
    use octara_model::paint::{PaintInput, PaintProgram};
    use std::sync::Weak;

    #[test]
    fn plans_a_scaled_transition_and_root_backdrop_without_a_device() {
        use octara_model::geometry::Size;
        use octara_model::paint::{CustomPaint, Part, TransitionPaint};
        let source = NodeId::default();
        let rect = Rect::new(8.0, 8.0, 20.0, 10.0);
        let quad = Quad {
            source,
            rect,
            radius: [0.0; 4],
            fill: Some(Color::BLACK),
            gradient: None,
            border: [0.0; 4],
            border_color: Color::TRANSPARENT,
        };
        let backdrop = Item::Custom(CustomPaint {
            fallback: quad,
            program: BackdropEffect::Shader(ShaderMaterial::new(octara_model::custom::ShaderArtifact::Wgsl(""))).into(),
            mount: Default::default(),
            exiting: false,
            input: Default::default(),
            opacity: 1.0,
        });
        let transition = Item::PushTransition(TransitionPaint {
            source,
            mount: Default::default(),
            run: Default::default(),
            revision: 3,
            program: PaintProgram::new(()),
            progress: 0.6,
            opacity: 1.0,
        });
        let list = FrameScene::new(
            Size::new(60.0, 50.0),
            Color::WHITE,
            [backdrop, transition, Item::Quad(quad), Item::PopLayer].into_iter().map(Part::item).collect(),
        );
        let info = TargetInfo { extent: [120, 100], scale: 2.0, max_texture_dimension: 1024, copyable: false, encode_output: false };
        let mut plan = plan_frame(&list, info);
        assert_eq!(plan.pass_bounds().collect::<Vec<_>>(), [[15, 15, 42, 22], [0, 0, 120, 100]]);
        assert_eq!(plan.transitions().collect::<Vec<_>>(), [(source, [15, 15, 42, 22])]);
        assert_eq!(plan.backdrop_inputs(), [BackdropInput::Prefix(BackdropRegion { origin: [16, 16], size: [40, 20], offset: [0, 0] })]);
        assert!(plan.resolves_output());
        assert!(!plan_frame(&list, TargetInfo { copyable: true, ..info }).resolves_output());
        let previous = PassBounds { origin: [5, 5], size: [12, 10] };
        let clip = Rect::new(12.0, 0.0, 54.0, 60.0);
        let old = PaintSample { revision: 2, sampled_at: std::time::Duration::ZERO };
        plan.plan_transitions(info, |index, _, current, _, receipt| {
            assert_eq!(index, 1);
            receipt.expect("active transition receipt").outcome = PaintOutcome::Transition { old };
            transition_composite_bounds(current, clip, previous, 1.0, info.scale)
        });
        assert_eq!(plan.passes[0].paints.last().unwrap().rect, [12.0, 10.0, 45.0, 27.0]);
        assert_eq!(plan.requests.receipts.last().unwrap().outcome, PaintOutcome::Transition { old });
        assert_eq!(plan.backdrop_inputs(), [BackdropInput::Prefix(BackdropRegion { origin: [16, 16], size: [40, 20], offset: [0, 0] })]);
    }

    #[test]
    fn frame_plan_resolves_backdrop_inputs() {
        let bounds = [PassBounds { origin: [0, 0], size: [32, 24] }, PassBounds { origin: [5, 6], size: [5, 4] }];
        let requests = || {
            Vec::from([(0, false), (1, false), (0, true)].map(|(target, exiting)| BackdropRequest {
                content: BackdropContent::Shader {
                    material: ShaderMaterial::new(octara_model::custom::ShaderArtifact::Wgsl("")),
                    paint: CustomPassPaint {
                        program: PaintProgram::new(()),
                        source: NodeId::default(),
                        size: [14, 10],
                        input: PaintInput::default(),
                        rect: Rect::new(2.25, 3.25, 14.0, 10.0),
                        radius: [0.0; 4],
                        sampled_at: None,
                    },
                    mount: Weak::new(),
                    exiting,
                },
                fallback: Paint { rect: [2.25, 3.25, 14.0, 10.0], clip: [4.5, 5.25, 20.0, 15.0], ..Paint::default() },
                receipt: 0,
                target,
            }))
        };
        let attachment = TargetInfo { extent: [12, 10], scale: 1.0, max_texture_dimension: 1024, copyable: true, encode_output: false };
        let (main, resolve) = backdrop_inputs(&requests(), &bounds, attachment);
        assert_eq!(main[0], BackdropInput::Prefix(BackdropRegion { origin: [4, 5], size: [8, 5], offset: [2, 2] }));
        assert_eq!(main[1], BackdropInput::Prefix(BackdropRegion { origin: [0, 0], size: [5, 4], offset: [3, 3] }));
        assert_eq!(main[2], BackdropInput::Accepted);
        assert!(!resolve);
        let render_only = TargetInfo { copyable: false, ..attachment };
        assert_eq!(backdrop_inputs(&requests(), &bounds, render_only), (main, true));
        let mut clipped = requests();
        clipped[0].fallback.clip = [20.0, 20.0, 5.0, 4.0];
        let (local, resolve) = backdrop_inputs(&clipped, &bounds, render_only);
        assert!(!resolve, "a clipped root read, a layer read, and an accepted image require no output resolve");
        assert_eq!(local[0], BackdropInput::Unavailable);
    }

    #[test]
    fn nested_layers_bound_their_painted_pixels_instead_of_the_window() {
        let window = [1600, 1200];
        let composite = Paint { shape: Shape::Layer { slot: 0 }, ..Paint::default() };
        let quad = Paint { rect: [370.5, 460.25, 28.0, 18.0], clip: NO_CLIP, ..Paint::default() };
        let shadow = Paint {
            rect: [400.25, 480.5, 21.0, 12.0],
            clip: [404.0, 480.0, 10.0, 10.0],
            shape: Shape::Shadow { color: Color::BLACK, sigma: 2.0 },
            ..Paint::default()
        };
        let mut passes = [Pass::default(), Pass::default(), Pass::default()];
        passes[0].push(composite, Draw::Layer(1));
        passes[1].push(quad, Draw::Quad);
        passes[1].push(composite, Draw::Layer(2));
        passes[2].push(shadow, Draw::Shadow);
        let bounds = bound_passes(&mut passes, &CompositorTable::default(), window, |_, _, _, _| unreachable!("no transition regions"));
        assert_eq!(bounds[0].size, window);
        assert_eq!(bounds[1].rect(), [369.0, 459.0, 46.0, 32.0]);
        assert_eq!(bounds[2].rect(), [403.0, 479.0, 12.0, 12.0]);
        assert_eq!(passes[0].paints[0].rect, bounds[1].rect());
        assert_eq!(passes[1].paints[1].rect, bounds[2].rect());
        assert_eq!(bounds[1].allocation(window), [64, 64]);
        assert_eq!(bounds[2].allocation(window), [64, 64]);
    }
}
