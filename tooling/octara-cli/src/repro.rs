use crate::{AppArgs, json_to};
use clap::{Args, Subcommand};
use octara_cli::{harness, live::Client};
use octara_inspect::{AgentCommand, AgentRequest, protocol::repro::ReproRecording};
use std::{
    fmt::Write as _,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[derive(Subcommand)]
pub(crate) enum InspectAction {
    /// Save a reproduction from the running debug application's Inspector socket.
    Record(RecordArgs),
}

impl InspectAction {
    pub(crate) fn run(self, out: &mut String) -> Result<(), String> {
        match self {
            Self::Record(args) => args.run(out),
        }
    }
}

#[derive(Args)]
pub(crate) struct RecordArgs {
    /// Local Unix socket printed by `octara dev`.
    #[arg(long)]
    connect: PathBuf,
    /// Write a new file at this path.
    #[arg(long, short, default_value = "capture.octara-repro")]
    output: PathBuf,
    /// Automatically capture when an observed frame exceeds this budget.
    #[arg(long)]
    frame_budget_ms: Option<f64>,
    /// Automatically capture when this diagnostic code occurs.
    #[arg(long)]
    diagnostic: Option<String>,
    /// Maximum wait for an automatic trigger, or time to record before a manual capture.
    #[arg(long)]
    duration_ms: Option<u64>,
}

impl RecordArgs {
    fn run(self, out: &mut String) -> Result<(), String> {
        let auto = self.frame_budget_ms.is_some() || self.diagnostic.is_some();
        let duration = Duration::from_millis(self.duration_ms.unwrap_or(if auto { 30_000 } else { 0 }));
        let mut client = Client::connect_with_timeout(&self.connect, Duration::from_secs(30))?;
        request(&mut client, AgentCommand::StartRepro { frame_budget_ms: self.frame_budget_ms, diagnostic: self.diagnostic })?;
        if !auto {
            thread::sleep(duration);
        }
        let start = Instant::now();
        loop {
            let recording = request(&mut client, AgentCommand::CaptureRepro { automatic: auto })?;
            if let Some(bytes) = recording.decode_archive()? {
                save(&self.output, &bytes)?;
                writeln!(out, "Saved {} events to {}", recording.events, self.output.display()).expect("writing to a String");
                return Ok(());
            }
            if !auto || start.elapsed() >= duration {
                return Err("no reproduction archive became available".into());
            }
            thread::sleep(Duration::from_millis(50).min(duration.saturating_sub(start.elapsed())));
        }
    }
}

fn request(client: &mut Client, command: AgentCommand) -> Result<ReproRecording, String> {
    let request = serde_json::to_string(&AgentRequest::new(None, command)).map_err(|error| error.to_string())?;
    let receipt = client.request(&request)?;
    if !receipt.ok {
        return Err(format!("{} — {}", receipt.code.as_deref().unwrap_or("INSPECT_REPRO_FAILED"), receipt.message.unwrap_or_default()));
    }
    receipt.repro.ok_or_else(|| "the Inspector did not return reproduction status".into())
}

fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let directory = path.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    file.write_all(bytes).and_then(|()| file.as_file().sync_all()).map_err(|error| format!("{}: {error}", path.display()))?;
    file.persist_noclobber(path).map_err(|error| format!("{}: {}", path.display(), error.error))?;
    Ok(())
}

#[derive(Args)]
pub(crate) struct ReplayArgs {
    #[command(flatten)]
    app: AppArgs,
    /// The `.octara-repro` archive to replay.
    archive: PathBuf,
    /// Verify this many independent replays.
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=20))]
    runs: u8,
    #[arg(long)]
    json: bool,
}

impl ReplayArgs {
    pub(crate) fn run(self, out: &mut String) -> Result<(), String> {
        let archive = self.archive.canonicalize().map_err(|error| format!("{}: {error}", self.archive.display()))?;
        let executable = harness::build(&self.app.target()?)?;
        let reply = Command::new(&executable)
            .arg("replay")
            .arg(archive)
            .arg(self.runs.to_string())
            .env_remove("OCTARA_INSPECT")
            .env_remove("OCTARA_INSPECT_BUILD")
            .env_remove("OCTARA_RESTART_STATE")
            .output()
            .map_err(|error| format!("{}: {error}", executable.display()))?;
        if !reply.status.success() {
            return Err(String::from_utf8_lossy(&reply.stderr).trim_end().to_owned());
        }
        let result: serde_json::Value = serde_json::from_slice(&reply.stdout).map_err(|error| format!("reading replay report: {error}"))?;
        if self.json {
            json_to(out, &result);
        } else {
            writeln!(out, "Verified layout, cycle receipts, and CPU reference pixels across {} replays", self.runs)
                .expect("writing to a String");
        }
        Ok(())
    }
}
