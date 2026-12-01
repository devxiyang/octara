//! Sample admission, texture placement, and eviction.

use super::*;

/// Reusable staging for resolved atlas sample bindings.
#[derive(Default)]
pub struct AtlasSampleScratch {
    misses: Vec<usize>,
    bindings: Vec<SampleBinding>,
    handles: Vec<Option<AtlasHandle>>,
}

impl AtlasSampleScratch {
    pub fn bindings(&self) -> &[SampleBinding] {
        &self.bindings
    }

    pub fn handles(&self) -> &[Option<AtlasHandle>] {
        &self.handles
    }

    pub fn clear(&mut self) {
        self.misses.clear();
        self.bindings.clear();
        self.handles.clear();
    }
}

impl AtlasAllocator {
    pub(super) fn prepare(
        &mut self,
        limits: AtlasLimits,
        requests: &[DrawSample],
        hints: &[Option<AtlasHandle>],
        stage_glyph_pixels: bool,
    ) -> Result<(Vec<SampleBinding>, Vec<Option<AtlasHandle>>), AtlasError> {
        let mut scratch = AtlasSampleScratch::default();
        self.prepare_into(limits, requests, hints, stage_glyph_pixels, &mut scratch)?;
        Ok((scratch.bindings, scratch.handles))
    }

    pub(super) fn prepare_into(
        &mut self,
        limits: AtlasLimits,
        requests: &[DrawSample],
        hints: &[Option<AtlasHandle>],
        stage_glyph_pixels: bool,
        scratch: &mut AtlasSampleScratch,
    ) -> Result<(), AtlasError> {
        scratch.clear();
        let AtlasSampleScratch { misses, bindings, handles } = scratch;
        bindings.reserve(requests.len());
        handles.reserve(requests.len());
        for (index, request) in requests.iter().enumerate() {
            if let Some(handle) = hints.get(index).copied().flatten()
                && let Some(binding) = self.pin_handle(handle)?
            {
                bindings.push(binding.clone());
                handles.push(Some(handle));
                continue;
            }
            if let Some(handle) = self.samples.lookup(request) {
                let binding = self.pin_handle(handle)?.expect("a binding indexed by its key");
                bindings.push(binding.clone());
                handles.push(Some(handle));
                continue;
            }
            misses.push(index);
            bindings.push(SampleBinding::Missing);
            handles.push(None);
        }

        for index in misses.drain(..) {
            let request = &requests[index];
            // Another miss with the same key may already have staged this binding.
            if let Some(handle) = self.samples.lookup(request) {
                bindings[index] = self.validate_handle(handle).expect("a binding indexed by its key").clone();
                handles[index] = Some(handle);
                continue;
            }
            let (binding, key) = match request {
                DrawSample::Glyph(glyph) => (
                    self.place_glyph(limits, &glyph.image, glyph.outline_size.is_some(), stage_glyph_pixels)?,
                    SampleKey::Glyph(glyph.key.clone()),
                ),
                DrawSample::Path(path, at) => (self.place_path(limits, path, at)?, SampleKey::Path(at.key)),
                DrawSample::Image(image) => (self.place_image(limits, &image.image)?, SampleKey::Image(image_key(&image.image))),
            };
            handles[index] = self.cache_binding(key, &binding);
            bindings[index] = binding;
        }
        Ok(())
    }

    fn cache_binding(&mut self, key: SampleKey, binding: &SampleBinding) -> Option<AtlasHandle> {
        let arrays = match binding {
            SampleBinding::Missing => return None,
            SampleBinding::Glyph(region) | SampleBinding::Image(region) => SampleArrays::One(self.slots[&region.id].array),
            SampleBinding::Path(tiles) => {
                let mut indices: Vec<_> = tiles.iter().map(|tile| self.slots[&tile.region.id].array).collect();
                indices.sort_unstable();
                indices.dedup();
                SampleArrays::Many(indices.into_boxed_slice())
            }
        };
        let handle = self.samples.insert(CachedSample { binding: binding.clone(), key, arrays, used: self.frame });
        for region in binding.regions() {
            self.slots.get_mut(&region.id).expect("a new atlas region").sample = Some(handle.slot);
        }
        Some(handle)
    }

    fn invalidate_sample(&mut self, index: u32) {
        if let Some(sample) = self.samples.remove(index) {
            // Tiles in other arrays may still occupy space. Keep their last-use
            // age, and detach them before the handle's slot is reused.
            for region in sample.binding.regions() {
                if let Some(slot) = self.slots.get_mut(&region.id) {
                    slot.used = sample.used;
                    slot.sample = None;
                }
            }
        }
    }

