//! Logical geometry for input delivery before a headless publication.

use super::geometry::{Geometry, GeometryInputs};
use super::{NativeEngine, SampleStamp, ScrollbarFocus};
use octara_core::model::{
    geometry::WindowViewport,
    identity::{TreeId, TreeRev},
    telemetry::FrameBackend,
};
use octara_core::tree::Tree;
use std::{cell::RefCell, time::Duration};

#[derive(Default)]
pub(in crate::native) struct QueryCache {
    staged: Option<Projection>,
    sample: RefCell<Option<QuerySample>>,
}

struct Projection {
    tree: TreeId,
    viewport: WindowViewport,
    at: Duration,
}

impl QueryCache {
    pub(in crate::native) fn stage(&mut self, tree: TreeId, viewport: WindowViewport, at: Duration) {
        self.staged = Some(Projection { tree, viewport, at });
        *self.sample.get_mut() = None;
    }

    pub(in crate::native) fn finish(&mut self) {
        self.staged = None;
        *self.sample.get_mut() = None;
    }
}

struct QuerySample {
    key: QueryKey,
    geometry: Geometry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct QueryKey {
    stamp: SampleStamp,
    tree_revision: TreeRev,
    scrollbar_focus: ScrollbarFocus,
}

impl NativeEngine {
    pub(in crate::native) fn uses_logical_input(&self) -> bool {
        matches!(self.frame_backend, FrameBackend::DstHeadless | FrameBackend::NativeProjection)
    }

    pub(in crate::native) fn logical_input<R>(&self, tree: &Tree, now: Duration, query: impl FnOnce(&Geometry) -> R) -> Option<R> {
        let (viewport, projected_at) = match &self.query_cache.staged {
            Some(projection) if projection.tree == tree.id() => (projection.viewport.clone(), projection.at),
            Some(_) => return None,
            None => {
                let frame = self.latest.as_ref().filter(|frame| frame.tree == tree.id())?;
                (frame.viewport.clone(), frame.sampled_at)
            }
        };
        let stamp = SampleStamp { tree: tree.id(), native_revision: self.frame, epoch: self.epoch(), sampled_at: now };
        let key = QueryKey { stamp, tree_revision: tree.revision(), scrollbar_focus: self.scrollbar_focus };
        let build = || {
            let mut motion = self.paint.motion.clone();
            Geometry::sample(
                GeometryInputs {
                    tree,
                    layout: &self.layout,
                    text: &self.text,
                    interaction: &self.interaction,
                    viewport,
                    now,
                    committed_at: projected_at,
                    interval: self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667)),
                    reduced_motion: self.config.reduced_motion,
                    allow_insertion: self.submitted.as_deref().is_some_and(|(stamp, _)| stamp.tree == tree.id()),
                    live_resize: self.layout.live_resize(),
                    animations: if self.query_cache.staged.is_some() { &self.pending_animations } else { &self.animations },
                    scrollbar_focus: self.scrollbar_focus,
                },
                &mut motion,
            )
        };
        let mut cache = self.query_cache.sample.borrow_mut();
        if cache.as_ref().is_none_or(|sample| sample.key != key) {
            *cache = Some(QuerySample { key, geometry: build() });
        }
        Some(query(&cache.as_ref().expect("sampled input geometry").geometry))
    }
}
