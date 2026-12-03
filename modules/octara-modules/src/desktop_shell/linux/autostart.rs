use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use octara::module::ModuleError;

use crate::desktop_shell::DesktopShellOptions;

pub(super) fn set_enabled(options: &DesktopShellOptions, enabled: bool) -> Result<(), ModuleError> {
    let target = Autostart::resolve(options)?;
    let directory = target.user_config.join("autostart");
    fs::create_dir_all(&directory).map_err(io_error)?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(io_error)?;
    let executable = exec_argument(&target.executable)?;
    writeln!(file, "[Desktop Entry]\nType=Application\nName={}\nExec={executable}", target.id).map_err(io_error)?;
    if !enabled {
        // An explicit user override also disables an entry supplied by the
        // distribution in a lower-priority XDG configuration directory.
        writeln!(file, "Hidden=true").map_err(io_error)?;
    }
    file.as_file().sync_all().map_err(io_error)?;
    file.persist(target.path(&target.user_config)).map_err(|error| io_error(error.error))?;
    Ok(())
}

pub(super) fn is_enabled(options: &DesktopShellOptions) -> Result<bool, ModuleError> {
    let target = Autostart::resolve(options)?;
    let system = env::var_os("XDG_CONFIG_DIRS").filter(|value| !value.is_empty()).unwrap_or_else(|| "/etc/xdg".into());
    for directory in
        std::iter::once(target.user_config.clone()).chain(env::split_paths(&system)).filter(|directory| directory.is_absolute())
    {
        match fs::read_to_string(target.path(&directory)) {
            Ok(contents) => return Ok(entry_is_enabled(&contents)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(false)
}

struct Autostart {
    executable: PathBuf,
    id: String,
    user_config: PathBuf,
}

impl Autostart {
    fn resolve(options: &DesktopShellOptions) -> Result<Self, ModuleError> {
        let executable = env::current_exe().map_err(io_error)?;
        let id = options.application_id.as_deref().or_else(|| executable.file_name().and_then(|name| name.to_str()));
        let id = id.filter(|id| {
            !id.is_empty() && !matches!(*id, "." | "..") && id.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"._-".contains(&ch))
        });
        let id = id.ok_or_else(|| {
            ModuleError::InvalidArgs("Linux desktop IDs must contain only ASCII letters, digits, dots, dashes, and underscores".into())
        })?;
        let user_config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::home_dir().map(|home| home.join(".config")))
            .ok_or(ModuleError::Unavailable)?;
        let id = id.to_owned();
        Ok(Self { executable, id, user_config })
    }

    fn path(&self, config_dir: &Path) -> PathBuf {
        config_dir.join("autostart").join(format!("{}.desktop", self.id))
    }
}

fn entry_is_enabled(contents: &str) -> bool {
    let mut in_entry = false;
    let mut has_exec = false;
    let mut application = false;
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        }
        if !in_entry {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            match (key.trim(), value.trim()) {
                ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => return false,
                ("Type", "Application") => application = true,
                ("Exec", value) => has_exec = !value.is_empty(),
                _ => {}
            }
        }
    }
    application && has_exec
}

fn exec_argument(path: &Path) -> Result<String, ModuleError> {
    let path = path
        .to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .ok_or_else(|| ModuleError::InvalidArgs("the executable path cannot be represented in an autostart entry".into()))?;
    let mut quoted = String::from("\"");
    for ch in path.chars() {
        match ch {
            // The desktop-entry string escaping is interpreted before the
            // Exec command's own quoted-argument escaping.
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                quoted.push_str(r"\\");
                quoted.push(ch);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

fn io_error(error: io::Error) -> ModuleError {
    if error.kind() == io::ErrorKind::PermissionDenied {
        ModuleError::PermissionDenied
    } else {
        ModuleError::Failed(format!("Linux autostart operation failed: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_paths_are_quoted_as_one_desktop_entry_argument() {
        let path = Path::new(r#"/apps/path with space/quote"\\$%`"#);
        assert_eq!(exec_argument(path).unwrap(), r#""/apps/path with space/quote\\"\\\\\\$%%\\`""#);
        assert!(exec_argument(Path::new("/apps/bad\nExec=bad")).is_err());
    }

    #[test]
    fn hidden_and_disabled_entries_do_not_autostart() {
        assert!(entry_is_enabled("[Desktop Entry]\nType=Application\nExec=app\n[Other]\nHidden=true"));
        assert!(!entry_is_enabled("[Desktop Entry]\nType=Application\nExec=app\nHidden=true"));
        assert!(!entry_is_enabled("[Desktop Entry]\nType=Application\nExec=app\nX-GNOME-Autostart-enabled=false"));
    }
}
