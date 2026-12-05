use crate::protocol::devtools::{DevtoolsSnapshot, GpuPage, HUD_ROOT, HUD_VISUALIZATION, OverdrawTile};
use octara::{App, WindowRuntime};
use octara_core::{
    model::{
        geometry::Rect,
        identity::{DirtyBitmap, WindowId},
    },
    tree::NodeId,
};
use octara_pipeline::{DrawObservation, NativeEngine, ObservedFrame};
use octara_render::frame::{DrawPayload, PassOp, QUAD_SHADOW, ShadowParam};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};

type Revision = (u64, u64, Duration);

#[derive(Default)]
pub(super) struct PaintObservation {
    revision: Option<Revision>,
    previous: BTreeMap<NodeId, RegionState>,
    coverage: Vec<GpuPage>,
    damage: Vec<Rect>,
    backdrop: Vec<Rect>,
    overdraw: Vec<OverdrawTile>,
}

struct RegionState {
    fingerprint: u64,
    bounds: Rect,
}

#[derive(Default)]
struct Region {
    fingerprint: DefaultHasher,
    bounds: Option<Rect>,
}

impl PaintObservation {
    pub(super) fn sample(&mut self, app: &mut App, id: WindowId) {
        let runtime = app.runtime_mut();
        let now = runtime.now();
        let Some(window) = runtime.window(id) else { return };
        let observation = window.observation_revision();
        let Some(engine) = window.host_engine::<NativeEngine>() else { return };
        let Some(latest) = engine.latest() else { return };
        let revision = (observation, latest.number, now.max(latest.sampled_at));
        if self.revision == Some(revision) {
            return;
        }
        let viewport = latest.viewport.clone();
        let observed = runtime
            .with_host_engine_mut::<NativeEngine, _>(id, |tree, engine| {
                engine.sample_capture(tree, viewport, revision.2).ok().and_then(|sample| sample.observe().ok())
            })
            .flatten();
        if let Some(observed) = observed {
            let window = runtime.window(id).expect("observing paint preserves its window");
            self.refresh(window, observed, revision);
        } else {
            *self = Self::default();
        }
    }

    pub(super) fn write(&self, window: &WindowRuntime, snapshot: &mut DevtoolsSnapshot) {
        snapshot.pages.clone_from(&self.coverage);
        let damage =
            window.last_commit().and_then(|commit| commit.frame).and_then(|frame| window.frame_telemetry()?.inspection_damage(frame));
        snapshot.damage = damage.unwrap_or_else(|| self.damage.clone());
        snapshot.backdrop.clone_from(&self.backdrop);
        snapshot.overdraw.clone_from(&self.overdraw);
    }

