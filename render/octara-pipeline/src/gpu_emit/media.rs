//! Scene slots for live native media frames.

use super::{
    GpuProjection, SceneNode,
    node::{BuildNode, Writer, edges},
};
use octara_core::model::{
    geometry::{Rect, Size},
    image::{ExternalTextureHandle, ObjectFit},
};
use octara_render::{
    abi::{PrimKind, QuadPayload, pack_half2},
    pages::SceneTexture,
};

pub(super) struct DraftStream {
    location: (usize, usize),
    frame: ExternalTextureHandle,
}

pub(super) fn emit(writer: &mut Writer<'_>, frame: &ExternalTextureHandle, client: Rect, fit: ObjectFit, radius: f32) {
    let (width, height) = frame.size();
    let rect = fit.place(Size::new(width as f32, height as f32), client);
    let payload =
        QuadPayload { rect: edges(rect), color: u32::MAX, radius_and_border: pack_half2([radius, 0.0]), ..QuadPayload::default() };
    if let Some(location) = writer.emit(PrimKind::RoundedQuad, 0, payload.into(), rect) {
        writer.draft.media = Some(DraftStream { location, frame: frame.clone() });
    }
}

pub(super) fn commit(projection: &mut GpuProjection, draft: &mut BuildNode, record: &mut SceneNode) -> bool {
    let Some(DraftStream { location: (page, lane), frame }) = draft.media.take() else {
        return release(projection, record.stream.take());
    };
    let textures = &mut projection.scene.textures;
    let index = *record.stream.get_or_insert_with(|| projection.free_streams.pop().unwrap_or(textures.len() as u32));
    let texture = SceneTexture::Stream(Some(frame));
    let offset = index as usize;
    let changed = if offset == textures.len() {
        textures.push(texture);
        true
    } else if textures[offset] != texture {
        textures[offset] = texture;
        true
    } else {
        false
    };

    let (_, packed) = &mut draft.pages[page].primitives[lane];
    let mut payload = QuadPayload::from(*packed);
    payload.texture = index;
    *packed = payload.into();
    changed
}

pub(super) fn release(projection: &mut GpuProjection, index: Option<u32>) -> bool {
    let Some(index) = index else { return false };
    projection.scene.textures[index as usize] = SceneTexture::Stream(None);
    projection.free_streams.push(index);
    true
}
