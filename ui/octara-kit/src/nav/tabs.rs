//! A themed tab list and retained panels over the same keyed choices.

use super::selection::selection_indicator;
use crate::headless::{
    core::collection::Choice,
    nav::tabs::TabsState,
    nav::tabs::{Activation, Orientation},
};
use crate::{
    action::button::{ButtonVariant, ControlSize},
    row_value,
    theme::{
        builder::{Root, impl_styled},
        parts::{ThumbChrome, button_part, thumb_chrome},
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
    size: ControlSize,
    motion: Animation,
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
        size: ControlSize::default(),
        motion: Animation::snappy_with(0.24, 0.0),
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

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// Sets the motion token used by the selection indicator.
    pub fn animation(mut self, motion: Animation) -> Self {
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
        let scope = build.scope();
        let bar = tab_bar(orientation, &list_style, label, id.as_deref());
        let tab_id = id.clone();
        let list = state.list(bar).child(each(choices, move |_, key, choice| {
            let tab = build_tab(choice, size, &tab_style, tab_id.as_ref().map(|id| format!("{id}-tab-{key}")));
            let style = indicator_style.clone();
            let tab = selection_indicator(tab, value, key.clone(), scope, tab_id.clone(), move || tab_highlight(motion, &style));
            state.tab(tab, key.clone())
        }));
        let mut panel = panel.unwrap_or_else(|| Box::new(|_, _, _| hstack()));
        let panels = state.panels(vstack().grow(1.0).min_height(0)).child(each(choices, move |build, key, choice| {
            let element = panel(build, key, choice).corner_radius(RadiusToken::Medium).min_width(0).style_patch(&panel_style);
            let element = if let Some(id) = &id { element.test_id(format!("{id}-panel-{key}")) } else { element };
            state.panel(element, key.clone())
        }));
        root.apply(build_inner(orientation, list, panels))
    }
}

fn build_inner(orientation: Orientation, list: El, panels: El) -> El {
    let container = match orientation {
        Orientation::Horizontal => vstack(),
        Orientation::Vertical => hstack(),
    };
    container.spacing(spacing_steps(2.0)).child(list).child(panels)
}

fn tab_bar(orientation: Orientation, style: &StylePatch, label: Option<String>, id: Option<&str>) -> El {
    let bar = match orientation {
        Orientation::Horizontal => hstack().wrap(FlexWrap::Wrap).orientation(octara::Orientation::Horizontal),
        Orientation::Vertical => vstack().orientation(octara::Orientation::Vertical),
    };
    let bar = bar.spacing(spacing_steps(1.0)).style_patch(style);
    let bar = if let Some(label) = label { bar.label(label) } else { bar };
    if let Some(id) = id { bar.test_id(id.to_owned()) } else { bar }
}

fn tab_highlight(motion: Animation, style: &StylePatch) -> El {
    thumb_chrome(hstack(), ThumbChrome::Tab).layout_animation(motion).style_patch(style)
}

fn build_tab(choice: RowSignal<Choice>, size: ControlSize, style: &StylePatch, id: Option<String>) -> El {
    let tab = text(bind(move |read| row_value(choice, read, |item| item.label.clone()))).select_none().text_align(TextAlign::Center);
    let tab = button_part(hstack().child(tab), size, ButtonVariant::Ghost)
        .disabled(bind(move |read| row_value(choice, read, |item| item.disabled)))
        .z_index(1)
        .foreground(ColorToken::LabelSecondary)
        .animation(Animation::fade(0.08))
        .hover(|style| style.background(Color::TRANSPARENT).foreground(ColorToken::Label))
        .pressed(|style| style.background(Color::TRANSPARENT).foreground(ColorToken::LabelTertiary))
        .for_state(State::SELECTED, |style| style.background(Color::TRANSPARENT).foreground(ColorToken::Label))
        .style_patch(style);
    if let Some(id) = id { tab.test_id(id) } else { tab }
}
