use crate::devtools::{Layers, State, Tab};
use octara::prelude::*;
use octara_inspect::{
    AgentReceipt, TargetRef,
    protocol::{
        TreeSnapshot,
        devtools::{BoxModel, HUD_ROOT, HUD_VISUALIZATION},
    },
};
use std::collections::HashSet;

pub(crate) const MARGIN: Color = rgb(0xffb555);
pub(crate) const BORDER: Color = rgb(0xfde17b);
pub(crate) const PADDING: Color = rgb(0x63d78b);
pub(crate) const CONTENT: Color = rgb(0x50b8ff);
const TRACKS: Color = rgb(0xbda6ff);
const SAFE: Color = rgb(0x35dadd);
const CONTAIN: Color = rgb(0xef8cf0);
const REUSED: Color = rgb(0x38ce7b);
const REBUILT: Color = rgb(0xf86364);
const DAMAGE: Color = rgb(0xff8c42);
const BACKDROP: Color = rgb(0xc17dff);
const OVERDRAW: Color = rgb(0xff4d4d);

pub(crate) fn app_hover(receipt: &AgentReceipt) -> Option<TargetRef> {
    let hovered = receipt.devtools.as_ref()?.hovered?;
    let tree = receipt.snapshot.as_ref()?;
    is_app_node(tree, hovered).then_some(hovered)
}

fn is_app_node(tree: &TreeSnapshot, target: TargetRef) -> bool {
    let mut current = target;
    // Inspector's snapshot lists parents before descendants.
    for node in tree.nodes.iter().rev() {
        if node.target != current {
            continue;
        }
        if is_hud_root(node.test_id.as_deref()) {
            return false;
        }
        let Some(parent) = node.parent else { break };
        current = parent;
    }
    true
}

fn hud_nodes(tree: &TreeSnapshot) -> HashSet<TargetRef> {
    let mut hud = HashSet::new();
    for node in &tree.nodes {
        if is_hud_root(node.test_id.as_deref()) || node.parent.is_some_and(|parent| hud.contains(&parent)) {
            hud.insert(node.target);
        }
    }
    hud
}

fn is_hud_root(test_id: Option<&str>) -> bool {
    matches!(test_id, Some(HUD_ROOT | HUD_VISUALIZATION))
}

pub(crate) fn selected(receipt: &AgentReceipt, picked: Option<TargetRef>) -> Option<&BoxModel> {
    let picked = picked?;
    receipt.devtools.as_ref()?.nodes.iter().find(|node| node.target == picked)
}

pub(crate) fn overlay(build: &mut BuildCx<'_>, state: State) -> El {
    let shapes = build.memo(move |read| {
        let layers = read.get(state.layers);
        let picking = read.get(state.tab) == Tab::Layout;
        let picked = picking.then(|| read.get(state.picked)).flatten();
        state.receipt(read).map_or_else(Vec::new, |receipt| marks(&receipt, picked, layers))
    });
    canvas(move |read, canvas| {
        read.with(shapes, |shapes| {
            for shape in shapes {
                if let Some(alpha) = shape.fill {
                    canvas.rect(shape.bounds, shape.color.with_alpha(alpha));
                } else {
                    let stroke = if shape.dashed { Stroke::new(1.5).dash(&[5.0, 3.0]) } else { Stroke::new(1.25) };
                    canvas.stroke(&Path::rect(shape.bounds), &stroke, shape.color);
                }
            }
        });
    })
    .test_id(HUD_VISUALIZATION)
    .absolute()
    .inset(0)
    .w_full()
    .h_full()
    .z(i32::MAX - 1)
    .pointer_events_none()
}

#[derive(Clone, Copy, PartialEq)]
struct Mark {
    bounds: Rect,
    color: Color,
    fill: Option<f32>,
    dashed: bool,
}

fn marks(receipt: &AgentReceipt, picked: Option<TargetRef>, layers: Layers) -> Vec<Mark> {
    let mut marks = Vec::new();
    let Some(snapshot) = &receipt.devtools else { return marks };
    if layers.overdraw {
        marks.extend(snapshot.overdraw.iter().filter(|tile| tile.draws > 1).map(|tile| Mark {
            bounds: tile.bounds,
            color: OVERDRAW,
            fill: Some((tile.draws as f32 - 1.0).min(6.0) * 0.1),
            dashed: false,
        }));
    }
    let mut wire = |bounds: Rect, color, dashed| {
        if !bounds.is_empty() {
            marks.push(Mark { bounds, color, fill: None, dashed });
        }
    };
    if layers.paint_coverage {
        let hud = receipt.snapshot.as_ref().map_or_else(HashSet::new, hud_nodes);
        for page in &snapshot.pages {
            if page.target.is_some_and(|node| hud.contains(&node)) {
                continue;
            }
            wire(page.bounds, if page.reused { REUSED } else { REBUILT }, false);
        }
    }
    if let Some(node) = selected(receipt, picked) {
        if let Some(safe) = receipt.snapshot.as_ref().and_then(|tree| tree.viewport.safe_area) {
            wire(safe, SAFE, true);
        }
        wire(node.margin, MARGIN, false);
        wire(node.border, BORDER, false);
        wire(node.padding, PADDING, false);
        wire(node.content, CONTENT, false);
        if node.contain.intersects(Contain::LAYOUT | Contain::PAINT) {
            wire(node.border, CONTAIN, true);
        }
        for &track in &node.tracks {
            wire(track, TRACKS, true);
        }
    }
    marks
}

pub(crate) fn damage_map(state: State) -> El {
    canvas(move |read, canvas| {
        let Some(receipt) = state.receipt(read) else { return };
        let (Some(tree), Some(observation)) = (&receipt.snapshot, &receipt.devtools) else { return };
        let Size { width, height } = tree.viewport.size;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let scale = ((canvas.width() - 12.0) / width).min((canvas.height() - 12.0) / height);
        if scale <= 0.0 {
            return;
        }
        let x = (canvas.width() - width * scale) * 0.5;
        let y = (canvas.height() - height * scale) * 0.5;
        let viewport = Rect::new(0.0, 0.0, width, height);
        canvas.rect(Rect::new(x, y, width * scale, height * scale), ColorToken::SurfaceElevated);
        let mut draw = |bounds: &Rect, color: Color, stroke: &Stroke| {
            let bounds = bounds.intersect(&viewport);
            if bounds.is_empty() {
                return;
            }
            let rect = Rect::new(x + bounds.x * scale, y + bounds.y * scale, bounds.w * scale, bounds.h * scale);
            canvas.stroke(&Path::rect(rect), stroke, color);
        };
        let damage = Stroke::new(1.0);
        for rect in &observation.damage {
            draw(rect, DAMAGE, &damage);
        }
        let backdrop = Stroke::new(1.0).dash(&[4.0, 2.0]);
        for rect in &observation.backdrop {
            draw(rect, BACKDROP, &backdrop);
        }
    })
    .label("Window damage and backdrop bounds")
    .w_full()
    .h(110)
    .bg(ColorToken::Background)
    .rounded(RadiusToken::Sm)
}
