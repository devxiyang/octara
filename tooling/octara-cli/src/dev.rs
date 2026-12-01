//! Rebuild a Cargo application and relaunch it with explicit persisted state.

mod ios;
mod process;
mod sources;
mod web;

use crate::{
    AppArgs, launch, modules,
    receipt::{Receipt, digest},
};
use octara_cli::{
    harness::{self, DevPlatform},
    live::Client,
};
use octara_inspect::{AgentCommand, AgentReceipt, AgentRequest, protocol::BuildIdentity};
use std::{
    fs, io,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, ExitStatus},
    thread,
    time::{Duration, Instant},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn run(app: &AppArgs, locked: bool, web: bool, ios: bool) -> Result<ExitCode, String> {
    process::install_signal_handlers().map_err(|error| format!("handling interrupt signals: {error}"))?;
    let result = if web { web::run(app, locked) } else { run_session(app, locked, ios) };
    if let Some(signal) = process::received_signal() {
        return Ok(ExitCode::from(128 + signal as u8));
    }
    result
}

fn run_session(app: &AppArgs, locked: bool, ios: bool) -> Result<ExitCode, String> {
    let simulator = ios.then(ios::Simulator::connect).transpose()?;
    // Unix socket paths are short (104 bytes on macOS), including when Cargo's target is deep.
    let session = tempfile::Builder::new()
        .prefix("octara-dev-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .map_err(|error| format!("creating dev session: {error}"))?;
    let socket = session.path().join("inspect.sock");
    let mut target = find(app)?;
    let mut sources = sources::Sources::new(&target)?;
    eprintln!("Building {}", target.package);
    let mut running = Running::start(stage(&target, locked, simulator.as_ref())?, &target, &socket, None, simulator.as_ref())?;
    let result = (|| {
        running.ready(&socket)?;
        eprintln!("Inspector socket {}", socket.display());
        while process::received_signal().is_none() {
            if let Some(status) = running.process.status()? {
                return Ok(app_exit_code(status));
            }
            if let Some(change) = sources.changed()?
                && process::received_signal().is_none()
            {
                eprintln!("Rebuilding {}", target.package);
                let prepared = (|| {
                    if change.refresh_target {
                        refresh_target(app, &mut target, &mut sources)?;
                    }
                    let staged = stage(&target, locked, simulator.as_ref())?;
                    if simulator.is_none() && staged.digest == running.build.build.digest {
                        return Ok(None);
                    }
                    let state = running.snapshot(&socket, session.path())?;
                    running.shutdown(&socket)?;
                    Ok::<_, String>(Some((staged, state)))
                })();
                let (staged, state) = match prepared {
                    Ok(Some(next)) => next,
                    Ok(None) => continue,
                    Err(error) => {
                        if process::received_signal().is_none() {
                            eprintln!("Restart skipped\n{error}");
                        }
                        continue;
                    }
                };
                if process::received_signal().is_some() {
                    break;
                }
                running = Running::start(staged, &target, &socket, Some(state.path()), simulator.as_ref())?;
                running.ready(&socket)?;
                eprintln!("Restarted {} (pid {})", target.package, running.build.build.pid);
            }
        }
        Ok(ExitCode::SUCCESS)
    })();
    if let Err(error) = running.shutdown(&socket) {
        eprintln!("App shutdown failed\n{error}");
    }
    drop(running);
    session.close().map_err(|error| format!("removing dev session: {error}"))?;
    result
}

fn find(app: &AppArgs) -> Result<harness::Target, String> {
    harness::find_using(app.manifest_path.as_deref(), app.package.as_deref(), process::output)
}

fn refresh_target(app: &AppArgs, target: &mut harness::Target, sources: &mut sources::Sources) -> Result<(), String> {
    let next = find(app)?;
    if target.workspace_root != next.workspace_root || target.target_dir != next.target_dir || target.manifest_dir != next.manifest_dir {
        *sources = sources::Sources::new(&next)?;
    }
    *target = next;
    Ok(())
}

struct Staged {
    _dir: tempfile::TempDir,
    executable: PathBuf,
    digest: String,
}

fn stage_dir(target: &harness::Target) -> Result<tempfile::TempDir, String> {
    let stage_root = target.target_dir.join("octara");
    fs::create_dir_all(&stage_root).map_err(|error| format!("{}: {error}", stage_root.display()))?;
    tempfile::tempdir_in(stage_root).map_err(|error| format!("creating dev staging directory: {error}"))
}

fn stage(target: &harness::Target, locked: bool, simulator: Option<&ios::Simulator>) -> Result<Staged, String> {
    let dir = stage_dir(target)?;
    let platform = simulator.map_or(DevPlatform::Desktop, |simulator| DevPlatform::Simulator(simulator.architecture));
    let bundle = simulator
        .map(|simulator| {
            modules::for_dev(target, simulator.architecture, locked, dir.path(), process::output).map(|merged| (simulator, merged))
        })
        .transpose()?;
    let executable =
        harness::build_dev_for(target, locked, platform, process::fast_linker(), process::lock, process::output, |artifact| {
            let filename = artifact.file_name().ok_or("Cargo artifact has no filename")?;
            let destination = match bundle {
                Some((simulator, merged)) => simulator.bundle(target, merged, dir.path(), filename)?,
                None => dir.path().to_path_buf(),
            };
            let path = destination.join(filename);
            link_binary(&artifact, &path).map_err(|error| format!("staging {}: {error}", artifact.display()))?;
            Ok(path)
        })?;
    let digest = digest(&executable).map_err(|error| format!("{}: {error}", executable.display()))?;
    Ok(Staged { _dir: dir, executable, digest })
}

fn link_binary(artifact: &Path, destination: &Path) -> io::Result<()> {
    match fs::hard_link(artifact, destination) {
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            let temp = tempfile::tempdir_in(destination.parent().expect("staged binary has a directory"))?;
            let staged = temp.path().join("binary");
            fs::copy(artifact, &staged)?;
            fs::rename(staged, destination)
        }
        result => result,
    }
}

