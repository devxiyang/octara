//! Device-free descriptors and geometry for custom paint.

use super::batch::Paint;
use octara_model::capture::PaintSample;
use octara_model::custom::{CustomComputePass, CustomPass, CustomPassMode};
use octara_model::geometry::Rect;
use octara_model::identity::NodeId;
use octara_model::paint::{CustomPaint, PaintInput, PaintProgram};
use std::time::Duration;

pub struct CustomPassPaint {
    pub program: PaintProgram,
    pub source: NodeId,
    pub size: [u32; 2],
    pub input: PaintInput,
    pub rect: Rect,
    pub radius: [f32; 4],
    pub sampled_at: Option<Duration>,
}

impl CustomPassPaint {
    /// The dispatch contract authored for this scoped Tier-3 pass, if any.
    pub fn compute(&self) -> Option<CustomComputePass> {
        self.program.downcast_ref::<CustomPass>()?.compute()
    }

    pub fn from_custom(
        paint: &CustomPaint,
        fallback: Paint,
        mode: CustomPassMode,
        scale: f32,
        sample: Option<PaintSample>,
        max_dimension: u32,
    ) -> Option<Self> {
        let size = canvas_size(fallback.rect, max_dimension)?;
        let (rect, radius, sampled_at) = if mode == CustomPassMode::Retained {
            let Rect { w, h, .. } = paint.fallback.rect;
            (Rect::new(0.0, 0.0, w, h), paint.fallback.radius, None)
        } else {
            let [x, y, w, h] = fallback.rect.map(|value| value / scale);
            (Rect::new(x, y, w, h), fallback.radius.map(|radius| radius / scale), sample.map(|sample| sample.sampled_at))
        };
        Some(Self {
            program: paint.program.clone(),
            source: paint.fallback.source,
            size,
            input: paint.input.clone(),
            rect,
            radius,
            sampled_at,
        })
    }
}

pub(crate) fn canvas_size(rect: [f32; 4], max: u32) -> Option<[u32; 2]> {
    let [x, y, width, height] = rect;
    let size = [width.ceil(), height.ceil()];
    (x.is_finite() && y.is_finite() && size.into_iter().all(|axis| axis >= 1.0 && axis <= max as f32)).then(|| size.map(|axis| axis as u32))
}

pub(crate) const CANVAS_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) fn rgba_bytes([width, height]: [u32; 2]) -> u64 {
    // The shared canvas and transition working format uses four 16-bit channels.
    (u64::from(width) * u64::from(height)).saturating_mul(8)
}

pub(crate) fn can_retain_custom_pass(size: [u32; 2]) -> bool {
    rgba_bytes(size) <= CANVAS_BYTES
}
