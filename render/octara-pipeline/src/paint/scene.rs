//! Frozen chunk manifests sampled on the host's presentation clock.

use super::chunk::{PaintNode, SampleWork, SceneSample};
use super::storage::{PaintStorage, SamplePools, SampleScratch};
use super::tracks::{ScrollTrackPlacement, Translation, caret_visible, sample_scroll_tracks};
use octara_model::frame_pacing::FrameCadence;
use octara_model::geometry::{Size, Vec2};
use octara_model::identity::EntityMap;
use octara_model::motion::TextRevealTrack;
use octara_model::paint::{ChunkRef, FrameChanges, FrameScene, PaintChunk, Part, ScrollPlacement, ScrollPlacementPool, ScrollPlacements};
use octara_model::theme::Color;
use octara_tree::{DirtyBitmap, NodeId};
use std::sync::{Arc, OnceLock};

#[derive(Debug)]
pub struct PaintScene {
    pub(super) size: Size,
    background: Color,
    pub(super) root: Option<Arc<PaintNode>>,
    scrolls: ScrollPlacements,
    pub(super) translations: Arc<[Translation]>,
    translation_end: Option<f64>,
    scroll_tracks: Arc<EntityMap<ScrollTrackPlacement>>,
    scroll_horizon: Option<f64>,
    chunks: Arc<SceneChunks>,
    changes: Option<Arc<FrameChanges>>,
}

#[derive(Debug)]
pub(super) struct SceneChunks {
    settled: Arc<[ChunkRef]>,
    blink_visible: OnceLock<Arc<[ChunkRef]>>,
    reveals: Vec<(NodeId, TextRevealTrack, Option<Color>)>,
    reveal_end: Option<f64>,
    features: u32,
}

impl PaintScene {
    pub(super) fn new(
        surface: (Size, Color),
        root: Option<Arc<PaintNode>>,
        scrolls: ScrollPlacements,
        translations: Arc<[Translation]>,
        scroll_tracks: Arc<EntityMap<ScrollTrackPlacement>>,
        previous: Option<&Self>,
        storage: &mut PaintStorage,
    ) -> Self {
        let (size, background) = surface;
        let chunks = previous.filter(|previous| same_root(previous.root.as_ref(), root.as_ref())).map_or_else(
            || {
                let mut reveals = Vec::new();
                if let Some(root) = &root {
                    root.collect_reveals(&mut reveals);
                }
                reveals.sort_unstable_by_key(|&(node, _, _)| node);
                let reveal_end = reveals.iter().filter_map(|(_, track, _)| track.rest_at()).reduce(f64::max);
                let settled = match &root {
                    Some(root) => root.settled_chunks(storage),
                    None => storage.manifests.store_slice(std::iter::empty()),
                };
                let features = settled.iter().fold(0, |features, chunk| features | chunk.chunk.feature_mask);
                storage.scene_chunks.store(SceneChunks { reveals, reveal_end, settled, features, blink_visible: OnceLock::new() })
            },
            |previous| previous.chunks.clone(),
        );
        let translation_end = translations.iter().filter_map(|translation| translation.rest_at(0.0)).reduce(f64::max);
        let scroll_horizon = scroll_tracks.values().map(|placement| placement.active.horizon_time).reduce(f64::min);
        Self { size, background, root, scrolls, translations, translation_end, scroll_tracks, scroll_horizon, chunks, changes: None }
    }

    pub(super) fn with_changes(mut self, changes: Arc<FrameChanges>) -> Self {
        self.changes = Some(changes);
        self
    }

    pub(super) fn revision(&self) -> Option<u64> {
        self.changes.as_ref().map(|changes| changes.revision)
    }

    pub(super) fn matches(
        &self,
        size: Size,
        background: Color,
        root: Option<&Arc<PaintNode>>,
        scrolls: &ScrollPlacements,
        scroll_tracks: &Arc<EntityMap<ScrollTrackPlacement>>,
    ) -> bool {
        self.size == size
            && self.background == background
            && self.scrolls.same_snapshot(scrolls)
            && Arc::ptr_eq(&self.scroll_tracks, scroll_tracks)
            && same_root(self.root.as_ref(), root)
    }

    pub(super) fn timed_at(&self, time: f64) -> bool {
        self.root.as_ref().is_some_and(|root| root.timing.timed_at(time))
            || self.translations_at(time)
            || self.scroll_horizon.is_some()
            || self.chunks.reveal_end.is_some_and(|end| time < end)
    }

    pub(crate) fn has_projected_layers(&self) -> bool {
        self.root.as_ref().is_some_and(|root| root.has_projected_layers)
    }

    pub(crate) fn input_projection_changes(&self) -> bool {
        self.scroll_horizon.is_some() || !self.translations.is_empty() || self.has_projected_layers()
    }

    pub(crate) fn flip_clips(&self, time: f64) -> DirtyBitmap {
        let mut clips = DirtyBitmap::default();
        if let Some(root) = &self.root {
            root.flip_clips(time, &mut clips);
        }
        clips
    }

