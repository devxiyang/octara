// Compiled only into the GPU-free software screenshot runner.

#[derive(Deserialize)]
struct SoftwareCaptureOptions {
    #[serde(flatten)]
    window: WindowOverrides,
    window_id: Option<u64>,
    settle_ms: u64,
}

fn capture_software(
    startup: fn() -> AppDefinition,
    options: SoftwareCaptureOptions,
    destination: &std::path::Path,
) -> Result<bool, Box<dyn std::error::Error>> {
    use octara_inspect::protocol::{SoftwareCaptureOutcome, WindowRef};

    let mut driver = HeadlessDriver::default();
    startup().launch_with_window_options(driver.app_mut(), None, |window| options.window.apply(window))?;
    let request = AgentRequest {
        window: options.window_id.map(WindowRef),
        ..AgentRequest::new(None, AgentCommand::CaptureSoftware { settle_ms: options.settle_ms })
    };
    let reply = driver.execute(request);
    if !reply.ok {
        return Err(format!(
            "{} {}",
            reply.code.as_deref().unwrap_or("software capture failed"),
            reply.message.as_deref().unwrap_or("the host returned no details")
        )
        .into());
    }
    let capture = reply.software_capture.ok_or("the host did not return a software capture")?;
    let (picture, unsupported) = match capture.outcome {
        SoftwareCaptureOutcome::Complete { picture } => (picture, Vec::new()),
        SoftwareCaptureOutcome::Partial { picture, unsupported } => (picture, unsupported),
    };
    let mut encoder = png::Encoder::new(std::fs::File::create(destination)?, picture.width(), picture.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(picture.rgba())?;
    writer.finish()?;
    println!("{}", serde_json::to_string(&unsupported)?);
    Ok(unsupported.is_empty())
}
