//! Immutable outline snapshots shared by the windows on a device.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};

use bytemuck::{Pod, Zeroable, cast_slice};
use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLBuffer;
use octara_render::{
    abi::{CurveTable, GlyphOutline, NO_TEXTURE, PrimPayload},
    curves::{CurveBuf, GlyphBatchRequest},
    pages::{SceneFontInstance, SceneTexture},
};

use crate::{
    MetalError,
    assets::{Assets, TextureSlot},
    residency::Residency,
    scene::write,
    target::{self, Buffer, Device},
};

pub(crate) const EMBEDDED_COLOR_GLYPH: u32 = 1 << 31;
pub(super) const OUTLINE_CAPACITY: usize = 262_144;

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OutlineTable {
    outlines: u64,
    curves: u64,
}

pub(crate) struct GlyphBuffers {
    pub(crate) table: Buffer,
    count: AtomicUsize,
    pub(crate) curve_table: Buffer,
    data: [Buffer; 4],
}

// The cache is the sole CPU writer and appends past the addresses present in
// already-published glyph payloads. Existing records are immutable.
unsafe impl Send for GlyphBuffers {}
unsafe impl Sync for GlyphBuffers {}

#[derive(Default)]
pub(crate) struct OutlineCache {
    fonts: Vec<SceneFontInstance>,
    ids: HashMap<(usize, u32), u32>,
    outlines: Vec<GlyphOutline>,
    bitmaps: Vec<Option<Arc<TextureSlot>>>,
    curves: CurveBuf,
    uploaded: Option<Arc<GlyphBuffers>>,
    uploaded_bytes: [usize; 4],
}

impl OutlineCache {
    pub(crate) fn resolve_fonts(&mut self, fonts: &[SceneFontInstance]) -> Vec<usize> {
        fonts
            .iter()
            .map(|font| {
                self.fonts.iter().position(|current| current == font).unwrap_or_else(|| {
                    let index = self.fonts.len();
                    self.fonts.push(font.clone());
                    index
                })
            })
            .collect()
    }

    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        assets: &Mutex<Assets>,
        requests: impl IntoIterator<Item = (usize, u32)>,
    ) -> Result<Option<Arc<GlyphBuffers>>, MetalError> {
        let mut cold = requests.into_iter().filter(|key| !self.ids.contains_key(key)).collect::<Vec<_>>();
        cold.sort_unstable();
        cold.dedup();
        if cold.is_empty() {
            return self.publish(device);
        }
        if self.outlines.len() + cold.len() > OUTLINE_CAPACITY {
            return Err("The Metal glyph outline table is full".into());
        }

        let mut fonts = Vec::new();
        let mut keys = Vec::with_capacity(cold.len());
        let mut current_font = None;
        for &(face, glyph) in &cold {
            if current_font != Some(face) {
                fonts.push(self.fonts[face].clone());
                current_font = Some(face);
            }
            keys.push((fonts.len() as u32 - 1, glyph));
        }
        let request = GlyphBatchRequest { fonts, keys };
        let (ready, result) = mpsc::sync_channel(1);
        let worker = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::Utility));
        worker.exec_async(move || {
            let _ = ready.send(request.prepare());
        });
        let batch = result.recv().map_err(|_| "Metal font outline worker stopped")?;
        let mut decoded = Vec::with_capacity(batch.entries.len());
        if batch.color_glyphs.is_empty() {
            decoded.extend(batch.entries.into_iter().map(|(_, _, outline)| (outline.unwrap_or_default(), None)));
        } else {
            let mut bitmaps = batch.color_glyphs.into_iter().peekable();
            let mut assets = assets.lock().expect("Metal bitmap glyph assets");
            for (face, glyph, outline) in batch.entries {
                if bitmaps.peek().is_some_and(|(id, index, _)| *id == face && *index == glyph) {
                    let (_, _, bitmap) = bitmaps.next().expect("prepared color glyph");
                    let record = GlyphOutline { bounds: bitmap.bounds, ..GlyphOutline::default() };
                    let texture = assets.image(device, &SceneTexture::Pixels(bitmap.image.sample()), 0, 0)?;
                    decoded.push((record, Some(texture)));
                } else {
                    decoded.push((outline.unwrap_or_default(), None));
                }
            }
            assets.commit();
        }
        let curves = batch.curves;
        let first_band = self.curves.append_batch(curves).ok_or("Metal glyph curve batch overflowed")?;
        for (key, (mut record, bitmap)) in cold.into_iter().zip(decoded) {
            self.ids.insert(key, self.outlines.len() as u32);
            if record.band_count != 0 {
                record.first_band += first_band;
            }
            self.outlines.push(record);
            self.bitmaps.push(bitmap);
        }
        self.publish(device)
    }

    fn publish(&mut self, device: &Device) -> Result<Option<Arc<GlyphBuffers>>, MetalError> {
        let bytes: [&[u8]; 4] =
            [cast_slice(&self.outlines), cast_slice(&self.curves.curves), cast_slice(&self.curves.bands), cast_slice(&self.curves.indices)];
        let lengths = bytes.map(<[u8]>::len);
        if self.uploaded_bytes == lengths {
            return Ok(self.uploaded.clone());
        }
        if self.uploaded.as_ref().is_none_or(|current| !current.fits(lengths)) {
            self.uploaded = Some(Arc::new(GlyphBuffers::new(device, lengths)?));
            self.uploaded_bytes = [0; 4];
        }
        let buffer = self.uploaded.as_ref().expect("allocated Metal glyph outlines");
        for ((data, buffer), offset) in bytes.into_iter().zip(&buffer.data).zip(self.uploaded_bytes) {
            write(buffer, offset, &data[offset..]);
        }
        buffer.count.store(self.outlines.len(), Ordering::Release);
        self.uploaded_bytes = lengths;
        Ok(self.uploaded.clone())
    }

    pub(crate) fn prepare_payload(&self, font: usize, glyph: octara_render::abi::GlyphPayload) -> (PrimPayload, u32) {
        let index = self.ids[&(font, glyph.glyph_id)];
        let record = self.outlines[index as usize];
        let [x, y, _, _] = glyph.rect;
        let [left, top, right, bottom] = record.bounds.map(|coordinate| coordinate * glyph.font_size);
        let bitmap = self.bitmaps[index as usize].as_ref();
        let handle = bitmap.map_or_else(|| if record.band_count == 0 { NO_TEXTURE } else { index }, |bitmap| bitmap.index);
        let payload = PrimPayload {
            words: [
                (x + left).to_bits(),
                (y + top).to_bits(),
                (x + right).to_bits(),
                (y + bottom).to_bits(),
                glyph.color,
                handle,
                left.to_bits(),
                top.to_bits(),
            ],
        };
        let flags = if bitmap.is_some() { EMBEDDED_COLOR_GLYPH } else { 0 };
        (payload, flags)
    }
}

