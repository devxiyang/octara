use octara_core::model::geometry::Rect;
use octara_core::model::paint::{NodeIcon, Path, PathStyle, Transform};

pub(crate) fn each_shape(icon: &NodeIcon, rect: Rect, mut emit: impl FnMut(&Path, &PathStyle, Transform)) {
    let view = icon.view_box;
    let size = (rect.w / view.w).min(rect.h / view.h);
    if !size.is_finite() || size <= 0.0 {
        return;
    }
    let x = rect.x + (rect.w - view.w * size) * 0.5;
    let y = rect.y + (rect.h - view.h * size) * 0.5;
    let transform = Transform::translate(-view.x, -view.y).then(&Transform::scale(size, size)).then(&Transform::translate(x, y));
    for shape in &icon.shapes {
        emit(&shape.path, &shape.style, transform);
    }
}
