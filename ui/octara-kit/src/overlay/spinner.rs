//! An indeterminate activity indicator.

use crate::{
    KitLocale,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::{sync::Arc, time::Duration};

/// A compact activity indicator with a localized accessible label.
#[must_use]
pub struct Spinner {
    root: Root,
    track: ColorValue,
    indicator: ColorValue,
}

/// Builds an activity indicator with a clock-synchronized arc.
pub fn spinner() -> Spinner {
    Spinner { root: Root::default(), track: ColorToken::Border.into(), indicator: ColorToken::TextMuted.into() }
}

impl Spinner {
    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.configure(move |root| root.label(label));
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }

    pub fn pointer_events_none(mut self) -> Self {
        self.root = self.root.configure(El::pointer_events_none);
        self
    }

    pub fn track_color(mut self, color: impl Into<ColorValue>) -> Self {
        self.track = color.into();
        self
    }

    pub fn indicator_color(mut self, color: impl Into<ColorValue>) -> Self {
        self.indicator = color.into();
        self
    }
}

impl_styled!(Spinner);

impl IntoView for Spinner {
    fn into_view(self) -> View {
        scoped(move |build| {
            let preferences = build.system_preferences();
            let drawn = show(
                move |read| !read.with(preferences, |prefs| prefs.reduced_motion),
                move |build| {
                    const STEP: Duration = Duration::from_millis(83);
                    let phase = build.signal(0);
                    build.spawn("spinner", move |task| async move {
                        loop {
                            let next = (task.now().as_millis() / STEP.as_millis()) % 12;
                            if task.write(|write| write.set_if_changed(phase, next)).is_none() {
                                break;
                            }
                            task.sleep(STEP).await;
                        }
                    });
                    canvas(move |read, canvas| draw(canvas, read.get(phase) as f32, self.track, self.indicator))
                        .size(rel(1.0))
                        .a11y_hidden()
                },
            );
            let stationary = show(
                move |read| read.with(preferences, |prefs| prefs.reduced_motion),
                move |_| canvas(move |_, canvas| draw(canvas, 0.0, self.track, self.indicator)).size(rel(1.0)).a11y_hidden(),
            );
            self.root.apply(
                el().size(sp(4.0))
                    .shrink(0.0)
                    .role(Role::ProgressIndicator)
                    .label(KitLocale::get(build).loading)
                    .child(drawn)
                    .child(stationary),
            )
        })
    }
}

fn draw(canvas: &mut Canvas, phase: f32, track: ColorValue, indicator: ColorValue) {
    let Size { width, height } = canvas.size();
    let (cx, cy) = (width / 2.0, height / 2.0);
    let radius = (width.min(height) / 2.0 - 1.5).max(1.0);
    let stroke = Stroke::new(2.0).cap(LineCap::Round);
    let at = |degrees: f32| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        point(cx + radius * cos, cy + radius * sin)
    };
    let circle = Path::new().move_to(at(0.0)).arc_to((radius, radius), 0.0, true, true, at(180.0)).arc_to(
        (radius, radius),
        0.0,
        true,
        true,
        at(360.0),
    );
    canvas.stroke(&circle, &stroke, track);
    let from = phase * 30.0 - 90.0;
    let arc = Path::new().move_to(at(from)).arc_to((radius, radius), 0.0, false, true, at(from + 90.0));
    canvas.stroke(&arc, &stroke, indicator);
}
