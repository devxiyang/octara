use crate::AgentReceipt;
use crate::inspector::{InspectHost, app_error_code};
use crate::protocol::devtools::{LayoutProbe, LivePatch, ThemeTokens};
use octara::runtime::devtools::ThemeProbe;
use octara::{App, AppError, CycleReceipt};
use octara_core::model::diagnostics::codes;
use octara_core::model::theme::{Color, ColorToken, Theme};
use octara_core::model::{identity::WindowId, telemetry::FrameBackend};

pub(crate) fn apply(app: &mut App, host: &mut impl InspectHost, id: WindowId, patch: LivePatch, receipt: &mut AgentReceipt) {
    let window = app.runtime().window(id).expect("validated window");
    let result = match patch {
        LivePatch::Theme { tokens } => match theme_probe(&window.options().presentation.theme, tokens) {
            Ok(probe) => app.runtime_mut().devtools_patch_theme(id, probe),
            Err(error) => return receipt.fail(&codes::INSPECT_PATCH_INVALID, error, false),
        },
        LivePatch::Layout { target, probe } => {
            let Some(node) = target.node() else {
                return receipt.fail(&codes::INSPECT_PATCH_INVALID, "layout probes require a node target", false);
            };
            if probe.as_ref().is_some_and(|probe| !valid_layout(probe)) {
                return receipt.fail(&codes::INSPECT_PATCH_INVALID, "invalid layout probe dimensions", false);
            }
            app.runtime_mut().devtools_patch_layout(id, node, probe)
        }
        LivePatch::Shader { target, wgsl } => {
            let Some(node) = target.node() else {
                return receipt.fail(&codes::INSPECT_PATCH_INVALID, "shader patches require a node target", false);
            };
            if window.devtools_backend() != FrameBackend::WebDom {
                return receipt.fail(
                    &codes::INSPECT_SHADER_PATCH,
                    "WGSL edits require a WebGPU host. Use CustomPass for native paint.",
                    false,
                );
            }
            if !host.supports_wgsl_patching() {
                return receipt.fail(&codes::INSPECT_SHADER_PATCH, "WGSL editing requires a WebGPU paint host", false);
            }
            #[cfg(feature = "live-shaders")]
            {
                match crate::live_shader::compile(window, node, &wgsl) {
                    Ok(program) => app.runtime_mut().devtools_patch_shader(id, node, program),
                    Err(error) => return receipt.fail(&codes::INSPECT_SHADER_PATCH, error, false),
                }
            }
            #[cfg(not(feature = "live-shaders"))]
            {
                let _ = (node, wgsl);
                return receipt.fail(&codes::INSPECT_SHADER_PATCH, "this development session has no live WGSL compiler", false);
            }
        }
    };
    let settle = |_: CycleReceipt| host.synchronize(app);
    if let Err(error) = result.and_then(settle) {
        fail_cycle(receipt, error);
    }
}

fn fail_cycle(receipt: &mut AgentReceipt, error: AppError) {
    receipt.fail(app_error_code(&error), error.to_string(), true);
}

fn valid_length(pixels: f32) -> bool {
    pixels.is_finite() && pixels >= 0.0
}

fn valid_layout(probe: &LayoutProbe) -> bool {
    probe
        .width
        .into_iter()
        .chain(probe.height)
        .chain([probe.padding, probe.border].into_iter().flatten().flat_map(|e| [e.top, e.right, e.bottom, e.left]))
        .all(valid_length)
        && probe.margin.into_iter().flat_map(|e| [e.top, e.right, e.bottom, e.left]).all(f32::is_finite)
}

fn theme_probe(base: &Theme, tokens: ThemeTokens) -> Result<Option<ThemeProbe>, String> {
    if tokens == ThemeTokens::default() {
        return Ok(None);
    }
    if !tokens.spacing.into_iter().chain(tokens.radii.values().copied()).all(valid_length)
        || tokens.typography.values().any(|text| {
            !valid_length(text.size)
                || text.size == 0.0
                || !valid_length(text.line_height)
                || text.line_height == 0.0
                || !text.tracking.is_finite()
        })
    {
        return Err("invalid theme token dimensions".into());
    }
    let mut colors = Vec::with_capacity(tokens.colors.len());
    for (name, [r, g, b, a]) in tokens.colors {
        let compact: String = name.chars().filter(|&c| c != '_' && c != '-').collect();
        let token = ColorToken::BUILTIN
            .into_iter()
            .find(|token| format!("{token:?}").eq_ignore_ascii_case(&compact))
            .or_else(|| base.custom_color_names().find(|&custom| custom == name).map(ColorToken::custom))
            .ok_or_else(|| format!("unknown color token {name:?}"))?;
        colors.push((token, Color::from_rgba8(r, g, b, a)));
    }
    Ok(Some(Box::new(move |base| {
        let mut theme = base.clone();
        if let Some(spacing) = tokens.spacing {
            theme = theme.spacing(spacing);
        }
        for &(token, color) in &colors {
            if base.try_get(token).is_some() {
                theme = theme.color(token, color);
            }
        }
        for (&token, &radius) in &tokens.radii {
            theme = theme.radius(token, radius);
        }
        for (&token, &scale) in &tokens.typography {
            theme = theme.text_scale(token, scale);
        }
        theme
    })))
}
