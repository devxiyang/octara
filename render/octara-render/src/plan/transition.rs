//! Accepted transition regions and run pins with device-independent storage limits.

use super::{PassBounds, paint::rgba_bytes};
use octara_model::{capture::PaintSample, paint::TransitionPaint};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::{collections::VecDeque, sync::Weak};

/// Identity of a region and its current transition run.
#[derive(Clone)]
pub struct TransitionKey {
    pub mount: Weak<()>,
    pub run: Weak<()>,
    pub revision: u64,
}

impl TransitionKey {
    pub fn new(paint: &TransitionPaint) -> Self {
        Self { mount: paint.mount.downgrade(), run: paint.run.downgrade(), revision: paint.revision }
    }
}

/// An immutable image in window coordinates, with a backend-supplied texture handle.
#[derive(Clone)]
pub struct TransitionRegion<T> {
    pub texture: T,
    pub bounds: PassBounds,
    pub scale: f32,
}

/// The image and frame sample exposed to a transition.
#[derive(Clone)]
pub struct TransitionPixels<T> {
    pub region: TransitionRegion<T>,
    pub sample: PaintSample,
}

/// Independent limits for accepted regions, active pins, and regions staged by a frame.
#[derive(Clone, Copy, Default)]
pub struct TransitionBudget {
    slots: usize,
    bytes: u64,
}

impl TransitionBudget {
    const SLOTS: usize = 64;
    const BYTES: u64 = 32 * 1024 * 1024;

    pub fn can_retain(size: [u32; 2]) -> bool {
        rgba_bytes(size) <= Self::BYTES
    }

    pub fn reserve(&mut self, size: [u32; 2]) -> bool {
        let bytes = self.bytes.saturating_add(rgba_bytes(size));
        if self.slots >= Self::SLOTS || bytes > Self::BYTES {
            return false;
        }
        self.slots += 1;
        self.bytes = bytes;
        true
    }

    fn release(&mut self, size: [u32; 2]) {
        self.slots -= 1;
        self.bytes -= rgba_bytes(size);
    }
}

/// Candidate regions and pins, published only on host acceptance.
pub struct TransitionChanges<T> {
    regions: SmallVec<[RegionChange<T>; 1]>,
    region_budget: TransitionBudget,
    pins: SmallVec<[Pin<T>; 1]>,
    pin_budget: TransitionBudget,
}

struct RegionChange<T> {
    mount: Weak<()>,
    revision: u64,
    image: Option<TransitionRegion<T>>,
}

struct Pin<T> {
    key: TransitionKey,
    pixels: TransitionPixels<T>,
}

impl<T> Default for TransitionChanges<T> {
    fn default() -> Self {
        Self {
            regions: SmallVec::new(),
            region_budget: TransitionBudget::default(),
            pins: SmallVec::new(),
            pin_budget: TransitionBudget::default(),
        }
    }
}

impl<T> TransitionChanges<T> {
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    pub fn has_images(&self) -> bool {
        self.region_budget.slots != 0
    }

    /// A change without pixels still supersedes an older accepted revision.
    pub fn record(&mut self, mount: Weak<()>, revision: u64, image: Option<TransitionRegion<T>>) {
        let image = image.filter(|image| self.region_budget.reserve(image.bounds.size));
        self.regions.push(RegionChange { mount, revision, image });
    }

    /// Stage a pin after the planner reserves capacity alongside existing pins.
    pub fn pin(&mut self, key: TransitionKey, pixels: TransitionPixels<T>) {
        if self.pins.iter().all(|entry| !entry.key.run.ptr_eq(&key.run)) && self.pin_budget.reserve(pixels.region.bounds.size) {
            self.pins.push(Pin { key, pixels });
        }
    }
}

/// Availability reported by the backend that produced the accepted image.
pub enum TransitionAvailability {
    Ready,
    Waiting,
    Failed,
}

