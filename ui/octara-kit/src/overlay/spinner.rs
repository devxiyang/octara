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
    Spinner { root: Root::default(), track: ColorToken::Border.into(), indicator: ColorToken::LabelSecondary.into() }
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
            let theme = build.env().theme;
            if let Some(cell) = build.read(|read| read.with(theme, Theme::terminal_cell_size)) {
                let phase = build.signal(0_usize);
                let active = build.env().appears_active;
                let mut running = None;
                build.watch(
                    move |read| read.get(active),
                    move |write, &active, _| {
                        if let Some(task) = running.take() {
                            write.cancel_task(task);
                        }
                        if active {
                            running = Some(write.spawn("terminal spinner", move |task| async move {
                                let mut interval = task.interval(Duration::from_millis(100));
                                let mut step = 0;
                                loop {
                                    interval.tick().await;
                                    step = (step + 1) % 10;
                                    task.write(|write| write.set(phase, step));
                                }
                            }));
                        }
                    },
                );
                const BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                return self.root.apply(
                    hstack()
                        .width(cell.width)
                        .height(cell.height)
                        .shrink(0.0)
                        .semantic_role(SemanticRole::Progress)
                        .label(KitLocale::get(build).loading)
                        .child(text(move |read: &mut ReadCx<'_>| BRAILLE[read.get(phase)]).foreground(self.indicator)),
                );
            }
            self.root.apply(hstack().size(16).shrink(0.0).semantic_role(SemanticRole::Progress).label(KitLocale::get(build).loading).child(
                canvas(move |_, canvas| draw(canvas, self.track, self.indicator)).fill().spin(Duration::from_millis(850)).decorative(),
            ))
        })
    }
}

fn draw(canvas: &mut Canvas, track: ColorValue, indicator: ColorValue) {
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
    let from = -90.0;
    let arc = Path::new().move_to(at(from)).arc_to((radius, radius), 0.0, false, true, at(from + 90.0));
    canvas.stroke(&arc, &stroke, indicator);
}
