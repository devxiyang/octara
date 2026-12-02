//! Scope hit tests and accessibility geometry to completed GPU spatial slots.

use crate::os::{NativeSurfaceSession, OsWindow};
use octara_gpu::SurfaceSession;
use octara_pipeline::NativePublication;

pub(super) fn install(os: &mut dyn OsWindow, surface: &NativeSurfaceSession, publication: &NativePublication) {
    publication.set_world_reader(surface.spatial_reader());
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let publication = publication.clone();
        let surface = surface.clone();
        os.set_native_hit_test(Box::new(move |point| {
            surface
                .with_completed_spatial(|_, world, _| {
                    publication.with_gpu_scene(|projection, _| projection.native_cutout_at(world, point).is_some()).unwrap_or(false)
                })
                .unwrap_or(false)
        }));
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = os;
}
