//! Pointer and keyboard interaction for linear and planar resize handles.

use crate::headless::core::control::Control;
use octara::prelude::*;

#[derive(Clone, Copy)]
enum Axes {
    Horizontal,
    Vertical,
    Both,
}

impl Axes {
    fn key_delta(self, key: Key, step: f32) -> Option<Vec2> {
        match (self, key) {
            (Self::Horizontal | Self::Both, Key::Left) => Some(Vec2::new(-step, 0.0)),
            (Self::Horizontal | Self::Both, Key::Right) => Some(Vec2::new(step, 0.0)),
            (Self::Vertical | Self::Both, Key::Up) => Some(Vec2::new(0.0, -step)),
            (Self::Vertical | Self::Both, Key::Down) => Some(Vec2::new(0.0, step)),
            _ => None,
        }
    }
}

/// Scope-owned resize behavior over a controlled or uncontrolled extent.
/// An `f32` extent uses one axis, while a `Size` can change width and height together.
#[derive(Clone, Copy)]
pub struct Resizable<T: 'static = f32> {
    value: Binding<T>,
    before_drag: Signal<Option<T>>,
    axes: Axes,
    offset: fn(T, Vec2, Axes) -> T,
    limit: fn(T, (T, T)) -> Option<T>,
    bounds: Option<(T, T)>,
    reset: Option<T>,
    collapse: Option<(T, Signal<Option<T>>)>,
    step: f32,
    shift_step: Option<f32>,
}

impl Resizable<f32> {
    /// Creates a linear resize handle. The default axis is horizontal.
    pub fn new(build: &mut BuildCx<'_>, value: impl Into<Control<f32>>) -> Self {
        Self::create(
            build,
            value.into(),
            Axes::Horizontal,
            |extent, delta, axes| extent + if matches!(axes, Axes::Vertical) { delta.y } else { delta.x },
            limit,
        )
    }

    pub fn axis(mut self, orientation: Orientation) -> Self {
        self.axes = match orientation {
            Orientation::Horizontal => Axes::Horizontal,
            Orientation::Vertical => Axes::Vertical,
        };
        self
    }
}

impl Resizable<Size> {
    /// Creates a planar resize handle with independent width and height bounds.
    pub fn two_dimensional(build: &mut BuildCx<'_>, value: impl Into<Control<Size>>) -> Self {
        Self::create(
            build,
            value.into(),
            Axes::Both,
            |extent, delta, _| Size::new(extent.width + delta.x, extent.height + delta.y),
            |extent, (min, max)| {
                Some(Size::new(limit(extent.width, (min.width, max.width))?, limit(extent.height, (min.height, max.height))?))
            },
        )
    }
}

