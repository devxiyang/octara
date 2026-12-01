//! Native mesh and instanced rendering must agree byte for byte.

#![cfg(target_os = "linux")]

#[path = "../../octara-render/tests/support/hollow.rs"]
mod fixture;

use octara_render_vulkan::{Device, Instance, Renderer};

#[test]
fn hollow_mesh_matches_instancing() {
    let device = match Instance::new().and_then(|instance| Device::new(instance, None)) {
        Ok(device) => device,
        Err(error) => {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "{error}");
            return;
        }
    };
    let enabled = device.capabilities().mesh_shaders;
    let mut renderer = Renderer::new(device).unwrap();
    let mut rendered = Vec::new();
    for scene in fixture::scenes() {
        for scale in [1.0, 1.25] {
            let capture = renderer.capture(&scene, scale, None).unwrap();
            assert_eq!(capture.profile.mesh_batches, u32::from(enabled));
            rendered.extend(capture.rgba);
        }
    }
    fixture::compare_to_instancing(&rendered);
}
