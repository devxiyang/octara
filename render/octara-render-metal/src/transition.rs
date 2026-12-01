//! Accepted layer and backdrop pixels for the native renderer.

use super::target::{Command, Texture, TransitionTexture};
use objc2::rc::Retained;
use objc2_metal::{MTLCommandBuffer, MTLCommandBufferStatus};
use octara_model::capture::{PaintFallback, PaintOutcome, PaintSample};
use octara_model::custom::TransitionEffect;
use octara_model::paint::SnapshotPool;
use octara_render::plan::transition::{
    TransitionAvailability, TransitionBudget, TransitionChanges, TransitionHistory, TransitionKey, TransitionPixels, TransitionSource,
};
use octara_render::plan::{FramePlan, PassBounds, TargetInfo, transition_composite_bounds};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const PENDING_FRAMES: usize = 8;

/// Paint history from a Metal recording that becomes available after host acceptance.
#[must_use = "accept the frame to publish its paint history"]
#[derive(Default)]
pub struct MetalPresentation {
    token: Option<Arc<AtomicBool>>,
    pub(crate) surface: Option<usize>,
}

impl MetalPresentation {
    /// Returns true when this frame has no paint history to publish.
    pub fn is_empty(&self) -> bool {
        self.token.is_none()
    }
}

impl Drop for MetalPresentation {
    fn drop(&mut self) {
        if let Some(token) = &self.token {
            token.store(false, Ordering::Release);
        }
    }
}

pub(crate) struct TransitionPlan {
    pub(crate) key: TransitionKey,
    pub(crate) retain: bool,
    pub(crate) publish: bool,
    pub(crate) composite: Option<Crossfade>,
}

pub(crate) struct Crossfade {
    pub(crate) bounds: PassBounds,
    pub(crate) old: TransitionPixels<TransitionTexture>,
    pub(crate) progress: f32,
}

struct Pending {
    token: Weak<AtomicBool>,
    command: Retained<Command>,
    sequence: u64,
    changes: TransitionChanges<TransitionTexture>,
    backdrops: TransitionChanges<Texture>,
    sample: Option<PaintSample>,
}

#[derive(Default)]
pub(crate) struct History {
    sequence: u64,
    pending: VecDeque<Pending>,
    tokens: SnapshotPool<AtomicBool>,
    accepted: TransitionHistory<TransitionTexture, Option<Retained<Command>>>,
    accepted_backdrops: TransitionHistory<Texture, Option<Retained<Command>>>,
}

fn availability(command: &Option<Retained<Command>>) -> TransitionAvailability {
    match command.as_ref().map(|command| command.status()) {
        None | Some(MTLCommandBufferStatus::Completed) => TransitionAvailability::Ready,
        Some(MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled) => TransitionAvailability::Waiting,
        _ => TransitionAvailability::Failed,
    }
}

impl History {
    pub(crate) fn prune(&mut self) {
        self.pending.retain(|pending| pending.token.upgrade().is_some_and(|token| token.load(Ordering::Acquire)));
        let prune = |command: &mut Option<Retained<Command>>| match availability(command) {
            TransitionAvailability::Ready => {
                *command = None;
                true
            }
            TransitionAvailability::Waiting => true,
            TransitionAvailability::Failed => false,
        };
        self.accepted.prune(prune);
        self.accepted_backdrops.prune(prune);
    }

    pub(crate) fn backdrop(&self, mount: &Weak<()>) -> Option<&TransitionPixels<Texture>> {
        self.accepted_backdrops.latest(mount, availability)
    }

    pub(crate) fn plan(&self, frame: &mut FramePlan, target: TargetInfo, publish: bool, transitions: &mut Vec<Option<TransitionPlan>>) {
        transitions.clear();
        transitions.resize_with(frame.passes.len(), || None);
        let mut regions = TransitionBudget::default();
        let mut pins = self.accepted.pin_budget(None);
        frame.plan_transitions(target, |index, request, current, visible, receipt| {
            let paint = &request.paint;
            let key = TransitionKey::new(paint);
            let supported = paint.program.downcast_ref::<TransitionEffect>() == Some(&TransitionEffect::Crossfade);
            let previous = if supported && receipt.is_some() && paint.opacity > 0.0 {
                self.accepted.source(&key, None, true, availability)
            } else {
                TransitionSource::Missing
            };
            let composite = match previous {
                TransitionSource::Pinned(old) | TransitionSource::Accepted(old) => {
                    let bounds = transition_composite_bounds(current, visible, old.region.bounds, old.region.scale, target.scale);
                    let pin = publish && matches!(previous, TransitionSource::Accepted(_));
                    (!bounds.is_empty() && (!pin || pins.reserve(old.region.bounds.size))).then(|| Crossfade {
                        old: old.clone(),
                        bounds,
                        progress: paint.progress.clamp(0.0, 1.0),
                    })
                }
                TransitionSource::Missing | TransitionSource::Waiting => None,
            };
            if let Some(receipt) = receipt {
                receipt.outcome = if let Some(composite) = &composite {
                    PaintOutcome::Transition { old: composite.old.sample }
                } else {
                    let reason = if supported { PaintFallback::HistoryUnavailable } else { PaintFallback::UnsupportedProgram };
                    PaintOutcome::Fallback { reason }
                };
            }
            let output = composite.as_ref().map_or(current, |composite| composite.bounds);
            // Keep the earlier accepted pixels while their producer finishes.
            let publish = publish && !matches!(previous, TransitionSource::Waiting);
            let retain = supported && publish && paint.opacity > 0.0 && !output.is_empty() && regions.reserve(output.size);
            transitions[index] = Some(TransitionPlan { key, retain, publish, composite });
            output
        });
    }

    pub(crate) fn pending(
        &mut self,
        command: &Retained<Command>,
        changes: TransitionChanges<TransitionTexture>,
        backdrops: TransitionChanges<Texture>,
        sample: Option<PaintSample>,
    ) -> MetalPresentation {
        if changes.is_empty() && backdrops.is_empty() {
            return MetalPresentation { token: None, surface: None };
        }
        let token = self.tokens.store(AtomicBool::new(true));
        self.sequence = self.sequence.checked_add(1).expect("Metal presentation sequence exhausted");
        if self.pending.len() >= PENDING_FRAMES {
            self.pending.pop_front();
        }
        self.pending.push_back(Pending {
            token: Arc::downgrade(&token),
            command: command.clone(),
            sequence: self.sequence,
            changes,
            backdrops,
            sample,
        });
        MetalPresentation { token: Some(token), surface: None }
    }

    pub(crate) fn accept(&mut self, presentation: MetalPresentation) {
        let Some(token) = &presentation.token else { return };
        let token_ref = Arc::downgrade(token);
        let Some(index) = self.pending.iter().position(|pending| pending.token.ptr_eq(&token_ref)) else { return };
        let Pending { command, sequence, changes, backdrops, sample, .. } = self.pending.remove(index).expect("matched presentation");
        let status = command.status();
        if !matches!(status, MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled | MTLCommandBufferStatus::Completed) {
            return;
        }
        self.prune();
        let producer = || (status != MTLCommandBufferStatus::Completed).then(|| command.clone());
        self.accepted.accept(changes, sample, sequence, producer);
        self.accepted_backdrops.accept(backdrops, sample, sequence, producer);
    }
}
