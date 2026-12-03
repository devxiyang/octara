//! Application memory pressure and policies for discardable cache entries.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::model::telemetry::CpuTimer;

/// The host's current demand for reclaiming discardable memory.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// Order for reclaiming discardable entries. Live views retain their own references.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum CachePriority {
    ChunkPlans,
    Documents,
    Shapes,
    Assets,
    ParkedRows,
    Atlases,
    GpuResidency,
}

impl CachePriority {
    pub const ALL: [Self; 7] =
        [Self::ChunkPlans, Self::Documents, Self::Shapes, Self::Assets, Self::ParkedRows, Self::Atlases, Self::GpuResidency];
}

/// Capacity in the cache's natural unit, such as bytes or completed entries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheBudget {
    normal: usize,
    warning: usize,
    critical: usize,
}

impl CacheBudget {
    pub const fn new(normal: usize, warning: usize, critical: usize) -> Self {
        assert!(normal >= warning && warning >= critical);
        Self { normal, warning, critical }
    }

    /// Keep half of the normal budget at warning and only live data at critical.
    pub const fn reclaimable(normal: usize) -> Self {
        Self::new(normal, normal / 2, 0)
    }

    pub const fn limit(self, pressure: MemoryPressure) -> usize {
        match pressure {
            MemoryPressure::Normal => self.normal,
            MemoryPressure::Warning => self.warning,
            MemoryPressure::Critical => self.critical,
        }
    }
}

/// A shared allowance for eviction work in a runtime or device-worker pass.
pub struct CacheTrim<'a> {
    pressure: MemoryPressure,
    remaining: usize,
    timer: Option<CpuTimer>,
    drop_handler: Option<&'a dyn Fn(Box<dyn Send>)>,
}

impl<'a> CacheTrim<'a> {
    pub const NORMAL_TIME: Duration = Duration::from_micros(150);
    pub const NORMAL_STEPS: usize = 16;

    /// Real-time hosts use a wall-clock deadline in addition to the work limit.
    /// Virtual-clock execution uses the same fixed allowance on every replay.
    pub fn new(pressure: MemoryPressure, realtime: bool) -> Self {
        let bounded = pressure == MemoryPressure::Normal;
        Self {
            pressure,
            remaining: if bounded { Self::NORMAL_STEPS } else { usize::MAX },
            timer: (bounded && realtime).then(CpuTimer::start),
            drop_handler: None,
        }
    }

    pub const fn pressure(&self) -> MemoryPressure {
        self.pressure
    }

    pub fn exhausted(&self) -> bool {
        self.remaining == 0 || self.timer.and_then(CpuTimer::elapsed).is_some_and(|elapsed| elapsed >= Self::NORMAL_TIME)
    }

    /// Reserve work for at most one eviction or a bounded candidate search.
    pub fn step(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.remaining -= 1;
        true
    }

    /// Uses a host-supplied background destruction queue for detached values.
    pub fn with_drop_handler(mut self, handler: &'a dyn Fn(Box<dyn Send>)) -> Self {
        self.drop_handler = Some(handler);
        self
    }

    pub fn defer_drop(&self, value: impl Send + 'static) {
        if let Some(handler) = self.drop_handler {
            handler(Box::new(value));
        }
    }
}

/// An application cache whose discarded entries are safe to rebuild.
pub trait ManagedCache: Send + Sync {
    fn priority(&self) -> CachePriority;
    fn trim(&self, trim: &mut CacheTrim);
}
