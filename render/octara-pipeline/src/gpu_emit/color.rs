//! In-place edits of the retained fill and border colors.

use super::{GpuProjection, SceneNode, node};
use octara_core::model::identity::EntityMap;
use octara_core::tree::{DirtyBitmap, NodeId, Tree};
use octara_render::{
    abi::{PRIMS_PER_PAGE, PrimKind},
    pages::{GpuScene, PageId},
};

#[derive(Clone, Copy)]
pub(super) struct ColorLane {
    pub page: PageId,
    pub lane: usize,
    pub square: bool,
}

#[derive(Clone, Copy)]
struct ColorPatch {
    page: PageId,
    lane: usize,
    color: u32,
}

#[derive(Default)]
pub(super) struct StyleColorPatches {
    patches: EntityMap<[Option<ColorPatch>; 2]>,
    dirty: DirtyBitmap,
}

pub(super) fn set_lanes(record: &mut SceneNode, lanes: [Option<node::DraftColor>; 2]) {
    record.color_lanes =
        lanes.map(|lane| lane.map(|lane| ColorLane { page: record.pages[lane.page], lane: lane.lane, square: lane.square }));
}

impl GpuProjection {
    fn style_color_patches(&self, tree: &Tree, node: NodeId) -> Option<[Option<ColorPatch>; 2]> {
        let record = self.nodes.get(node)?;
        let mut patches = [None; 2];
        for (index, color) in node::authored_colors(tree.visual(node)).into_iter().enumerate() {
            let Some(lane) = record.color_lanes[index] else {
                if color >> 24 != 0 && record.authored_colors[index] != color {
                    return None;
                }
                continue;
            };
            let desc = &self.scene.page_descs()[lane.page.index() as usize];
            let segment = self.scene.segment(desc.segment_index()).expect("active color page");
            let header_index = desc.page_in_segment as usize * PRIMS_PER_PAGE + lane.lane;
            let header = &segment.headers()[header_index];
            let opaque = lane.square && color >> 24 == 255;
            if color >> 24 == 0 || (header.kind() == Some(PrimKind::SolidOpaque)) != opaque {
                return None;
            }
            let payload_index = desc.payload_page_slot as usize * PRIMS_PER_PAGE + lane.lane;
            if segment.payloads()[payload_index].words[4] != color {
                patches[index] = Some(ColorPatch { page: lane.page, lane: lane.lane, color });
            }
        }
        Some(patches)
    }
}

impl StyleColorPatches {
    pub(super) fn project(
        &mut self,
        visible: &GpuProjection,
        tree: &Tree,
        style_dirty: &DirtyBitmap,
        emitter_dirty: &DirtyBitmap,
        full: &mut DirtyBitmap,
    ) {
        for node in style_dirty.iter() {
            if !full.contains(&node)
                && !emitter_dirty.contains(&node)
                && let Some(patches) = visible.style_color_patches(tree, node)
            {
                self.dirty.insert(node);
                self.patches.insert(node, patches);
            } else {
                full.insert(node);
            }
        }
        for node in full.iter() {
            self.dirty.remove(node);
            self.patches.remove(node);
        }
    }

    pub(super) fn remove(&mut self, node: NodeId) {
        self.dirty.remove(node);
        self.patches.remove(node);
    }

    pub(super) fn commit(&mut self, scene: &mut GpuScene) -> bool {
        let mut color_changed = false;
        for node in self.dirty.iter() {
            for patch in self.patches.remove(node).into_iter().flatten().flatten() {
                scene.patch_color(patch.page, patch.lane, patch.color).expect("preflighted color lane");
                color_changed = true;
            }
        }
        self.dirty.clear();
        color_changed
    }

    pub(super) fn rollback(&mut self) {
        for node in self.dirty.iter() {
            self.patches.remove(node);
        }
        self.dirty.clear();
    }
}
