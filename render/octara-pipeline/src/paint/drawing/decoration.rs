//! Local shadows, rings, backgrounds, and custom paint.

use super::{DrawKey, DrawingCache, radius};
use octara_model::custom::BackdropEffect;
use octara_model::geometry::Rect;
use octara_model::paint::{CustomPaint, Item, PaintInput, PaintMount, PaintProgram, Quad, Shadow};
use octara_model::style::{Ring, Visual};
use octara_model::theme::BoxShadow;
use octara_tree::{NodeId, Tree};

#[derive(Clone, Debug)]
pub(in crate::paint) struct Decoration {
    source: NodeId,
    borders: [f32; 4],
    shadows: Vec<BoxShadow>,
    custom: Option<(PaintProgram, PaintInput, PaintMount)>,
}

impl Decoration {
    pub(super) fn new(tree: &Tree, node: NodeId, key: &DrawKey, cache: Option<&DrawingCache>) -> Self {
        let theme = tree.theme_at(node);
        let custom = tree
            .paint(node)
            .and_then(|slot| slot.custom.as_ref())
            .map(|custom| (custom.program.clone(), custom.input.clone(), custom.mount.clone()))
            .or_else(|| {
                let backdrop = key.visual.material.filter(|_| key.material_scheme.is_some())?.resolve(theme, false, false).backdrop?;
                // The cached and independently compiled projections share the same program identity.
                let previous = cache
                    .into_iter()
                    .flat_map(DrawingCache::drawings)
                    .filter(|drawing| drawing.key.material_scheme.is_some())
                    .filter_map(|drawing| drawing.decoration.custom.as_ref())
                    .find(|(program, ..)| program.downcast_ref() == Some(&BackdropEffect::Builtin(backdrop)));
                Some(previous.cloned().unwrap_or_else(|| (backdrop.into(), PaintInput::default(), PaintMount::default())))
            });
        let border = key.layout.border;
        Self {
            source: node,
            borders: [border.top, border.right, border.bottom, border.left],
            shadows: key.visual.shadow.resolve(theme),
            custom,
        }
    }

    pub(super) fn items(&self, rect: Rect, visual: Visual) -> Vec<Item> {
        let mut items = Vec::new();
        self.append_items(rect, visual, &mut items);
        items
    }

    pub(super) fn append_items(&self, rect: Rect, visual: Visual, items: &mut Vec<Item>) {
        let radius = radius(visual, rect);
        for shadow in self.shadows.iter().rev() {
            let spread = shadow.spread_radius;
            let rect = Rect::new(
                rect.x + shadow.offset.0 - spread,
                rect.y + shadow.offset.1 - spread,
                rect.w + 2.0 * spread,
                rect.h + 2.0 * spread,
            );
            if !rect.is_empty() {
                items.push(Item::Shadow(Shadow {
                    source: self.source,
                    rect,
                    radius: rect.corner_radii(radius.map(|corner| (corner + spread).max(0.0))),
                    color: shadow.color,
                    blur: shadow.blur_radius,
                }));
            }
        }
        if let Some(ring) = visual.ring
            && let Some(outer) = ring_rect(rect, ring)
        {
            items.push(Item::Quad(Quad {
                source: self.source,
                rect: outer,
                radius: radius.map(|corner| if corner > 0.0 { corner + ring.offset + ring.width } else { 0.0 }),
                fill: None,
                gradient: None,
                border: [ring.width; 4],
                border_color: ring.color,
            }));
        }
        if self.custom.is_some()
            || visual.background.is_some()
            || visual.gradient.is_some()
            || self.borders.iter().any(|width| *width > 0.0)
        {
            let quad = Quad {
                source: self.source,
                rect,
                radius,
                fill: visual.background,
                gradient: visual.gradient,
                border: self.borders,
                border_color: visual.border,
            };
            items.push(self.custom.as_ref().map_or(Item::Quad(quad), |(program, input, mount)| {
                Item::Custom(CustomPaint {
                    fallback: quad,
                    program: program.clone(),
                    mount: mount.clone(),
                    exiting: false,
                    input: input.clone(),
                    opacity: 1.0,
                })
            }));
        }
    }

    pub(super) fn shadow_bounds(&self, rect: Rect) -> impl Iterator<Item = Rect> + '_ {
        self.shadows.iter().map(move |shadow| {
            let extent = shadow.spread_radius + 1.5 * shadow.blur_radius;
            Rect::new(rect.x + shadow.offset.0 - extent, rect.y + shadow.offset.1 - extent, rect.w + 2.0 * extent, rect.h + 2.0 * extent)
        })
    }
}

pub(super) fn ring_rect(bounds: Rect, ring: Ring) -> Option<Rect> {
    if bounds.is_empty() || ring.color.components[3] <= 0.0 {
        return None;
    }
    let extent = ring.width + ring.offset;
    let rect = Rect::new(bounds.x - extent, bounds.y - extent, bounds.w + 2.0 * extent, bounds.h + 2.0 * extent);
    [rect.x, rect.y, rect.w, rect.h].into_iter().all(f32::is_finite).then_some(rect)
}
