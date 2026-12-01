//! Shadow mesh holes proved by a following resident packet in painter order.

use super::{buffers, geometry::Packet};
use crate::{
    device::Device,
    ring::{BufferSlice, Frame},
};
use octara_model::geometry::Rect;
use octara_render::plan::{Draw, DrawInst, PlannedBatch, ScheduledChunk, bytemuck};

const MAX_CUTS: usize = 16;

#[derive(Default)]
pub(super) struct Cuts {
    entries: [Option<Cut>; MAX_CUTS],
    len: usize,
}

struct Cut {
    packet: usize,
    batch: usize,
    draws: BufferSlice,
}

impl Cuts {
    pub(super) fn reservation(alignment: usize) -> usize {
        MAX_CUTS * size_of::<DrawInst>().next_multiple_of(alignment)
    }

    pub(super) fn get(&self, packet: Option<usize>, batch: &PlannedBatch) -> Option<BufferSlice> {
        let packet = packet?;
        let batch = std::ptr::from_ref(batch).addr();
        self.entries[..self.len].iter().flatten().find(|cut| cut.packet == packet && cut.batch == batch).map(|cut| cut.draws)
    }

    pub(super) fn record(enabled: bool, device: &Device, frame: &mut Frame<'_>, packets: &[Packet]) -> Result<(Self, u64), String> {
        let mut cuts = Self::default();
        if !enabled {
            return Ok((cuts, 0));
        }
        let alignment = buffers::alignment(device);
        for (packet, pair) in packets.windows(2).enumerate() {
            // Other operations can read the intermediate pixels before the
            // opaque draw, so only look across adjacent primitive packets.
            let [Packet::Resident { chunk: preceding, .. }, Packet::Resident { chunk: following, .. }] = pair else { continue };
            if !preceding.bounds.intersect(&following.bounds).is_empty() {
                for batch in &preceding.batches[preceding.segment.blended.clone()] {
                    if batch.draw != Draw::Shadow || batch.mesh || batch.instances.len() != 1 {
                        continue;
                    }
                    let mut draw = preceding.instances.draws[batch.instances.start as usize];
                    let Some(hole) = opaque_hole(following, rect(draw.bounds)) else { continue };
                    draw.core = [hole.x, hole.y, hole.w, hole.h];
                    let draws = frame.write(bytemuck::bytes_of(&draw), alignment)?;
                    cuts.entries[cuts.len] = Some(Cut { packet, batch: std::ptr::from_ref(batch).addr(), draws });
                    cuts.len += 1;
                    if cuts.len == MAX_CUTS {
                        return Ok((cuts, (MAX_CUTS * size_of::<DrawInst>()) as u64));
                    }
                }
            }
        }
        let bytes = (cuts.len * size_of::<DrawInst>()) as u64;
        Ok((cuts, bytes))
    }
}

fn opaque_hole(chunk: &ScheduledChunk, shadow: Rect) -> Option<Rect> {
    let mut intersections = chunk.batches[chunk.segment.cores.clone()]
        .iter()
        .filter(|batch| matches!(batch.draw, Draw::Quad | Draw::Image(_)))
        .flat_map(|batch| batch.instances.clone())
        .map(|index| shadow.intersect(&rect(chunk.instances.draws[index as usize].core)))
        .filter(|rect| !rect.is_empty());
    intersections.next().filter(|_| intersections.next().is_none())
}

fn rect([x, y, w, h]: [f32; 4]) -> Rect {
    Rect::new(x, y, w, h)
}
