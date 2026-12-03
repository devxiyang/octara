//! Accepted node boxes and clip/scroll links in the authored entity slots.

use crate::model::geometry::{LayoutBox, Rect, Vec2};
use crate::tree::{NodeId, Tree};

const PROJECTED: u8 = 1;
const CLIP_X: u8 = 2;
const CLIP_Y: u8 = 4;
const SCROLL_PORT: u8 = 8;

/// The accepted local box and its bounds before ancestor scroll translations.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeGeometry {
    pub layout: LayoutBox,
    pub bounds: Rect,
}

const _: () = assert!(size_of::<NodeGeometry>() == 64);

/// Layout-plane links filled by the host when a projection is accepted.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeGeometryContext {
    pub clip_parent: Option<NodeId>,
    pub scroll_parent: Option<NodeId>,
    pub clip_axes: [bool; 2],
    pub local_client: Rect,
    pub scroll_offset: Option<Vec2>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SpatialLinks {
    clip_parent: NodeId,
    scroll_parent: NodeId,
    local_client: Rect,
    scroll_offset: Vec2,
}

const _: () = assert!(size_of::<SpatialLinks>() == 32);

#[derive(Default)]
pub(super) struct GeometryColumns {
    boxes: Vec<NodeGeometry>,
    links: Vec<SpatialLinks>,
    flags: Vec<u8>,
}

impl GeometryColumns {
    pub(super) fn push(&mut self) {
        self.boxes.push(NodeGeometry::default());
        self.links.push(SpatialLinks::default());
        self.flags.push(0);
    }

    pub(super) fn clear(&mut self, index: usize) {
        self.flags[index] = 0;
    }
}

impl Tree {
    /// The node's accepted box before scroll translation.
    pub fn node_geometry(&self, node: NodeId) -> Option<&NodeGeometry> {
        let index = self.geometry_index(node)?;
        Some(&self.nodes.geometry.boxes[index])
    }

    /// The node's index in the GPU spatial columns.
    pub fn node_spatial_id(&self, node: NodeId) -> Option<u32> {
        self.nodes.live_index(node).map(|index| index as u32)
    }

    /// The accepted box translated by its current ancestor scroll offsets.
    pub fn node_bounds(&self, node: NodeId) -> Option<Rect> {
        let index = self.geometry_index(node)?;
        let mut bounds = self.nodes.geometry.boxes[index].bounds;
        let mut scroll = self.nodes.geometry.links[index].scroll_parent;
        while let Some(index) = self.geometry_index(scroll) {
            let links = self.nodes.geometry.links[index];
            debug_assert_ne!(self.nodes.geometry.flags[index] & SCROLL_PORT, 0);
            bounds.x -= links.scroll_offset.x;
            bounds.y -= links.scroll_offset.y;
            scroll = links.scroll_parent;
        }
        Some(bounds)
    }

    /// The accepted axis-aligned scissor in viewport coordinates.
    pub fn node_clip(&self, node: NodeId) -> Option<Rect> {
        let index = self.geometry_index(node)?;
        let mut scissor = self.node_geometry(self.root)?.bounds;
        let mut clip = self.nodes.geometry.links[index].clip_parent;
        while !clip.is_synthetic() {
            let parent = clip;
            let index = self.geometry_index(parent)?;
            let geometry = &self.nodes.geometry;
            let links = geometry.links[index];
            let bounds = self.node_bounds(parent)?;
            let x = geometry.flags[index] & CLIP_X != 0;
            let y = geometry.flags[index] & CLIP_Y != 0;
            let client = Rect::new(
                if x { bounds.x + links.local_client.x } else { scissor.x },
                if y { bounds.y + links.local_client.y } else { scissor.y },
                if x { links.local_client.w } else { scissor.w },
                if y { links.local_client.h } else { scissor.h },
            );
            scissor = scissor.intersect(&client);
            clip = links.clip_parent;
        }
        Some(scissor)
    }

    fn geometry_index(&self, node: NodeId) -> Option<usize> {
        let index = self.nodes.live_index(node)?;
        (self.nodes.geometry.flags[index] & PROJECTED != 0).then_some(index)
    }

    /// Publishes a layout result into the dense slot after the host accepts it.
    #[doc(hidden)]
    pub fn publish_node_geometry(&mut self, node: NodeId, value: Option<(NodeGeometry, NodeGeometryContext)>) {
        let Some(index) = self.nodes.live_index(node) else { return };
        let geometry = &mut self.nodes.geometry;
        geometry.clear(index);
        if let Some((value, context)) = value {
            geometry.boxes[index] = value;
            geometry.links[index] = SpatialLinks {
                clip_parent: context.clip_parent.unwrap_or_default(),
                scroll_parent: context.scroll_parent.unwrap_or_default(),
                local_client: context.local_client,
                scroll_offset: context.scroll_offset.unwrap_or_default(),
            };
            geometry.flags[index] = PROJECTED
                | (u8::from(context.clip_axes[0]) * CLIP_X)
                | (u8::from(context.clip_axes[1]) * CLIP_Y)
                | (u8::from(context.scroll_offset.is_some()) * SCROLL_PORT);
        }
    }
}
