use super::mapped::Segment;
use super::primitives::PrimitiveBuffers;
use crate::{
    MetalError,
    residency::Residency,
    target::{self, Buffer, Device},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLBuffer;
use octara_render::{abi::*, pages::GpuScene};
use std::ptr;

#[derive(Clone)]
pub(crate) struct SceneBuffers {
    pub(crate) segments: [Option<Segment>; MAX_SEGMENTS],
    pub(crate) segment_table: Buffer,
    pub(crate) page_descs: Buffer,
    pub(crate) page_order: Buffer,
    pub(crate) visible_opaque: Buffer,
    pub(crate) visible_alpha: Buffer,
    pub(crate) track_descriptors: Buffer,
    pub(crate) track_velocities: Buffer,
    pub(crate) track_values: Buffer,
    pub(crate) curve_table: Buffer,
    pub(crate) primitives: PrimitiveBuffers,
    pub(crate) input: SceneInputs,
}

macro_rules! scene_inputs {
    ($($name:ident),* $(,)?) => {
        const SCENE_TABLE_NAMES: &[&str] = &[$(stringify!($name)),*];
        pub(super) const SCENE_TABLE_COUNT: usize = SCENE_TABLE_NAMES.len();

        #[derive(Clone)]
        pub(crate) struct SceneInputs {
            $(pub(crate) $name: Buffer),*
        }

        impl SceneInputs {
            fn new(device: &Device) -> Result<Self, MetalError> {
                Ok(Self { $($name: target::shared_buffer(device, 0)?),* })
            }

            fn all(&self) -> [&Buffer; SCENE_TABLE_COUNT] {
                [$(&self.$name),*]
            }

            fn source<'a>(scene: &'a GpuScene, spatial: &'a [SpatialNode]) -> [&'a [u8]; SCENE_TABLE_COUNT] {
                [
                    bytemuck::cast_slice(scene.chunk_bounds.as_slice()),
                    bytemuck::cast_slice(spatial),
                    bytemuck::cast_slice(scene.spatial_extras.as_slice()),
                    bytemuck::cast_slice(scene.anchors.as_slice()),
                    bytemuck::cast_slice(scene.scrollbars.as_slice()),
                    bytemuck::cast_slice(scene.paragraphs.as_slice()),
                    bytemuck::cast_slice(scene.word_spans.as_slice()),
                    bytemuck::cast_slice(scene.code_grids.as_slice()),
                    bytemuck::cast_slice(scene.selections.as_slice()),
                    bytemuck::cast_slice(scene.curves.bands.as_slice()),
                    bytemuck::cast_slice(scene.curves.curves.as_slice()),
                    bytemuck::cast_slice(scene.curves.indices.as_slice()),
                ]
            }

            fn grow(&mut self, device: &Device, input: [&[u8]; SCENE_TABLE_COUNT]) -> Result<(), MetalError> {
                let buffers = [$(&mut self.$name),*];
                for (buffer, values) in buffers.into_iter().zip(input) {
                    grow_shared(device, buffer, values.len())?;
                }
                Ok(())
            }
        }
    }
}

scene_inputs! {
    chunk_bounds, spatial_nodes, spatial_extras, anchors, scrollbars, paragraphs, words,
    code_grids, selections, curve_bands, curve_shapes, curve_indices,
}

