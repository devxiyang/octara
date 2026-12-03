//! Logical geometry for input delivery before a headless publication.

use super::geometry::{Geometry, GeometryInputs};
use super::{NativeEngine, SampleStamp, ScrollbarFocus};
use octara_core::model::{identity::TreeRev, telemetry::FrameBackend};
use octara_core::tree::Tree;
use std::{cell::RefCell, time::Duration};

#[derive(Default)]
pub(in crate::native) struct QueryCache(RefCell<Option<QuerySample>>);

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
        self.frame_backend == FrameBackend::DstHeadless
    }

    pub(in crate::native) fn logical_input<R>(&self, tree: &Tree, now: Duration, query: impl FnOnce(&Geometry) -> R) -> Option<R> {
        let frame = self.latest.as_ref().filter(|frame| frame.tree == tree.id())?;
        let stamp = SampleStamp { tree: tree.id(), native_revision: frame.number, epoch: self.epoch(), sampled_at: now };
        let key = QueryKey { stamp, tree_revision: tree.revision(), scrollbar_focus: self.scrollbar_focus };
        let build = || {
            let mut motion = self.direct.as_ref().map_or_else(Default::default, |state| state.motion.clone());
            Geometry::sample(
                GeometryInputs {
                    tree,
                    layout: &self.layout,
                    text: &self.text,
                    interaction: &self.interaction,
                    viewport: frame.viewport,
                    now,
                    committed_at: frame.sampled_at,
                    interval: self.frame_interval.unwrap_or(Duration::from_nanos(16_666_667)),
                    reduced_motion: self.config.reduced_motion,
                    scrollbar_focus: self.scrollbar_focus,
                },
                &mut motion,
            )
        };
        if self.layout.geometry_is_staged() {
            return Some(query(&build()));
        }
        let mut cache = self.query_cache.0.borrow_mut();
        if cache.as_ref().is_none_or(|sample| sample.key != key) {
            *cache = Some(QuerySample { key, geometry: build() });
        }
        Some(query(&cache.as_ref().expect("sampled input geometry").geometry))
    }
}
