use crate::plan::CustomPassPaint;
use crate::plan::paint::CANVAS_BYTES;
pub(super) use crate::plan::paint::rgba_bytes;
use crate::plan::transition::{
    TransitionAvailability, TransitionChanges, TransitionHistory, TransitionKey, TransitionPixels, TransitionSource,
};
use octara_model::CacheLine;
use octara_model::capture::PaintSample;
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

pub(super) struct CanvasKey {
    program: Weak<dyn Any + Send + Sync>,
    data: Option<Weak<dyn Any + Send + Sync>>,
    inputs: CanvasInputs,
}

#[derive(PartialEq, Eq)]
struct CanvasInputs {
    // The cache belongs to one device and all author outputs use the working color format.
    params: [u32; 4],
    logical_size: [u32; 2],
    radius: [u32; 4],
    extent: [u32; 2],
    scale: u32,
}

impl CanvasKey {
    pub(super) fn new(paint: &CustomPassPaint, scale: f32) -> Self {
        Self {
            program: paint.program.downgrade(),
            data: paint.input.downgrade_data(),
            inputs: CanvasInputs {
                params: paint.input.params.map(f32::to_bits),
                logical_size: [paint.rect.w.to_bits(), paint.rect.h.to_bits()],
                radius: paint.radius.map(f32::to_bits),
                extent: paint.size,
                scale: scale.to_bits(),
            },
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.program.ptr_eq(&other.program)
            && self.inputs == other.inputs
            && match (&self.data, &other.data) {
                (None, None) => true,
                (Some(a), Some(b)) => a.ptr_eq(b),
                _ => false,
            }
    }
}

pub(super) struct OutputImage {
    pub(super) view: wgpu::TextureView,
    pub(super) revision: Option<u64>,
}

struct CanvasEntry {
    mount: Weak<()>,
    submitted: OutputImage,
    key: CanvasKey,
    /// An earlier output that a later submission can overwrite in queue order.
    working: Option<wgpu::TextureView>,
}

impl CanvasEntry {
    fn bytes(&self) -> u64 {
        texture_bytes(&self.submitted.view) + self.working.as_ref().map_or(0, texture_bytes)
    }
}

/// Compatible retained-canvas output becomes reusable on submission.
#[derive(Default)]
pub(super) struct CanvasCache {
    entries: FxHashMap<usize, CanvasEntry>,
    lru: VecDeque<usize>,
    bytes: u64,
}

#[derive(Default)]
pub(super) struct OutputChanges {
    pub(super) canvases: CanvasChanges,
    pub(super) backdrops: Vec<BackdropChange>,
    pub(super) transitions: TransitionChanges<wgpu::TextureView>,
}

#[derive(Default)]
pub(super) struct CanvasChanges {
    fresh: Vec<CanvasChange>,
    written: FxHashSet<usize>,
    reused: Vec<usize>,
}

struct CanvasChange {
    mount: Weak<()>,
    view: wgpu::TextureView,
    key: CanvasKey,
}

impl OutputChanges {
    pub(super) fn has_fresh(&self) -> bool {
        !self.canvases.fresh.is_empty() || !self.backdrops.is_empty() || self.transitions.has_images()
    }
}

impl CanvasChanges {
    pub(super) fn record(&mut self, mount: Weak<()>, view: wgpu::TextureView, key: CanvasKey) {
        self.written.insert(mount.as_ptr().addr());
        self.fresh.push(CanvasChange { mount, view, key });
    }

    pub(super) fn reuse(&mut self, slot: usize) {
        self.reused.push(slot);
    }
}

impl CanvasCache {
    pub(super) const CANVAS_SLOTS: usize = 64;

    pub(super) fn prune(&mut self) {
        for (slot, entry) in self.entries.extract_if(|_, entry| entry.mount.strong_count() == 0) {
            self.lru.retain(|cached| *cached != slot);
            self.bytes -= entry.bytes();
        }
    }

    pub(super) fn get(&self, slot: usize, key: &CanvasKey) -> Option<&OutputImage> {
        let entry = self.entries.get(&slot)?;
        entry.key.matches(key).then_some(&entry.submitted)
    }

    pub(super) fn working(&self, slot: usize, changes: Option<&CanvasChanges>) -> Option<&wgpu::Texture> {
        // Standalone canvases can all run before either output is composited. A second draw for
        // the same mount needs a separate allocation while the first output is referenced.
        if changes?.written.contains(&slot) {
            return None;
        }
        self.entries.get(&slot)?.working.as_ref().map(wgpu::TextureView::texture)
    }

