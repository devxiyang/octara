//! A bounded progress bar with an indeterminate fallback.

use super::spinner::spinner;
use crate::headless::ProgressState;
use crate::{
    KitLocale,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::sync::Arc;

/// Displays clamped finite progress or a spinner for missing and nonfinite values.
#[must_use]
pub struct Progress<S> {
    root: Root,
    value: S,
    max: f64,
    motion: MotionToken,
    track_style: StylePatch,
    indicator_style: StylePatch,
}

/// Builds progress with a default maximum of one.
pub fn progress<S: Readable<Option<f64>>>(value: S) -> Progress<S> {
    Progress {
        root: Root::default(),
        value,
        max: 1.0,
        motion: MotionToken::Smooth,
        track_style: StylePatch::default(),
        indicator_style: StylePatch::default(),
    }
}

impl<S> Progress<S> {
    /// Sets a positive, finite upper bound.
    pub fn max(mut self, max: f64) -> Self {
        self.max = max;
        self
    }

    /// Overrides the motion used when the progress bar changes.
    pub fn motion(mut self, motion: MotionToken) -> Self {
        self.motion = motion;
        self
    }

    pub fn style_track(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.track_style = style(self.track_style);
        self
    }

    pub fn style_indicator(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.indicator_style = style(self.indicator_style);
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.label(label);
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.test_id(id);
        self
    }
}

impl_styled!([S] Progress<S>);

impl<S: Readable<Option<f64>>> IntoView for Progress<S> {
    fn into_view(self) -> View {
        scoped(move |build| {
            let Self { root, value, max, motion, track_style, indicator_style } = self;
            let state = ProgressState::new(value, max);
            let known = show(
                move |read| state.value(read).is_some(),
                move |_| {
                    el().w_full().h(sp(1.5)).rounded_full().bg(ColorToken::SurfacePressed).a11y_hidden().style_patch(&track_style).child(
                        el().h(rel(1.0))
                            .rounded_full()
                            .bg_accent()
                            .motion(motion)
                            .flip_mode(FlipMode::Scale)
                            .style_patch(&indicator_style)
                            .style_with(move |read, style| style.w(rel((state.value(read).unwrap_or(0.0) / max) as f32))),
                    )
                },
            );
            let pending = show(move |read| state.value(read).is_none(), |_| el().a11y_hidden().child(spinner()));
            root.apply(
                state.progress(
                    col()
                        .w_full()
                        .min_h(sp(4.0))
                        .justify_center()
                        .items_center()
                        .label(KitLocale::get(build).progress)
                        .child(known)
                        .child(pending),
                ),
            )
        })
    }
}