    /// Keep placements whose writes are submitted through an ordered GPU queue.
    pub fn commit_uploads(&mut self) {
        self.pending.clear();
        self.pending_slots.clear();
        self.new_arrays.clear();
    }

    /// Drop uncommitted placements and trim arrays outside the current working set.
    /// The caller releases the GPU resources named by `retired_arrays`.
    pub fn finish_frame(&mut self) {
        self.finish_frame_with_budget(false);
    }

    /// Completes a device frame using the real-time eviction allowance.
    pub fn finish_frame_realtime(&mut self) {
        self.finish_frame_with_budget(true);
    }

    fn finish_frame_with_budget(&mut self, realtime: bool) {
        if !self.pending_slots.is_empty() {
            self.discard_uploads();
        }
        self.trim_memory(&mut CacheTrim::new(self.pressure, realtime));
    }

    /// Reclaim cold GPU atlas arrays without invalidating pinned samples.
    pub fn trim_memory(&mut self, trim: &mut CacheTrim<'_>) {
        self.pressure = trim.pressure();
        self.trim(trim);
        if std::mem::take(&mut self.invalidated) {
            self.epoch = self.epoch.wrapping_add(1);
        }
    }

    /// Drop every placement and upload while preserving monotonic array and tile identities.
    pub fn clear(&mut self) {
        let mut samples = std::mem::take(&mut self.samples);
        samples.clear();
        *self = Self {
            identity: self.identity,
            samples,
            epoch: self.epoch.wrapping_add(1),
            next_id: self.next_id,
            cache_limit: self.cache_limit,
            frame_limit: self.frame_limit,
            pressure: self.pressure,
            ..Self::default()
        };
    }

    fn next_id(&mut self) -> NonZeroU64 {
        let id = NonZeroU64::new(self.next_id).expect("a nonzero atlas identity");
        self.next_id = self.next_id.checked_add(1).expect("atlas identity exhausted");
        id
    }

    #[cfg(test)]
    pub(super) fn touch(&mut self, region: Region) -> Result<(), AtlasError> {
        let slot = self.slots.get_mut(&region.id).expect("a retained atlas region");
        debug_assert_ne!(slot.used, self.frame, "each region is pinned once per frame");
        self.arrays[slot.array].as_mut().expect("an atlas array").pin(self.frame, &mut self.frame_bytes, self.frame_limit)?;
        slot.used = self.frame;
        Ok(())
    }

    fn place_glyph(
        &mut self,
        limits: AtlasLimits,
        image: &GlyphImage,
        outline: bool,
        stage_pixels: bool,
    ) -> Result<SampleBinding, AtlasError> {
        let size = [image.width, image.height];
        if size.contains(&0) {
            return Ok(SampleBinding::Missing);
        }
        let limits = AtlasLimits { max_dimension: limits.max_dimension.min(u16::MAX.into()), ..limits };
        let family = if outline { AtlasFamily::GlyphOutline } else { AtlasFamily::Glyph };
        let region = self.reserve(limits, family, size)?;
        if stage_pixels {
            let pixels = if image.color || outline {
                image.data.clone()
            } else {
                image.data.iter().flat_map(|&alpha| [0, 0, 0, alpha]).collect::<Vec<_>>().into()
            };
            self.push_upload(region, family, 0, pixels, image.width * 4, 0)?;
        } else {
            self.upload_bytes += u64::from(image.width) * u64::from(image.height) * 4;
        }
        Ok(SampleBinding::Glyph(region))
    }

    fn place_path(&mut self, limits: AtlasLimits, path: &PathPaint, at: &paths::Placed) -> Result<SampleBinding, AtlasError> {
        checked_bytes(0, u64::from(at.width) * u64::from(at.height), self.frame_limit)?;
        let mask = paths::rasterize(path, at);
        let pixels: Arc<[u8]> = mask.data.into();
        let edge = PATH_TILE.min(AtlasFamily::Mask.edge(limits.max_dimension));
        let mut tiles = Vec::new();
        for y in (0..mask.height).step_by(edge as usize) {
            for x in (0..mask.width).step_by(edge as usize) {
                let size = [edge.min(mask.width - x), edge.min(mask.height - y)];
                let region = self.reserve(limits, AtlasFamily::Mask, size)?;
                let offset = y as usize * mask.width as usize + x as usize;
                self.push_upload(region, AtlasFamily::Mask, 0, pixels.clone(), mask.width, offset)?;
                tiles.push(PathTile { region, offset: [x, y] });
            }
        }
        Ok(SampleBinding::Path(tiles.into()))
    }

