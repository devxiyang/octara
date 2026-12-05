#![cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]

#[path = "frame_capture/visual.rs"]
mod visual;

#[path = "frame_capture/assets.rs"]
mod assets;

#[path = "frame_capture/scrollbars.rs"]
mod scrollbars;

#[path = "frame_capture/atlas.rs"]
mod atlas;

#[path = "frame_capture/text.rs"]
mod text;

#[path = "frame_capture/color_glyph.rs"]
mod color_glyph;

#[path = "frame_capture/colors.rs"]
mod colors;

#[path = "frame_capture/custom.rs"]
mod custom;

use octara_core::model::capture::Picture;
use octara_inspect::driver::PaintedCapture;
use octara_render::frame::{
    FrameView,
    assets::{FrameAssets, PreparedFrameAssets},
};
use std::sync::{Arc, Mutex};

static ATLAS_TEST: Mutex<()> = Mutex::new(());

#[cfg(target_os = "macos")]
use octara_render_metal::{GpuContext, MetalFrameSession as Session, SubmitBackend};
#[cfg(any(target_os = "linux", target_os = "windows"))]
use octara_render_vulkan::{GpuContext, VulkanError, VulkanFrameCapture as Session};

#[cfg(target_os = "macos")]
fn for_each_device(test: impl Fn(Arc<GpuContext>)) {
    objc2::rc::autoreleasepool(|_| {
        for backend in [SubmitBackend::Metal3, SubmitBackend::Metal4] {
            if backend == SubmitBackend::Metal4 && !SubmitBackend::metal4_available() {
                continue;
            }
            match GpuContext::system_default_frame_with_backend(backend) {
                Ok(context) => test(context),
                Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {}
                Err(error) => panic!("{error}"),
            };
        }
    });
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn for_each_device(test: impl Fn(Arc<GpuContext>)) {
    match GpuContext::headless_frame() {
        Ok(context) => test(context),
        Err(VulkanError::Unsupported(_)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {}
        Err(error) => panic!("{error}"),
    };
}

fn run_captures(test: impl Fn(&mut PaintedCapture)) {
    for_each_provider(|mut provider| test(&mut provider));
}

fn for_each_provider(test: impl Fn(PaintedCapture)) {
    for_each_device(|context| test(provider(context)));
}

fn provider(context: Arc<GpuContext>) -> PaintedCapture {
    let mut session = Session::new(context).unwrap();
    PaintedCapture::new(move |view, assets| capture(&mut session, view, assets))
}

fn capture(session: &mut Session, view: FrameView<'_>, assets: &FrameAssets) -> Result<Picture, String> {
    #[cfg(target_os = "macos")]
    let result = session.capture(view, assets);
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let result = {
        let [width, height] = view.header.viewport_px;
        let (width, height) = octara_render::pixels::dimensions((width, height), 1.0)?;
        session.capture(view, assets, width, height, [0.0; 4])
    };
    result.map_err(|error| error.to_string())
}

fn capture_prepared(session: &mut Session, view: FrameView<'_>, assets: PreparedFrameAssets) -> Result<Picture, String> {
    #[cfg(target_os = "macos")]
    let result = session.capture_prepared(view, assets);
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let result = {
        let [width, height] = view.header.viewport_px;
        let (width, height) = octara_render::pixels::dimensions((width, height), 1.0)?;
        session.capture_prepared(view, assets, width, height, [0.0; 4])
    };
    result.map_err(|error| error.to_string())
}

#[test]
fn isolated_groups_apply_opacity_once() {
    run_captures(visual::isolated_group);
}

#[test]
fn perceptual_gradients_and_sdr_gamut_mapping_match_software() {
    for_each_device(colors::gradient_parity);
}

#[cfg(target_os = "macos")]
#[test]
fn themed_p3_and_edr_survive_linear_metal_readback() {
    for_each_device(colors::linear_p3);
}

#[test]
fn nested_rotated_rounded_clips_do_not_leak_coarse_bounds() {
    run_captures(|provider| visual::nested_rotated_clips(provider, 0));
}

#[test]
fn each_backdrop_blur_reads_the_prefix_of_its_target() {
    run_captures(visual::interleaved_backdrop_blurs);
}

#[test]
fn unchanged_draw_geometry_uses_current_clip_bounds() {
    run_captures(visual::clip_replacement);
}

#[test]
fn fractional_text_is_order_independent_and_font_replacement_invalidates() {
    run_captures(assets::font_replacement);
}

#[test]
fn analytic_vectors_have_no_rays_and_close_contours_implicitly() {
    run_captures(assets::icons_and_implicit_closure);
}

#[test]
fn image_above_a_native_cutout_survives_occlusion() {
    run_captures(assets::image_and_cutout);
}

#[test]
fn sampled_two_axis_scrollbars_remain_visible_without_an_idle_tick() {
    run_captures(scrollbars::sampled_two_axis_scrollbars);
}

#[test]
fn atlas_is_shared_across_sessions_and_recovers_from_cancel_and_critical_pressure() {
    let _atlas = ATLAS_TEST.lock().unwrap();
    for_each_device(|context| {
        let assets = context.frame_assets(1);
        let mut first = Session::new(context.clone()).unwrap();
        let mut second = Session::new(context).unwrap();
        atlas::cancelled_producer_and_pressure(
            &assets,
            |view, assets| capture_prepared(&mut first, view, assets),
            |view, assets| capture_prepared(&mut second, view, assets),
        );
    });
}

#[test]
fn inspect_captures_multiple_commits_and_a_resized_surface() {
    use octara::{prelude::*, runtime::Input};
    use octara_core::model::{capture::CaptureSource, input::HostReply};
    use octara_inspect::{AgentCommand, AgentRequest, HeadlessDriver};
    use octara_pipeline::NativeEngineConfig;

    for_each_provider(|provider| {
        let viewport = WindowViewport { size: Size::new(30.0, 20.0), scale: 1.0, ..Default::default() };
        let options = WindowOptions { viewport: viewport.clone(), ..Default::default() };
        let config = NativeEngineConfig { transparent_window: true, ..Default::default() };
        let mut driver = HeadlessDriver::new(config).with_capture(provider);
        let blue = driver.app_mut().build(|build| build.signal(false)).unwrap();
        let window = driver
            .app_mut()
            .open_window(options, move |_| {
                hstack()
                    .width(12)
                    .height(10)
                    .background(move |read: &mut ReadCx<'_>| if read.get(blue) { rgb(0x0000ff) } else { rgb(0xff0000) })
            })
            .unwrap();
        let request = || AgentRequest::new(Some(window), AgentCommand::Capture { source: CaptureSource::Painted, settle_ms: 0 });
        let first = driver.execute(request()).capture.unwrap();
        visual::check_pixel(&first.picture, 3, 3, [255, 0, 0, 255], 0);
        visual::check_pixel(&first.picture, 21, 10, [0; 4], 0);

        driver.app_mut().update(|write| write.set(blue, true)).unwrap();
        let next = driver.execute(request()).capture.unwrap();
        assert!(next.sample.revision > first.sample.revision);
        visual::check_pixel(&next.picture, 3, 3, [0, 0, 255, 255], 0);

        let resized = WindowViewport { size: Size::new(24.5, 21.0), scale: 2.0, ..viewport };
        driver.dispatch(window, Input::Host(HostReply::ViewportChanged(resized))).unwrap();
        let third = driver.execute(request()).capture.unwrap();
        assert!(third.sample.revision > next.sample.revision);
        assert_eq!((third.picture.width(), third.picture.height()), (49, 42));
        visual::check_pixel(&third.picture, 20, 16, [0, 0, 255, 255], 0);
        visual::check_pixel(&third.picture, 30, 16, [0; 4], 0);
    });
}

#[test]
fn a_backdrop_inside_a_group_reads_that_group_by_default() {
    run_captures(visual::backdrop_uses_current_group_unless_parent_is_requested);
}

#[test]
fn gpu_keeps_full_width_clip_and_transform_indices() {
    run_captures(visual::large_clip_and_transform_indices);
}

#[test]
fn an_unsupported_custom_pass_fails_and_preserves_capture_session() {
    run_captures(custom::unsupported_custom_pass);
}

#[cfg(target_os = "macos")]
#[test]
fn scoped_custom_pass_computes_and_draws_between_ordinary_spans() {
    run_captures(custom::metal_compute_and_graphics);
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[path = "frame_capture/custom_vulkan.rs"]
mod custom_vulkan;

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
fn scoped_custom_pass_computes_and_draws_between_ordinary_spans() {
    for_each_device(|context| {
        if !context.frame_capabilities().compute && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() {
            return;
        }
        custom_vulkan::compute_and_graphics(&mut provider(context));
    });
}

#[test]
fn deep_rotated_clip_spill_preserves_both_ends_of_the_chain() {
    run_captures(|provider| visual::nested_rotated_clips(provider, 8));
}

#[test]
fn a_tinted_backdrop_can_skip_filtering() {
    run_captures(visual::tinted_backdrop_without_filter);
}

#[test]
fn text_coverage_compensation_matches_the_software_reference() {
    for_each_device(text::compare_contrast);
}

#[test]
fn atlas_text_compensates_filtered_coverage_without_rewriting_glyph_cells() {
    let _atlas = ATLAS_TEST.lock().unwrap();
    for_each_device(atlas::contrast);
}

#[test]
fn cpu_glyph_masks_match_software_and_upload_only_on_a_cache_miss() {
    let _atlas = ATLAS_TEST.lock().unwrap();
    for_each_device(atlas::cpu_masks_upload_once);
}

#[test]
fn color_glyph_images_match_the_software_reference() {
    for_each_device(color_glyph::same_pixels);
}
