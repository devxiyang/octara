use crate::protocol::devtools::{DevtoolsSnapshot, GpuPage, HUD_ROOT, HUD_VISUALIZATION, OverdrawTile};
use octara::WindowRuntime;
use octara_core::model::geometry::Rect;
use octara_core::model::identity::DirtyBitmap;
use octara_pipeline::GpuProjection;
use octara_render::{
    GpuScene,
    abi::{PRIMS_PER_PAGE, PrimHeader, PrimKind, PrimPageDesc, PrimPayload, WorldSpatial},
    pages::PageId,
};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Default)]
pub(super) struct PaintObservation {
    revision: Option<(u64, u64)>,
    page_history: HashMap<PageId, PageState>,
    pages: Vec<GpuPage>,
    damage: Vec<Rect>,
    backdrop: Vec<Rect>,
    overdraw: Vec<OverdrawTile>,
}

struct PageState {
    seen: (u64, u64),
    fingerprint: u64,
    bounds: Rect,
}

impl PaintObservation {
    pub(super) fn observe(
        &mut self,
        window: &WindowRuntime,
        projection: &GpuProjection,
        scene_revision: u64,
        snapshot: &mut DevtoolsSnapshot,
    ) {
        let revision = (window.observation_revision(), scene_revision);
        if self.revision != Some(revision) {
            self.refresh(window, projection, revision);
        }
        snapshot.pages.clone_from(&self.pages);
        let damage =
            window.last_commit().and_then(|commit| commit.frame).and_then(|frame| window.frame_telemetry()?.inspection_damage(frame));
        snapshot.damage = damage.unwrap_or_else(|| self.damage.clone());
        snapshot.backdrop.clone_from(&self.backdrop);
        snapshot.overdraw.clone_from(&self.overdraw);
    }

    fn refresh(&mut self, window: &WindowRuntime, projection: &GpuProjection, revision: (u64, u64)) {
        let first = self.revision.replace(revision).is_none();
        self.pages.clear();
        self.damage.clear();
        self.backdrop.clear();
        self.overdraw.clear();
        let size = projection.viewport.size;
        let viewport = Rect::new(0.0, 0.0, size.width, size.height);
        let mut tiles = Tiles::new(viewport);
        let tree = window.tree();
        let hud_nodes: DirtyBitmap =
            [HUD_ROOT, HUD_VISUALIZATION].into_iter().flat_map(|id| tree.test_ids(id)).flat_map(|&root| tree.subtree(root)).collect();

        for &page in projection.scene.page_order() {
            let index = page.index() as usize;
            let desc = projection.scene.page_descs()[index];
            let contents = page_contents(&projection.scene, desc);
            let spatial = projection.static_world(desc.spatial_id);
            let clip = spatial.map_or(viewport, |world| rect(world.world_clip).intersect(&viewport));
            let page_rect = world_rect(rect(desc.local_bounds), spatial).intersect(&clip);
            let fingerprint = page_fingerprint(desc, contents, &projection.scene);
            let prior = self.page_history.insert(page, PageState { seen: revision, fingerprint, bounds: page_rect });
            let reused = prior.as_ref().is_some_and(|prior| prior.fingerprint == fingerprint && prior.bounds == page_rect);
            if !reused {
                if !page_rect.is_empty() {
                    self.damage.push(page_rect);
                }
                if let Some(prior) = prior
                    && !prior.bounds.is_empty()
                    && prior.bounds != page_rect
                {
                    self.damage.push(prior.bounds);
                }
            }
            let source = projection.page_source(page, 0).filter(|source| tree.is_live(*source));
            if source.is_some_and(|source| hud_nodes.contains(&source)) {
                continue;
            }
            if !page_rect.is_empty() {
                self.pages.push(GpuPage { id: page.index(), target: source.map(|source| tree.guard(source)), bounds: page_rect, reused });
            }
            for (header, payload) in contents.0.iter().zip(contents.1) {
                let kind = header.kind();
                let region = world_rect(primitive_bounds(kind, *payload), spatial).intersect(&clip);
                tiles.add(region);
                if kind == Some(PrimKind::BackdropEffect) && !region.is_empty() {
                    self.backdrop.push(region);
                }
            }
        }
        self.damage.extend(
            self.page_history.extract_if(|_, page| page.seen != revision).map(|(_, page)| page.bounds).filter(|bounds| !bounds.is_empty()),
        );
        if first && !viewport.is_empty() {
            self.damage.clear();
            self.damage.push(viewport);
        }
        self.overdraw = tiles.collect();
    }
}

fn page_fingerprint(desc: PrimPageDesc, (headers, payloads): (&[PrimHeader], &[PrimPayload]), scene: &GpuScene) -> u64 {
    let mut hash = DefaultHasher::new();
    [desc.spatial_id, desc.chunk_id, desc.z_base].hash(&mut hash);
    for (header, payload) in headers.iter().zip(payloads) {
        [header.kind_and_flags, header.spatial_id, header.payload_slot, header.z_or_hit_id].hash(&mut hash);
        payload.words.hash(&mut hash);
    }
    if let Some(spatial) = scene.spatial_nodes.get(desc.spatial_id as usize) {
        [spatial.parent, spatial.track_offset_id, spatial.track_opacity_id].hash(&mut hash);
        spatial.flags.hash(&mut hash);
        spatial.local_origin.map(f32::to_bits).hash(&mut hash);
        spatial.local_scroll.map(f32::to_bits).hash(&mut hash);
        spatial.local_clip.map(f32::to_bits).hash(&mut hash);
        spatial.base_opacity().to_bits().hash(&mut hash);
    }
    hash.finish()
}

fn primitive_bounds(kind: Option<PrimKind>, payload: PrimPayload) -> Rect {
    let [x0, y0, x1, y1, _, _, sigma, spread] = payload.words.map(f32::from_bits);
    match kind {
        Some(PrimKind::GlyphPrim) => Rect::new(x0, y0 - (y1 - y0), x1 - x0, y1 - y0),
        Some(PrimKind::AnalyticShadow) => {
            let reach = 3.0 * sigma + spread.max(0.0);
            rect([x0 - reach, y0 - reach, x1 + reach, y1 + reach])
        }
        _ => rect([x0, y0, x1, y1]),
    }
}

fn rect([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn world_rect(bounds: Rect, spatial: Option<WorldSpatial>) -> Rect {
    let Some(spatial) = spatial else { return bounds };
    let [sx, sy] = spatial.world_scale;
    let [ox, oy] = spatial.world_origin;
    let [x0, x1] = [bounds.x, bounds.right()].map(|x| ox + x * sx);
    let [y0, y1] = [bounds.y, bounds.bottom()].map(|y| oy + y * sy);
    Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
}

fn page_contents(scene: &GpuScene, desc: PrimPageDesc) -> (&[PrimHeader], &[PrimPayload]) {
    let segment = scene.segment(desc.segment_index()).expect("an active page has a resident segment");
    let header_start = desc.page_in_segment as usize * PRIMS_PER_PAGE;
    let payload_start = desc.payload_page_slot as usize * PRIMS_PER_PAGE;
    let count = desc.primitive_count();
    (&segment.headers()[header_start..header_start + count], &segment.payloads()[payload_start..payload_start + count])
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
