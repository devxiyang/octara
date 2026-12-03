//! Native pointer routing against the last submitted frame's geometry.

use crate::os::OsWindow;
use octara_core::model::identity::FrameStamp;
use octara_pipeline::{FramePublication, NativeHitRegions};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
pub(super) struct HitRegions {
    frame: Option<FrameStamp>,
    regions: Rc<RefCell<Option<NativeHitRegions>>>,
}

impl HitRegions {
    pub(super) fn install(os: &mut dyn OsWindow) -> Self {
        let hits = Self::default();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let regions = Rc::downgrade(&hits.regions);
            os.set_native_hit_test(Box::new(move |point| {
                regions.upgrade().is_some_and(|regions| {
                    regions.try_borrow().is_ok_and(|regions| regions.as_ref().is_some_and(|regions| regions.native_at(point).is_some()))
                })
            }));
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = os;
        hits
    }

    pub(super) fn update(&mut self, stamp: FrameStamp, publication: &FramePublication) {
        if self.frame != Some(stamp) {
            self.frame = Some(stamp);
            self.regions.replace(Some(publication.native_hit_regions().clone()));
        }
    }
}
