//! A bounded progress bar with an indeterminate fallback.

use super::spinner::spinner;
use crate::headless::data::progress::ProgressState;
use crate::{
    KitLocale,
    theme::{
        builder::{Root, impl_styled},
        parts::{ThumbChrome, TrackChrome, thumb_chrome, track_chrome},
    },
};
use octara::model::style::Display;
use octara::prelude::*;
use std::sync::Arc;

/// Displays clamped finite progress or a spinner for missing and nonfinite values.
#[must_use]
pub struct Progress<S> {
    root: Root,
    value: S,
    max: f64,
    motion: Animation,
    track_style: StylePatch,
    indicator_style: StylePatch,
}

/// Builds progress with a default maximum of one.
pub fn progress<S: Readable<Option<f64>>>(value: S) -> Progress<S> {
    Progress {
        root: Root::default(),
        value,
        max: 1.0,
        motion: Animation::smooth(),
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
    pub fn animation(mut self, motion: Animation) -> Self {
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
                    let terminal = text(move |read: &mut ReadCx<'_>| {
                        let filled = (state.value(read).unwrap_or_default() / max * 12.0).round() as usize;
                        format!("{}{}", "━".repeat(filled.min(12)), "─".repeat(12_usize.saturating_sub(filled)))
                    })
                    .foreground(ColorToken::Accent)
                    .style(StyleProp::Display(Display::None))
                    .when(StyleCondition::Terminal, |p| p.style(StyleProp::Display(Display::Flex)))
                    .decorative();
                    let track = track_chrome(hstack(), TrackChrome::Range)
                        .fill_width()
                        .height(spacing_steps(1.5))
                        .decorative()
                        .style_patch(&track_style)
                        .when(StyleCondition::Terminal, |p| p.style(StyleProp::Display(Display::None)))
                        .child(
                            thumb_chrome(hstack(), ThumbChrome::Fill)
                                .height(fraction(1.0))
                                .layout_animation(motion)
                                .style_patch(&indicator_style)
                                .style_with(move |read, style| style.width(fraction((state.value(read).unwrap_or(0.0) / max) as f32))),
                        );
                    hstack().fill_width().distribute(Distribute::Center).child(terminal).child(track)
                },
            );
            let pending = show(move |read| state.value(read).is_none(), |_| hstack().decorative().child(spinner()));
            root.apply(
                state.progress(
                    vstack()
                        .fill_width()
                        .min_height(spacing_steps(4.0))
                        .when(StyleCondition::Terminal, |p| p.min_height(1))
                        .when(StyleCondition::TerminalLogicalPixels, |p| p.min_height(16))
                        .distribute(octara::Distribute::Center)
                        .align(octara::Align::Center)
                        .label(KitLocale::get(build).progress)
                        .child(known)
                        .child(pending),
                ),
            )
        })
    }
}
