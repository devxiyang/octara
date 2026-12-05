//! Discrete fold posture and window regions.
use super::{Edges, Orientation, Point, Rect, WindowViewport};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeClass {
    Compact,
    #[default]
    Regular,
}

/// Discrete physical hinge posture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldState {
    Flat,
    HalfOpened,
    Closed,
}

/// Insets in window logical coordinates.
pub type InsetRect = Edges<f32>;

/// Display division in window logical coordinates. Bounds already include margins.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayFold {
    pub bounds: Rect,
    pub margins: InsetRect,
    /// Vertical divides left and right. Horizontal divides top and bottom.
    pub orientation: Orientation,
    pub state: FoldState,
}

impl WindowViewport {
    /// Returns the safe segments on either side of an active division.
    pub fn split_segments(&self) -> Option<(Rect, Rect)> {
        let fold = self.fold.filter(|fold| fold.state != FoldState::Closed)?;
        let safe = self.safe_bounds();
        let b = fold.bounds;
        if ![b.x, b.y, b.right(), b.bottom()].into_iter().all(f32::is_finite) || b.w < 0.0 || b.h < 0.0 {
            return None;
        }
        match fold.orientation {
            Orientation::Vertical if b.x > safe.x && b.right() < safe.right() && b.y < safe.bottom() && b.bottom() > safe.y => {
                Some((Rect::new(safe.x, safe.y, b.x - safe.x, safe.h), Rect::new(b.right(), safe.y, safe.right() - b.right(), safe.h)))
            }
            Orientation::Horizontal if b.y > safe.y && b.bottom() < safe.bottom() && b.x < safe.right() && b.right() > safe.x => {
                Some((Rect::new(safe.x, safe.y, safe.w, b.y - safe.y), Rect::new(safe.x, b.bottom(), safe.w, safe.bottom() - b.bottom())))
            }
            _ => None,
        }
    }

    /// Whether anchored overlays must be clipped to a display region.
    #[doc(hidden)]
    pub fn restricts_overlays(&self) -> bool {
        !self.occlusions.is_empty() || self.split_segments().is_some()
    }

    /// Returns a usable rectangle on the anchor's side of the fold, excluding system occlusions.
    pub fn overlay_bounds_for(&self, anchor: Option<Point>) -> Rect {
        let safe = self.visible_bounds();
        if self.fold.is_none() && self.occlusions.is_empty() {
            return safe;
        }
        let Some((first, second)) = self.split_segments() else { return clear_rect(safe, &self.occlusions, anchor) };
        if let Some(anchor) = anchor {
            let on_first = match self.fold.expect("split uses a fold").orientation {
                Orientation::Vertical => anchor.x < (first.right() + second.x) * 0.5,
                Orientation::Horizontal => anchor.y < (first.bottom() + second.y) * 0.5,
            };
            return clear_rect((if on_first { first } else { second }).intersect(&safe), &self.occlusions, Some(anchor));
        }
        let first = clear_rect(first.intersect(&safe), &self.occlusions, None);
        let second = clear_rect(second.intersect(&safe), &self.occlusions, None);
        if area(first) >= area(second) { first } else { second }
    }
}

fn area(rect: Rect) -> f32 {
    rect.w * rect.h
}

