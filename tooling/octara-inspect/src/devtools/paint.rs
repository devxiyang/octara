use crate::protocol::devtools::{Chunk, DevtoolsSnapshot, HUD_ROOT, HUD_VISUALIZATION, OverdrawTile};
use octara::WindowRuntime;
use octara_model::geometry::Rect;
use octara_model::identity::DirtyBitmap;
use octara_model::paint::{ChunkId, FrameScene};
use octara_model::telemetry::FrameBackend;
use octara_render::glyphs::GlyphCache;
use octara_render::plan::{Raster, SceneSnapshot};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct PaintObservation {
    revision: Option<u64>,
    scene: Option<SceneSnapshot>,
    chunks: Vec<Chunk>,
    damage: Vec<Rect>,
    backdrop: Vec<Rect>,
    overdraw: Vec<OverdrawTile>,
}

impl PaintObservation {
    pub(super) fn observe(&mut self, window: &WindowRuntime, snapshot: &mut DevtoolsSnapshot) {
        if self.revision != Some(window.observation_revision()) {
            self.refresh(window);
        }
        snapshot.chunks.clone_from(&self.chunks);
        let damage =
            window.last_commit().and_then(|commit| commit.frame).and_then(|frame| window.frame_telemetry()?.inspection_damage(frame));
        snapshot.damage = damage.unwrap_or_else(|| self.damage.clone());
        snapshot.backdrop.clone_from(&self.backdrop);
        snapshot.overdraw.clone_from(&self.overdraw);
    }

    fn refresh(&mut self, window: &WindowRuntime) {
        self.revision = Some(window.observation_revision());
        let Some(draw) = window.last_commit().and_then(|commit| commit.draw.as_deref()) else {
            self.chunks.clear();
            self.damage.clear();
            self.backdrop.clear();
            self.overdraw.clear();
            self.scene = None;
            return;
        };
        let viewport = window.options().viewport;
        let scale = viewport.scale;
        let to_logical = |r: Rect| Rect::new(r.x / scale, r.y / scale, r.w / scale, r.h / scale);
        let extent = [(draw.size.width * scale).ceil() as u32, (draw.size.height * scale).ceil() as u32];
        let bounds = Rect::new(0.0, 0.0, draw.size.width, draw.size.height);
        let native = matches!(window.devtools_backend(), FrameBackend::NativeMetal | FrameBackend::NativeVulkan);
        let mut glyphs = GlyphCache::default();
        let previous = window
            .previous_devtools_draw()
            .map(|draw| SceneSnapshot::new(draw, scale, extent, &mut glyphs, native, native, self.scene.as_ref()));
        let scene = SceneSnapshot::new(draw, scale, extent, &mut glyphs, native, native, previous.as_ref());
        self.damage = match Raster::for_damage(previous.as_ref().and_then(|previous| scene.damage_since(previous)), extent) {
            Raster::Full => vec![bounds],
            Raster::Damage(region) => region.rectangles().iter().map(|rect| to_logical(rect.rect())).collect(),
            Raster::Reuse => Vec::new(),
        };
        self.backdrop.clear();
        let mut tiles = Tiles::new(bounds);
        let tree = window.tree();
        let hud_nodes: DirtyBitmap =
            [HUD_ROOT, HUD_VISUALIZATION].into_iter().flat_map(|id| tree.test_ids(id)).flat_map(|&root| tree.subtree(root)).collect();
        scene.inspect_coverage(
            |source| hud_nodes.contains(&source),
            |draw| tiles.add(to_logical(draw)),
            |sample| self.backdrop.push(to_logical(sample)),
        );
        self.overdraw = tiles.collect();
        self.chunks = chunks(window, draw, bounds);
        self.scene = Some(scene);
    }
}

fn chunks(window: &WindowRuntime, draw: &FrameScene, viewport: Rect) -> Vec<Chunk> {
    let mut prior = HashSet::new();
    if let Some(previous) = window.previous_devtools_draw() {
        prior.extend(
            previous
                .placed_items_unculled_at(window.options().viewport.scale)
                .filter_map(|item| item.chunk.map(|chunk| (chunk.id, chunk.content_rev))),
        );
    }
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut positions: HashMap<ChunkId, usize> = HashMap::new();
    let scale = window.options().viewport.scale;
    for placed in draw.placed_items_at(scale) {
        let Some(chunk) = placed.chunk else { continue };
        let Some(source) = placed.item.inspection_source().filter(|&source| window.tree().is_live(source)) else { continue };
        let Some(bounds) = window.devtools_node_bounds(source).map(|bounds| bounds.intersect(&viewport)).filter(|r| !r.is_empty()) else {
            continue;
        };
        if let Some(&index) = positions.get(&chunk.id) {
            let prior = &mut chunks[index];
            let x = prior.bounds.x.min(bounds.x);
            let y = prior.bounds.y.min(bounds.y);
            prior.bounds = Rect::new(x, y, prior.bounds.right().max(bounds.right()) - x, prior.bounds.bottom().max(bounds.bottom()) - y);
        } else {
            positions.insert(chunk.id, chunks.len());
            chunks.push(Chunk {
                target: Some(window.tree().guard(source)),
                bounds,
                reused: prior.contains(&(chunk.id, chunk.content_rev)),
            });
        }
    }
    chunks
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