    fn refresh(&mut self, window: &WindowRuntime, observed: ObservedFrame, revision: Revision) {
        let first = self.revision.replace(revision).is_none();
        self.coverage.clear();
        self.damage.clear();
        self.backdrop.clear();
        let size = window.options().viewport.size;
        let viewport = Rect::new(0.0, 0.0, size.width, size.height);
        let mut tiles = Tiles::new(viewport);
        let tree = window.tree();
        let hud_nodes: DirtyBitmap =
            [HUD_ROOT, HUD_VISUALIZATION].into_iter().flat_map(|id| tree.test_ids(id)).flat_map(|&root| tree.subtree(root)).collect();
        let mut regions = BTreeMap::<NodeId, Region>::new();
        let view = observed.view();

        for &draw in &observed.draws {
            let source = draw.node.unwrap_or(NodeId::SYNTHETIC);
            if source != NodeId::SYNTHETIC && hud_nodes.contains(&source) {
                continue;
            }
            let bounds = paint_bounds(draw, view.streams.shadows).intersect(&viewport);
            if bounds.is_empty() {
                continue;
            }
            let region = regions.entry(source).or_default();
            region.bounds = Some(region.bounds.map_or(bounds, |old| union(old, bounds)));
            draw.item.kind.hash(&mut region.fingerprint);
            draw.item.color.hash(&mut region.fingerprint);
            draw.item.payload.hash(&mut region.fingerprint);
            draw.item.bounds.map(f32::to_bits).hash(&mut region.fingerprint);
            draw.transform.map(f32::to_bits).hash(&mut region.fingerprint);
            let Rect { x, y, w, h } = draw.clip_bounds;
            [x, y, w, h].map(f32::to_bits).hash(&mut region.fingerprint);
            draw.node_opacity.to_bits().hash(&mut region.fingerprint);
            tiles.add(bounds);
        }

        let mut previous = std::mem::take(&mut self.previous);
        for (source, region) in regions {
            let bounds = region.bounds.expect("a paint region contains a visible draw");
            let fingerprint = region.fingerprint.finish();
            let prior = previous.remove(&source);
            let reused = prior.as_ref().is_some_and(|prior| prior.fingerprint == fingerprint && prior.bounds == bounds);
            if !reused {
                self.damage.push(bounds);
                if let Some(prior) = prior
                    && prior.bounds != bounds
                {
                    self.damage.push(prior.bounds);
                }
            }
            let target = (source != NodeId::SYNTHETIC && tree.is_live(source)).then(|| tree.guard(source));
            self.coverage.push(GpuPage { id: source.bits(), target, bounds, reused });
            self.previous.insert(source, RegionState { fingerprint, bounds });
        }
        self.damage.extend(previous.values().map(|state| state.bounds));

        self.backdrop.extend(view.streams.pass_ops.iter().filter_map(|op| {
            let PassOp::BackdropBlur { rect: [x, y, right, bottom], .. } = *op else { return None };
            let bounds = Rect::new(x, y, right - x, bottom - y).intersect(&viewport);
            (!bounds.is_empty()).then_some(bounds)
        }));
        if first && !viewport.is_empty() {
            self.damage.clear();
            self.damage.push(viewport);
        }
        self.overdraw = tiles.collect();
    }
}

fn paint_bounds(mut draw: DrawObservation, shadows: &[ShadowParam]) -> Rect {
    if let Some(DrawPayload::Quad(quad)) = draw.item.decoded_payload()
        && quad.flags & QUAD_SHADOW != 0
        && let Some(shadow) = shadows.get(quad.param_offset as usize)
    {
        let [x0, y0, x1, y1] = draw.item.bounds;
        let [x, y] = shadow.offset;
        let reach = (shadow.sigma * 3.0 + shadow.spread).max(0.0);
        draw.item.bounds = [x0 + x - reach, y0 + y - reach, x1 + x + reach, y1 + y + reach];
    }
    draw.clipped_bounds()
}

fn union(a: Rect, b: Rect) -> Rect {
    let left = a.x.min(b.x);
    let top = a.y.min(b.y);
    Rect::new(left, top, a.right().max(b.right()) - left, a.bottom().max(b.bottom()) - top)
}

const TILES: usize = 16;

struct Tiles {
    bounds: Rect,
    counts: [[i64; TILES + 1]; TILES + 1],
}

impl Tiles {
    fn new(bounds: Rect) -> Self {
        Self { bounds, counts: [[0; TILES + 1]; TILES + 1] }
    }

    fn add(&mut self, draw: Rect) {
        let draw = draw.intersect(&self.bounds);
        if draw.is_empty() {
            return;
        }
        let x = TILES as f32 / self.bounds.w;
        let y = TILES as f32 / self.bounds.h;
        let left = ((draw.x * x) as usize).min(TILES);
        let top = ((draw.y * y) as usize).min(TILES);
        let right = ((draw.right() * x).ceil() as usize).min(TILES);
        let bottom = ((draw.bottom() * y).ceil() as usize).min(TILES);
        self.counts[top][left] += 1;
        self.counts[top][right] -= 1;
        self.counts[bottom][left] -= 1;
        self.counts[bottom][right] += 1;
    }

    fn collect(mut self) -> Vec<OverdrawTile> {
        let mut tiles = Vec::new();
        let w = self.bounds.w / TILES as f32;
        let h = self.bounds.h / TILES as f32;
        for row in 0..TILES {
            let mut horizontal = 0;
            for col in 0..TILES {
                horizontal += self.counts[row][col];
                let draws = horizontal + row.checked_sub(1).map_or(0, |previous| self.counts[previous][col]);
                self.counts[row][col] = draws;
                if draws > 1 {
                    tiles.push(OverdrawTile { bounds: Rect::new(col as f32 * w, row as f32 * h, w, h), draws: draws as u32 });
                }
            }
        }
        tiles
    }
}
