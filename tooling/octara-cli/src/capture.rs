use crate::{AppArgs, WindowArgs, session::Session};
use octara_core::model::capture::Picture;
use octara_inspect::{
    AgentCommand,
    protocol::{SoftwareCaptureOutcome, WindowRef},
};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(clap::Args)]
pub(crate) struct CaptureArgs {
    #[command(flatten)]
    app: AppArgs,
    #[command(flatten)]
    window: WindowArgs,
    /// Use the scoped CPU renderer without loading a graphics backend.
    #[arg(long, required = true)]
    software: bool,
    /// Write the picture to a new PNG file.
    #[arg(long, short, value_name = "PNG")]
    output: PathBuf,
    /// Select a window using its id from a list_windows receipt.
    #[arg(long)]
    window_id: Option<u64>,
    /// Advance the virtual clock by this many milliseconds before capture.
    #[arg(long, default_value_t = 0)]
    settle_ms: u64,
}

impl CaptureArgs {
    pub(crate) fn run(self, out: &mut String) -> Result<ExitCode, String> {
        debug_assert!(self.software, "Clap requires the software flag");
        let mut session = Session::open_software(&self.app, &self.window)?;
        let receipt = session.command(self.window_id.map(WindowRef), AgentCommand::CaptureSoftware { settle_ms: self.settle_ms })?;
        if !receipt.ok {
            return Err(format!(
                "{} {}",
                receipt.code.as_deref().unwrap_or("software capture failed"),
                receipt.message.as_deref().unwrap_or("the host returned no details")
            ));
        }
        let capture = receipt.software_capture.ok_or("the host did not return a software capture")?;
        let (picture, unsupported) = match capture.outcome {
            SoftwareCaptureOutcome::Complete { picture } => (picture, Vec::new()),
            SoftwareCaptureOutcome::Partial { picture, unsupported } => (picture, unsupported),
        };
        write_png(&self.output, &picture)?;
        writeln!(out, "Wrote {}", self.output.display()).expect("writing to a String");
        if unsupported.is_empty() {
            Ok(ExitCode::SUCCESS)
        } else {
            eprintln!("partial software capture omitted {}", unsupported.join(", "));
            Ok(ExitCode::FAILURE)
        }
    }
}

fn write_png(path: &Path, picture: &Picture) -> Result<(), String> {
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    {
        let mut encoder = png::Encoder::new(&mut temporary, picture.width(), picture.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let failure = |error: png::EncodingError| format!("writing PNG {}: {error}", path.display());
        let mut writer = encoder.write_header().map_err(failure)?;
        writer.write_image_data(picture.rgba()).map_err(failure)?;
        writer.finish().map_err(failure)?;
    }
    temporary.persist_noclobber(path).map_err(|error| format!("saving {}: {error}", path.display()))?;
    Ok(())
}
