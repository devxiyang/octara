use crate::{AppArgs, WindowArgs};
use octara_cli::harness;
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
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
        let mut options = self.window.options()?;
        options["window_id"] = serde_json::json!(self.window_id);
        options["settle_ms"] = serde_json::json!(self.settle_ms);
        let executable = harness::build_software(&self.app.target()?)?;

        let parent = self.output.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| format!("{}: {error}", parent.display()))?.into_temp_path();
        let reply = Command::new(&executable)
            .arg("capture")
            .arg(options.to_string())
            .arg(temporary.as_os_str())
            .output()
            .map_err(|error| format!("{}: {error}", executable.display()))?;
        if !matches!(reply.status.code(), Some(0 | 1)) {
            return Err(format!("software capture failed: {}", String::from_utf8_lossy(&reply.stderr).trim_end()));
        }
        let unsupported: Vec<String> =
            serde_json::from_slice(&reply.stdout).map_err(|error| format!("unreadable software capture result: {error}"))?;
        if reply.status.success() != unsupported.is_empty() {
            return Err("software capture status disagrees with its unsupported features".into());
        }
        temporary.persist_noclobber(&self.output).map_err(|error| format!("saving {}: {error}", self.output.display()))?;
        writeln!(out, "Wrote {}", self.output.display()).expect("writing to a String");
        if unsupported.is_empty() {
            Ok(ExitCode::SUCCESS)
        } else {
            eprintln!("partial software capture omitted {}", unsupported.join(", "));
            Ok(ExitCode::FAILURE)
        }
    }
}