impl SceneBuffers {
    pub(crate) fn new(device: &Device, residency: &mut Residency) -> Result<Self, MetalError> {
        let buffers = Self {
            segments: std::array::from_fn(|_| None),
            segment_table: target::shared_buffer(device, size_of::<SegmentTable>())?,
            page_descs: target::shared_buffer(device, 0)?,
            page_order: target::shared_buffer(device, 0)?,
            visible_opaque: target::gpu_buffer(device, 0)?,
            visible_alpha: target::gpu_buffer(device, 0)?,
            track_descriptors: target::shared_buffer(device, 0)?,
            track_velocities: target::shared_buffer(device, 0)?,
            track_values: target::gpu_buffer(device, 0)?,
            curve_table: target::shared_buffer(device, size_of::<CurveTable>())?,
            primitives: PrimitiveBuffers::new(device)?,
            input: SceneInputs::new(device)?,
        };
        for buffer in buffers.all() {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
        super::write(&buffers.segment_table, 0, &[SegmentTable::default()]);
        super::write(&buffers.curve_table, 0, &[CurveTable::default()]);
        Ok(buffers)
    }

    pub(crate) fn resized(&self, device: &Device, scene: &GpuScene, spatial: &[SpatialNode]) -> Result<Self, MetalError> {
        let mut next = self.clone();
        for (index, segment) in next.segments.iter_mut().enumerate() {
            match scene.segment(index) {
                Some(source) if segment.as_ref().is_none_or(|segment| !segment.matches(source)) => {
                    *segment = Some(Segment::bind(device, source)?);
                }
                None => *segment = None,
                Some(_) => {}
            }
        }
        grow_shared(device, &mut next.page_descs, size_of_val(scene.page_descs()))?;
        grow_shared(device, &mut next.page_order, size_of_val(scene.page_order()))?;
        let tracks = scene.tracks.len();
        grow_shared(device, &mut next.track_descriptors, tracks * size_of::<GpuMotionTrack>())?;
        grow_shared(device, &mut next.track_velocities, tracks * size_of::<[f32; 4]>())?;
        let visible = scene.page_order().len() * PRIMS_PER_PAGE * size_of::<u32>();
        for (buffer, len) in [
            (&mut next.visible_opaque, visible),
            (&mut next.visible_alpha, visible),
            (&mut next.track_values, scene.tracks.len() * size_of::<[f32; 4]>()),
        ] {
            if buffer.length() < len {
                *buffer = target::gpu_buffer(device, len.next_power_of_two())?;
            }
        }
        next.input.grow(device, SceneInputs::source(scene, spatial))?;
        Ok(next)
    }

    pub(crate) fn rebind(&self, residency: &mut Residency, next: &Self) {
        for (old, new) in self.all().zip(next.all()) {
            if !ptr::eq(&**old, &**new) {
                residency.remove(ProtocolObject::from_ref(&**old));
                residency.add(ProtocolObject::from_ref(&**new));
            }
        }
        for (old, new) in self.segments.iter().zip(&next.segments) {
            if segment_address(old) != segment_address(new) {
                if let Some(old) = old {
                    residency.remove(ProtocolObject::from_ref(&*old.buffer));
                }
                if let Some(new) = new {
                    residency.add(ProtocolObject::from_ref(&*new.buffer));
                }
            }
        }
    }

    pub(crate) fn write_tables(
        &self,
        prior: &Self,
        snapshots: &mut [Vec<u8>; SCENE_TABLE_COUNT],
        scene: &GpuScene,
        spatial: &[SpatialNode],
    ) -> bool {
        let mut expansion_input = false;
        for (index, ((source, previous), (old, new))) in SceneInputs::source(scene, spatial)
            .into_iter()
            .zip(snapshots)
            .zip(prior.input.all().into_iter().zip(self.input.all()))
            .enumerate()
        {
            let rebound = !ptr::eq(&**old, &**new);
            if source != previous || rebound {
                expansion_input |= matches!(SCENE_TABLE_NAMES[index], "paragraphs" | "words" | "code_grids" | "selections");
                if !rebound && matches!(SCENE_TABLE_NAMES[index], "spatial_nodes" | "spatial_extras") {
                    for (offset, block) in source.as_chunks::<16>().0.iter().enumerate() {
                        if previous.get(offset * 16..offset * 16 + 16) != Some(block.as_slice()) {
                            super::write(new, offset * 16, block);
                        }
                    }
                } else {
                    super::write(new, 0, source);
                }
                previous.clear();
                previous.extend_from_slice(source);
            }
        }
        if prior.segments.iter().zip(&self.segments).any(|(a, b)| segment_address(a) != segment_address(b)) {
            let mut table = SegmentTable::default();
            for (index, segment) in self.segments.iter().enumerate() {
                if let Some(segment) = segment {
                    (table.header_segments[index], table.payload_segments[index]) = segment.addresses();
                }
            }
            super::write(&self.segment_table, 0, &[table]);
        }
        if [
            (&prior.input.curve_bands, &self.input.curve_bands),
            (&prior.input.curve_shapes, &self.input.curve_shapes),
            (&prior.input.curve_indices, &self.input.curve_indices),
        ]
        .into_iter()
        .any(|(old, new)| !ptr::eq(&**old, &**new))
        {
            let curve = CurveTable {
                bands_ptr: self.input.curve_bands.gpuAddress(),
                curves_ptr: self.input.curve_shapes.gpuAddress(),
                indices_ptr: self.input.curve_indices.gpuAddress(),
                ..CurveTable::default()
            };
            super::write(&self.curve_table, 0, &[curve]);
        }
        expansion_input
    }

    pub(crate) fn write_motion(&self, prior: &Self, prior_count: usize, tracks: &[MotionTrack]) {
        let descriptor_count = initialized(&prior.track_descriptors, &self.track_descriptors, prior_count);
        let velocity_count = initialized(&prior.track_velocities, &self.track_velocities, prior_count);
        for (index, track) in tracks.iter().enumerate() {
            write_changed(&self.track_descriptors, descriptor_count, index, track.gpu_descriptor());
            write_changed(&self.track_velocities, velocity_count, index, track.velocity);
        }
    }

    fn all(&self) -> impl Iterator<Item = &Buffer> {
        [
            &self.segment_table,
            &self.page_descs,
            &self.page_order,
            &self.visible_opaque,
            &self.visible_alpha,
            &self.track_descriptors,
            &self.track_velocities,
            &self.track_values,
            &self.curve_table,
        ]
        .into_iter()
        .chain(self.primitives.all())
        .chain(self.input.all())
    }
}

fn initialized(old: &Buffer, new: &Buffer, count: usize) -> usize {
    if ptr::eq(&**old, &**new) { count } else { 0 }
}

fn write_changed<T: bytemuck::Pod>(buffer: &Buffer, initialized: usize, index: usize, value: T) {
    if index >= initialized {
        super::write(buffer, index, &[value]);
        return;
    }
    // The prior publication initialized this element, and it is read-only on the GPU.
    let previous = unsafe { buffer.contents().cast::<T>().as_ptr().add(index).read() };
    let previous = bytemuck::bytes_of(&previous);
    let value = bytemuck::bytes_of(&value);
    if previous == value {
        return;
    }
    let start = index * size_of::<T>();
    let (previous, _) = previous.as_chunks::<16>();
    let (value, remainder) = value.as_chunks::<16>();
    assert!(remainder.is_empty());
    for (offset, (old, next)) in previous.iter().zip(value).enumerate() {
        if old != next {
            super::write(buffer, start + offset * 16, next);
        }
    }
}

fn segment_address(segment: &Option<Segment>) -> Option<u64> {
    segment.as_ref().map(|segment| segment.buffer.gpuAddress())
}

pub(super) fn grow_shared(device: &Device, buffer: &mut Buffer, bytes: usize) -> Result<(), MetalError> {
    if buffer.length() < bytes {
        *buffer = target::shared_buffer(device, bytes.next_power_of_two())?;
    }
    Ok(())
}
