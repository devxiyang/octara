//! Native author backdrop shaders and their cropped painter-prefix inputs.

use super::backdrop::copy_region;
use super::pipeline::{Blend, archived_render_pipeline, compile_library, create_render_pipeline, render_descriptor};
use super::target::{Command, Device, Encoder, Texture, fragment_bytes, texture};
use super::transition::History;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::{
    capture::{PaintFallback, PaintOutcome},
    custom::ShaderMaterial,
};
use octara_render::plan::transition::{TransitionBudget, TransitionChanges, TransitionRegion};
use octara_render::plan::{BackdropContent, BackdropInput, BackdropRegion, FrameProfile, PassBounds};
use std::{collections::HashMap, sync::Weak};

type State = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
type Key = (ShaderMaterial, MTLPixelFormat, MTLPixelFormat);

#[derive(Default)]
pub(crate) struct BackdropPipelines(HashMap<Key, Result<State, PaintFallback>>);

pub(crate) struct ShaderBackdrop {
    pub(crate) state: State,
    texture: Texture,
    offset: [i32; 2],
    time: f32,
    sample_scale: f32,
    prefix: Option<BackdropRegion>,
    publish: Option<Weak<()>>,
}

impl BackdropPipelines {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        content: &BackdropContent,
        input: BackdropInput,
        format: MTLPixelFormat,
        depth: MTLPixelFormat,
        scale: f32,
        history: &History,
        budget: &mut TransitionBudget,
    ) -> Result<(ShaderBackdrop, PaintOutcome), PaintFallback> {
        let BackdropContent::Shader { paint, material, mount, .. } = content else { unreachable!("an author backdrop") };
        let state = material.prepare_patch(|candidate| {
            let source = candidate.metal_source().ok_or(PaintFallback::UnsupportedProgram)?;
            self.0
                .entry((candidate.retain(), format, depth))
                .or_insert_with(|| {
                    let source =
                        format!("{}\n{source}\n{}", include_str!("shaders/shared.metal"), include_str!("shaders/shader_backdrop.metal"));
                    let library = compile_library(device, &source).map_err(|_| PaintFallback::PreparationFailed)?;
                    let fragment = "shader_backdrop_fragment";
                    let descriptor = render_descriptor(&library, "draw_vertex", fragment, format, depth, Blend::Over)
                        .map_err(|_| PaintFallback::PreparationFailed)?;
                    if candidate.is_live_patch() {
                        return create_render_pipeline(device, &descriptor, fragment).map_err(|_| PaintFallback::PreparationFailed);
                    }
                    let key = format!("{source}\n{format:?}/{depth:?}");
                    archived_render_pipeline(device, &descriptor, fragment, &key).map_err(|_| PaintFallback::PreparationFailed)
                })
                .as_ref()
                .cloned()
                .map_err(|reason| *reason)
        })?;
        let time = |sample: Option<std::time::Duration>| sample.filter(|_| material.uses_time()).map_or(0.0, |sample| sample.as_secs_f32());
        match input {
            BackdropInput::Prefix(region) => {
                let texture =
                    texture(device, region.size, format, MTLStorageMode::Private, true).map_err(|_| PaintFallback::PreparationFailed)?;
                let publish = (paint.sampled_at.is_some() && budget.reserve(region.size)).then(|| mount.clone());
                let backdrop = ShaderBackdrop {
                    state,
                    texture,
                    offset: region.offset,
                    time: time(paint.sampled_at),
                    sample_scale: 1.0,
                    prefix: Some(region),
                    publish,
                };
                Ok((backdrop, PaintOutcome::Rendered))
            }
            BackdropInput::Accepted => {
                let image = history.backdrop(mount).ok_or(PaintFallback::HistoryUnavailable)?;
                let backdrop = ShaderBackdrop {
                    state,
                    texture: image.region.texture.clone(),
                    offset: image.region.bounds.origin,
                    time: time(Some(image.sample.sampled_at)),
                    sample_scale: image.region.scale / scale,
                    prefix: None,
                    publish: None,
                };
                Ok((backdrop, PaintOutcome::Retained { revision: Some(image.sample.revision) }))
            }
            BackdropInput::Unavailable => Err(PaintFallback::BackdropUnavailable),
        }
    }
}

impl ShaderBackdrop {
    pub(crate) fn prefix_region(&self) -> Option<BackdropRegion> {
        self.prefix
    }

    pub(crate) fn copy(
        &self,
        command: &Command,
        source: &ProtocolObject<dyn MTLTexture>,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        let region = self.prefix.expect("a fresh prefix");
        copy_region(command, source, &self.texture, region.origin, region.size, [0; 2], profile)
    }

    pub(crate) fn bind(&self, encoder: &Encoder) {
        let [x, y] = self.offset.map(|value| value as f32);
        fragment_bytes(encoder, &[x, y, self.time, self.sample_scale], 11);
        // This is a separate texture allocated for reading or retained from an accepted frame.
        unsafe { encoder.setFragmentTexture_atIndex(Some(&self.texture), 0) };
    }

    pub(crate) fn record(&self, changes: &mut TransitionChanges<Texture>, scale: f32) {
        if let Some(mount) = &self.publish {
            let size = self.prefix.expect("a publishable prefix").size;
            let bounds = PassBounds { origin: self.offset, size };
            changes.record(mount.clone(), 0, Some(TransitionRegion { texture: self.texture.clone(), bounds, scale }));
        }
    }
}
