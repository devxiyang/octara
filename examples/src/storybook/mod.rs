//! Interactive reference for the standard Octara Kit controls.

mod actions;
mod compositions;
mod feedback;
mod foundations;
mod inputs;
mod navigation;
mod overlays;
mod workspace;

use octara::prelude::*;
use octara_kit::ControlSize;
use std::fmt;

pub const TITLE: &str = "Octara Kit Storybook";
pub const SIZE: (f32, f32) = (1440.0, 1000.0);

pub fn window_options() -> WindowOptions {
    let mut options = WindowOptions::default();
    options.presentation.title = TITLE.into();
    options.viewport.size = Size::new(SIZE.0, SIZE.1);
    options
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
    HighContrast,
}

impl Appearance {
    pub fn theme(self) -> Theme {
        match self {
            Self::System => Theme::default(),
            Self::Light => Theme::system(ColorScheme::Light),
            Self::Dark => Theme::system(ColorScheme::Dark),
            Self::HighContrast => Theme::high_contrast(),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
            Self::HighContrast => "high-contrast",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Story {
    #[default]
    Foundations,
    Actions,
    Inputs,
    Navigation,
    Feedback,
    Overlays,
    Compositions,
}

impl Story {
    pub const ALL: [Self; 7] =
        [Self::Foundations, Self::Actions, Self::Inputs, Self::Navigation, Self::Feedback, Self::Overlays, Self::Compositions];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Foundations => "foundations",
            Self::Actions => "actions",
            Self::Inputs => "inputs",
            Self::Navigation => "navigation",
            Self::Feedback => "feedback",
            Self::Overlays => "overlays",
            Self::Compositions => "compositions",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Foundations => "Foundations",
            Self::Actions => "Actions",
            Self::Inputs => "Inputs",
            Self::Navigation => "Navigation",
            Self::Feedback => "Data & Feedback",
            Self::Overlays => "Overlays",
            Self::Compositions => "Compositions",
        }
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::Foundations => "colors surfaces typography radius concentric elevation glass",
            Self::Actions => "button icon toggle segmented",
            Self::Inputs => "text area search secure checkbox switch radio slider select form",
            Self::Navigation => "tabs disclosure split pane scroll",
            Self::Feedback => "list tree progress spinner toast markdown",
            Self::Overlays => "dialog alert popover context menu tooltip",
            Self::Compositions => "sidebar toolbar composer settings",
        }
    }

    fn build(self, build: &mut BuildCx<'_>, controls: Controls) -> El {
        match self {
            Self::Foundations => foundations::view(controls),
            Self::Actions => actions::view(build, controls),
            Self::Inputs => inputs::view(build, controls),
            Self::Navigation => navigation::view(build, controls),
            Self::Feedback => feedback::view(build, controls),
            Self::Overlays => overlays::view(build, controls),
            Self::Compositions => compositions::view(build, controls),
        }
    }
}

impl fmt::Display for Story {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.key())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StorybookOptions {
    pub appearance: Appearance,
    pub density: Density,
    pub story: Story,
    pub control_shape: ControlShape,
}

pub fn capture_cases() -> impl Iterator<Item = (String, StorybookOptions)> {
    [Appearance::Light, Appearance::Dark]
        .into_iter()
        .flat_map(|appearance| {
            [Story::Foundations, Story::Actions, Story::Inputs, Story::Compositions].into_iter().map(move |story| {
                (format!("storybook-{}-{story}", appearance.key()), StorybookOptions { appearance, story, ..Default::default() })
            })
        })
        .chain(std::iter::once((
            "storybook-light-actions-pill".into(),
            StorybookOptions {
                appearance: Appearance::Light,
                story: Story::Actions,
                control_shape: ControlShape::Pill,
                ..Default::default()
            },
        )))
}

pub fn view(build: &mut BuildCx<'_>) -> El {
    view_with(build, StorybookOptions::default())
}

pub fn view_with(build: &mut BuildCx<'_>, options: StorybookOptions) -> El {
    workspace::view(build, options)
}

#[derive(Clone, Copy)]
struct Controls {
    size: Signal<ControlSize>,
    disabled: Signal<bool>,
    loading: Signal<bool>,
    invalid: Signal<bool>,
    pill: Signal<bool>,
    event: Signal<String>,
    swatch: Signal<ColorToken>,
}

impl Controls {
    fn new(build: &mut BuildCx<'_>) -> Self {
        Self {
            size: build.signal(ControlSize::Regular),
            disabled: build.signal(false),
            loading: build.signal(false),
            invalid: build.signal(false),
            pill: build.signal(false),
            event: build.signal(String::new()),
            swatch: build.signal(ColorToken::Canvas),
        }
    }

    fn report(self, write: &mut WriteCx<'_>, event: &str) {
        write.set(self.event, event.to_owned());
    }
}

fn section(title: &str) -> El {
    vstack()
        .min_width(0.0)
        .spacing(12.0)
        .padding(16.0)
        .corner_radius(RadiusToken::Window)
        .border(hairline())
        .border_color(ColorToken::Border)
        .background(ColorToken::Elevated)
        .child(text(title).semantic_role(SemanticRole::Heading).level(3).font(Font::Headline))
}