    pub(super) fn submit(&mut self, changes: CanvasChanges, revision: Option<u64>) {
        for slot in changes.reused {
            if let Some(index) = self.lru.iter().position(|cached| *cached == slot) {
                self.lru.remove(index);
                self.lru.push_back(slot);
            }
        }
        for CanvasChange { mount, view, key } in changes.fresh {
            let slot = mount.as_ptr().addr();
            let bytes = texture_bytes(&view);
            let working = self.entries.remove(&slot).map(|previous| {
                self.bytes -= previous.bytes();
                self.lru.retain(|cached| *cached != slot);
                previous.submitted.view
            });
            // Keep the optional working allocation when it can serve another draw at
            // the current extent without exceeding this mount's share of the cache.
            let working = working
                .filter(|previous| previous.texture().size() == view.texture().size() && bytes + texture_bytes(previous) <= CANVAS_BYTES);
            self.bytes += bytes + working.as_ref().map_or(0, texture_bytes);
            self.lru.push_back(slot);
            self.entries.insert(slot, CanvasEntry { mount, submitted: OutputImage { view, revision }, key, working });
            while self.bytes > CANVAS_BYTES || self.lru.len() > Self::CANVAS_SLOTS {
                let oldest = self.lru.pop_front().expect("a canvas over budget");
                self.bytes -= self.entries.remove(&oldest).expect("a cached canvas").bytes();
            }
        }
    }
}

/// Local paint outputs from a submitted frame, awaiting the host's acceptance.
///
/// Dropping the token discards its outputs. Use
/// [`WgpuRenderer::accept_presentation`](super::WgpuRenderer::accept_presentation) to retain them
/// for exits and transitions after the host accepts the frame.
#[must_use = "accept the frame to publish its paint history"]
pub struct PendingPresentation(Option<PendingOutputs>);

struct PendingOutputs {
    renderer: Arc<CacheLine<AtomicU64>>,
    submission: u64,
    backdrops: Vec<BackdropChange>,
    transitions: Option<Box<TransitionChanges<wgpu::TextureView>>>,
    sample: Option<PaintSample>,
}

pub(super) struct BackdropChange {
    pub(super) mount: Weak<()>,
    pub(super) view: wgpu::TextureView,
}

struct BackdropEntry {
    mount: Weak<()>,
    accepted: OutputImage,
    working: Option<wgpu::TextureView>,
}

/// History for exiting backdrops and local transitions comes from frames the host accepted.
#[derive(Default)]
pub(super) struct PresentationHistory {
    renderer: Arc<CacheLine<AtomicU64>>,
    backdrops: FxHashMap<usize, BackdropEntry>,
    transitions: TransitionHistory<wgpu::TextureView>,
}

impl PresentationHistory {
    pub(super) fn prune(&mut self) {
        self.backdrops.retain(|_, entry| entry.mount.strong_count() != 0);
        self.transitions.prune(|()| true);
    }

    pub(super) fn get(&self, mount: &Weak<()>) -> Option<&OutputImage> {
        self.backdrops.get(&mount.as_ptr().addr()).map(|entry| &entry.accepted)
    }

    pub(super) fn take_working(&mut self, mount: &Weak<()>) -> Option<wgpu::TextureView> {
        // A frame can remain pending while another records. Give the recording exclusive use
        // of this allocation until it becomes accepted or is discarded.
        self.backdrops.get_mut(&mount.as_ptr().addr())?.working.take()
    }

    pub(super) fn transition(
        &self,
        key: TransitionKey,
        changes: Option<&mut TransitionChanges<wgpu::TextureView>>,
    ) -> Option<TransitionPixels<wgpu::TextureView>> {
        // Queue order makes accepted pixels available to later submissions. Captures
        // can use existing pins, while a presentation can stage a new pin.
        let staged = changes.as_deref();
        match self.transitions.source(&key, staged, staged.is_some(), |()| TransitionAvailability::Ready) {
            TransitionSource::Pinned(pixels) => Some(pixels.clone()),
            TransitionSource::Accepted(pixels) if self.transitions.pin_budget(staged).reserve(pixels.region.bounds.size) => {
                let pixels = pixels.clone();
                changes?.pin(key, pixels.clone());
                Some(pixels)
            }
            _ => None,
        }
    }

