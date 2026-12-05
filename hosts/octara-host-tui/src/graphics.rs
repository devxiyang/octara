//! Kitty image resources and clipped placements belong to one terminal session.

use crate::ansi::{Ansi, FrameWriter};
use crate::raster::{Area, Mapping};
use octara_core::model::image::ImageFrame;
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::{NodeId, Tree};
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};

const CHUNK_BYTES: usize = 3072;
const CHUNKS_PER_FRAME: usize = 16;
const MAX_PICTURES: usize = 64;
const MAX_REGIONS: usize = 32;
static NEXT_IMAGE: AtomicU32 = AtomicU32::new(0x4f43_0001);

#[derive(Clone, PartialEq, Eq)]
struct Placement {
    screen: Area,
    pixels: [u32; 4],
}

struct Candidate {
    node: NodeId,
    source: u64,
    pixels: ImageFrame,
    placements: Vec<Placement>,
}

struct Picture {
    node: NodeId,
    id: u32,
    source: u64,
    pixels: ImageFrame,
    placements: Vec<Placement>,
    shown: usize,
    sent: usize,
    moved: bool,
}

impl Picture {
    fn loaded(&self) -> bool {
        self.sent == self.pixels.rgba.len()
    }

    fn upload(&mut self, ansi: &mut Ansi, budget: &mut usize) {
        while *budget > 0 && !self.loaded() {
            if self.sent == 0 {
                let _ = write!(ansi.bytes, "\x1b_Ga=t,f=32,t=d,q=2,i={},s={},v={},", self.id, self.pixels.width, self.pixels.height);
            } else {
                ansi.bytes.extend_from_slice(b"\x1b_G");
            }
            let end = (self.sent + CHUNK_BYTES).min(self.pixels.rgba.len());
            let _ = write!(ansi.bytes, "m={};", u8::from(end < self.pixels.rgba.len()));
            crate::encoding::encode(&self.pixels.rgba[self.sent..end], &mut ansi.bytes);
            ansi.bytes.extend_from_slice(b"\x1b\\");
            self.sent = end;
            *budget -= 1;
        }
    }

    fn place(&mut self, ansi: &mut Ansi) {
        for (index, placement) in self.placements.iter().enumerate() {
            let area = placement.screen;
            let [x, y, w, h] = placement.pixels;
            let cols = area.right - area.x;
            let rows = area.bottom - area.y;
            ansi.position(area.x as usize, area.y as usize);
            let _ = write!(ansi.bytes, "\x1b_Ga=p,q=2,C=1,i={},p={},c={cols},r={rows},x={x},y={y},w={w},h={h}\x1b\\", self.id, index + 1,);
        }
        self.shown = self.placements.len();
        self.moved = false;
    }
}

#[derive(Default)]
pub(crate) struct Graphics {
    pictures: Vec<Picture>,
    candidates: Vec<Candidate>,
    paint_order: Vec<NodeId>,
    clean: Vec<u8>,
    removed: Vec<u32>,
    dirty: bool,
}

impl Graphics {
    pub fn collect(&mut self, tree: &Tree, layout: &LayoutKernel, mapping: Mapping, cols: usize, rows: usize) {
        self.candidates.clear();
        let screen = Area { x: 0, y: 0, right: cols as i32, bottom: rows as i32 };
        if self.pictures.is_empty()
            && tree.image_pixel_nodes().next().is_none()
            && !tree.media_sources().any(|(node, _)| crate::raster::image_pixels(tree, node).is_some())
        {
            self.dirty = false;
            return;
        }
        self.paint_order.clear();
        for root in [tree.root(), tree.overlay_root()] {
            paint_order(tree, root, &mut self.paint_order);
        }
        for (index, &node) in self.paint_order.iter().enumerate() {
            if self.candidates.len() >= MAX_PICTURES {
                break;
            }
            let Some((image, _)) = crate::raster::image_pixels(tree, node) else { continue };
            let Some(content) = layout.content_bounds(node) else { continue };
            let rect = mapping.area(content);
            let Some(clip) = layout.clip(node) else { continue };
            let visible = rect.intersect(mapping.area(clip)).intersect(screen);
            if !visible.nonempty() {
                continue;
            }
            let pixels = image.frame();
            if pixels.rgba.is_empty() || pixels.width == 0 || pixels.height == 0 {
                continue;
            }
            let mut regions = vec![visible];
            for &after in &self.paint_order[index + 1..] {
                let visual = tree.visual(after);
                if visual.material.is_none() && visual.background.is_none_or(|color| color.components[3] == 0.0) {
                    continue;
                }
                if let Some((bounds, clip)) = layout.bounds(after).zip(layout.clip(after)) {
                    subtract(&mut regions, mapping.area(bounds.intersect(&clip)));
                }
                if regions.len() > MAX_REGIONS {
                    regions.clear();
                }
                if regions.is_empty() {
                    break;
                }
            }
            let placements = regions.into_iter().map(|screen| crop(rect, screen, &pixels)).collect();
            self.candidates.push(Candidate { node, source: image.id(), pixels, placements });
        }
        self.dirty = self.pictures.len() != self.candidates.len()
            || self.candidates.iter().any(|new| {
                self.pictures.iter().find(|old| old.node == new.node).is_none_or(|old| {
                    old.source != new.source || old.pixels.version != new.pixels.version || old.placements != new.placements
                })
            });
    }

