//! Compacts fragmented damage bins before recording the graphics pass.

use super::*;
use crate::pipeline::compaction::Compaction;
use octara_render::plan::{CompactionMask, CompactionPlan, DrawInst};

#[derive(Clone, Copy)]
pub(super) struct Indirect {
    pub(super) draws: BufferSlice,
    args: BufferSlice,
}

impl Indirect {
    pub(super) fn draw(self, device: &Device, command: vk::CommandBuffer) {
        // SAFETY: The preceding dispatch and dependency initialized this indirect command.
        unsafe {
            device.raw().cmd_draw_indirect(command, self.args.buffer, self.args.offset, 1, size_of::<vk::DrawIndirectCommand>() as u32)
        };
    }
}

pub(super) type Recorded = CompactionPlan<Indirect>;

pub(super) fn reservation(alignment: usize) -> usize {
    let draws = CompactionMask::CAPACITY * size_of::<DrawInst>();
    Recorded::LIMIT * (alignment + draws.next_multiple_of(alignment))
}

pub(super) fn record(
    pipeline: Option<&Compaction>,
    geometry: &Geometry,
    spatial: &[CompositorSlot],
    raster: &Raster,
    device: &Device,
    frame: &mut Frame<'_>,
    buffers: Buffers,
) -> Result<Recorded, String> {
    let mut draws = Recorded::default();
    let (Some(pipeline), Raster::Damage(region)) = (pipeline, raster) else {
        return Ok(draws);
    };
    let command = frame.command();
    let alignment = buffers::alignment(device);
    'regions: for &damage in region.rectangles() {
        for packet in &geometry.packets[0] {
            let source = packet.buffers(buffers).draws();
            for core in [true, false] {
                for batch in packet.batches(&geometry.batches, core) {
                    if draws.len() == Recorded::LIMIT {
                        break 'regions;
                    }
                    if !CompactionMask::supports(batch, core) {
                        continue;
                    }
                    let Some(mask) = CompactionMask::for_damage(batch, damage, spatial) else { continue };
                    if draws.is_empty() {
                        pipeline.bind(command);
                    }
                    let indirect = dispatch(pipeline, frame, source, alignment, mask)?;
                    draws.insert(batch, damage, indirect);
                }
            }
        }
    }
    if !draws.is_empty() {
        visible(
            device,
            command,
            vk::PipelineStageFlags2::DRAW_INDIRECT | vk::PipelineStageFlags2::VERTEX_SHADER | vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::INDIRECT_COMMAND_READ | vk::AccessFlags2::SHADER_STORAGE_READ,
        );
    }
    Ok(draws)
}

fn dispatch(
    pipeline: &Compaction,
    frame: &mut Frame<'_>,
    source: BufferSlice,
    alignment: usize,
    mask: CompactionMask,
) -> Result<Indirect, String> {
    let args = frame.reserve(size_of::<vk::DrawIndirectCommand>(), alignment)?;
    let draws = frame.reserve(mask.count as usize * size_of::<DrawInst>(), alignment)?;
    pipeline.record(frame.command(), source, draws, args, mask);
    Ok(Indirect { draws, args })
}

