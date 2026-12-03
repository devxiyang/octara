//! Native pointer routing against the most recently completed GPU geometry.

use crate::os::OsWindow;
use octara_pipeline::{GpuProjection, NativeHitRegion};
use octara_render::abi::WorldSpatial;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
pub(super) struct HitRegions {
    frame: Option<u64>,
    regions: Rc<RefCell<Vec<NativeHitRegion>>>,
}

impl HitRegions {
    pub(super) fn install(os: &mut dyn OsWindow) -> Self {
        let hits = Self::default();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let regions = Rc::downgrade(&hits.regions);
            os.set_native_hit_test(Box::new(move |point| {
                let Some(regions) = regions.upgrade() else { return false };
                regions
                    .try_borrow()
                    .ok()
                    .and_then(|regions| regions.iter().find(|region| region.contains(point)).and_then(|region| region.native))
                    .is_some()
            }));
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = os;
        hits
    }

    pub(super) fn update(&mut self, frame: u64, projection: &GpuProjection, world: &[WorldSpatial]) {
        if self.frame == Some(frame) {
            return;
        }
        self.frame = Some(frame);
        let mut regions = self.regions.borrow_mut();
        regions.clear();
        regions.extend(projection.native_hit_regions(world));
    }
}
