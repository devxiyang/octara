//! Public geometry, residency, and rendering options for virtual lists.

use super::{ExtentCache, MeasureHeight, MountBudget, PrefetchHint};
use crate::view::El;
use octara_core::model::identity::LogicalGroupKey;
use octara_core::runtime::{BuildCx, graph::list::RowSignal};
use std::{fmt, sync::Arc};

type Placeholder<K, T> = dyn Fn(&mut BuildCx<'_>, &K, RowSignal<T>) -> El;
type Prefetch<K> = dyn Fn(&mut BuildCx<'_>, &PrefetchHint<K>);
type RowLabel<K> = dyn Fn(&K) -> String;
pub(super) type LogicalGroup<K> = dyn Fn(&K) -> LogicalGroupKey;

/// Selectable text and optional original Markdown for a complete virtual row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtualRowText {
    pub plain: String,
    pub markdown: Option<String>,
}

/// Geometry, residency, and mount settings for a vertical virtual viewport.
pub struct VirtualOptions<K, T> {
    /// Fallback estimated height for a row with no measurement or content estimate.
    pub estimated_row_height: f32,
    /// Extra viewport heights to keep resident on either side at rest.
    pub prefetch_viewports: f32,
    /// Maximum number of detached row subtrees kept alive for reuse.
    pub park_capacity: usize,
    /// Offscreen build budget. By default it follows the current display cadence.
    pub mount_budget: Option<MountBudget>,
    /// Scroll speed in logical pixels per second above which to defer rich row builds.
    pub fast_fling_threshold: f32,
    /// Optional height oracle evaluated against the current logical viewport width.
    ///
    /// Returns the row's border-box height, including any internal spacing. A
    /// nonpositive or nonfinite result uses `estimated_row_height`.
    pub measure_height: Option<Arc<MeasureHeight<K, T>>>,
    /// Optional persistent row measurements and scroll position for this list.
    pub extent_cache: Option<ExtentCache<K>>,
    /// Optional lightweight rendering for rows first mounted during a fast scroll.
    pub placeholder: Option<Arc<Placeholder<K, T>>>,
    /// Optional callback receiving the ordered offscreen prefetch keys.
    pub on_prefetch: Option<Arc<Prefetch<K>>>,
    /// Describes the row key in selection metadata.
    pub row_label: Option<Arc<RowLabel<K>>>,
    /// Groups flattened rows into a logical document or turn.
    pub logical_group: Option<Arc<LogicalGroup<K>>>,
    /// Offer source Markdown for a complete row or the rows touched by a multi-row selection.
    pub markdown_copy: bool,
}

impl<K, T> Default for VirtualOptions<K, T> {
    fn default() -> Self {
        Self {
            estimated_row_height: 32.0,
            prefetch_viewports: 0.5,
            park_capacity: 12,
            mount_budget: None,
            fast_fling_threshold: 2_500.0,
            measure_height: None,
            extent_cache: None,
            placeholder: None,
            on_prefetch: None,
            row_label: None,
            logical_group: None,
            markdown_copy: false,
        }
    }
}

impl<K, T> Clone for VirtualOptions<K, T> {
    fn clone(&self) -> Self {
        Self {
            measure_height: self.measure_height.clone(),
            placeholder: self.placeholder.clone(),
            on_prefetch: self.on_prefetch.clone(),
            row_label: self.row_label.clone(),
            logical_group: self.logical_group.clone(),
            ..*self
        }
    }
}

impl<K, T> fmt::Debug for VirtualOptions<K, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VirtualOptions")
            .field("estimated_row_height", &self.estimated_row_height)
            .field("prefetch_viewports", &self.prefetch_viewports)
            .field("park_capacity", &self.park_capacity)
            .field("mount_budget", &self.mount_budget)
            .field("fast_fling_threshold", &self.fast_fling_threshold)
            .finish_non_exhaustive()
    }
}

impl<K, T> PartialEq for VirtualOptions<K, T> {
    fn eq(&self, other: &Self) -> bool {
        self.estimated_row_height == other.estimated_row_height
            && self.prefetch_viewports == other.prefetch_viewports
            && self.park_capacity == other.park_capacity
            && self.mount_budget == other.mount_budget
            && self.fast_fling_threshold == other.fast_fling_threshold
            && self.extent_cache == other.extent_cache
            && same_callback(&self.measure_height, &other.measure_height)
            && same_callback(&self.placeholder, &other.placeholder)
            && same_callback(&self.on_prefetch, &other.on_prefetch)
            && same_callback(&self.row_label, &other.row_label)
            && same_callback(&self.logical_group, &other.logical_group)
            && self.markdown_copy == other.markdown_copy
    }
}

fn same_callback<F: ?Sized>(left: &Option<Arc<F>>, right: &Option<Arc<F>>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

impl<K, T> VirtualOptions<K, T> {
    pub fn measure_height(mut self, measure: impl Fn(&K, &T, f32) -> f32 + 'static) -> Self {
        self.measure_height = Some(Arc::new(measure));
        self
    }

    pub fn extent_cache(mut self, cache: ExtentCache<K>) -> Self {
        self.extent_cache = Some(cache);
        self
    }

    pub fn placeholder(mut self, build: impl Fn(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static) -> Self {
        self.placeholder = Some(Arc::new(build));
        self
    }

    pub fn on_prefetch(mut self, prefetch: impl Fn(&mut BuildCx<'_>, &PrefetchHint<K>) + 'static) -> Self {
        self.on_prefetch = Some(Arc::new(prefetch));
        self
    }

    pub fn row_label(mut self, label: impl Fn(&K) -> String + 'static) -> Self {
        self.row_label = Some(Arc::new(label));
        self
    }

    pub fn logical_group(mut self, group: impl Fn(&K) -> LogicalGroupKey + 'static) -> Self {
        self.logical_group = Some(Arc::new(group));
        self
    }

    pub fn markdown_copy(mut self) -> Self {
        self.markdown_copy = true;
        self
    }
}