pub enum TransitionSource<'a, T> {
    Missing,
    Waiting,
    Pinned(&'a TransitionPixels<T>),
    Accepted(&'a TransitionPixels<T>),
}

struct AcceptedRegion<T, P> {
    mount: Weak<()>,
    revision: u64,
    sequence: u64,
    image: Option<AcceptedImage<T, P>>,
}

struct AcceptedImage<T, P> {
    pixels: TransitionPixels<T>,
    producer: P,
}

/// Revision ordering, memory accounting, and pins shared by GPU backends.
///
/// The backend controls the lifetime and availability of the producer of each accepted image.
pub struct TransitionHistory<T, P = ()> {
    // Preserve the revision of each live mount even after evicting its pixels.
    regions: FxHashMap<usize, AcceptedRegion<T, P>>,
    recent: VecDeque<usize>,
    region_budget: TransitionBudget,
    pins: FxHashMap<usize, Pin<T>>,
    pin_budget: TransitionBudget,
}

impl<T, P> Default for TransitionHistory<T, P> {
    fn default() -> Self {
        Self {
            regions: FxHashMap::default(),
            recent: VecDeque::new(),
            region_budget: TransitionBudget::default(),
            pins: FxHashMap::default(),
            pin_budget: TransitionBudget::default(),
        }
    }
}

impl<T, P> TransitionHistory<T, P> {
    /// Return the latest accepted image of a live mount when its producer has completed.
    pub fn latest(&self, mount: &Weak<()>, availability: impl FnOnce(&P) -> TransitionAvailability) -> Option<&TransitionPixels<T>> {
        let region = self.regions.get(&mount.as_ptr().addr()).filter(|region| region.mount.ptr_eq(mount))?;
        let image = region.image.as_ref()?;
        matches!(availability(&image.producer), TransitionAvailability::Ready).then_some(&image.pixels)
    }

    pub fn pin_budget(&self, staged: Option<&TransitionChanges<T>>) -> TransitionBudget {
        let staged = staged.map_or_else(TransitionBudget::default, |changes| changes.pin_budget);
        TransitionBudget { slots: self.pin_budget.slots + staged.slots, bytes: self.pin_budget.bytes + staged.bytes }
    }

    pub fn source<'a>(
        &'a self,
        key: &TransitionKey,
        staged: Option<&'a TransitionChanges<T>>,
        read_accepted: bool,
        availability: impl FnOnce(&P) -> TransitionAvailability,
    ) -> TransitionSource<'a, T> {
        let pin = self
            .pins
            .get(&key.run.as_ptr().addr())
            .or_else(|| staged.and_then(|changes| changes.pins.iter().find(|entry| entry.key.run.ptr_eq(&key.run))));
        if let Some(pin) = pin {
            return if pin.key.mount.ptr_eq(&key.mount) && pin.key.revision == key.revision {
                TransitionSource::Pinned(&pin.pixels)
            } else {
                TransitionSource::Missing
            };
        }
        if !read_accepted {
            return TransitionSource::Missing;
        }
        let Some(image) = self
            .regions
            .get(&key.mount.as_ptr().addr())
            .filter(|region| region.revision < key.revision)
            .and_then(|region| region.image.as_ref())
        else {
            return TransitionSource::Missing;
        };
        match availability(&image.producer) {
            TransitionAvailability::Ready => TransitionSource::Accepted(&image.pixels),
            TransitionAvailability::Waiting => TransitionSource::Waiting,
            TransitionAvailability::Failed => TransitionSource::Missing,
        }
    }

    /// Drop dead mounts and runs and discard pixels from failed producers.
    pub fn prune(&mut self, mut keep_image: impl FnMut(&mut P) -> bool) {
        self.regions.retain(|&slot, region| {
            let live = region.mount.strong_count() != 0;
            if region.image.as_mut().is_some_and(|image| !live || !keep_image(&mut image.producer)) {
                let image = region.image.take().expect("transition image to prune");
                self.region_budget.release(image.pixels.region.bounds.size);
                self.recent.retain(|&cached| cached != slot);
            }
            live
        });
        self.pins.retain(|_, pin| {
            let live = pin.key.run.strong_count() != 0 && pin.key.mount.strong_count() != 0;
            if !live {
                self.pin_budget.release(pin.pixels.region.bounds.size);
            }
            live
        });
    }

    /// Publish a submitted candidate, respecting both frame order and content revision.
    pub fn accept(&mut self, changes: TransitionChanges<T>, sample: Option<PaintSample>, sequence: u64, producer: impl Fn() -> P) {
        for RegionChange { mount, revision, image } in changes.regions {
            let slot = mount.as_ptr().addr();
            if mount.strong_count() == 0
                || self.regions.get(&slot).is_some_and(|region| region.sequence > sequence || region.revision > revision)
            {
                continue;
            }
            if self.evict_pixels(slot) {
                self.recent.retain(|&cached| cached != slot);
            }
            let image = image.zip(sample).map(|(region, sample)| {
                while !self.region_budget.reserve(region.bounds.size) {
                    let oldest = self.recent.pop_front().expect("a transition region over budget");
                    self.evict_pixels(oldest);
                }
                self.recent.push_back(slot);
                AcceptedImage { pixels: TransitionPixels { region, sample }, producer: producer() }
            });
            self.regions.insert(slot, AcceptedRegion { mount, revision, sequence, image });
        }
        for pin in changes.pins {
            let run = pin.key.run.as_ptr().addr();
            let mount = pin.key.mount.as_ptr().addr();
            if !self.pins.contains_key(&run)
                && pin.key.run.strong_count() != 0
                && pin.key.mount.strong_count() != 0
                && self.regions.get(&mount).is_some_and(|region| region.sequence == sequence && region.revision == pin.key.revision)
                && self.pin_budget.reserve(pin.pixels.region.bounds.size)
            {
                self.pins.insert(run, pin);
            }
        }
    }

    fn evict_pixels(&mut self, slot: usize) -> bool {
        let Some(image) = self.regions.get_mut(&slot).and_then(|region| region.image.take()) else { return false };
        self.region_budget.release(image.pixels.region.bounds.size);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::Duration};

    fn key(mount: &Arc<()>, run: &Arc<()>, revision: u64) -> TransitionKey {
        TransitionKey { mount: Arc::downgrade(mount), run: Arc::downgrade(run), revision }
    }

    fn candidate(key: &TransitionKey, texture: u64, size: [u32; 2]) -> TransitionChanges<u64> {
        let mut changes = TransitionChanges::default();
        let image = TransitionRegion { texture, bounds: PassBounds { origin: [0, 0], size }, scale: 1.0 };
        changes.record(key.mount.clone(), key.revision, Some(image));
        changes
    }

    fn sample(revision: u64) -> Option<PaintSample> {
        Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) })
    }

    #[test]
    fn transition_pins_survive_eviction_and_evicted_revisions_reject_delayed_acceptance() {
        let mount = Arc::new(());
        let run = Arc::new(());
        let other = Arc::new(());
        let seed = key(&mount, &mount, 0);
        let cut = key(&mount, &run, 1);
        let next = key(&mount, &other, 2);
        let full_budget = [2048, 2048];
        let mut history = TransitionHistory::<u64>::default();
        let ready = |_: &()| TransitionAvailability::Ready;

        let initial = candidate(&seed, 4, full_budget);
        assert!(matches!(history.source(&cut, None, true, ready), TransitionSource::Missing));
        history.accept(initial, sample(4), 1, || ());
        let TransitionSource::Accepted(old) = history.source(&cut, None, true, ready) else { panic!("accepted seed") };
        let mut current = candidate(&cut, 5, full_budget);
        current.pin(cut.clone(), old.clone());
        assert!(matches!(history.source(&cut, Some(&current), false, ready), TransitionSource::Pinned(_)));
        assert!(matches!(history.source(&cut, None, false, ready), TransitionSource::Missing));
        history.accept(current, sample(5), 3, || ());
        history.accept(candidate(&key(&other, &other, 0), 6, full_budget), sample(6), 4, || ());

        history.accept(candidate(&cut, 7, [1, 1]), sample(7), 2, || ());
        history.accept(candidate(&seed, 8, [1, 1]), sample(8), 5, || ());
        assert!(matches!(history.source(&next, None, true, ready), TransitionSource::Missing));
        let TransitionSource::Pinned(old) = history.source(&cut, None, false, ready) else { panic!("accepted pin") };
        assert_eq!((old.region.texture, Some(old.sample)), (4, sample(4)));
        assert!(!history.pin_budget(None).reserve([1, 1]));

        drop(run);
        history.prune(|()| true);
        assert!(history.pin_budget(None).reserve(full_budget));
    }

    #[test]
    fn transition_producer_availability_gates_reuse_and_frees_failed_images() {
        let mount = Arc::new(());
        let run = Arc::new(());
        let mut history = TransitionHistory::default();
        let readiness = |ready: &bool| if *ready { TransitionAvailability::Ready } else { TransitionAvailability::Waiting };
        let seed = key(&mount, &mount, 0);
        let cut = key(&mount, &run, 1);
        history.accept(candidate(&seed, 1, [2048, 2048]), sample(1), 2, || false);
        assert!(matches!(history.source(&cut, None, true, readiness), TransitionSource::Waiting));
        history.prune(|ready| {
            *ready = true;
            true
        });
        assert!(matches!(history.source(&cut, None, true, readiness), TransitionSource::Accepted(_)));
        assert!(matches!(history.source(&cut, None, true, |_| TransitionAvailability::Failed), TransitionSource::Missing));
        history.prune(|_| false);
        assert!(history.region_budget.reserve([2048, 2048]));
        history.region_budget.release([2048, 2048]);
        history.accept(candidate(&seed, 1, [1, 1]), sample(1), 1, || true);
        assert!(matches!(history.source(&cut, None, true, readiness), TransitionSource::Missing));
    }

    #[test]
    fn transition_budgets_bound_small_and_oversized_regions() {
        let mut budget = TransitionBudget::default();
        assert!(!budget.reserve([u32::MAX, u32::MAX]));
        for _ in 0..TransitionBudget::SLOTS {
            assert!(budget.reserve([1, 1]));
        }
        assert!(!budget.reserve([1, 1]));
        budget.release([1, 1]);
        assert!(budget.reserve([1, 1]));
    }
}
