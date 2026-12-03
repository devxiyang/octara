//! A themed tab list and retained panels over the same keyed choices.

use super::indicator::Indicator;
use crate::headless::{
    Choice, TabsState,
    nav::tabs::{Activation, Orientation},
};
use crate::{
    action::button::{ButtonVariant, Size},
    row_value,
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;
use std::{fmt::Display as KeyDisplay, hash::Hash};

type Panel<K> = Box<dyn FnMut(&mut BuildCx<'_>, &K, RowSignal<Choice>) -> El>;

/// A keyed tab bar with a panel for each choice. Inactive panels keep their state.
#[must_use]
pub struct Tabs<K: 'static> {
    root: Root,
    value: Binding<Option<K>>,
    choices: ReadList<K, Choice>,
    id: Option<String>,
    label: Option<String>,
    activation: Activation,
    orientation: Orientation,
    size: Size,
    motion: MotionToken,
    panel: Option<Panel<K>>,
    list_style: StylePatch,
    tab_style: StylePatch,
    panel_style: StylePatch,
    indicator_style: StylePatch,
}

/// Builds tabs backed by a selection binding and retained choices.
pub fn tabs<K: Clone + Eq + Hash + KeyDisplay + 'static>(value: Binding<Option<K>>, choices: impl IntoReadList<K, Choice>) -> Tabs<K> {
    Tabs {
        root: Root::default(),
        value,
        choices: choices.into_read_list(),
        id: None,
        label: None,
        activation: Activation::default(),
        orientation: Orientation::default(),
        size: Size::default(),
        motion: MotionToken::Tactile,
        panel: None,
        list_style: StylePatch::default(),
        tab_style: StylePatch::default(),
        panel_style: StylePatch::default(),
        indicator_style: StylePatch::default(),
    }
}

impl<K: 'static> Tabs<K> {
    /// Sets a test ID for the tab list and a prefix for each tab, panel, and indicator.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the accessible name of the tab list.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Chooses whether navigation activates tabs automatically or waits for a press.
    pub fn activation(mut self, activation: Activation) -> Self {
        self.activation = activation;
        self
    }

    pub fn orientation(mut self, orientation: Orientation) -> Self {
        self.orientation = orientation;
        self
    }

    pub fn control_size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    pub fn sm(self) -> Self {
        self.control_size(Size::Sm)
    }

    pub fn md(self) -> Self {
        self.control_size(Size::Md)
    }

    pub fn lg(self) -> Self {
        self.control_size(Size::Lg)
    }

    /// Sets the motion token used by the selection indicator.
    pub fn motion(mut self, motion: MotionToken) -> Self {
        self.motion = motion;
        self
    }

    /// Provides the retained panel for each choice.
    pub fn panel(mut self, panel: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<Choice>) -> El + 'static) -> Self {
        self.panel = Some(Box::new(panel));
        self
    }

    pub fn style_list(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.list_style = style(self.list_style);
        self
    }

    pub fn style_tab(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.tab_style = style(self.tab_style);
        self
    }

    pub fn style_panel(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.panel_style = style(self.panel_style);
        self
    }

    pub fn style_indicator(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.indicator_style = style(self.indicator_style);
        self
    }

    pub fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }
}

impl_styled!([K: 'static] Tabs<K>);

impl<K: Clone + Eq + Hash + KeyDisplay + 'static> IntoView for Tabs<K> {
    fn into_view(self) -> View {
        scoped(move |build| self.render(build))
    }
}

impl<K: Clone + Eq + Hash + KeyDisplay + 'static> Tabs<K> {
    fn render(self, build: &mut BuildCx<'_>) -> El {
        let Self {
            root,
            value,
            choices,
            id,
            label,
            activation,
            orientation,
            size,
            motion,
            panel,
            list_style,
            tab_style,
            panel_style,
            indicator_style,
        } = self;
        let state = TabsState::new(build, value, activation, orientation);
        let indicator = Indicator::new(build);
        let bar = tab_bar(orientation, &list_style, label, id.as_deref());
        let highlight = tab_highlight(motion, &indicator_style);
        let tab_id = id.clone();
        let list =
            state.list(indicator.layer(bar, highlight, id.as_deref(), value, choices)).child(each(choices, move |build, key, choice| {
                let tab = build_tab(choice, size, &tab_style, tab_id.as_ref().map(|id| format!("{id}-tab-{key}")));
                state.tab(indicator.observe_choice(build, tab, value, key.clone()), key.clone())
            }));
        let mut panel = panel.unwrap_or_else(|| Box::new(|_, _, _| el()));
        let panels = state.panels(col().grow(1.0).min_h(0)).child(each(choices, move |build, key, choice| {
            let element = panel(build, key, choice).rounded_md().min_w(0).style_patch(&panel_style);
            let element = if let Some(id) = &id { element.test_id(format!("{id}-panel-{key}")) } else { element };
            state.panel(element, key.clone())
        }));
        root.apply(build_inner(orientation, list, panels))
    }
}

fn build_inner(orientation: Orientation, list: El, panels: El) -> El {
    let container = match orientation {
        Orientation::Horizontal => col(),
        Orientation::Vertical => row(),
    };
    container.gap_2().child(list).child(panels)
}

fn tab_bar(orientation: Orientation, style: &StylePatch, label: Option<String>, id: Option<&str>) -> El {
    let bar = match orientation {
        Orientation::Horizontal => row().flex_wrap().orientation(octara::Orientation::Horizontal),
        Orientation::Vertical => col().orientation(octara::Orientation::Vertical),
    };
    let bar = bar.gap_1().style_patch(style);
    let bar = if let Some(label) = label { bar.label(label) } else { bar };
    if let Some(id) = id { bar.test_id(id.to_owned()) } else { bar }
}

fn tab_highlight(motion: MotionToken, style: &StylePatch) -> El {
    el().bg_surface().rounded_md().border(1).border_color(ColorToken::Accent).motion(motion).flip_mode(FlipMode::Scale).style_patch(style)
}

fn build_tab(choice: RowSignal<Choice>, size: Size, style: &StylePatch, id: Option<String>) -> El {
    let tab = text(bind(move |read| row_value(choice, read, |item| item.label.clone())))
        .select_none()
        .text_align(TextAlign::Center)
        .disabled(bind(move |read| row_value(choice, read, |item| item.disabled)));
    let tab = if let Some(id) = id { tab.test_id(id) } else { tab };
    button_part(tab, size, ButtonVariant::Ghost).z(1).when(State::SELECTED, |style| style.bg(Color::TRANSPARENT)).style_patch(style)
}
