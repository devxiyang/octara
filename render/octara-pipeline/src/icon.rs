use octara_model::geometry::Rect;
use octara_model::paint::{Item, NodeIcon, PathPaint, Transform};
use octara_model::theme::Color;
use octara_tree::NodeId;

pub(crate) fn paint_icon(node: NodeId, icon: &NodeIcon, rect: Rect, color: Color, out: &mut Vec<Item>) {
    let view = icon.view_box;
    let size = (rect.w / view.w).min(rect.h / view.h);
    if !size.is_finite() || size <= 0.0 {
        return;
    }
    let x = rect.x + (rect.w - view.w * size) * 0.5;
    let y = rect.y + (rect.h - view.h * size) * 0.5;
    let transform = Transform::translate(-view.x, -view.y).then(&Transform::scale(size, size)).then(&Transform::translate(x, y));
    out.extend(icon.shapes.iter().map(|shape| {
        Item::Path(PathPaint {
            source: node,
            path: shape.path.clone(),
            transform,
            style: shape.style.clone(),
            color,
            gradient: None,
            bounds: rect,
        })
    }));
}
