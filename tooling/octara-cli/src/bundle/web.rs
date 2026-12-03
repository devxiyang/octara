use super::{Context, config::single_line, optional_tool, require_artifact, stage_file, tool, write, write_json};
use crate::{app_package::invalid, modules::HeaderValue};
use octara_core::model::diagnostics::codes::BUNDLE_WEB_UNOPTIMIZED;
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path, process::Command};

const WEB_TARGET: &str = "wasm32-unknown-unknown";
const BINDGEN_HINT: &str = "Install wasm-bindgen-cli at the version used by the application's resolved wasm-bindgen crate.";
const OPT_HINT: &str = "Install Binaryen (wasm-opt) with support for the application's WebAssembly features.";
const FONT_HINT: &str = "Install fontTools (pyftsubset), with Brotli support for WOFF2 fonts.";
const INDEX: &str = include_str!("web/index.html");
const BOOTSTRAP: &str = include_str!("web/bootstrap.js");

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Config {
    pwa: bool,
    preload_assets: Vec<String>,
    fonts: Vec<Font>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Font {
    asset: String,
    text: String,
}

pub(super) fn package(cx: &Context<'_>) -> Result<(), String> {
    let config = &cx.config.web;
    let preload = config.preload(cx)?;
    let mut headers = cx.merged.headers.clone();
    required_header(&mut headers, "cross-origin-opener-policy", "same-origin", &["same-origin"])?;
    required_header(&mut headers, "cross-origin-embedder-policy", "require-corp", &["require-corp", "credentialless"])?;
    tool(Command::new("wasm-bindgen").arg("--version"), BINDGEN_HINT)?;
    config.assets(cx)?;
    let artifact = cx.build(WEB_TARGET, None, [], &cx.work.join("runner.wasm"))?;
    tool(
        Command::new("wasm-bindgen")
            .args(["--target", "web", "--no-typescript", "--out-name", "app", "--out-dir"])
            .arg(cx.output)
            .arg(artifact),
        BINDGEN_HINT,
    )?;
    let generated = cx.output.join("app_bg.wasm");
    let optimized = cx.work.join("optimized.wasm");
    require_artifact(&cx.output.join("app.js"))?;
    require_artifact(&generated)?;
    if optional_tool(Command::new("wasm-opt").arg("-Oz").arg(&generated).arg("-o").arg(&optimized), OPT_HINT)? {
        require_artifact(&optimized)?;
        fs::rename(&optimized, &generated).map_err(|error| format!("installing optimized {}: {error}", generated.display()))?;
    } else {
        eprintln!(
            "warning: [{BUNDLE_WEB_UNOPTIMIZED}] wasm-opt is unavailable, so the bundle contains unoptimized WebAssembly. {OPT_HINT}"
        );
    }
    let pwa = if config.pwa {
        manifest(cx)?;
        "<link rel=\"manifest\" href=\"./manifest.webmanifest\">"
    } else {
        ""
    };
    let application = &cx.config.application;
    let index = INDEX.replace("$preload", &preload).replace("$manifest", pwa).replace("$title", &html(&application.name));
    write(&cx.output.join("index.html"), index)?;
    write(&cx.output.join("bootstrap.js"), BOOTSTRAP)?;
    write(&cx.output.join("shell.css"), "html, body, #octara { width: 100%; height: 100%; margin: 0; }\n")?;
    write_json(&cx.output.join("web-headers.json"), &headers)
}

impl Config {
    fn preload(&self, cx: &Context<'_>) -> Result<String, String> {
        let mut preload = String::new();
        for asset in self.preload_assets.iter().collect::<BTreeSet<_>>() {
            let package_path = self.staged_path(cx, asset)?;
            let as_type = match Path::new(asset).extension().and_then(|value| value.to_str()) {
                Some("woff" | "woff2" | "ttf" | "otf") => "font",
                _ => "fetch",
            };
            use std::fmt::Write as _;
            writeln!(preload, "<link rel=\"preload\" href=\"./{package_path}\" as=\"{as_type}\" crossorigin>")
                .expect("can write to a String");
        }
        Ok(preload)
    }

    fn staged_path(&self, cx: &Context<'_>, asset: &str) -> Result<String, String> {
        let path = format!("assets/{asset}");
        if !cx.merged.assets.files.contains_key(&path) {
            return Err(invalid(format!("configured Web asset {asset:?} was not found in [assets]")).to_string());
        }
        Ok(path)
    }

    fn assets(&self, cx: &Context<'_>) -> Result<(), String> {
        let mut subsets = std::collections::BTreeMap::new();
        for font in &self.fonts {
            let path = self.staged_path(cx, &font.asset)?;
            let kind = Path::new(&font.asset).extension().and_then(|value| value.to_str());
            if !matches!(kind, Some("woff" | "woff2" | "ttf" | "otf")) || font.text.trim().is_empty() {
                return Err(invalid("each [[web.fonts]] entry requires a TTF, OTF, WOFF or WOFF2 asset and nonempty text").to_string());
            }
            if subsets.insert(path, font).is_some() {
                return Err(invalid(format!("duplicate font subset for {:?}", font.asset)).to_string());
            }
        }
        let subset_characters = cx.work.join("font-characters.txt");
        for (path, source) in &cx.merged.assets.files {
            let destination = cx.output.join(path);
            if let Some(font) = subsets.get(path) {
                let parent = destination.parent().expect("staged fonts have a parent directory");
                fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
                write(&subset_characters, &font.text)?;
                let text = format!("--text-file={}", subset_characters.display());
                let output = format!("--output-file={}", destination.display());
                tool(Command::new("pyftsubset").arg(source).args([text, output]), FONT_HINT)?;
                require_artifact(&destination)?;
            } else {
                stage_file(source, &destination)?;
            }
        }
        Ok(())
    }
}

fn required_header(
    headers: &mut std::collections::BTreeMap<String, HeaderValue>,
    key: &str,
    default: &str,
    valid: &[&str],
) -> Result<(), String> {
    if let Some(value) = headers.get(key) {
        let value = match value {
            HeaderValue::Single(value) => Some(value.as_str()),
            HeaderValue::List(values) if values.len() == 1 => Some(values[0].as_str()),
            HeaderValue::List(_) => None,
        };
        let value = value
            .filter(|value| valid.contains(value))
            .ok_or_else(|| invalid(format!("{key} must be {} for Web isolation", valid.join(" or "))).to_string())?;
        headers.insert(key.into(), HeaderValue::Single(value.into()));
    } else {
        headers.insert(key.into(), HeaderValue::Single(default.into()));
    }
    Ok(())
}

fn manifest(cx: &Context<'_>) -> Result<(), String> {
    let app = &cx.config.application;
    let icon = super::icon(cx)?;
    let icon_name = format!("app-icon.{}", icon.extension);
    icon.stage(&cx.output.join(&icon_name))?;
    let mime_type = if icon.extension == "svg" { "image/svg+xml" } else { "image/png" };
    let mut icon_entry = json!({"src": icon_name, "type": mime_type});
    if icon.extension == "svg" {
        icon_entry["sizes"] = "any".into();
    }
    let manifest = json!({
        "name": app.name,
        "short_name": app.name,
        "description": app.description,
        "start_url": "./",
        "scope": "./",
        "display": "standalone",
        "icons": [icon_entry]
    });
    write_json(&cx.output.join("manifest.webmanifest"), &manifest)
}

fn html(text: &str) -> String {
    debug_assert!(single_line(text));
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
