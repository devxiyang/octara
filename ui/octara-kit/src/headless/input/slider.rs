//! Numeric slider behavior using the caller’s track geometry.

use crate::headless::{core::control::Control, core::numeric::Range};
use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct SliderState {
    value: Binding<f64>,
    range: Range,
    bounds: Signal<Option<LayoutBox>>,
    drag_start: Signal<Option<(f64, f32)>>,
}

impl SliderState {
    pub fn new(build: &mut BuildCx<'_>, value: impl Into<Control<f64>>, range: Range) -> Self {
        Self { value: value.into().bind(build), range, bounds: build.signal(None), drag_start: build.signal(None) }
    }

    pub fn value(self, read: &mut ReadCx<'_>) -> f64 {
        self.range.normalize(read.get(self.value))
    }

    pub fn set(self, write: &mut WriteCx<'_>, value: f64) {
        write.set(self.value, self.range.normalize(value));
    }

    /// Attaches horizontal slider behavior to the actual track element.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn slider<C>(self, element: El<C>) -> El<C> {
        self.slider_with_thumb(element, 0.0)
    }

    /// Keeps a circular thumb inside the track and preserves the pointer's offset when grabbed.
    /// `diameter` is the painted thumb width in logical pixels.
    pub fn slider_with_thumb<C>(self, element: El<C>, diameter: f32) -> El<C> {
        assert!(diameter.is_finite() && diameter >= 0.0, "slider requires a finite nonnegative thumb diameter");
        let inset = diameter / 2.0;
        element
            .semantic_role(SemanticRole::Input)
            .observe_geometry(self.bounds)
            .focusable()
            .numeric_range(bind(move |read| self.range.expose(Some(self.value(read)))))
            .semantic_action("set_value", "set_value(number)", move |write, args| {
                let Some(value) = args.and_then(SemanticValue::as_f64).filter(|value| value.is_finite()) else { return false };
                self.set(write, value);
                true
            })
            .semantic_action("step", "step(integer)", move |write, args| {
                let Some(steps) = args.and_then(SemanticValue::as_i64).and_then(|steps| i32::try_from(steps).ok()) else { return false };
                let current = write.read(|read| self.value(read));
                self.set(write, self.range.step_by(current, steps));
                true
            })
            .behavior_first(|behavior| {
                behavior
                    .on_key(move |write, event| self.key(write, event))
                    .on(HandlerKind::Press, move |write, event| {
                        if let HandlerEvent::Interaction { local_pos: Some(at), .. } = event {
                            self.move_to(write, at.x, inset);
                        }
                    })
                    .on(HandlerKind::Drag, move |write, event| {
                        let HandlerEvent::Interaction { payload: InteractionPayload::Drag(drag), local_pos, .. } = event else { return };
                        match drag.phase {
                            DragPhase::Start => {
                                let before = write.get(self.value);
                                let grab = local_pos.map_or(0.0, |at| self.grab_offset(write, at.x - drag.displacement.x, before, inset));
                                write.set(self.drag_start, Some((before, grab)));
                                if let Some(at) = local_pos {
                                    self.move_to(write, at.x - grab, inset);
                                }
                            }
                            DragPhase::Move | DragPhase::End => {
                                let grab = write.get(self.drag_start).map_or(0.0, |(_, grab)| grab);
                                if let Some(at) = local_pos {
                                    self.move_to(write, at.x - grab, inset);
                                }
                                if drag.phase == DragPhase::End {
                                    write.set(self.drag_start, None);
                                }
                            }
                            DragPhase::Cancel => {
                                if let Some((before, _)) = write.get(self.drag_start) {
                                    write.set(self.value, before);
                                }
                                write.set(self.drag_start, None);
                            }
                        }
                    })
            })
    }

    fn key(self, write: &mut WriteCx<'_>, event: &KeyEvent) -> bool {
        if !event.modifiers.is_empty() {
            return false;
        }
        let value = write.read(|read| self.value(read));
        let target = match event.key {
            Key::Left | Key::Down => self.range.step_by(value, -1),
            Key::Right | Key::Up => self.range.step_by(value, 1),
            Key::PageDown => self.range.step_by(value, -10),
            Key::PageUp => self.range.step_by(value, 10),
            Key::Home => self.range.min,
            Key::End => self.range.max,
            _ => return false,
        };
        self.set(write, target);
        true
    }

    fn move_to(self, write: &mut WriteCx<'_>, x: f32, inset: f32) {
        let Some((left, travel)) = write.get(self.bounds).and_then(|bounds| Self::track(bounds, inset)) else { return };
        let fraction = f64::from(((x - left) / travel).clamp(0.0, 1.0));
        self.set(write, (self.range.max - self.range.min).mul_add(fraction, self.range.min));
    }

    fn grab_offset(self, write: &mut WriteCx<'_>, down: f32, before: f64, inset: f32) -> f32 {
        if inset == 0.0 {
            return 0.0;
        }
        let Some((left, travel)) = write.get(self.bounds).and_then(|bounds| Self::track(bounds, inset)) else { return 0.0 };
        let fraction = (self.range.normalize(before) - self.range.min) / (self.range.max - self.range.min);
        let offset = down - (left + fraction as f32 * travel);
        if offset.abs() <= inset { offset } else { 0.0 }
    }

    fn track(bounds: LayoutBox, inset: f32) -> Option<(f32, f32)> {
        let left = bounds.border.left + bounds.padding.left + inset;
        let right = bounds.border.right + bounds.padding.right + inset;
        let travel = bounds.rect.w - left - right;
        (travel > 0.0).then_some((left, travel))
    }
}