    pub(crate) fn translations_at_time(&self, time: f64) -> impl Iterator<Item = (NodeId, Vec2)> + '_ {
        let active = self.translations.partition_point(|translation| translation.until.is_finite() && translation.until <= time);
        self.translations[active..].iter().filter_map(move |track| track.offset_at(time))
    }

    pub fn continuously_animated(&self, time: f64) -> bool {
        self.uses_shader_clock()
            || self.motion_end(time).is_some()
            || self.scroll_horizon.is_some_and(|horizon| time < horizon)
            || self.has_live_textures()
    }

    /// Preferred cadence for the compositor's currently active content.
    pub fn frame_cadence(&self, time: f64, reduced_motion: bool) -> FrameCadence {
        let scroll = self.scroll_horizon.is_some_and(|end| time < end);
        let spring = self.root.as_ref().and_then(|root| root.timing.spring_until).is_some_and(|end| time < end);
        if (scroll || spring) && !reduced_motion {
            FrameCadence::Interactive
        } else if (self.uses_shader_clock() || self.motion_end(time).is_some()) && !reduced_motion {
            FrameCadence::Standard
        } else if self.has_live_textures() || self.continuously_animated(time) {
            FrameCadence::Low
        } else {
            FrameCadence::Idle
        }
    }

    fn has_live_textures(&self) -> bool {
        self.chunks.features & PaintChunk::HAS_EXTERNAL != 0
    }

    pub(super) fn uses_shader_clock(&self) -> bool {
        self.chunks.features & PaintChunk::HAS_SHADER_CLOCK != 0
    }

    /// Earliest scroll synchronization time, in seconds on the presentation clock.
    pub fn scroll_horizon(&self) -> Option<f64> {
        self.scroll_horizon
    }

    pub(super) fn motion_end(&self, time: f64) -> Option<f64> {
        self.root
            .as_ref()
            .and_then(|root| root.timing.motion_until)
            .into_iter()
            .chain(self.translation_end)
            .chain(self.chunks.reveal_end)
            .reduce(f64::max)
            .filter(|&end| time < end)
    }

    fn translations_at(&self, time: f64) -> bool {
        self.translation_end.is_some_and(|end| end > time)
    }

    pub(super) fn has_persistent_translations(&self) -> bool {
        self.translations.last().is_some_and(|translation| translation.until == f64::INFINITY)
    }

    fn sample_placements(&self, time: f64, mut pool: Option<&mut ScrollPlacementPool>) -> ScrollPlacements {
        let scroll_time = self.scroll_horizon.map_or(time, |horizon| time.min(horizon));
        let mut placements = sample_scroll_tracks(&self.scrolls, &self.scroll_tracks, scroll_time, pool.as_deref_mut());
        for (node, offset) in self.translations_at_time(time) {
            let placement = Some(ScrollPlacement { offset, scrollbars: [None, None] });
            if let Some(pool) = &mut pool {
                placements.set_recycled(node, placement, pool);
            } else {
                placements.set(node, placement);
            }
        }
        placements
    }

    /// Sample the retained scene at a presentation timestamp in seconds.
    ///
    /// Scroll motion is valid up to the scroll horizon, when the runtime must
    /// reconcile and publish a fresh scene.
    pub fn sample(&self, time: f64) -> Arc<FrameScene> {
        Arc::new(self.sample_scene::<false>(time, &mut Vec::new(), None).0)
    }

    /// Sample a retained scene with the work counters for its timed nodes and child spans.
    pub fn sample_with_work(&self, time: f64) -> (Arc<FrameScene>, u64, u64) {
        let (draw, work) = self.sample_scene::<true>(time, &mut Vec::new(), None);
        (Arc::new(draw), work.nodes, work.spans)
    }

    pub(crate) fn sample_with_scratch<const COUNT: bool>(&self, time: f64, scratch: &mut SampleScratch) -> (Arc<FrameScene>, SampleWork) {
        let (draw, work) = self.sample_scene::<COUNT>(time, &mut scratch.parts, Some(&mut scratch.pools));
        (scratch.pools.scenes.store(draw), work)
    }

    fn sample_scene<const COUNT: bool>(
        &self,
        time: f64,
        parts: &mut Vec<Part>,
        mut pools: Option<&mut SamplePools>,
    ) -> (FrameScene, SampleWork) {
        let scrolls = self.sample_placements(time, pools.as_mut().map(|pools| &mut pools.scrolls));
        let mut sample = SceneSample::<COUNT> { time, work: SampleWork::default() };
        let chunks = self.root.as_ref().map_or_else(
            || self.chunks.settled.clone(),
            |root| {
                if self.scroll_horizon.is_some() && !root.timing.motion_at(time) {
                    // Scroll-only frames share their spatial topology through each caret phase.
                    if root.timing.blink_start.is_some_and(|start| caret_visible(start, time)) {
                        self.chunks.blink_visible.get_or_init(|| root.sample_chunks(&mut sample, parts, pools.as_deref_mut())).clone()
                    } else {
                        self.chunks.settled.clone()
                    }
                } else if root.timing.timed_at(time) {
                    root.sample_chunks(&mut sample, parts, pools.as_deref_mut())
                } else {
                    self.chunks.settled.clone()
                }
            },
        );
        let mut draw = FrameScene::from_chunks(self.size, self.background, chunks, scrolls);
        draw.changes.clone_from(&self.changes);
        if !self.chunks.reveals.is_empty() {
            let reveals = self.chunks.reveals.iter().map(|&(id, track, tint)| (id, track.sample(time, tint)));
            if let Some(pools) = pools {
                draw.reveals = pools.reveals.store_slice(reveals);
            } else {
                draw = draw.with_reveals(reveals.collect());
            }
        }
        (draw, sample.work)
    }
}

fn same_root(a: Option<&Arc<PaintNode>>, b: Option<&Arc<PaintNode>>) -> bool {
    a.zip(b).map_or(a.is_none() && b.is_none(), |(a, b)| Arc::ptr_eq(a, b))
}
