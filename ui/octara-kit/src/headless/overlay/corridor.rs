//! Keep an open submenu while the pointer is heading into its near edge.

use octara::prelude::{Point, Rect};

pub(super) fn toward(from: Point, to: Point, bounds: Rect) -> bool {
    let edge = if from.x < bounds.x {
        bounds.x
    } else if from.x > bounds.right() {
        bounds.right()
    } else {
        return false;
    };
    let progress = (to.x - from.x) / (edge - from.x);
    if !(0.0..=1.0).contains(&progress) || progress == 0.0 {
        return false;
    }
    let top = (bounds.y - 8.0 - from.y).mul_add(progress, from.y);
    let bottom = (bounds.bottom() + 8.0 - from.y).mul_add(progress, from.y);
    (top..=bottom).contains(&to.y)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn diagonal_travel_is_delayed_on_either_side() {
        let right = Rect::new(100.0, 20.0, 140.0, 100.0);
        let origin = Point::new(20.0, 40.0);
        assert!(toward(origin, Point::new(60.0, 55.0), right));
        assert!(!toward(origin, Point::new(60.0, 130.0), right));
        assert!(!toward(origin, Point::new(10.0, 40.0), right));
        let left = Rect::new(-140.0, 20.0, 140.0, 100.0);
        assert!(toward(origin, Point::new(10.0, 55.0), left));
    }
}