    pub(super) fn pending(
        &self,
        backdrops: Vec<BackdropChange>,
        transitions: TransitionChanges<wgpu::TextureView>,
        sample: Option<PaintSample>,
    ) -> PendingPresentation {
        let transitions = (!transitions.is_empty()).then(|| Box::new(transitions));
        let changed = !backdrops.is_empty() || transitions.is_some();
        PendingPresentation(changed.then(|| {
            let submission = transitions.as_ref().map_or(0, |_| {
                self.renderer
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                    .expect("presentation submission sequence exhausted")
                    + 1
            });
            PendingOutputs { renderer: self.renderer.clone(), submission, backdrops, transitions, sample }
        }))
    }

    pub(super) fn accept(&mut self, pending: PendingPresentation) {
        let Some(PendingOutputs { renderer, submission, backdrops, transitions, sample }) = pending.0 else { return };
        assert!(Arc::ptr_eq(&self.renderer, &renderer), "presentation belongs to another GPU renderer");
        for BackdropChange { mount, view } in backdrops {
            if mount.strong_count() == 0 {
                continue;
            }
            let slot = mount.as_ptr().addr();
            // Earlier readers have submitted their commands, so later frames can reuse the
            // previous image's allocation in queue order.
            let working = self.backdrops.remove(&slot).map(|previous| previous.accepted.view);
            let accepted = OutputImage { view, revision: sample.map(|sample| sample.revision) };
            self.backdrops.insert(slot, BackdropEntry { mount, accepted, working });
        }
        if let Some(transitions) = transitions {
            self.transitions.accept(*transitions, sample, submission, || ());
        }
    }
}

/// Transition snapshots bind immutable pixels independently of the render attachment view.
pub(super) fn region_view(view: &wgpu::TextureView) -> wgpu::TextureView {
    view.texture().create_view(&wgpu::TextureViewDescriptor { usage: Some(wgpu::TextureUsages::TEXTURE_BINDING), ..Default::default() })
}

fn texture_bytes(view: &wgpu::TextureView) -> u64 {
    let texture = view.texture();
    rgba_bytes([texture.width(), texture.height()])
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::WgpuRenderer;
    use crate::plan::PassBounds;
    use crate::plan::transition::{TransitionBudget, TransitionRegion};
    use std::time::Duration;

    impl CanvasCache {
        pub(in crate::gpu) fn is_empty(&self) -> bool {
            self.entries.is_empty()
        }
    }

    impl PresentationHistory {
        pub(in crate::gpu) fn is_empty(&self) -> bool {
            self.backdrops.is_empty()
        }
    }

    fn test_view(gpu: &WgpuRenderer) -> wgpu::TextureView {
        gpu.device()
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: super::super::WORKING_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }

    fn sample(revision: u64) -> Option<PaintSample> {
        Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) })
    }

    #[test]
    fn canvas_cache_evicts_the_least_recent_optional_output() {
        assert!(crate::plan::paint::can_retain_custom_pass([2048, 2048]));
        assert!(!crate::plan::paint::can_retain_custom_pass([2048, 2049]));
        let Some(gpu) = WgpuRenderer::new() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let view = test_view(&gpu);
        let program = octara_model::paint::PaintProgram::new(());
        let key = || CanvasKey {
            program: program.downgrade(),
            data: None,
            inputs: CanvasInputs { params: [0; 4], logical_size: [0; 2], radius: [0; 4], extent: [1, 1], scale: 0 },
        };
        let mounts: Vec<_> = (0..CanvasCache::CANVAS_SLOTS).map(|_| Arc::new(())).collect();
        let backdrop = Arc::new(());
        let backdrop_mount = Arc::downgrade(&backdrop);
        let mut history = PresentationHistory::default();
        let pending = history.pending(
            vec![BackdropChange { mount: backdrop_mount.clone(), view: view.clone() }],
            TransitionChanges::default(),
            sample(1),
        );
        history.accept(pending);
        let mut changes = CanvasChanges::default();
        for mount in &mounts {
            changes.record(Arc::downgrade(mount), view.clone(), key());
        }
        let mut cache = CanvasCache::default();
        cache.submit(changes, Some(1));
        let slot = |mount: &Arc<()>| Arc::as_ptr(mount).addr();
        let newest = Arc::new(());
        let mut changes = CanvasChanges::default();
        changes.reuse(slot(&mounts[0]));
        changes.record(Arc::downgrade(&newest), view, key());
        cache.submit(changes, Some(2));
        assert_eq!(cache.get(slot(&mounts[0]), &key()).unwrap().revision, Some(1));
        assert!(cache.get(slot(&mounts[1]), &key()).is_none());
        assert_eq!(cache.get(slot(&newest), &key()).unwrap().revision, Some(2));
        assert!(history.get(&backdrop_mount).is_some());
        assert_eq!(cache.lru.len(), CanvasCache::CANVAS_SLOTS);
        assert_eq!(cache.bytes, CanvasCache::CANVAS_SLOTS as u64 * 8);
        drop(mounts);
        drop(newest);
        cache.prune();
        assert!(cache.is_empty());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn transition_runs_pin_only_accepted_history_at_their_cut() {
        assert!(TransitionBudget::can_retain([2048, 2048]));
        assert!(!TransitionBudget::can_retain([2048, 2049]));
        let Some(gpu) = WgpuRenderer::new() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mount = Arc::new(());
        let independent_mount = Arc::new(());
        let first_run = Arc::new(());
        let next_run = Arc::new(());
        let independent_run_owner = Arc::new(());
        let region = Arc::downgrade(&mount);
        let independent = Arc::downgrade(&independent_mount);
        let first = Arc::downgrade(&first_run);
        let next = Arc::downgrade(&next_run);
        let mut history = PresentationHistory::default();
        let image = |x| TransitionRegion {
            texture: region_view(&test_view(&gpu)),
            bounds: PassBounds { origin: [x, 0], size: [1, 1] },
            scale: 1.0,
        };
        let old = |output: Option<TransitionPixels<wgpu::TextureView>>| {
            output.map(|pixels| (pixels.region.bounds.origin[0], pixels.sample.revision))
        };
        let key = |mount: &Weak<()>, run: &Weak<()>, revision| TransitionKey { mount: mount.clone(), run: run.clone(), revision };

        let mut initial = TransitionChanges::default();
        initial.record(region.clone(), 0, Some(image(0)));
        let pending = history.pending(Vec::new(), initial, sample(10));
        assert!(history.transition(key(&region, &first, 1), Some(&mut TransitionChanges::default())).is_none());
        history.accept(pending);

        let mut discarded = TransitionChanges::default();
        assert_eq!(old(history.transition(key(&region, &first, 1), Some(&mut discarded))), Some((0, 10)));
        discarded.record(region.clone(), 1, Some(image(1)));
        drop(history.pending(Vec::new(), discarded, sample(11)));
        assert!(history.transition(key(&region, &first, 1), None).is_none());

        let mut delayed = TransitionChanges::default();
        delayed.record(region.clone(), 1, Some(image(4)));
        delayed.record(independent.clone(), 0, Some(image(5)));
        let delayed = history.pending(Vec::new(), delayed, sample(11));
        let mut accepted = TransitionChanges::default();
        assert_eq!(old(history.transition(key(&region, &first, 1), Some(&mut accepted))), Some((0, 10)));
        accepted.record(region.clone(), 1, Some(image(2)));
        let pending = history.pending(Vec::new(), accepted, sample(12));
        history.accept(pending);
        history.accept(delayed);
        assert_eq!(old(history.transition(key(&region, &first, 1), None)), Some((0, 10)));
        assert!(history.transition(key(&region, &next, 2), None).is_none());
        let independent_run = Arc::downgrade(&independent_run_owner);
        assert_eq!(old(history.transition(key(&independent, &independent_run, 1), Some(&mut TransitionChanges::default()))), Some((5, 11)),);

        let mut delayed = TransitionChanges::default();
        delayed.record(region.clone(), 2, Some(image(6)));
        let delayed = history.pending(Vec::new(), delayed, sample(13));
        let mut interrupted = TransitionChanges::default();
        assert_eq!(old(history.transition(key(&region, &next, 2), Some(&mut interrupted))), Some((2, 12)));
        interrupted.record(region.clone(), 2, None);
        let pending = history.pending(Vec::new(), interrupted, sample(14));
        history.accept(pending);
        history.accept(delayed);
        assert_eq!(old(history.transition(key(&region, &first, 1), None)), Some((0, 10)));
        assert_eq!(old(history.transition(key(&region, &next, 2), None)), Some((2, 12)));
        let third_run = Arc::new(());
        assert!(history.transition(key(&region, &Arc::downgrade(&third_run), 3), Some(&mut TransitionChanges::default())).is_none());

        drop(first_run);
        drop(next_run);
        history.prune();
        assert!(history.transitions.pin_budget(None).reserve([2048, 2048]));
    }
}