enum AppProcess {
    Desktop(process::Process),
    Simulator(ios::Running),
}

impl AppProcess {
    fn status(&mut self) -> Result<Option<ExitStatus>, String> {
        match self {
            Self::Desktop(process) => process.try_wait(),
            Self::Simulator(process) => process.alive().map(|alive| (!alive).then(|| ExitStatus::from_raw(0))),
        }
    }
}

struct Running {
    process: AppProcess,
    build: Receipt,
    _staged: Staged,
}

impl Running {
    fn start(
        staged: Staged,
        target: &harness::Target,
        socket: &Path,
        state: Option<&Path>,
        simulator: Option<&ios::Simulator>,
    ) -> Result<Self, String> {
        let (process, pid) = if let Some(simulator) = simulator {
            let process = simulator.launch(&staged, socket, state)?;
            let pid = process.pid;
            (AppProcess::Simulator(process), pid)
        } else {
            let mut command = Command::new(&staged.executable);
            command.env("OCTARA_INSPECT", socket).env("OCTARA_INSPECT_BUILD", &staged.digest).env_remove("OCTARA_RESTART_STATE");
            if let Some(state) = state {
                command.env("OCTARA_RESTART_STATE", state);
            }
            let process = process::Process::spawn(&mut command).map_err(|error| format!("{}: {error}", staged.executable.display()))?;
            let pid = process.child.id();
            (AppProcess::Desktop(process), pid)
        };
        let identity = BuildIdentity { pid, digest: staged.digest.clone() };
        let build = Receipt::new(target.package.clone(), target.entry.clone(), identity);
        Ok(Self { process, build, _staged: staged })
    }

    fn ready(&mut self, socket: &Path) -> Result<(), String> {
        launch::wait_for_inspector(socket, &self.build, || self.process.status(), || process::received_signal().is_some())
    }

    fn request(&self, socket: &Path, command: AgentCommand) -> Result<AgentReceipt, String> {
        let mut client = Client::connect_with_timeout(socket, REQUEST_TIMEOUT)?;
        let request = serde_json::to_string(&AgentRequest::new(None, command)).expect("restart request serializes");
        let response = client.request(&request)?;
        if let Some(refusal) = self.build.mismatch(&response) {
            return Err(refusal.message.unwrap_or_default());
        }
        if !response.ok {
            return Err(response.message.unwrap_or_else(|| "Inspector refused the restart command".into()));
        }
        Ok(response)
    }

    fn snapshot(&self, socket: &Path, session: &Path) -> Result<tempfile::NamedTempFile, String> {
        let response = self.request(socket, AgentCommand::ExportRestartState)?;
        let state = response.restart_state.ok_or("Inspector did not return a restart snapshot")?;
        let mut file = tempfile::NamedTempFile::new_in(session).map_err(|error| format!("creating restart snapshot: {error}"))?;
        serde_json::to_writer(&mut file, &state).map_err(|error| format!("writing restart snapshot: {error}"))?;
        Ok(file)
    }

    fn shutdown(&mut self, socket: &Path) -> Result<(), String> {
        if self.process.status()?.is_some() {
            return Ok(());
        }
        self.request(socket, AgentCommand::Shutdown)?;
        let start = Instant::now();
        while start.elapsed() < SHUTDOWN_TIMEOUT {
            if let Some(status) = self.process.status()? {
                if !status.success() {
                    return Err(format!("app exited during shutdown ({status})"));
                }
                if socket.exists() {
                    return Err(format!("app left its Inspector socket at {}", socket.display()));
                }
                return Ok(());
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err("app did not exit after the shutdown request".into())
    }
}

fn app_exit_code(status: ExitStatus) -> ExitCode {
    status.code().and_then(|code| u8::try_from(code).ok()).map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn staging_uses_the_cargo_artifacts_inode() {
        let root = tempfile::tempdir().unwrap();
        let cargo = root.path().join("cargo-artifact");
        let staged = root.path().join("staged-app");
        fs::write(&cargo, b"old binary").unwrap();
        link_binary(&cargo, &staged).unwrap();
        assert_eq!(fs::metadata(&cargo).unwrap().ino(), fs::metadata(&staged).unwrap().ino());
        let next = root.path().join("next-build");
        fs::write(&next, b"new binary").unwrap();
        fs::rename(next, cargo).unwrap();
        assert_eq!(fs::read(staged).unwrap(), b"old binary");
    }
}