fn clear_rect(bounds: Rect, occlusions: &[Rect], anchor: Option<Point>) -> Rect {
    if occlusions.is_empty() || bounds.is_empty() {
        return bounds;
    }
    let mut candidates: SmallVec<[Rect; 8]> = smallvec::smallvec![bounds];
    let mut next = SmallVec::<[Rect; 8]>::new();
    for cut in occlusions {
        for region in candidates.drain(..) {
            let cut = region.intersect(cut);
            if cut.is_empty() {
                next.push(region);
                continue;
            }
            next.extend(
                [
                    Rect::new(region.x, region.y, cut.x - region.x, region.h),
                    Rect::new(cut.right(), region.y, region.right() - cut.right(), region.h),
                    Rect::new(region.x, region.y, region.w, cut.y - region.y),
                    Rect::new(region.x, cut.bottom(), region.w, region.bottom() - cut.bottom()),
                ]
                .into_iter()
                .filter(|rect| !rect.is_empty()),
            );
        }
        std::mem::swap(&mut candidates, &mut next);
        let mut i = 0;
        while i < candidates.len() {
            let rect = candidates[i];
            if candidates.iter().enumerate().any(|(j, other)| j != i && rect.intersect(other) == rect) {
                candidates.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }
    let rank = |rect: Rect| (anchor.is_some_and(|at| rect.contains(at)), area(rect));
    candidates
        .into_iter()
        .reduce(|best, rect| if rank(rect) > rank(best) { rect } else { best })
        .unwrap_or(Rect::new(bounds.x, bounds.y, 0.0, 0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::geometry::Size;

    fn book() -> WindowViewport {
        WindowViewport {
            safe_area: Some(Rect::new(12.0, 24.0, 760.0, 580.0)),
            fold: Some(DisplayFold {
                bounds: Rect::new(390.0, 0.0, 20.0, 640.0),
                margins: InsetRect { left: 6.0, right: 6.0, ..Default::default() },
                orientation: Orientation::Vertical,
                state: FoldState::HalfOpened,
            }),
            ..WindowViewport::new(Size::new(800.0, 640.0), 2.0)
        }
    }

    #[test]
    fn book_uses_asymmetric_safe_areas_and_division_margins_once() {
        let viewport = book();
        let (left, right) = viewport.split_segments().unwrap();
        assert_eq!(left, Rect::new(12.0, 24.0, 378.0, 580.0));
        assert_eq!(right, Rect::new(410.0, 24.0, 362.0, 580.0));
        assert_eq!(viewport.overlay_bounds_for(None), left);
        assert_eq!(viewport.overlay_bounds_for(Some(Point::new(460.0, 220.0))), right);
    }

    #[test]
    fn tent_keeps_an_anchor_above_the_keyboard_on_its_original_side() {
        let mut viewport = book();
        viewport.fold = Some(DisplayFold {
            bounds: Rect::new(0.0, 300.0, 800.0, 20.0),
            orientation: Orientation::Horizontal,
            ..viewport.fold.unwrap()
        });
        viewport.keyboard_inset = 140.0;
        viewport.occlusions.push(Rect::new(12.0, 320.0, 280.0, 90.0));
        let bottom = viewport.overlay_bounds_for(Some(Point::new(520.0, 360.0)));
        assert_eq!(bottom, Rect::new(292.0, 320.0, 480.0, 180.0));
        let top = viewport.overlay_bounds_for(Some(Point::new(520.0, 240.0)));
        assert_eq!(top, Rect::new(12.0, 24.0, 760.0, 276.0));
    }

    #[test]
    fn keyboard_does_not_move_the_hinge_used_to_choose_a_segment() {
        let mut viewport = book();
        viewport.fold = Some(DisplayFold {
            bounds: Rect::new(0.0, 300.0, 800.0, 20.0),
            orientation: Orientation::Horizontal,
            ..viewport.fold.unwrap()
        });
        viewport.keyboard_inset = 460.0;
        let near_hinge = viewport.overlay_bounds_for(Some(Point::new(520.0, 290.0)));
        assert_eq!(near_hinge, Rect::new(12.0, 24.0, 760.0, 156.0));
        assert!(viewport.overlay_bounds_for(Some(Point::new(520.0, 340.0))).is_empty());
    }

    #[test]
    fn closed_hinge_restores_one_canvas_and_old_viewports_decoded_without_new_fields() {
        let mut viewport = book();
        viewport.fold.as_mut().unwrap().state = FoldState::Closed;
        assert!(viewport.split_segments().is_none());
        assert_eq!(viewport.overlay_bounds_for(None), viewport.safe_bounds());
        let legacy = r#"{"size":{"width":800.0,"height":640.0},"scale":2.0,"safe_area":null,"keyboard_inset":0.0}"#;
        let old: WindowViewport = serde_json::from_str(legacy).unwrap();
        assert_eq!(old, WindowViewport::new(Size::new(800.0, 640.0), 2.0));
        assert_eq!(serde_json::to_string(&old).unwrap(), legacy);
    }
}
