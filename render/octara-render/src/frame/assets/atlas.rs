use super::{AssetError, FontInstanceKey, FrameAssets, HintSpec};
use octara_core::model::{image::ExternalTextureHandle, memory::MemoryPressure};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

const PAGE_SIZE: u32 = 2048;
const MAX_ACTIVE_BATCHES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolutionTier {
    Px16,
    Px32,
    Px64,
}

impl ResolutionTier {
    pub const fn cell_size(self) -> u32 {
        match self {
            Self::Px16 => 16,
            Self::Px32 => 32,
            Self::Px64 => 64,
        }
    }

    fn cells_per_side(self) -> u32 {
        PAGE_SIZE / self.cell_size()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font: FontInstanceKey,
    pub glyph_id: u32,
    pub spec: HintSpec,
    pub tier: ResolutionTier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasSlot {
    pub device_gen: u64,
    pub slot_gen: u64,
    pub page: u32,
    pub rect_px: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphReservation {
    /// Upload the CPU mask before the first draw using this slot.
    Upload(AtlasSlot),
    /// The slot is ready or its upload is earlier in this same frame.
    Sample(AtlasSlot),
    /// Use the analytic outline while another frame owns production or the budget is full.
    Outline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuCompletionToken {
    pub device_gen: u64,
    pub submission: u64,
}

/// Retains an external image for a consumer whose lifetime may exceed GPU execution.
#[derive(Clone, Debug)]
pub struct ExternalConsumerToken(ExternalTextureHandle);

impl ExternalConsumerToken {
    pub(super) fn new(texture: &ExternalTextureHandle) -> Self {
        Self(texture.clone())
    }

    pub fn texture(&self) -> &ExternalTextureHandle {
        &self.0
    }
}

#[derive(Clone)]
pub struct GlyphAtlasPolicy(Arc<Mutex<Atlas>>);

struct Atlas {
    device_gen: u64,
    max_pages: u32,
    pressure: MemoryPressure,
    next_batch: u64,
    next_slot: u64,
    completed: Option<u64>,
    entries: HashMap<GlyphKey, Entry>,
    pages: Vec<Option<Page>>,
    batches: HashMap<u64, Batch>,
    submitted: HashMap<GpuCompletionToken, Submission>,
    early_completions: HashMap<GpuCompletionToken, bool>,
}

struct Page {
    tier: ResolutionTier,
    pins: usize,
    next: u32,
    free: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Entry {
    slot: AtlasSlot,
    cell: u32,
    state: Residency,
}

#[derive(Clone, Copy)]
enum Residency {
    Scheduled(u64),
    Ready,
}

#[derive(Default)]
struct Batch {
    pages: HashSet<u32>,
    jobs: Vec<GlyphKey>,
}

struct Submission {
    batch: u64,
    _external: Vec<ExternalConsumerToken>,
    _assets: Option<FrameAssets>,
}

impl GlyphAtlasPolicy {
    pub fn new(device_gen: u64, max_pages: u32) -> Self {
        Self(Arc::new(Mutex::new(Atlas {
            device_gen,
            max_pages,
            pressure: MemoryPressure::Normal,
            next_batch: 0,
            next_slot: 0,
            completed: None,
            entries: HashMap::new(),
            pages: Vec::new(),
            batches: HashMap::new(),
            submitted: HashMap::new(),
            early_completions: HashMap::new(),
        })))
    }

    pub fn begin(&self) -> Result<FrameReservation, AssetError> {
        let mut atlas = self.0.lock().unwrap();
        if atlas.batches.len() >= MAX_ACTIVE_BATCHES {
            return Err(AssetError::Capacity);
        }
        let batch = atlas.next_batch.checked_add(1).ok_or(AssetError::Capacity)?;
        atlas.next_batch = batch;
        atlas.batches.insert(batch, Batch::default());
        Ok(FrameReservation {
            policy: self.clone(),
            device_gen: atlas.device_gen,
            batch,
            external: Vec::new(),
            assets: None,
            committed: false,
        })
    }

    pub(super) fn owns(&self, reservation: &FrameReservation) -> bool {
        Arc::ptr_eq(&self.0, &reservation.policy.0)
    }

    /// A page owns 2048 by 2048 R8 texels. Backends allocate storage only for pages in use.
    pub const fn page_size() -> u32 {
        PAGE_SIZE
    }

    /// Retires all submissions through this point on the device's ordered graphics queue.
    pub fn complete(&self, token: GpuCompletionToken) {
        let mut atlas = self.0.lock().unwrap();
        if token.device_gen != atlas.device_gen || atlas.completed.is_some_and(|completed| completed >= token.submission) {
            return;
        }
        atlas.completed = Some(token.submission);
        let finished: Vec<_> =
            atlas.submitted.extract_if(|key, _| key.submission <= token.submission).map(|(_, submission)| submission).collect();
        for submission in &finished {
            atlas.finish_batch(submission.batch, true);
        }
        drop(atlas);
        drop(finished);
    }

    /// Retires one submission, invalidating any slots written by a failed command.
    pub fn complete_result(&self, token: GpuCompletionToken, success: bool) {
        let mut atlas = self.0.lock().unwrap();
        if token.device_gen != atlas.device_gen {
            return;
        }
        if let Some(submission) = atlas.submitted.remove(&token) {
            atlas.finish_batch(submission.batch, success);
            drop(atlas);
            drop(submission);
        } else if atlas.batches.len() > atlas.submitted.len() && atlas.early_completions.len() < MAX_ACTIVE_BATCHES {
            // Completion callbacks may beat the caller's commit of an already submitted frame.
            atlas.early_completions.entry(token).or_insert(success);
        }
    }

    pub(super) fn pressure(&self) -> MemoryPressure {
        self.0.lock().unwrap().pressure
    }

    pub fn set_memory_pressure(&self, pressure: MemoryPressure) {
        let mut atlas = self.0.lock().unwrap();
        atlas.pressure = pressure;
        atlas.reclaim_under_pressure();
    }

    /// Invalidates the old device's slots and submissions without awaiting its timeline.
    pub fn replace_device(&self, device_gen: u64) {
        let mut atlas = self.0.lock().unwrap();
        if device_gen <= atlas.device_gen {
            return;
        }
        atlas.device_gen = device_gen;
        atlas.completed = None;
        atlas.entries.clear();
        atlas.pages.clear();
        atlas.batches.clear();
        atlas.early_completions.clear();
        let submitted = std::mem::take(&mut atlas.submitted);
        drop(atlas);
        drop(submitted);
    }

    /// Current logical page IDs, used by backends to retire evicted physical storage.
    pub fn resident_pages(&self) -> Vec<u32> {
        self.0.lock().unwrap().pages.iter().enumerate().filter_map(|(id, page)| page.as_ref().map(|_| id as u32)).collect()
    }
}

/// Exclusively owns reservations for a prepared frame and rolls back on drop.
pub struct FrameReservation {
    policy: GlyphAtlasPolicy,
    device_gen: u64,
    batch: u64,
    external: Vec<ExternalConsumerToken>,
    assets: Option<FrameAssets>,
    committed: bool,
}

impl FrameReservation {
    pub fn device_generation(&self) -> u64 {
        self.device_gen
    }

    /// The asset table must be the one sealed with this specific prepared batch.
    pub fn owns_assets(&self, assets: &FrameAssets) -> bool {
        self.assets.as_ref().is_some_and(|retained| Arc::ptr_eq(&retained.0, &assets.0))
    }

    pub(super) fn retain_assets(&mut self, assets: FrameAssets) {
        self.assets = Some(assets);
    }

    pub fn reserve_glyph(&mut self, key: GlyphKey) -> Result<GlyphReservation, AssetError> {
        let mut atlas = self.policy.0.lock().unwrap();
        if self.device_gen != atlas.device_gen {
            return Err(AssetError::StaleDevice);
        }
        atlas.reserve_glyph(self.batch, key)
    }

    pub(super) fn sample_resident_glyph(&mut self, key: &GlyphKey) -> Result<Option<AtlasSlot>, AssetError> {
        let mut atlas = self.policy.0.lock().unwrap();
        if self.device_gen != atlas.device_gen {
            return Err(AssetError::StaleDevice);
        }
        if atlas.pressure == MemoryPressure::Critical {
            return Ok(None);
        }
        let Some(entry) = atlas.entries.get(key).copied() else { return Ok(None) };
        if matches!(entry.state, Residency::Scheduled(producer) if producer != self.batch) {
            return Ok(None);
        }
        atlas.pin(self.batch, entry.slot.page);
        Ok(Some(entry.slot))
    }

    pub fn lease_texture(&mut self, texture: &ExternalTextureHandle) -> ExternalConsumerToken {
        if let Some(token) = self.external.iter().find(|token| token.texture() == texture) {
            return token.clone();
        }
        let token = ExternalConsumerToken::new(texture);
        self.external.push(token.clone());
        token
    }

    /// Binds this reservation to a GPU submission. Call only after a successful submit.
    pub fn commit(mut self, token: GpuCompletionToken) -> Result<(), AssetError> {
        let mut atlas = self.policy.0.lock().unwrap();
        if self.device_gen != atlas.device_gen || self.device_gen != token.device_gen {
            return Err(AssetError::StaleDevice);
        }
        let already_completed = atlas
            .early_completions
            .remove(&token)
            .or_else(|| atlas.completed.filter(|&completed| completed >= token.submission).map(|_| true));
        if let Some(success) = already_completed {
            atlas.finish_batch(self.batch, success);
            self.committed = true;
            return Ok(());
        }
        let std::collections::hash_map::Entry::Vacant(submission) = atlas.submitted.entry(token) else {
            return Err(AssetError::DuplicateCompletion);
        };
        submission.insert(Submission { batch: self.batch, _external: std::mem::take(&mut self.external), _assets: self.assets.take() });
        self.committed = true;
        Ok(())
    }

    pub fn rollback(self) {
        drop(self);
    }
}

impl Drop for FrameReservation {
    fn drop(&mut self) {
        if !self.committed {
            let mut atlas = self.policy.0.lock().unwrap();
            if self.device_gen == atlas.device_gen {
                atlas.finish_batch(self.batch, false);
            }
        }
    }
}

impl Atlas {
    fn reserve_glyph(&mut self, batch: u64, key: GlyphKey) -> Result<GlyphReservation, AssetError> {
        if self.pressure == MemoryPressure::Critical {
            return Ok(GlyphReservation::Outline);
        }
        if let Some(entry) = self.entries.get(&key).copied() {
            if matches!(entry.state, Residency::Scheduled(producer) if producer != batch) {
                return Ok(GlyphReservation::Outline);
            }
            self.pin(batch, entry.slot.page);
            return Ok(GlyphReservation::Sample(entry.slot));
        }
        let slot_gen = self.next_slot.checked_add(1).ok_or(AssetError::Capacity)?;
        let tier = key.tier;
        let Some(page) = self.allocate_page(tier) else {
            return Ok(GlyphReservation::Outline);
        };
        self.next_slot = slot_gen;
        let storage = self.pages[page as usize].as_mut().expect("allocated atlas page");
        let cell = storage.free.pop().unwrap_or_else(|| {
            let cell = storage.next;
            storage.next += 1;
            cell
        });
        let side = tier.cells_per_side();
        let size = tier.cell_size();
        let slot =
            AtlasSlot { device_gen: self.device_gen, slot_gen, page, rect_px: [(cell % side) * size, (cell / side) * size, size, size] };
        self.entries.insert(key.clone(), Entry { slot, cell, state: Residency::Scheduled(batch) });
        self.batches.get_mut(&batch).expect("active atlas batch").jobs.push(key);
        self.pin(batch, page);
        Ok(GlyphReservation::Upload(slot))
    }

    fn allocate_page(&mut self, tier: ResolutionTier) -> Option<u32> {
        let cells = tier.cells_per_side().pow(2);
        if let Some(index) = self
            .pages
            .iter()
            .position(|page| page.as_ref().is_some_and(|page| page.tier == tier && (!page.free.is_empty() || page.next < cells)))
        {
            return Some(index as u32);
        }
        let page = Some(Page { tier, pins: 0, next: 0, free: Vec::new() });
        if let Some(index) = self.pages.iter().position(Option::is_none) {
            self.pages[index] = page;
            return Some(index as u32);
        }
        if self.pages.len() < self.max_pages as usize {
            let index = self.pages.len() as u32;
            self.pages.push(page);
            return Some(index);
        }
        // Reuse an entire unreferenced page when all pages at the desired tier are full.
        let index = self.pages.iter().position(|page| page.as_ref().is_some_and(|page| page.pins == 0))? as u32;
        self.entries.retain(|_, entry| entry.slot.page != index);
        self.pages[index as usize] = page;
        Some(index)
    }

    fn pin(&mut self, batch: u64, index: u32) {
        if self.batches.get_mut(&batch).expect("active atlas batch").pages.insert(index) {
            self.pages[index as usize].as_mut().expect("pinned atlas page").pins += 1;
        }
    }

    fn finish_batch(&mut self, id: u64, completed: bool) {
        let Some(batch) = self.batches.remove(&id) else { return };
        for key in batch.jobs {
            if completed {
                self.entries.get_mut(&key).expect("submitted atlas slot").state = Residency::Ready;
            } else {
                let entry = self.entries.remove(&key).expect("reserved atlas slot");
                self.pages[entry.slot.page as usize].as_mut().expect("pinned atlas page").free.push(entry.cell);
            }
        }
        for page in batch.pages {
            self.pages[page as usize].as_mut().expect("pinned atlas page").pins -= 1;
        }
        if self.batches.len() == self.submitted.len() {
            self.early_completions.clear();
        }
        self.reclaim_under_pressure();
    }

    fn reclaim_under_pressure(&mut self) {
        if self.pressure == MemoryPressure::Critical {
            for page in &mut self.pages {
                if page.as_ref().is_some_and(|page| page.pins == 0) {
                    *page = None;
                }
            }
            self.entries.retain(|_, entry| self.pages[entry.slot.page as usize].is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_core::model::paint::{FontFace, FontId};

    fn glyph(glyph_id: u32) -> GlyphKey {
        GlyphKey {
            font: FontInstanceKey {
                face: FontFace { id: FontId(1), index: 0, data: (&[] as &'static [u8]).into() },
                coords: Vec::new(),
                embolden: false,
                skew: 0.0,
            },
            glyph_id,
            spec: HintSpec { ppem_px: 20, subpixel_x: 0, mode: crate::curves::GlyphHintMode::None },
            tier: ResolutionTier::Px32,
        }
    }

    #[test]
    fn a_second_window_falls_back_until_a_cancelled_producer_can_be_retried() {
        let policy = GlyphAtlasPolicy::new(7, 1);
        let mut a = policy.begin().unwrap();
        let mut b = policy.begin().unwrap();
        let GlyphReservation::Upload(old) = a.reserve_glyph(glyph(1)).unwrap() else { panic!("producer") };
        assert_eq!(a.reserve_glyph(glyph(1)).unwrap(), GlyphReservation::Sample(old));
        assert_eq!(b.reserve_glyph(glyph(1)).unwrap(), GlyphReservation::Outline);
        a.rollback();

        let GlyphReservation::Upload(new) = b.reserve_glyph(glyph(1)).unwrap() else { panic!("replacement producer") };
        assert_eq!(new.rect_px, old.rect_px);
        assert_ne!(new.slot_gen, old.slot_gen);
        let token = GpuCompletionToken { device_gen: 7, submission: 1 };
        b.commit(token).unwrap();

        let mut next = policy.begin().unwrap();
        assert_eq!(next.reserve_glyph(glyph(1)).unwrap(), GlyphReservation::Outline);
        policy.complete(token);
        assert_eq!(next.reserve_glyph(glyph(1)).unwrap(), GlyphReservation::Sample(new));
    }

    #[test]
    fn completion_observed_before_commit_makes_the_slot_ready() {
        let policy = GlyphAtlasPolicy::new(1, 1);
        let token = GpuCompletionToken { device_gen: 1, submission: 1 };
        let mut producer = policy.begin().unwrap();
        let GlyphReservation::Upload(slot) = producer.reserve_glyph(glyph(1)).unwrap() else { panic!("producer") };
        policy.complete(token);
        producer.commit(token).unwrap();
        assert_eq!(policy.begin().unwrap().reserve_glyph(glyph(1)).unwrap(), GlyphReservation::Sample(slot));
    }

    #[test]
    fn a_full_budget_reuses_only_unreferenced_pages() {
        let policy = GlyphAtlasPolicy::new(1, 1);
        let mut small = policy.begin().unwrap();
        let first = glyph(1);
        let second = GlyphKey { tier: ResolutionTier::Px64, ..glyph(2) };
        let GlyphReservation::Upload(old) = small.reserve_glyph(first).unwrap() else { panic!("first tier") };
        let token = GpuCompletionToken { device_gen: 1, submission: 1 };
        small.commit(token).unwrap();

        let mut large = policy.begin().unwrap();
        assert_eq!(large.reserve_glyph(second.clone()).unwrap(), GlyphReservation::Outline);
        policy.complete(token);
        let GlyphReservation::Upload(reused) = large.reserve_glyph(second).unwrap() else { panic!("second tier") };
        assert_eq!(reused.page, old.page);
        assert_ne!(reused.slot_gen, old.slot_gen);
        assert_eq!(reused.rect_px[2..], [64, 64]);
    }

    #[test]
    fn an_external_consumer_can_outlive_gpu_completion() {
        use octara_core::model::image::ExternalTextureKind;

        let policy = GlyphAtlasPolicy::new(1, 1);
        let texture = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (4, 4), ());
        let weak = texture.downgrade();
        let mut frame = policy.begin().unwrap();
        let consumer = frame.lease_texture(&texture);
        drop(texture);
        let completion = GpuCompletionToken { device_gen: 1, submission: 1 };
        frame.commit(completion).unwrap();

        policy.complete(completion);
        assert!(weak.upgrade().is_some());
        drop(consumer);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn critical_pressure_waits_for_the_last_reader_and_device_loss_rejects_stale_reservations() {
        let policy = GlyphAtlasPolicy::new(1, 1);
        let token = GpuCompletionToken { device_gen: 1, submission: 1 };
        let mut producer = policy.begin().unwrap();
        assert!(matches!(producer.reserve_glyph(glyph(1)).unwrap(), GlyphReservation::Upload(_)));
        producer.commit(token).unwrap();
        policy.set_memory_pressure(MemoryPressure::Critical);
        assert_eq!(policy.resident_pages(), [0]);
        let mut blocked = policy.begin().unwrap();
        assert_eq!(blocked.reserve_glyph(glyph(2)).unwrap(), GlyphReservation::Outline);
        policy.complete(token);
        assert!(policy.resident_pages().is_empty());

        policy.replace_device(2);
        assert_eq!(blocked.reserve_glyph(glyph(2)), Err(AssetError::StaleDevice));
        policy.set_memory_pressure(MemoryPressure::Normal);
        assert!(matches!(
            policy.begin().unwrap().reserve_glyph(glyph(2)).unwrap(),
            GlyphReservation::Upload(AtlasSlot { device_gen: 2, .. })
        ));
    }
}