impl<T: Copy + PartialEq + 'static> Resizable<T> {
    fn create(
        build: &mut BuildCx<'_>,
        value: Control<T>,
        axes: Axes,
        offset: fn(T, Vec2, Axes) -> T,
        limit: fn(T, (T, T)) -> Option<T>,
    ) -> Self {
        Self {
            value: value.bind(build),
            before_drag: build.signal(None),
            axes,
            offset,
            limit,
            bounds: None,
            reset: None,
            collapse: None,
            step: 8.0,
            shift_step: Some(40.0),
        }
    }

    pub fn value(self) -> Binding<T> {
        self.value
    }

    /// Sets inclusive bounds on the extent along each active axis.
    pub fn bounds(mut self, min: T, max: T) -> Self {
        assert!((self.limit)(min, (min, max)).is_some(), "resize bounds must be finite and ordered");
        self.bounds = Some((min, max));
        self
    }

    /// Sets the extent restored by a double-click on the handle.
    pub fn reset_on_double_press(mut self, extent: T) -> Self {
        self.reset = Some(extent);
        self
    }

    /// Gives Enter a collapsed extent, with a second press restoring the prior extent.
    /// The collapsed extent may fall outside the normal resize bounds.
    pub fn collapsible(mut self, build: &mut BuildCx<'_>, extent: T) -> Self {
        assert!((self.limit)(extent, (extent, extent)).is_some(), "collapsed extent must be finite");
        self.collapse = Some((extent, build.signal(None)));
        self
    }

    /// Sets the logical pixel distance of an arrow press and an optional Shift+arrow press.
    pub fn keyboard_steps(mut self, step: f32, shift_step: Option<f32>) -> Self {
        let valid = |value: f32| value.is_finite() && value > 0.0;
        assert!(valid(step) && shift_step.is_none_or(valid), "resize steps must be finite and positive");
        self.step = step;
        self.shift_step = shift_step;
        self
    }

    pub fn handle<C>(self, element: El<C>) -> El<C> {
        self.handle_with_bounds(element, move |_| self.bounds)
    }

    pub(crate) fn handle_with_bounds<C>(
        self,
        element: El<C>,
        bounds: impl Fn(&mut ReadCx<'_>) -> Option<(T, T)> + Copy + 'static,
    ) -> El<C> {
        element.focusable().behavior_first(|behavior| {
            let behavior = behavior
                .on(HandlerKind::Drag, move |write, event| {
                    if let HandlerEvent::Interaction { payload: InteractionPayload::Drag(drag), .. } = event {
                        self.drag(write, *drag, bounds);
                    }
                })
                .on_key(move |write, event| self.key(write, event, bounds));
            if let Some(extent) = self.reset {
                behavior.on(HandlerKind::DoublePress, move |write, _| {
                    write.set_if_changed(self.before_drag, None);
                    let bounds = write.read(bounds);
                    self.apply(write, extent, bounds);
                    if let Some((collapsed, saved)) = self.collapse
                        && write.get(self.value) != collapsed
                    {
                        write.set_if_changed(saved, None);
                    }
                })
            } else {
                behavior
            }
        })
    }

    fn drag(self, write: &mut WriteCx<'_>, drag: DragEvent, bounds: impl Fn(&mut ReadCx<'_>) -> Option<(T, T)>) {
        if drag.phase == DragPhase::Start {
            let extent = write.get(self.value);
            let expanded = !self.is_collapsed(write, extent);
            write.set(self.before_drag, expanded.then_some(extent));
        }
        if let Some(start) = write.get(self.before_drag) {
            let extent = if drag.phase == DragPhase::Cancel { start } else { (self.offset)(start, drag.displacement, self.axes) };
            let bounds = write.read(bounds);
            self.apply(write, extent, bounds);
        }
        if matches!(drag.phase, DragPhase::Cancel | DragPhase::End) {
            write.set_if_changed(self.before_drag, None);
        }
    }

    fn key(self, write: &mut WriteCx<'_>, event: &KeyEvent, bounds: impl Fn(&mut ReadCx<'_>) -> Option<(T, T)>) -> bool {
        if let Some((collapsed, saved)) = self.collapse
            && event.key == Key::Enter
            && event.modifiers.is_empty()
        {
            if !event.repeat {
                write.set_if_changed(self.before_drag, None);
                let extent = write.get(self.value);
                if extent == collapsed {
                    if let Some(previous) = write.get(saved) {
                        let bounds = write.read(bounds);
                        self.apply(write, previous, bounds);
                        if write.get(self.value) != collapsed {
                            write.set(saved, None);
                        }
                    }
                } else {
                    write.set(self.value, collapsed);
                    if write.get(self.value) == collapsed {
                        write.set(saved, Some(extent));
                    }
                }
            }
            return true;
        }

        let step = match event.modifiers {
            modifiers if modifiers.is_empty() => self.step,
            Modifiers::SHIFT if self.shift_step.is_some() => self.shift_step.unwrap_or(self.step),
            _ => return false,
        };
        let current = write.get(self.value);
        let bounds = write.read(bounds);
        let proposed = match (event.key, bounds) {
            (Key::Home, Some((min, _))) => min,
            (Key::End, Some((_, max))) => max,
            _ => {
                let Some(delta) = self.axes.key_delta(event.key, step) else { return false };
                (self.offset)(current, delta, self.axes)
            }
        };
        if !self.is_collapsed(write, current) {
            self.apply(write, proposed, bounds);
        }
        true
    }

    fn is_collapsed(self, write: &mut WriteCx<'_>, extent: T) -> bool {
        self.collapse.is_some_and(|(collapsed, saved)| extent == collapsed && write.get(saved).is_some())
    }

    fn apply(self, write: &mut WriteCx<'_>, extent: T, bounds: Option<(T, T)>) {
        if let Some(extent) = (self.limit)(extent, bounds.unwrap_or((extent, extent))) {
            write.set(self.value, extent);
        }
    }
}

fn limit(value: f32, (min, max): (f32, f32)) -> Option<f32> {
    (value.is_finite() && min.is_finite() && max.is_finite() && min <= max).then(|| value.clamp(min, max))
}