impl GlyphBuffers {
    fn new(device: &Device, lengths: [usize; 4]) -> Result<Self, MetalError> {
        let [records, shapes, bands, indices] = lengths.map(|len| len.next_power_of_two().max(16));
        let records = target::shared_buffer(device, records)?;
        let shapes = target::shared_buffer(device, shapes)?;
        let bands = target::shared_buffer(device, bands)?;
        let indices = target::shared_buffer(device, indices)?;
        let curve_table = target::shared_buffer(device, size_of::<CurveTable>())?;
        write(
            &curve_table,
            0,
            &[CurveTable { bands_ptr: bands.gpuAddress(), curves_ptr: shapes.gpuAddress(), indices_ptr: indices.gpuAddress(), _pad: 0 }],
        );
        let table = target::shared_buffer(device, size_of::<OutlineTable>())?;
        write(&table, 0, &[OutlineTable { outlines: records.gpuAddress(), curves: curve_table.gpuAddress() }]);
        Ok(Self { table, count: AtomicUsize::new(0), curve_table, data: [records, shapes, bands, indices] })
    }

    fn fits(&self, lengths: [usize; 4]) -> bool {
        self.data.iter().zip(lengths).all(|(buffer, len)| buffer.length() >= len)
    }

    pub(crate) fn records(&self) -> &Buffer {
        &self.data[0]
    }

    pub(crate) fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    pub(crate) fn add_residency(&self, residency: &mut Residency) {
        for buffer in self.data.iter().chain([&self.table, &self.curve_table]) {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
    }

    pub(crate) fn remove_residency(&self, residency: &mut Residency) {
        for buffer in self.data.iter().chain([&self.table, &self.curve_table]) {
            residency.remove(ProtocolObject::from_ref(&**buffer));
        }
    }
}
