#![cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]

use octara::prelude::*;
use octara_core::model::style::Contain;
use octara_core::model::theme::{ColorToken, Font, RadiusToken, TextScale, rgb};
use octara_inspect::protocol::devtools::{LayoutProbe, LivePatch, ReactiveKind, ThemeTokens};
use octara_inspect::{AgentAction, AgentCommand, AgentReceipt, AgentRequest, HeadlessDriver, Inspector};
use std::time::{Duration, Instant};

fn inspect(driver: &mut HeadlessDriver, window: WindowId, command: AgentCommand) -> AgentReceipt {
    let command = AgentRequest::new(Some(window), command);
    let response = driver.exchange(&serde_json::to_vec(&command).unwrap());
    let receipt = serde_json::from_slice(&response).unwrap();
    octara_inspect::conformance::verify_receipt(&command, &receipt).unwrap();
    receipt
}

#[test]
fn theme_and_layout_round_trip_over_the_inspection_wire_in_under_50_ms() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), |_| {
            hstack().width(100).height(30).contain(Contain::PAINT).background(ColorToken::Accent).test_id("preview")
        })
        .unwrap();
    let before = inspect(&mut driver, window, AgentCommand::InspectDevtools);
    let target = before.snapshot.unwrap().nodes.into_iter().find(|node| node.test_id.as_deref() == Some("preview")).unwrap().target;
    let node = target.node().unwrap();
    let coverage = before.devtools.unwrap().pages.into_iter().find(|region| region.target == Some(target)).unwrap();
    assert_eq!(coverage.id, node.bits());
    assert_eq!(coverage.bounds.w, 100.0);
    let tokens = ThemeTokens {
        spacing: Some(6.0),
        colors: [("accent".into(), [17, 34, 51, 255])].into(),
        radii: [(RadiusToken::Medium, 10.0)].into(),
        typography: [(Font::Body, TextScale::new(22.0, 27.0))].into(),
    };
    for _ in 0..3 {
        let start = Instant::now();
        let theme = inspect(&mut driver, window, AgentCommand::LivePatch { patch: LivePatch::Theme { tokens: tokens.clone() } });
        assert!(theme.ok, "{theme:?}");
        assert!(start.elapsed() < Duration::from_millis(50));
        let current = driver.app().window(window).unwrap();
        let theme = current.runtime().tree().theme();
        assert_eq!(theme.get(ColorToken::Accent), rgb(0x112233));
        assert_eq!(theme.metrics.spacing, 6.0);
        assert_eq!(theme.radius_of(RadiusToken::Medium), 10.0);
        assert_eq!(theme.text_scale_of(Font::Body), TextScale::new(22.0, 27.0));
        let start = Instant::now();
        let layout = inspect(
            &mut driver,
            window,
            AgentCommand::LivePatch {
                patch: LivePatch::Layout { target, probe: Some(LayoutProbe { width: Some(140.0), ..LayoutProbe::default() }) },
            },
        );
        assert!(layout.ok, "{layout:?}");
        assert!(start.elapsed() < Duration::from_millis(50));
        assert_eq!(driver.app().window(window).unwrap().runtime().geometry(node).unwrap().rect.w, 140.0);
        let resized = inspect(&mut driver, window, AgentCommand::InspectDevtools).devtools.unwrap();
        let region = resized.pages.iter().find(|region| region.target == Some(target)).unwrap();
        assert_eq!(region.id, coverage.id);
        assert_eq!(region.bounds.w, 140.0);
        assert!(!region.reused);
        assert!(inspect(&mut driver, window, AgentCommand::LivePatch { patch: LivePatch::Layout { target, probe: None } }).ok);
        assert!(inspect(&mut driver, window, AgentCommand::LivePatch { patch: LivePatch::Theme { tokens: ThemeTokens::default() } }).ok);
        assert_eq!(driver.app().window(window).unwrap().runtime().geometry(node).unwrap().rect.w, 100.0);
        let restored = inspect(&mut driver, window, AgentCommand::InspectDevtools).devtools.unwrap();
        let region = restored.pages.iter().find(|region| region.target == Some(target)).unwrap();
        assert_eq!(region.id, coverage.id);
        assert_eq!(region.bounds.w, 100.0);
        assert!(!region.reused);
    }
    let after = inspect(&mut driver, window, AgentCommand::InspectDevtools);
    let data = after.devtools.unwrap();
    let model = data.nodes.iter().find(|model| model.target == target).unwrap();
    assert_eq!(model.border.w, 100.0);
    assert_eq!(model.contain, Contain::PAINT);
    assert!(data.pages.iter().any(|page| page.target == Some(target)));
    assert!(!after.telemetry.unwrap().frames.is_empty());
}

