use super::FrameTelemetry;
use crate::model::geometry::Rect;

#[derive(Default)]
pub(super) struct PaintInspection {
    damage: Option<(u64, Vec<Rect>)>,
}

impl FrameTelemetry {
    pub fn enable_paint_inspection(&self) {
        self.0.lock().expect("frame telemetry").inspection.get_or_insert_with(PaintInspection::default);
    }

    pub fn record_inspection_damage(&self, revision: u64, damage: impl FnOnce() -> Vec<Rect>) {
        if let Some(inspection) = &mut self.0.lock().expect("frame telemetry").inspection {
            inspection.damage = Some((revision, damage()));
        }
    }

    pub fn inspection_damage(&self, revision: u64) -> Option<Vec<Rect>> {
        let history = self.0.lock().expect("frame telemetry");
        let (recorded, damage) = history.inspection.as_ref()?.damage.as_ref()?;
        (*recorded == revision).then(|| damage.clone())
    }
}
