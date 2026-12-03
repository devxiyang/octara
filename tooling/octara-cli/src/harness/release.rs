// Compiled in the generated release runner against the application's native host.

use octara_host_native::ShellError;
use std::process::ExitCode;

pub fn run(result: Result<(), ShellError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
