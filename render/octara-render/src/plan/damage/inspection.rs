use super::{Draw, Entry, Layer, SceneSnapshot, compare::composite, grow};
use octara_model::geometry::Rect;
use octara_model::identity::NodeId;

impl SceneSnapshot {
    /// Reports projected draw footprints and expanded backdrop read bounds in device pixels.
    pub fn inspect_coverage(&self, excluded: impl Fn(NodeId) -> bool, mut draw: impl FnMut(Rect), mut backdrop: impl FnMut(Rect)) {
        let Some(scene) = &self.scene else { return };
        visit(&scene.entries, &mut Vec::new(), &mut |entry, layers| {
            if entry.inspection_source.is_some_and(&excluded) {
                return;
            }
            let project = |mut rect| {
                for layer in layers.iter().rev() {
                    rect = composite(rect, layer).unwrap_or(rect);
                }
                self.window().intersect(&rect)
            };
            let bounds = entry.state.bounds;
            draw(project(bounds));
            if entry.state.blur_radius > 0.0 {
                backdrop(project(grow(bounds, entry.state.blur_radius)));
            }
        });
    }
}

fn visit<'a>(entries: &'a [Entry], layers: &mut Vec<&'a Layer>, report: &mut impl FnMut(&Draw, &[&Layer])) {
    for entry in entries {
        match entry {
            Entry::Draw(draw) => report(draw, layers),
            Entry::Layer(layer) => {
                layers.push(layer);
                visit(&layer.entries, layers, report);
                layers.pop();
            }
            Entry::History(_) => {}
        }
    }
}
