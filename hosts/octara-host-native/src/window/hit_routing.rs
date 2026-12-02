//! Match native hit tests to the Metal spatial readback for the completed frame.

use crate::os::{NativeSurfaceSession, OsWindow};
use octara_model::geometry::Point;
use octara_pipeline::GpuProjection;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

type Projections = [Option<(u64, Arc<GpuProjection>)>; 2];

#[derive(Default)]
pub(super) struct HitRouting(Rc<RefCell<Projections>>);

impl HitRouting {
    pub(super) fn install(&self, os: &mut dyn OsWindow, surface: &NativeSurfaceSession) {
        self.0.borrow_mut().fill(None);
        let surface = surface.clone();
        let projections = self.0.clone();
        os.set_native_hit_test(Box::new(move |point: Point| {
            surface
                .with_completed_spatial(|frame, world| {
                    projections.borrow()[(frame & 1) as usize]
                        .as_ref()
                        .is_some_and(|(index, projection)| *index == frame && projection.native_cutout_at(world, point).is_some())
                })
                .unwrap_or(false)
        }));
    }

    pub(super) fn record(&self, frame: u64, projection: Arc<GpuProjection>) {
        self.0.borrow_mut()[(frame & 1) as usize] = Some((frame, projection));
    }
}