    pub fn pending(&self) -> bool {
        self.pictures.iter().any(|picture| !picture.loaded() || picture.moved)
    }

    pub fn has_live_pictures(&self) -> bool {
        !self.pictures.is_empty()
    }

    pub fn changed(&self) -> bool {
        self.dirty || self.pending()
    }

    pub fn clear(&self, ansi: &mut Ansi) {
        for picture in &self.pictures {
            delete(&mut ansi.bytes, picture.id, None);
        }
    }

    pub fn draw(&mut self, ansi: &mut Ansi, reset_placement: bool, writer: &mut dyn FrameWriter) {
        self.removed.clear();
        let mut deleted = false;
        self.pictures.retain(|picture| {
            if self.candidates.iter().any(|candidate| candidate.node == picture.node) {
                return true;
            }
            delete(&mut ansi.bytes, picture.id, None);
            self.removed.push(picture.id);
            deleted = true;
            false
        });
        for new in self.candidates.drain(..) {
            if let Some(old) = self.pictures.iter_mut().find(|old| old.node == new.node) {
                if old.source != new.source || old.pixels.version != new.pixels.version {
                    delete(&mut ansi.bytes, old.id, None);
                    old.sent = 0;
                    old.shown = 0;
                    old.source = new.source;
                    old.pixels = new.pixels;
                    old.moved = true;
                    deleted = true;
                }
                if new.placements.len() < old.shown {
                    for placement in new.placements.len()..old.shown {
                        delete(&mut ansi.bytes, old.id, Some(placement + 1));
                        deleted = true;
                    }
                    old.shown = new.placements.len();
                }
                old.moved |= reset_placement || old.placements != new.placements;
                old.placements = new.placements;
            } else {
                self.pictures.push(Picture {
                    node: new.node,
                    id: NEXT_IMAGE.fetch_add(1, Ordering::Relaxed),
                    source: new.source,
                    pixels: new.pixels,
                    placements: new.placements,
                    shown: 0,
                    sent: 0,
                    moved: true,
                });
            }
        }
        // A delete command can cancel a pending transfer. Reissue its pixels.
        if deleted {
            for picture in self.pictures.iter_mut().filter(|picture| !picture.loaded()) {
                picture.sent = 0;
            }
        }
        self.clean.clear();
        for id in self.removed.iter().copied().chain(self.pictures.iter().map(|picture| picture.id)) {
            delete(&mut self.clean, id, None);
        }
        writer.graphics_cleanup(&self.clean);

        let mut budget = CHUNKS_PER_FRAME;
        while budget > 0 {
            let next = self
                .pictures
                .iter()
                .position(|picture| picture.sent > 0 && !picture.loaded())
                .or_else(|| self.pictures.iter().position(|picture| !picture.loaded()));
            let Some(index) = next else { break };
            self.pictures[index].upload(ansi, &mut budget);
        }
        for picture in &mut self.pictures {
            if picture.loaded() && picture.moved {
                picture.place(ansi);
            }
        }
        self.dirty = false;
    }

    pub fn confirm(&mut self, writer: &mut dyn FrameWriter) {
        if !self.removed.is_empty() {
            self.clean.clear();
            for picture in &self.pictures {
                delete(&mut self.clean, picture.id, None);
            }
            writer.graphics_cleanup(&self.clean);
        }
    }
}

fn delete(out: &mut Vec<u8>, id: u32, placement: Option<usize>) {
    if let Some(placement) = placement {
        let _ = write!(out, "\x1b_Ga=d,d=i,q=2,i={id},p={placement}\x1b\\");
    } else {
        let _ = write!(out, "\x1b_Ga=d,d=I,q=2,i={id}\x1b\\");
    }
}

fn paint_order(tree: &Tree, node: NodeId, order: &mut Vec<NodeId>) {
    if tree.is_shown(node) && tree.visual(node).opacity > 0.0 {
        order.push(node);
        for child in tree.paint_children(node).filter(|&child| child != tree.overlay_root()) {
            paint_order(tree, child, order);
        }
    }
}

fn subtract(regions: &mut Vec<Area>, cut: Area) {
    let count = regions.len();
    for i in (0..count).rev() {
        let outer = regions[i];
        let hit = outer.intersect(cut);
        if !hit.nonempty() {
            continue;
        }
        regions.swap_remove(i);
        regions.extend(
            [
                Area { bottom: hit.y, ..outer },
                Area { y: hit.bottom, ..outer },
                Area { y: hit.y, bottom: hit.bottom, right: hit.x, ..outer },
                Area { y: hit.y, bottom: hit.bottom, x: hit.right, ..outer },
            ]
            .into_iter()
            .filter(|region| region.nonempty()),
        );
    }
}

fn crop(original: Area, screen: Area, pixels: &ImageFrame) -> Placement {
    let axis = |start, end, origin, limit, size: u32| {
        let span = (limit - origin) as u64;
        let from = ((start - origin) as u64 * u64::from(size) / span) as u32;
        let to = ((end - origin) as u64 * u64::from(size)).div_ceil(span) as u32;
        (from, to.min(size).saturating_sub(from).max(1))
    };
    let (x, w) = axis(screen.x, screen.right, original.x, original.right, pixels.width);
    let (y, h) = axis(screen.y, screen.bottom, original.y, original.bottom, pixels.height);
    Placement { screen, pixels: [x, y, w, h] }
}
