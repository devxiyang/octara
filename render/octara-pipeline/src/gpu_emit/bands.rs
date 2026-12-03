use super::GpuProjection;
use crate::{
    layout::LayoutKernel,
    text::{TextBand, TextEngine},
};
use octara_core::tree::{DirtyBitmap, NodeId, Tree};

pub(super) fn refresh(projection: &GpuProjection, tree: &Tree, layout: &LayoutKernel, text: &TextEngine, dirty: &mut DirtyBitmap) {
    for (node, band) in projection.text_bands.iter() {
        if tree.is_live(node) && !dirty.contains(&node) && text.gpu_band(tree, layout, node).as_ref() != Some(band) {
            dirty.insert(node);
        }
    }
}

pub(super) fn commit(projection: &mut GpuProjection, node: NodeId, band: Option<TextBand>) {
    match band {
        Some(band) => {
            projection.text_bands.insert(node, band);
        }
        None => {
            projection.text_bands.remove(node);
        }
    }
}