    fn place_image(&mut self, limits: AtlasLimits, image: &Sample) -> Result<SampleBinding, AtlasError> {
        let frame = image.frame();
        let size = [frame.width, frame.height];
        if size.contains(&0) {
            return Ok(SampleBinding::Missing);
        }
        let mut region = self.reserve(limits, AtlasFamily::Image, size)?;
        self.stage_image(&mut region, &frame.rgba)?;
        Ok(SampleBinding::Image(region))
    }

    pub(super) fn stage_image(&mut self, region: &mut Region, rgba: &Arc<[u8]>) -> Result<(), AtlasError> {
        let [width, height] = region.size;
        if u64::from(width) * u64::from(height) * 4 != rgba.len() as u64 {
            return Err(AtlasError::UploadSource);
        }
        region.opaque = opaque(rgba);
        // A padded dedicated texture keeps the same mip grid as a shared array.
        let padded = region.origin != [0; 2];
        let base = ImageLevel::base(region.size, rgba, region.opaque);
        for (lod, level) in (0..=region.max_lod).zip(ImageMips::from_base(base, padded, region.max_lod)) {
            let origin = region.origin.map(|axis| axis >> lod);
            let (origin, level) = if padded { (origin.map(|axis| axis - 1), level.with_gutter()) } else { (origin, level) };
            let destination = Region::new(region.array, region.layer, origin, level.size, 0, false);
            self.push_upload(destination, AtlasFamily::Image, lod, level.pixels, level.size[0] * 4, 0)?;
        }
        Ok(())
    }

    fn push_upload(
        &mut self,
        region: Region,
        family: AtlasFamily,
        level: u8,
        pixels: Arc<[u8]>,
        stride: u32,
        offset: usize,
    ) -> Result<(), AtlasError> {
        let [width, height] = region.size;
        let row_bytes = width * family.bytes_per_pixel();
        let needed = offset as u64 + u64::from(height - 1) * u64::from(stride) + u64::from(row_bytes);
        if row_bytes > stride || needed > pixels.len() as u64 {
            return Err(AtlasError::UploadSource);
        }
        self.upload_bytes += u64::from(row_bytes) * u64::from(height);
        self.pending.push(AtlasUpload {
            array: region.array,
            layer: region.layer,
            level,
            origin: region.origin,
            size: region.size,
            pixels,
            stride,
            offset,
            row_bytes,
        });
        Ok(())
    }

    fn discard_uploads(&mut self) {
        self.pending.clear();
        self.new_arrays.clear();
        while let Some(id) = self.pending_slots.pop() {
            let array = self.release(id).array;
            if self.arrays[array].as_ref().expect("an atlas array").slots == 0 {
                self.retire_array(array);
            }
        }
        self.upload_bytes = 0;
    }

    fn release(&mut self, id: u64) -> Slot {
        let slot = self.slots.remove(&id).expect("a live atlas region");
        if let Some(sample) = slot.sample {
            self.invalidate_sample(sample);
        }
        let array = self.arrays[slot.array].as_mut().expect("an atlas array");
        if let Some(layer) = array.layers.get_mut(usize::from(slot.layer)) {
            layer.release(slot.footprint, NonZeroU64::new(id).expect("a live region id"));
        }
        if slot.used == self.frame {
            array.active -= 1;
            if array.active == 0 {
                self.frame_bytes -= array.bytes;
            }
        }
        array.slots -= 1;
        self.invalidated = true;
        slot
    }

    fn retire_array(&mut self, index: usize) {
        let array = self.arrays[index].take().expect("a live atlas array");
        debug_assert!(array.used != self.frame || array.active == 0);
        self.free_arrays.push(index);
        self.retained_bytes -= array.bytes;
        if let Some(packing) = array.packing {
            self.packed[packing as usize].retain(|&array| array != index);
        }
        if array.slots != 0 {
            let mut samples = Vec::new();
            self.slots.retain(|_, slot| {
                if slot.array != index {
                    return true;
                }
                samples.extend(slot.sample);
                false
            });
            samples.sort_unstable();
            samples.dedup();
            for sample in samples {
                self.invalidate_sample(sample);
            }
            self.invalidated = true;
        }
        self.retired_arrays.push(array.id);
    }

