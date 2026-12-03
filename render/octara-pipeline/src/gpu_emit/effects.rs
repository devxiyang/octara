//! Per-node effect parameters and the primitives that reference them.

use super::{
    GpuProjection, SceneNode,
    node::{BuildNode, Writer, edges, packed},
};
use octara_core::model::{backdrop::BackdropFilter, custom::BackdropEffect, geometry::Rect, style::Visual};
use octara_core::tree::{NodeId, Tree};
use octara_render::{
    abi::{BackdropParameters, BackdropPayload, EXTENSION_MESH, EXTENSION_TILE, ExtensionPayload, PrimKind, pack_half2, pack_half4},
    extensions::{MaterialBinding, MeshBinding},
};

#[derive(Default)]
pub(super) struct DraftEffects {
    backdrop: Option<ParameterUse<BackdropParameters>>,
    extension: Option<ParameterUse<[f32; 4]>>,
}

struct ParameterUse<T> {
    location: (usize, usize),
    value: T,
}

#[derive(Clone, Copy, Default)]
pub(super) struct EffectSlots {
    backdrop: Option<u32>,
    extension: Option<u32>,
}

#[derive(Default)]
pub(super) struct FreeEffectSlots {
    backdrop: Vec<u32>,
    extension: Vec<u32>,
}

impl FreeEffectSlots {
    pub(super) fn release(&mut self, slots: EffectSlots) {
        self.backdrop.extend(slots.backdrop);
        self.extension.extend(slots.extension);
    }
}

/// Emits the effect that supplies the node's fill before its border and content.
pub(super) fn emit(writer: &mut Writer<'_>, tree: &Tree, node: NodeId, visual: Visual, rect: Rect, radii: [f32; 4]) -> bool {
    let theme = tree.theme_at(node);
    if let Some(custom) = tree.paint(node).and_then(|slot| slot.custom.as_ref()) {
        if let Some(BackdropEffect::Builtin(filter)) = custom.program.downcast_ref::<BackdropEffect>() {
            backdrop(writer, rect, radii, *filter);
            return true;
        }
        let (pipeline_id, flags) = if let Some(material) = custom.program.downcast_ref::<MaterialBinding>() {
            (material.id.0, if material.tile { EXTENSION_TILE } else { 0 })
        } else if let Some(MeshBinding(mesh)) = custom.program.downcast_ref::<MeshBinding>() {
            (mesh.0, EXTENSION_MESH)
        } else {
            return false;
        };
        let payload = ExtensionPayload { rect: edges(rect), pipeline_id, flags, parameters_ptr: 0 };
        if let Some(location) = writer.emit(PrimKind::CustomMaterialOrMesh, 0, payload.into(), rect) {
            writer.draft.effects.extension = Some(ParameterUse { location, value: custom.input.params });
        }
        return true;
    }
    let Some(filter) = visual.material.and_then(|material| material.resolve(theme, tree.reduced_transparency(), false).backdrop) else {
        return false;
    };
    backdrop(writer, rect, radii, filter);
    true
}

fn backdrop(writer: &mut Writer<'_>, rect: Rect, radii: [f32; 4], filter: BackdropFilter) {
    let finite = |value: f32, identity| if value.is_finite() { value } else { identity };
    let payload = BackdropPayload {
        rect: edges(rect),
        color: packed(filter.tint),
        radius: pack_half2([finite(filter.radius, 0.0).max(0.0), 0.0]),
        operation: filter.blend_mode as u32,
        flags: 0,
    };
    if let Some(location) = writer.emit(PrimKind::BackdropEffect, 0, payload.into(), rect) {
        let value = BackdropParameters {
            radii: pack_half4(radii),
            saturation: finite(filter.saturation, 1.0),
            contrast: finite(filter.contrast, 1.0),
            vibrancy: finite(filter.vibrancy, 0.0),
            grain: finite(filter.grain, 0.0),
            highlight: finite(filter.highlight, 0.0),
            chromatic: finite(filter.chromatic, 0.0),
        };
        writer.draft.effects.backdrop = Some(ParameterUse { location, value });
    }
}

pub(super) fn commit(projection: &mut GpuProjection, draft: &mut BuildNode, record: &mut SceneNode) -> bool {
    let mut changed = false;
    let scene = &mut projection.scene;
    let free = &mut projection.free_effects;
    if let Some(ParameterUse { location: (page, lane), value }) = draft.effects.backdrop.take() {
        let (index, updated) =
            install(&mut scene.backdrop_parameters, &mut free.backdrop, &mut record.effects.backdrop, value, PartialEq::eq);
        let (_, packed) = &mut draft.pages[page].primitives[lane];
        let mut payload = BackdropPayload::from(*packed);
        payload.flags = index + 1;
        *packed = payload.into();
        changed |= updated;
    } else {
        free.backdrop.extend(record.effects.backdrop.take());
    }
    if let Some(ParameterUse { location: (page, lane), value }) = draft.effects.extension.take() {
        let (index, updated) =
            install(&mut scene.extension_parameters, &mut free.extension, &mut record.effects.extension, value, |a, b| {
                a.map(f32::to_bits) == b.map(f32::to_bits)
            });
        let (_, packed) = &mut draft.pages[page].primitives[lane];
        let mut payload = ExtensionPayload::from(*packed);
        payload.parameters_ptr = u64::from(index) + 1;
        *packed = payload.into();
        changed |= updated;
    } else {
        free.extension.extend(record.effects.extension.take());
    }
    changed
}

fn install<T>(
    table: &mut Vec<T>,
    free: &mut Vec<u32>,
    slot: &mut Option<u32>,
    value: T,
    equal: impl FnOnce(&T, &T) -> bool,
) -> (u32, bool) {
    let index = *slot.get_or_insert_with(|| free.pop().unwrap_or(table.len() as u32));
    let offset = index as usize;
    if offset == table.len() {
        table.push(value);
        (index, true)
    } else if !equal(&table[offset], &value) {
        table[offset] = value;
        (index, true)
    } else {
        (index, false)
    }
}
