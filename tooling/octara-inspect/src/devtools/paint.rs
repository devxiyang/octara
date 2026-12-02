use crate::protocol::devtools::{Chunk, DevtoolsSnapshot, HUD_ROOT, HUD_VISUALIZATION, OverdrawTile};
use octara::WindowRuntime;
use octara_model::geometry::Rect;
use octara_model::identity::DirtyBitmap;
use octara_pipeline::GpuProjection;
use octara_render::{
    GpuScene,
    abi::{PRIMS_PER_PAGE, PrimHeader, PrimKind, PrimPageDesc, PrimPayload},
};

#[derive(Default)]
pub(super) struct PaintObservation {
    revision: Option<u64>,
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
        self.chunks.clear();
        self.damage.clear();
        self.backdrop.clear();
        self.overdraw.clear();
        let Some(draw) = window.last_commit().and_then(|commit| commit.draw.as_deref()) else { return };
        let Ok(projection) = GpuProjection::from_draw(draw) else { return };
        let prior = window.previous_devtools_draw().and_then(|draw| GpuProjection::from_draw(draw).ok());
        let assets_match = prior.as_ref().is_some_and(|prior| same_assets(&prior.scene, &projection.scene));
        let viewport = Rect::new(0.0, 0.0, draw.size.width, draw.size.height);
        let mut tiles = Tiles::new(viewport);
        let tree = window.tree();
        let hud_nodes: DirtyBitmap =
            [HUD_ROOT, HUD_VISUALIZATION].into_iter().flat_map(|id| tree.test_ids(id)).flat_map(|&root| tree.subtree(root)).collect();

        for &page in projection.scene.page_order() {
            let index = page.index() as usize;
            let desc = projection.scene.page_descs()[index];
            let contents = page_contents(&projection.scene, desc);
            let prior_desc = prior.as_ref().and_then(|prior| prior.scene.page_descs().get(index)).copied();
            let spatial = projection.scene.spatial_nodes.get(desc.spatial_id as usize);
            let reused = assets_match
                && prior.as_ref().zip(prior_desc).is_some_and(|(prior, prior_desc)| {
                    desc == prior_desc
                        && spatial == prior.scene.spatial_nodes.get(prior_desc.spatial_id as usize)
                        && contents == page_contents(&prior.scene, prior_desc)
                });
            let page_rect = rect(desc.local_bounds).intersect(&viewport);
            if !reused {
                if !page_rect.is_empty() {
                    self.damage.push(page_rect);
                }
                if let Some(old) = prior_desc.map(|old| rect(old.local_bounds).intersect(&viewport))
                    && !old.is_empty()
                    && old != page_rect
                {
                    self.damage.push(old);
                }
            }
            let clip = spatial.map_or(viewport, |spatial| rect(spatial.local_clip).intersect(&viewport));
            let mut sources = DirtyBitmap::default();
            for (primitive, (header, payload)) in contents.0.iter().zip(contents.1).enumerate() {
                let Some(source) = projection.page_source(page, primitive).filter(|&source| tree.is_live(source)) else { continue };
                if hud_nodes.contains(&source) {
                    continue;
                }
                let kind = header.kind();
                let region = primitive_bounds(kind, *payload).intersect(&clip);
                tiles.add(region);
                if kind == Some(PrimKind::BackdropEffect) && !region.is_empty() {
                    self.backdrop.push(region);
                }
                if sources.insert(source)
                    && let Some(bounds) = window.devtools_node_bounds(source).map(|bounds| bounds.intersect(&viewport))
                    && !bounds.is_empty()
                {
                    self.chunks.push(Chunk { target: Some(tree.guard(source)), bounds, reused });
                }
            }
        }
        if let Some(prior) = prior {
            for &old in prior.scene.page_order().iter().skip(projection.scene.page_order().len()) {
                let region = rect(prior.scene.page_descs()[old.index() as usize].local_bounds).intersect(&viewport);
                if !region.is_empty() {
                    self.damage.push(region);
                }
            }
        } else if !viewport.is_empty() {
            self.damage.clear();
            self.damage.push(viewport);
        }
        self.overdraw = tiles.collect();
    }
}

fn same_assets(a: &GpuScene, b: &GpuScene) -> bool {
    a.textures == b.textures
        && a.fonts == b.fonts
        && a.curves.curves == b.curves.curves
        && a.curves.bands == b.curves.bands
        && a.curves.indices == b.curves.indices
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
