use octara::prelude::*;
use octara::tui::{TuiConsoleLogKey, TuiProcessHandoffKey};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_DRAFT_BYTES: u64 = 1024 * 1024;

pub(super) fn shortcut(build: &mut BuildCx<'_>, field: TextInput, draft: Binding<String>) -> TextInput {
    let Some(handoff) = build.env_key::<TuiProcessHandoffKey>() else { return field };
    let log = build.env_key::<TuiConsoleLogKey>().unwrap_or_default();
    let open = move |write: &mut WriteCx<'_>| {
        let original = write.get(draft);
        let expected = original.clone();
        let (send, mut receive) = bounded_channel(1);
        if handoff.request(Box::new(move || {
            let _ = send.send(edit(&original));
        })) {
            let log = log.clone();
            write.spawn("external draft editor", move |task| async move {
                match receive.recv().await {
                    Some(Ok(value)) => {
                        task.write(|write| {
                            if write.with(draft, |current| *current == expected) {
                                write.set(draft, value);
                            } else {
                                log.log("Draft changed while the external editor was open");
                            }
                        });
                    }
                    Some(Err(error)) => log.log(format!("External editor: {error}")),
                    None => {}
                }
            });
        } else {
            log.log("External editor request is already pending");
        }
    };
    build.on_chord(Chord { key: Key::Char('g'), modifiers: Modifiers::CTRL, platform_mod: false }, open.clone());
    field.on_command("tui.editor", open)
}

fn edit(original: &str) -> io::Result<String> {
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|editor| !editor.trim().is_empty())
        .or_else(|| std::env::var("EDITOR").ok().filter(|editor| !editor.trim().is_empty()))
        .unwrap_or_else(|| if cfg!(windows) { "notepad.exe".into() } else { "vi".into() });
    let words = shell_words::split(&editor).map_err(io::Error::other)?;
    let Some((program, args)) = words.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "editor command is empty"));
    };
    let temp = DraftDirectory::create()?;
    let path = temp.0.join("draft.md");
    OpenOptions::new().write(true).create_new(true).open(&path)?.write_all(original.as_bytes())?;
    let status = Command::new(program).args(args).arg(&path).status()?;
    if !status.success() {
        return Err(io::Error::other(format!("editor exited with {status}")));
    }
    let mut result = String::new();
    let bytes = File::open(path)?.take(MAX_DRAFT_BYTES + 1).read_to_string(&mut result)?;
    if bytes as u64 > MAX_DRAFT_BYTES {
        return Err(io::Error::other("edited draft exceeds 1 MiB"));
    }
    Ok(result)
}

struct DraftDirectory(PathBuf);

impl DraftDirectory {
    fn create() -> io::Result<Self> {
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("octara-draft-{}-{timestamp}-{serial}", std::process::id()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for DraftDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("draft.md"));
        let _ = fs::remove_dir(&self.0);
    }
}
