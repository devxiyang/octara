use super::{Context, config::single_line, icon, require_artifact, stage_file, tool, write, write_json};
use crate::{app_package::invalid, modules::valid_portal};
use octara_core::model::diagnostics::codes::BUNDLE_TOOL_MISSING;
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeSet, fmt::Write as _, fs, path::Path, process::Command};

const DPKG_HINT: &str = "Install dpkg-deb from dpkg, or set [linux] format = \"appimage\" to use appimagetool.";
const APPIMAGE_HINT: &str = "Install appimagetool, or set [linux] format = \"deb\" to use dpkg-deb.";

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Config {
    target: Option<String>,
    format: Format,
    portals: BTreeSet<String>,
    maintainer: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    #[default]
    Auto,
    Deb,
    Appimage,
}

impl Config {
    pub(super) fn target(&self) -> Result<&str, String> {
        match self.target.as_deref().unwrap_or(match std::env::consts::ARCH {
            "aarch64" => "aarch64-unknown-linux-gnu",
            _ => "x86_64-unknown-linux-gnu",
        }) {
            target @ ("aarch64-unknown-linux-gnu" | "x86_64-unknown-linux-gnu") => Ok(target),
            target => {
                Err(invalid(format!("unsupported [linux] target {target:?}; use aarch64-unknown-linux-gnu or x86_64-unknown-linux-gnu"))
                    .to_string())
            }
        }
    }

    fn tools(&self) -> Result<(bool, bool), String> {
        let (deb, appimage) = match self.format {
            Format::Auto => (on_path("dpkg-deb"), on_path("appimagetool")),
            Format::Deb => (true, false),
            Format::Appimage => (false, true),
        };
        if !deb && !appimage {
            return Err(format!("[{BUNDLE_TOOL_MISSING}] install dpkg-deb or appimagetool to create a Linux bundle"));
        }
        if deb {
            tool(Command::new("dpkg-deb").arg("--version"), DPKG_HINT)?;
        }
        if appimage {
            tool(Command::new("appimagetool").arg("--version").env("APPIMAGE_EXTRACT_AND_RUN", "1"), APPIMAGE_HINT)?;
        }
        Ok((deb, appimage))
    }
}

pub(super) fn package(cx: &Context<'_>) -> Result<(), String> {
    let application = &cx.config.application;
    let config = &cx.config.linux;
    let id = &application.id;
    let maintainer = config.maintainer.as_deref().unwrap_or(&application.name);
    if !single_line(maintainer) {
        return Err(invalid("[linux] maintainer must be a nonempty single line").to_string());
    }
    let (deb_arch, appimage_arch) = match cx.triple {
        "aarch64-unknown-linux-gnu" => ("arm64", "aarch64"),
        _ => ("amd64", "x86_64"),
    };
    let mut portals = cx.merged.linux_portals.clone();
    portals.extend(config.portals.iter().cloned());
    portals.insert("org.freedesktop.portal.Settings".into());
    if let Some(interface) = portals.iter().find(|name| !valid_portal(name)) {
        return Err(invalid(format!("invalid [linux] D-Bus portal interface {interface:?}")).to_string());
    }
    let icon = icon(cx)?;
    let (deb, appimage) = config.tools()?;
    let binary = cx.build(cx.triple, None, [], &cx.work.join("app"))?;
    require_elf(&binary, deb_arch)?;
    let desktop = cx.output.join(format!("{id}.desktop"));
    write(&desktop, desktop_entry(cx, &portals))?;
    let portal_file = cx.output.join("xdg-portals.json");
    write_json(&portal_file, &json!({"application_id": id, "interfaces": portals}))?;
    if deb {
        let root = cx.work.join("deb");
        let control = root.join("DEBIAN");
        let package = cx.output.join(format!("{}_{}_{}.deb", id.to_ascii_lowercase(), application.version, deb_arch));
        install(cx, &root, &binary, &desktop, &portal_file, &icon)?;
        create_dir(&control)?;
        write(&control.join("control"), control_file(cx, deb_arch, maintainer))?;
        tool(Command::new("dpkg-deb").args(["--root-owner-group", "--build"]).arg(root).arg(&package), DPKG_HINT)?;
        require_artifact(&package)?;
    }
    if appimage {
        let root = cx.work.join(format!("{id}.AppDir"));
        let package = cx.output.join(format!("{id}-{}-{appimage_arch}.AppImage", application.version));
        install(cx, &root, &binary, &desktop, &portal_file, &icon)?;
        stage_file(&desktop, &root.join(format!("{id}.desktop")))?;
        icon.stage(&root.join(format!("{id}.{}", icon.extension)))?;
        launch_script(&root.join("AppRun"), id, "usr/lib")?;
        tool(
            Command::new("appimagetool").env("ARCH", appimage_arch).env("APPIMAGE_EXTRACT_AND_RUN", "1").arg(root).arg(&package),
            APPIMAGE_HINT,
        )?;
        require_artifact(&package)?;
    }
    Ok(())
}