#[test]
fn reactive_dag_reports_early_cutoffs_and_updates_from_the_action_cycle() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), |b| {
            let value = b.signal(0u32);
            let parity = b.memo(move |r| r.get(value) % 2);
            vstack()
                .child(
                    hstack()
                        .width(130)
                        .height(40)
                        .semantic_role(SemanticRole::Button)
                        .test_id("advance")
                        .on_tap(move |w| w.update(value, |n| *n += 2)),
                )
                .child(text(move |r: &mut ReadCx<'_>| format!("Total {}", r.get(value))))
                .child(text(move |r: &mut ReadCx<'_>| format!("Parity {}", r.get(parity))))
        })
        .unwrap();
    let before = inspect(&mut driver, window, AgentCommand::InspectDevtools);
    let target = before.snapshot.unwrap().nodes.into_iter().find(|node| node.test_id.as_deref() == Some("advance")).unwrap().target;
    assert!(
        inspect(
            &mut driver,
            window,
            AgentCommand::Act { target, action: AgentAction::Semantic { action: octara_core::model::semantic::SemanticAction::Activate } }
        )
        .ok
    );
    let graph = inspect(&mut driver, window, AgentCommand::InspectDevtools).devtools.unwrap().graph;
    let cycle = graph.cycle.unwrap();
    assert!(cycle.delivered && cycle.handled);
    let node = graph.nodes.iter().find(|node| node.kind == ReactiveKind::Memo && cycle.early_cutoffs.contains(&node.id)).unwrap();
    assert!(node.sources.iter().any(|id| cycle.writes.contains(id)));
    assert!(graph.nodes.iter().any(|node| cycle.bindings.contains(&node.id) && node.target.is_some()));
}

#[test]
fn normal_inspection_cannot_submit_live_patches() {
    let mut driver = HeadlessDriver::default();
    let window = driver.app_mut().open_window(WindowOptions::default(), |_| hstack()).unwrap();
    let receipt = Inspector::default().execute(
        driver.app_mut(),
        &mut (),
        AgentRequest::new(
            Some(window),
            AgentCommand::LivePatch { patch: LivePatch::Theme { tokens: ThemeTokens { spacing: Some(20.0), ..Default::default() } } },
        ),
    );
    assert!(!receipt.ok);
    assert_eq!(receipt.code.as_deref(), Some("INSPECT_DEVTOOLS_UNAVAILABLE"));
    assert_eq!(driver.app().window(window).unwrap().runtime().tree().theme().metrics.spacing, 4.0);
}

#[test]
fn native_devtools_rejects_live_shader_edits_with_custom_pass_guidance() {
    let mut driver = HeadlessDriver::default();
    let window = driver.app_mut().open_window(WindowOptions::default(), |_| hstack().width(20).height(20).test_id("paint")).unwrap();
    let before = inspect(&mut driver, window, AgentCommand::InspectDevtools);
    let target = before.snapshot.unwrap().nodes.into_iter().find(|node| node.test_id.as_deref() == Some("paint")).unwrap().target;
    let reply = inspect(&mut driver, window, AgentCommand::LivePatch { patch: LivePatch::Shader { target, wgsl: "unused".into() } });
    assert_eq!(reply.code.as_deref(), Some("INSPECT_SHADER_PATCH"));
    assert!(reply.message.as_deref().unwrap_or_default().contains("CustomPass"));
    assert!(reply.cycle.is_none());
}

#[cfg(feature = "live-shaders")]
#[test]
fn wgsl_edits_require_a_webgpu_capability_and_replace_only_valid_materials() {
    use octara_core::model::{
        custom::{ShaderArtifact, ShaderMaterial},
        paint::PaintInput,
        telemetry::FrameBackend,
    };
    use octara_inspect::InspectHost;
    use octara_pipeline::{NativeEngine, NativeEngineConfig};

    struct WebPaintHost {
        webgpu: bool,
    }

    impl InspectHost for WebPaintHost {
        fn supports_devtools(&self) -> bool {
            true
        }

        fn supports_wgsl_patching(&self) -> bool {
            self.webgpu
        }
    }

    const INITIAL: &str = "fn material(input: MaterialInput) -> vec4f { return vec4f(0.0, 0.0, 0.0, 1.0); }";
    const EDIT: &str = "fn material(input: MaterialInput) -> vec4f { return vec4f(0.0, 0.875, 0.0, 1.0); }";
    let mut app = App::new(|_, _| Box::new(NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::WebDom)));
    let window = app
        .open_window(WindowOptions::default(), |_| {
            hstack().width(20).height(20).paint(ShaderMaterial::new(ShaderArtifact::Wgsl(INITIAL)), PaintInput::default()).test_id("shader")
        })
        .unwrap();
    let tree = app.runtime().window(window).unwrap().tree();
    let target = tree.guard(tree.test_ids("shader")[0]);
    let mut inspector = Inspector::default();
    let mut host = WebPaintHost { webgpu: false };
    let patch =
        |wgsl: &str| AgentRequest::new(Some(window), AgentCommand::LivePatch { patch: LivePatch::Shader { target, wgsl: wgsl.into() } });

    let unavailable = inspector.execute(&mut app, &mut host, patch(EDIT));
    assert_eq!(unavailable.code.as_deref(), Some("INSPECT_SHADER_PATCH"));
    assert!(unavailable.message.as_deref().unwrap_or_default().contains("WebGPU"));
    host.webgpu = true;
    let invalid = inspector.execute(&mut app, &mut host, patch("fn broken( }"));
    assert_eq!(invalid.code.as_deref(), Some("INSPECT_SHADER_PATCH"));

    let updated = inspector.execute(&mut app, &mut host, patch(EDIT));
    assert!(updated.ok, "{updated:?}");
    let tree = app.runtime().window(window).unwrap().tree();
    let paint = tree.paint(target.node().unwrap()).unwrap().custom.as_ref().unwrap();
    let material = paint.program.downcast_ref::<ShaderMaterial>().unwrap();
    assert!(material.wgsl_source().unwrap().contains("0.875"));
}