    pub(super) fn reserve(&mut self, limits: AtlasLimits, family: AtlasFamily, size: [u32; 2]) -> Result<Region, AtlasError> {
        let [width, height] = size;
        if width > limits.max_dimension || height > limits.max_dimension {
            return Err(AtlasError::TextureSize { width, height, limit: limits.max_dimension });
        }
        let edge = family.edge(limits.max_dimension);
        let available = self.frame_limit - self.frame_bytes;
        let packing = Packing::for_sample(family, size);
        let id = self.next_id();
        let packed = match family {
            AtlasFamily::Image => packed_image_layout(size, IMAGE_ATLAS_EDGE).map(|(footprint, lod)| (footprint, lod, 1 << lod)),
            _ => Some((size, 0, 0)),
        };
        if let Some((footprint, lod, gutter)) = packed
            && footprint.into_iter().all(|axis| axis <= edge)
        {
            let alignment = 1 << lod;
            if let Some(placement) = self.reserve_packed(packing, footprint, alignment, id) {
                return self.insert(placement, size, lod, gutter);
            }

            let array_lod = if family == AtlasFamily::Image { full_lod([edge; 2]).min(PACKED_IMAGE_MAX_LOD) } else { 0 };
            let layer_bytes = family.layer_bytes([edge; 2], array_lod);
            let layers = (available / layer_bytes).min(2).min(u64::from(limits.max_layers)) as u32;
            if layers != 0 {
                let array = self.new_array(family, [edge; 2], layers, array_lod, Some(packing))?;
                let footprint = self.arrays[array].as_mut().expect("a new array").layers[0]
                    .allocate(footprint, alignment, id, self.frame)
                    .expect("the region fits an empty layer");
                return self.insert(Placement { id, array, layer: 0, footprint }, size, lod, gutter);
            }
        }

        if let Some((footprint, lod, gutter)) = packed
            && gutter != 0
            && footprint.into_iter().all(|axis| axis <= limits.max_dimension)
            && family.layer_bytes(footprint, lod) <= available
        {
            let array = self.new_array(family, footprint, 1, lod, None)?;
            let footprint = Box2 { origin: [0; 2], size: footprint };
            return self.insert(Placement { id, array, layer: 0, footprint }, size, lod, gutter);
        }

        // A tight budget or a small device can accommodate the original pixels without
        // the padded footprint. Hardware clamp-to-edge isolates this dedicated image.
        let mut lod = if family == AtlasFamily::Image { full_lod(size) } else { 0 };
        while lod > 0 && family.layer_bytes(size, lod) > available {
            lod -= 1;
        }
        let array = self.new_array(family, size, 1, lod, None)?;
        let footprint = Box2 { origin: [0; 2], size };
        self.insert(Placement { id, array, layer: 0, footprint }, size, lod, 0)
    }

    fn find_packed(&mut self, packing: Packing, size: [u32; 2], alignment: u32, id: NonZeroU64) -> Option<Placement> {
        let available = self.frame_limit - self.frame_bytes;
        for &index in &self.packed[packing as usize] {
            let array = self.arrays[index].as_mut().expect("a packed atlas array");
            if !array.fits_frame(self.frame, available) {
                continue;
            }
            for (layer, capacity) in array.layers.iter_mut().enumerate() {
                if let Some(footprint) = capacity.allocate(size, alignment, id, self.frame) {
                    return Some(Placement { id, array: index, layer: layer as u16, footprint });
                }
            }
        }
        None
    }

    fn reserve_packed(&mut self, packing: Packing, size: [u32; 2], alignment: u32, id: NonZeroU64) -> Option<Placement> {
        if self.packed[packing as usize].is_empty() {
            return None;
        }
        if let Some(found) = self.find_packed(packing, size, alignment, id) {
            return Some(found);
        }
        if packing == Packing::GlyphBand {
            return self.reclaim_band(size, id);
        }
        let available = self.frame_limit - self.frame_bytes;
        let mut cold = self
            .slots
            .iter()
            .filter_map(|(&id, slot)| {
                let used = slot
                    .sample
                    .map_or(slot.used, |index| self.samples.slots[index as usize].resident.as_ref().expect("an owning atlas sample").used);
                let array = self.arrays[slot.array].as_ref().expect("an atlas array");
                (used != self.frame && array.packing == Some(packing) && array.fits_frame(self.frame, available)).then_some((used, id))
            })
            .collect::<Vec<_>>();
        cold.sort_unstable();
        for (_, victim) in cold {
            let slot = self.release(victim);
            // Only the released tile's layer gained space.
            let array = self.arrays[slot.array].as_mut().expect("a packed atlas array");
            if let Some(footprint) = array.layers[usize::from(slot.layer)].allocate(size, alignment, id, self.frame) {
                return Some(Placement { id, array: slot.array, layer: slot.layer, footprint });
            }
            debug_assert!(array.slots != 0, "the region fits an empty array");
        }
        None
    }