fn install(cx: &Context<'_>, root: &Path, binary: &Path, desktop: &Path, portals: &Path, icon: &super::Icon) -> Result<(), String> {
    let id = &cx.config.application.id;
    let executable = root.join("usr/lib").join(id);
    stage_file(binary, &executable.join("app"))?;
    cx.assets(&executable)?;
    let bin = root.join("usr/bin");
    create_dir(&bin)?;
    launch_script(&bin.join(id), id, "../lib")?;
    let desktop_name = desktop.file_name().expect("desktop entry has a filename");
    stage_file(desktop, &root.join("usr/share/applications").join(desktop_name))?;
    stage_file(portals, &root.join("usr/share").join(id).join("xdg-portals.json"))?;
    let size = if icon.extension == "svg" { "scalable" } else { "256x256" };
    icon.stage(&root.join(format!("usr/share/icons/hicolor/{size}/apps/{id}.{}", icon.extension)))
}

fn desktop_entry(cx: &Context<'_>, portals: &BTreeSet<String>) -> String {
    let app = &cx.config.application;
    let id = &app.id;
    let mut desktop = format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec={id} %U\nIcon={id}\nTerminal=false\nCategories=Utility;\n",
        desktop_value(&app.name),
        desktop_value(&app.description),
    );
    if let Some(mime) = &cx.merged.desktop_mime_types {
        desktop.push_str(mime);
    }
    writeln!(desktop, "X-Octara-Portals={};", portals.iter().map(String::as_str).collect::<Vec<_>>().join(";"))
        .expect("can write to a String");
    desktop
}

fn desktop_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace(' ', "\\s")
}

fn control_file(cx: &Context<'_>, architecture: &str, maintainer: &str) -> String {
    let app = &cx.config.application;
    format!(
        "Package: {}\nVersion: {}\nSection: utils\nPriority: optional\nArchitecture: {architecture}\nMaintainer: {maintainer}\n\
        Depends: libc6, libgcc-s1, libfontconfig1, libvulkan1, libxkbcommon0, libwayland-client0 | libxcb1\nRecommends: xdg-desktop-portal\nDescription: {}\n",
        app.id.to_ascii_lowercase(),
        app.version,
        app.description,
    )
}

fn create_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn launch_script(path: &Path, id: &str, library: &str) -> Result<(), String> {
    write(
        path,
        format!(
            "#!/bin/sh\nset -eu\nHERE=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\nexport OCTARA_LINUX_APPLICATION_ID={id}\nexec \"$HERE/{library}/{id}/app\" \"$@\"\n"
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|folder| folder.join(program).is_file()))
}

fn require_elf(path: &Path, architecture: &str) -> Result<(), String> {
    use std::io::Read as _;
    let mut header = [0; 20];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|error| format!("reading {}: {error}", path.display()))?;
    let machine = u16::from_le_bytes([header[18], header[19]]);
    let expected = if architecture == "arm64" { 183 } else { 62 };
    if header[..6] != *b"\x7fELF\x02\x01" || machine != expected {
        return Err(invalid(format!("{} is not an ELF64 executable for {architecture}", path.display())).to_string());
    }
    Ok(())
}