fn visible(device: &Device, command: vk::CommandBuffer, stages: vk::PipelineStageFlags2, access: vk::AccessFlags2) {
    let dependencies = [vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
        .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
        .dst_stage_mask(stages)
        .dst_access_mask(access)];
    // SAFETY: This dependency follows all compaction dispatches and precedes every graphics consumer.
    unsafe { device.raw().cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&dependencies)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Renderer, device::Instance, ring::FrameRing};
    use bytemuck::Zeroable;
    use octara_model::{
        geometry::{Rect, Size},
        paint::{ChunkRef, Item, Part, Quad},
        theme::{Color, rgb},
    };

    fn device() -> Option<Arc<Device>> {
        match Instance::new().and_then(|instance| Device::new(instance, None)) {
            Ok(device) => Some(device),
            Err(error) => {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "{error}");
                None
            }
        }
    }

    #[test]
    fn vulkan_subgroup_prefix_matches_scalar_oracle() {
        let Some(device) = device() else { return };
        let width = device.capabilities().compute_subgroup_width;
        if width == 0 {
            assert!(Compaction::new(&device).is_none());
            eprintln!("Vulkan queue does not support full arithmetic subgroups");
            return;
        }
        let pipeline = Compaction::new(&device).expect("Vulkan arithmetic subgroup pipeline");
        let mut ring = FrameRing::new(device.clone()).unwrap();
        let input: Vec<_> = (0..CompactionMask::CAPACITY + 3)
            .map(|i| DrawInst { payload: (i as u32).wrapping_mul(0x85eb_ca6b), ..DrawInst::zeroed() })
            .collect();
        let mut frame = ring.begin().unwrap();
        let command = frame.command();
        let alignment = buffers::alignment(&device);
        let source = frame.write(bytemuck::cast_slice(&input), alignment).unwrap();
        let mut results = Vec::new();
        pipeline.bind(command);
        for count in [1, 7, 17, 31, 33, 47, 63, 65, 95, 127, 129, 191, 255] {
            for case in 0..4 {
                let mut mask = CompactionMask { words: [0; 8], first: 3, count };
                let expected: Vec<_> = (0..count)
                    .filter(|&i| match case {
                        0 => false,
                        1 => true,
                        2 => (i.wrapping_mul(0x9e37_79b9) >> 27).is_multiple_of(3),
                        _ => i.is_multiple_of(2),
                    })
                    .map(|i| {
                        mask.words[i as usize / 32] |= 1 << (i % 32);
                        input[(mask.first + i) as usize].payload
                    })
                    .collect();
                let output = dispatch(&pipeline, &mut frame, source, alignment, mask).unwrap();
                results.push((count, case, output, expected));
            }
        }
        visible(&device, command, vk::PipelineStageFlags2::HOST, vk::AccessFlags2::HOST_READ);
        // SAFETY: All shader addresses and the host barrier refer to this frame's live ring allocations.
        unsafe { frame.submit(&[], &[]) }.unwrap().wait().unwrap();
        let mut compared = 0;
        for (count, case, output, expected) in results {
            // SAFETY: The dispatch filled the command and the host barrier made it visible after the wait.
            let got: &[u32] = bytemuck::cast_slice(unsafe { ring.read_completed(output.args, size_of::<vk::DrawIndirectCommand>()) });
            assert_eq!(got, [4, expected.len() as u32, 0, 0], "count={count}, case={case}");
            // SAFETY: The validated instance count bounds the initialized prefix of the output.
            let draws: &[DrawInst] =
                bytemuck::cast_slice(unsafe { ring.read_completed(output.draws, expected.len() * size_of::<DrawInst>()) });
            for (offset, value) in expected.iter().enumerate() {
                assert_eq!(draws[offset].payload, *value, "count={count}, case={case}, prefix={offset}");
            }
            compared += expected.len();
        }
        eprintln!("Vulkan subgroup width {width}: compared {compared} compacted prefixes across 52 deterministic bins");
    }

    #[test]
    fn fragmented_damage_bin_matches_vulkan_cpu_ranges() {
        let Some(device) = device() else { return };
        let mut subgroup = Renderer::new(device.clone()).unwrap();
        let mut scalar = Renderer::new(device.clone()).unwrap();
        scalar.encoder.compaction = None;
        let quad = |rect, fill| {
            Part::item(Item::Quad(Quad {
                source: Default::default(),
                rect,
                radius: [0.0; 4],
                fill: Some(fill),
                gradient: None,
                border: [0.0; 4],
                border_color: Color::TRANSPARENT,
            }))
        };
        let underlay = |color| Arc::from([quad(Rect::new(2.0, 8.0, 264.0, 12.0), color)]);
        let marks = ChunkRef::new(
            (0..37)
                .map(|index| {
                    let y = if index % 2 == 0 { 10.0 } else { 35.0 };
                    let bounds = Rect::new(4.0 + 7.0 * index as f32, y, 4.0, 4.0);
                    quad(bounds, rgb(0x3279d4))
                })
                .collect(),
        );
        let base = ChunkRef::new(underlay(rgb(0x675612)));
        let changed = ChunkRef::retained(base.chunk.id, 1, underlay(rgb(0x97372e)));
        let scene = |underlay| {
            FrameScene::from_chunks(Size::new(384.0, 192.0), Color::BLACK, Arc::from([underlay, marks.clone()]), Default::default())
        };
        let initial = scene(base);
        let current = scene(changed);
        subgroup.capture(&initial, 1.0, None).unwrap();
        scalar.capture(&initial, 1.0, None).unwrap();
        let actual = subgroup.capture(&current, 1.0, None).unwrap();
        let expected = scalar.capture(&current, 1.0, None).unwrap();
        let (profile, reference) = (&actual.profile, &expected.profile);
        assert!(profile.partial_raster && reference.partial_raster);
        assert_eq!(profile.subgroup_compacted_batches, u32::from(device.capabilities().compute_subgroup_width != 0), "{profile:?}");
        assert_eq!(reference.subgroup_compacted_batches, 0);
        if profile.subgroup_compacted_batches != 0 {
            assert!(profile.draw_batches < reference.draw_batches);
        }
        assert_eq!(actual.rgba, expected.rgba);
        eprintln!(
            "Vulkan compaction parity: {} bytes, 0 differences, {} indirect batch, {} vs {} draw calls",
            actual.rgba.len(),
            profile.subgroup_compacted_batches,
            profile.draw_batches,
            reference.draw_batches
        );
    }
}