    fn reclaim_band(&mut self, size: [u32; 2], id: NonZeroU64) -> Option<Placement> {
        let available = self.frame_limit - self.frame_bytes;
        let (placement, eviction) = self.packed[Packing::GlyphBand as usize].iter().find_map(|&index| {
            let array = self.arrays[index].as_mut().expect("a packed glyph array");
            if !array.fits_frame(self.frame, available) {
                return None;
            }
            array.layers.iter_mut().enumerate().find_map(|(layer, capacity)| {
                let PackedLayer::Band(atlas) = capacity else { unreachable!("a band-packed texture has bands") };
                let eviction = atlas.allocate_evicting(size, id, self.frame)?;
                let footprint = Box2 { origin: eviction.origin, size };
                Some((Placement { id, array: index, layer: layer as u16, footprint }, eviction))
            })
        })?;
        for victim in eviction.victims() {
            self.release(victim.get());
        }
        Some(placement)
    }

    fn insert(&mut self, placement: Placement, size: [u32; 2], lod: u8, gutter: u32) -> Result<Region, AtlasError> {
        let Placement { id, array, layer, footprint } = placement;
        let resident = self.arrays[array].as_mut().expect("an atlas array");
        resident.pin(self.frame, &mut self.frame_bytes, self.frame_limit)?;
        resident.slots += 1;
        let array_id = resident.id;
        let id = id.get();
        let origin = footprint.origin.map(|axis| axis + gutter);
        self.slots.insert(id, Slot { array, layer, footprint, used: self.frame, sample: None });
        self.pending_slots.push(id);
        Ok(Region { id, ..Region::new(array_id, layer, origin, size, lod, false) })
    }

    fn new_array(
        &mut self,
        family: AtlasFamily,
        size: [u32; 2],
        layers: u32,
        lod: u8,
        packing: Option<Packing>,
    ) -> Result<usize, AtlasError> {
        let bytes = family.layer_bytes(size, lod) * u64::from(layers);
        checked_bytes(self.frame_bytes, bytes, self.frame_limit)?;
        let id = ArrayId(self.next_id());
        self.new_arrays.push(AtlasArray { id, family, size, layers, max_lod: lod });
        let layers = packing.map_or_else(Vec::new, |packing| (0..layers).map(|_| PackedLayer::new(packing, size)).collect());
        let index = self.free_arrays.pop().unwrap_or_else(|| {
            self.arrays.push(None);
            self.arrays.len() - 1
        });
        self.arrays[index] = Some(Array { id, packing, layers, bytes, used: 0, active: 0, slots: 0 });
        if let Some(packing) = packing {
            self.packed[packing as usize].push(index);
        }
        self.retained_bytes += bytes;
        Ok(index)
    }

    fn trim(&mut self, trim: &mut CacheTrim<'_>) {
        let budget = CacheBudget::reclaimable(self.cache_limit.try_into().unwrap_or(usize::MAX));
        let limit = (budget.limit(self.pressure) as u64).max(self.frame_bytes);
        if self.retained_bytes <= limit {
            return;
        }
        if self.pressure == MemoryPressure::Normal {
            // Inspect a shared, bounded number of candidates each frame.
            for _ in 0..self.arrays.len().min(CacheTrim::NORMAL_STEPS) {
                if self.retained_bytes <= limit || !trim.step() {
                    break;
                }
                let index = self.trim_cursor % self.arrays.len();
                self.trim_cursor = self.trim_cursor.wrapping_add(1);
                if self.arrays[index].as_ref().is_some_and(|array| array.used != self.frame || array.active == 0) {
                    self.retire_array(index);
                }
            }
            return;
        }
        let mut cold = self
            .arrays
            .iter()
            .enumerate()
            .filter_map(|(index, array)| {
                let array = array.as_ref()?;
                (array.used != self.frame || array.active == 0).then_some((array.used, array.id, index))
            })
            .collect::<Vec<_>>();
        cold.sort_unstable();
        for (_, _, index) in cold {
            if !trim.step() {
                break;
            }
            self.retire_array(index);
            if self.retained_bytes <= limit {
                break;
            }
        }
    }
}

pub(super) fn checked_bytes(existing: u64, added: u64, limit: u64) -> Result<u64, AtlasError> {
    let bytes = existing.saturating_add(added);
    if bytes > limit { Err(AtlasError::TextureBudget { bytes, limit }) } else { Ok(bytes) }
}
