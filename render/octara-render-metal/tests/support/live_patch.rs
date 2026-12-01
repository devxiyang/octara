use super::{Metal, PaintOutcome, PaintSample, Size, autoreleasepool};
use octara::{App, PaintInput, Styled, WindowOptions, WindowRuntime, WindowViewport, el};
use octara_inspect::protocol::{Capture, devtools::LivePatch};
use octara_inspect::{AgentCommand, AgentReceipt, AgentRequest, InspectHost, Inspector};
use octara_model::{capture::CaptureSource, custom::ShaderMaterial, identity::WindowId, telemetry::FrameBackend};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use octara_shader_macros::octara_shader;
use std::cell::Cell;
use std::time::{Duration, Instant};

struct GpuCapture<'a> {
    metal: Metal,
    prepare: &'a Cell<Duration>,
}

impl InspectHost for GpuCapture<'_> {
    fn supports_devtools(&self) -> bool {
        true
    }

    fn capture(&mut self, window: &WindowRuntime, source: CaptureSource, now: Duration) -> Result<Capture, String> {
        let commit = window.last_commit().ok_or("no committed frame")?;
        let sample = PaintSample { revision: commit.frame.ok_or("no frame number")?, sampled_at: now };
        let draw = commit.draw.as_deref().ok_or("no paint scene")?;
        let (picture, frame) = self.metal.capture(draw, window.options().viewport.scale, Some(sample));
        self.prepare.set(frame.profile.prepare);
        Ok(Capture { source, sample, picture, effects: frame.receipts })
    }
}

fn exchange(inspector: &mut Inspector, app: &mut App, host: &mut GpuCapture<'_>, window: WindowId, command: AgentCommand) -> AgentReceipt {
    let request = AgentRequest::new(Some(window), command);
    let receipt = inspector.exchange(app, host, &serde_json::to_vec(&request).unwrap());
    let receipt = serde_json::from_slice(&receipt).unwrap();
    octara_inspect::conformance::verify_receipt(&request, &receipt).unwrap();
    receipt
}

#[test]
fn live_shader_patch_rpc_replaces_metal_pixels_and_rejects_invalid_wgsl() {
    const INITIAL: ShaderMaterial =
        ShaderMaterial::new(octara_shader!(material, "fn material(input: MaterialInput) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }"));
    autoreleasepool(|_| {
        let Some(metal) = Metal::new() else { return };
        let prepare = Cell::new(Duration::ZERO);
        let mut host = GpuCapture { metal, prepare: &prepare };
        let mut inspector = Inspector::default();
        let mut app =
            App::new(|_, _| Box::new(NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::NativeMetal)));
        let options =
            WindowOptions { viewport: WindowViewport { size: Size::new(32.0, 24.0), ..Default::default() }, ..Default::default() };
        let window = app.open_window(options, |_| el().size(16).paint(INITIAL, PaintInput::default()).test_id("preview")).unwrap();
        let mut call = |command| exchange(&mut inspector, &mut app, &mut host, window, command);
        let before = call(AgentCommand::Observe);
        let target = before.snapshot.unwrap().nodes.into_iter().find(|node| node.test_id.as_deref() == Some("preview")).unwrap().target;
        let patch = |wgsl| AgentCommand::LivePatch { patch: LivePatch::Shader { target, wgsl } };
        let capture = |receipt: AgentReceipt, color| {
            assert!(receipt.ok, "{receipt:?}");
            let capture = receipt.capture.unwrap();
            assert_eq!(capture.effects[0].outcome, PaintOutcome::Rendered);
            assert_eq!(capture.picture.pixel(8, 8), Some(color));
        };
        let capture_command = || AgentCommand::Capture { source: CaptureSource::Painted, settle_ms: 0 };
        capture(call(capture_command()), [255, 0, 0, 255]);
        let edits = [[0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 255, 255], [0, 255, 255, 255], [255, 255, 255, 255], [255, 255, 0, 255]];
        let shaders = edits.map(|color| {
            let [r, g, b, _] = color.map(|channel| channel / 255);
            // The uniform branch also varies the compiled source across test processes.
            let salt = std::process::id();
            let source = format!(
                "fn material(input: MaterialInput) -> vec4f {{
                    if u32(input.params.w) == {salt}u {{ return vec4f(0.25); }}
                    return vec4f({r}.0, {g}.0, {b}.0, 1.0);
                }}"
            );
            (source, color)
        });
        let mut last_frame = None;
        for (ordinal, (source, color)) in shaders.iter().enumerate() {
            let start = Instant::now();
            let receipt = call(patch(source.clone()));
            let rpc = start.elapsed();
            assert!(receipt.ok && receipt.progress.settled, "{receipt:?}");
            last_frame = receipt.progress.committed_frame;
            capture(call(capture_command()), *color);
            let total = start.elapsed();
            eprintln!("unique shader edit {}: RPC {rpc:?}, Metal prepare {:?}, readback total {total:?}", ordinal + 1, prepare.get());
        }
        let rejected = call(patch("fn material(input: MaterialInput) -> vec4f { return input.uv; }".into()));
        assert!(!rejected.ok);
        assert_eq!(rejected.code.as_deref(), Some("INSPECT_SHADER_PATCH"));
        assert_eq!(rejected.progress.committed_frame, last_frame);
        capture(call(capture_command()), *edits.last().unwrap());

        let cached = shaders
            .iter()
            .take(2)
            .cycle()
            .take(8)
            .map(|(source, color)| {
                let start = Instant::now();
                let receipt = call(patch(source.clone()));
                assert!(receipt.ok && receipt.progress.settled, "{receipt:?}");
                capture(call(capture_command()), *color);
                start.elapsed()
            })
            .min()
            .unwrap();
        eprintln!("cached shader edit through Metal readback: {cached:?}");
        assert!(cached < Duration::from_millis(50), "fastest cached shader edit through Metal readback took {cached:?}");
    });
}
