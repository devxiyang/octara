//! Compare Vulkan optimization policies on the same physical device.

#![cfg(target_os = "linux")]

#[path = "../../octara-render/tests/support/optimizations.rs"]
mod fixture;

use octara_render::RenderOptFlags;
use octara_render_vulkan::{Device, Instance, Renderer};

#[test]
fn optimized_frames_match_the_vulkan_baseline() {
    let device = match Instance::new().and_then(|instance| Device::new(instance, None)) {
        Ok(device) => device,
        Err(error) => {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "{error}");
            eprintln!("Vulkan device unavailable: {error}");
            return;
        }
    };
    let supported = RenderOptFlags::PARTIAL_DAMAGE
        | RenderOptFlags::GRAPH_DCE_ALIASING
        | RenderOptFlags::BINDLESS_COMPACTION
        | RenderOptFlags::HOLLOW_MESH_SHADERS
        | RenderOptFlags::ANALYTIC_ZOOM_TEXT
        | RenderOptFlags::ADAPTIVE_PACING;
    let mut baseline = Renderer::with_optimizations(device.clone(), RenderOptFlags::NONE).expect("Vulkan baseline");
    let capture = |renderer: &mut Renderer, sequence: &fixture::Sequence, flags| {
        sequence
            .frames
            .iter()
            .enumerate()
            .map(|(revision, frame)| {
                let capture = renderer.capture(frame, sequence.scale, None).expect("Vulkan frame");
                sequence.check_profile(revision, flags, &capture.profile);
                capture.rgba.to_vec()
            })
            .collect::<Vec<_>>()
    };
    let sequences = fixture::sequences();
    let reference = sequences.each_ref().map(|sequence| capture(&mut baseline, sequence, RenderOptFlags::NONE));
    for flags in supported.iter().chain(std::iter::once(RenderOptFlags::ALL)) {
        let mut candidate = Renderer::with_optimizations(device.clone(), flags).expect("Vulkan candidate");
        for (sequence, reference) in sequences.iter().zip(&reference) {
            fixture::compare(sequence, reference, &capture(&mut candidate, sequence, flags), flags);
        }
    }
}
