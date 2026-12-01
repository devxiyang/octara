//! Binds atlas samples and author effects as the scheduler packs Metal geometry.

use crate::{
    atlas::SampleBinding, backdrop::Glass, pipeline::Pipelines, shader_backdrop::ShaderBackdrop, target::Device, transition::History,
};
use objc2_metal::MTLPixelFormat;
use octara_model::{capture::PaintOutcome, image::ExternalTextureHandle};
use octara_render::plan::{BackdropInput, Draw, Paint, PaintRequests, Pass, ResourcePlan, Shape, transition::TransitionBudget};

pub(super) fn resolved_rank_span(
    pass: &Pass,
    samples: &[SampleBinding],
    external: &[Option<ExternalTextureHandle>],
    requests: &PaintRequests,
) -> usize {
    pass.batches
        .iter()
        .map(|batch| {
            let count = match batch.draw {
                Draw::Sample(index) => samples[index].draw_count(),
                Draw::Backdrop(index) => 1 + usize::from(has_filter_overlay(requests, index)),
                Draw::External(index) => usize::from(external[index].is_some()),
                _ => 1,
            };
            batch.instances.len().saturating_mul(count)
        })
        .fold(0, usize::saturating_add)
}

fn has_filter_overlay(requests: &PaintRequests, index: usize) -> bool {
    let request = &requests.backdrops[index];
    request.filter().is_some()
        && matches!(request.fallback.shape, Shape::Quad { fill, gradient, border_widths, .. }
            if fill.is_some() || gradient.is_some() || border_widths.iter().any(|&width| width > 0.0))
}

pub(super) struct Bindings<'a> {
    pub(super) device: &'a Device,
    pub(super) pipelines: &'a mut Pipelines,
    pub(super) resources: &'a ResourcePlan,
    pub(super) samples: &'a [SampleBinding],
    pub(super) requests: &'a mut PaintRequests,
    pub(super) external: &'a [Option<ExternalTextureHandle>],
    pub(super) glass: &'a [Option<Glass>],
    pub(super) shader_backdrops: &'a mut [Option<ShaderBackdrop>],
    pub(super) backdrop_inputs: &'a [BackdropInput],
    pub(super) backdrop_budget: &'a mut TransitionBudget,
    pub(super) history: &'a History,
    pub(super) format: MTLPixelFormat,
    pub(super) depth: MTLPixelFormat,
    pub(super) scale: f32,
}

impl Bindings<'_> {
    pub(super) fn draw(&mut self, paint: Paint, draw: &Draw, emit: &mut dyn FnMut(Paint, Draw)) -> bool {
        match *draw {
            Draw::Sample(index) => self.samples[index].for_each_draw(&self.resources.samples[index], paint, emit),
            Draw::External(index) if self.external[index].is_none() => {}
            Draw::RequestedMaterial(index) => {
                let request = &self.resources.materials[index];
                let receipt = &mut self.requests.receipts[request.receipt];
                match self.pipelines.prepare_material(self.device, &request.material, self.format, self.depth) {
                    Ok(material) => {
                        receipt.outcome = PaintOutcome::Rendered;
                        emit(paint, Draw::Material(material));
                    }
                    Err(reason) => {
                        receipt.outcome = PaintOutcome::Fallback { reason };
                        emit(request.fallback, Draw::Quad);
                    }
                }
            }
            Draw::Backdrop(index) => self.backdrop(index, paint, emit),
            _ => return false,
        }
        true
    }

    fn backdrop(&mut self, index: usize, paint: Paint, emit: &mut dyn FnMut(Paint, Draw)) {
        let request = &self.requests.backdrops[index];
        if self.glass[index].is_some() {
            emit(paint, Draw::Backdrop(index));
            if has_filter_overlay(self.requests, index) {
                emit(request.fallback, Draw::Quad);
            }
            return;
        }
        let receipt = &mut self.requests.receipts[request.receipt];
        match self.pipelines.backdrops.prepare(
            self.device,
            &request.content,
            self.backdrop_inputs[index],
            self.format,
            self.depth,
            self.scale,
            self.history,
            self.backdrop_budget,
        ) {
            Ok((shader, outcome)) => {
                self.shader_backdrops[index] = Some(shader);
                receipt.outcome = outcome;
                emit(paint, Draw::Backdrop(index));
            }
            Err(reason) => {
                receipt.outcome = PaintOutcome::Fallback { reason };
                emit(request.fallback, Draw::Quad);
            }
        }
    }
}
