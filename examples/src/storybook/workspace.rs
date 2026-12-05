//! Story selection, preview configuration and the retained stage.

use super::{Appearance, Controls, Story, StorybookOptions, TITLE};
use octara::prelude::*;
use octara_kit::{
    AdaptiveCollapse, Choice, ControlSize, SplitPaneOptions, SplitPaneState, SplitPaneValue, button, checkbox, icons, scroll_area,
    search_field, segmented, split_pane,
};

const APPEARANCES: [(&str, &str, Appearance); 4] = [
    ("system", "System", Appearance::System),
    ("light", "Light", Appearance::Light),
    ("dark", "Dark", Appearance::Dark),
    ("high-contrast", "Contrast", Appearance::HighContrast),
];
const DENSITIES: [(&str, &str, Density); 3] = [
    ("compact", "Compact", Density::Compact),
    ("default", "Default", Density::Default),
    ("comfortable", "Comfortable", Density::Comfortable),
];
const SHAPES: [(&str, &str, ControlShape); 3] =
    [("rounded", "Rounded", ControlShape::Rounded), ("pill", "Pill", ControlShape::Pill), ("sharp", "Sharp", ControlShape::Sharp)];
const SURFACES: [(&str, &str); 2] = [("canvas", "Canvas"), ("surface", "Surface")];
const DEVICES: [(&str, &str); 2] = [("pointer", "Pointer"), ("touch", "Touch")];
const ACCENTS: [(&str, &str); 3] = [("default", "Blue"), ("jade", "Jade"), ("violet", "Violet")];
const SIZES: [(&str, &str); 3] = [("small", "Small"), ("regular", "Regular"), ("large", "Large")];

pub(super) fn view(build: &mut BuildCx<'_>, options: StorybookOptions) -> El {
    let story = build.signal(options.story);
    let query = build.signal(String::new());
    let appearance = build.signal(Some(options.appearance.key()));
    let density = build.signal(DENSITIES.into_iter().find(|(_, _, density)| *density == options.density).map(|(key, _, _)| key));
    let shape = build.signal(SHAPES.into_iter().find(|(_, _, shape)| *shape == options.control_shape).map(|(key, _, _)| key));
    let surface = build.signal(Some("canvas"));
    let mode = build.signal(Some("pointer"));
    let accent = build.signal(Some("default"));
    build.bind_window_theme(move |read| {
        let appearance_key = read.get(appearance);
        let appearance = APPEARANCES.into_iter().find(|(key, _, _)| Some(*key) == appearance_key);
        let appearance = appearance.map_or(Appearance::System, |(_, _, appearance)| appearance);
        let density_key = read.get(density);
        let density = DENSITIES.into_iter().find(|(key, _, _)| Some(*key) == density_key);
        let density = density.map_or(Density::Default, |(_, _, density)| density);
        let shape_key = read.get(shape);
        let shape = SHAPES.into_iter().find(|(key, _, _)| Some(*key) == shape_key);
        let shape = shape.map_or(ControlShape::Rounded, |(_, _, shape)| shape);
        let theme = appearance.theme().with_density(density).with_control_shape(shape);
        match read.get(accent) {
            Some("jade") => theme.with_accent(oklch(0.62, 0.15, 157.0)),
            Some("violet") => theme.with_accent(oklch(0.61, 0.17, 301.0)),
            _ => theme,
        }
    });

    let viewport = build.viewport();
    let narrow = build.memo(move |read| read.with(viewport, |viewport| viewport.size.width < 1100.0));
    let compact = build.env().size_class;
    let split = SplitPaneState::new(
        build,
        SplitPaneValue::new(224.0),
        SplitPaneOptions { min_primary: 174.0, max_primary: 330.0, ..Default::default() },
    );
    let show_stories = build.signal(false);
    let controls = Story::ALL.map(|_| Controls::new(build));
    let settings = hstack()
        .spacing(12.0)
        .wrap(FlexWrap::Wrap)
        .align(Align::End)
        .child(group(build, "appearance", "Appearance", appearance.into(), APPEARANCES.map(|(key, label, _)| (key, label))))
        .child(group(build, "density", "Density", density.into(), DENSITIES.map(|(key, label, _)| (key, label))))
        .child(group(build, "surface", "Stage", surface.into(), SURFACES))
        .child(group(build, "device", "Interaction", mode.into(), DEVICES))
        .child(group(build, "accent", "Accent", accent.into(), ACCENTS))
        .child(group(build, "shape", "Shape", shape.into(), SHAPES.map(|(key, label, _)| (key, label))));

    let sidebar = sidebar(query, story, show_stories, split);
    let stage = stage(story, surface, mode, controls);
    let inspector = vstack()
        .test_id("storybook-controls")
        .background(ColorToken::Surface)
        .padding(14.0)
        .style_with(move |read, style| {
            if read.get(narrow) {
                style.fill_width().border_top(hairline()).border_color(ColorToken::Border)
            } else {
                style.width(206.0).fill_height().border_left(hairline()).border_color(ColorToken::Border)
            }
        })
        .child(keyed(move |read| read.get(story), move |build, story| inspector(build, *story, controls[*story as usize])));
    let workspace = hstack()
        .fill()
        .min_height(0.0)
        .min_width(0.0)
        .style_with(move |read, style| style.direction(if read.get(narrow) { FlexDirection::Column } else { FlexDirection::Row }))
        .child(stage)
        .child(inspector);

    vstack()
        .test_id("storybook")
        .fill()
        .background(ColorToken::Canvas)
        .foreground(ColorToken::Label)
        .child(
            vstack()
                .test_id("storybook-toolbar")
                .padding(16.0)
                .spacing(10.0)
                .background(ColorToken::Surface)
                .border_bottom(hairline())
                .border_color(ColorToken::Border)
                .child(
                    hstack()
                        .spacing(8.0)
                        .align(Align::Center)
                        .child(
                            button("Stories")
                                .ghost()
                                .leading(icon(icons::LIST.into()).size(16.0))
                                .test_id("storybook-toggle-stories")
                                .on_tap(move |write| {
                                    if write.get(compact) == SizeClass::Compact {
                                        let show = !write.get(show_stories);
                                        write.set(show_stories, show);
                                        split.show_secondary(write, !show);
                                    } else {
                                        split.toggle(write, octara_kit::Pane::Primary);
                                    }
                                }),
                        )
                        .child(text(TITLE).semantic_role(SemanticRole::Heading).level(1).font(Font::Title2)),
                )
                .child(settings),
        )
        .child(
            split_pane(split)
                .id("storybook-split")
                .adaptive_collapse(AdaptiveCollapse::Secondary)
                .grow(1.0)
                .basis(0.0)
                .primary(sidebar)
                .secondary(workspace),
        )
}

fn group<const N: usize>(
    build: &mut BuildCx<'_>,
    id: &str,
    label: &str,
    value: Binding<Option<&'static str>>,
    options: [(&'static str, &'static str); N],
) -> impl IntoView {
    let width = match id {
        "appearance" => 79.0,
        "density" => 79.0,
        "accent" => 78.0,
        "device" => 62.0,
        "shape" => 68.0,
        _ => 50.0,
    };
    segmented(value, build.list_from(options.map(|(key, label)| (key, Choice::new(label)))))
        .id(format!("storybook-{id}"))
        .label(label)
        .control_size(ControlSize::Small)
        .style_option(move |style| style.min_width(width).foreground(ColorToken::Label))
}

fn sidebar(query: Signal<String>, selected: Signal<Story>, show_stories: Signal<bool>, split: SplitPaneState) -> El {
    vstack()
        .test_id("storybook-sidebar")
        .fill()
        .background(ColorToken::Surface)
        .padding(12.0)
        .spacing(12.0)
        .child(search_field(query.into()).input_id("storybook-search"))
        .child(scroll_area().expand().min_height(0.0).child(vstack().spacing(3.0).children(Story::ALL.map(|story| {
            let id = format!("storybook-nav-{story}");
            button(story.title())
                .ghost()
                .fill_width()
                .test_id(id)
                .selected(move |read: &mut ReadCx<'_>| read.get(selected) == story)
                .on_tap(move |write| {
                    write.set(selected, story);
                    write.set(show_stories, false);
                    split.show_secondary(write, true);
                })
                .build()
                .distribute(Distribute::Start)
                .for_state(State::SELECTED, |style| style.background(ColorToken::FillSelected))
                .visible_when(move |read: &mut ReadCx<'_>| {
                    read.with(query, |query| {
                        let query = query.trim().to_lowercase();
                        story.title().to_lowercase().contains(&query) || story.keywords().contains(&query)
                    })
                })
        }))))
}

fn stage(story: Signal<Story>, surface: Signal<Option<&'static str>>, mode: Signal<Option<&'static str>>, controls: [Controls; 7]) -> El {
    vstack()
        .test_id("storybook-stage")
        .basis(0.0)
        .grow(1.0)
        .min_height(0.0)
        .min_width(0.0)
        .background(
            move |read: &mut ReadCx<'_>| {
                if read.get(surface) == Some("surface") { ColorToken::Surface } else { ColorToken::Canvas }
            },
        )
        .child(scoped(move |build| {
            let mode = build.memo(move |read| if read.get(mode) == Some("touch") { InputMode::Touch } else { InputMode::Pointer });
            build.preview_input_mode(mode);
            vstack().fill().children(Story::ALL.map(|page| {
                let shown = move |read: &mut ReadCx<'_>| read.get(story) == page;
                // Every story stays mounted, including its scroll port and its field bindings.
                vstack().test_id(format!("storybook-page-{page}")).fill().min_height(0.0).visible_when(shown).child(
                    scroll_area()
                        .expand()
                        .min_height(0.0)
                        .padding(18.0)
                        .spacing(14.0)
                        .child(text(page.title()).semantic_role(SemanticRole::Heading).level(2).font(Font::Title2))
                        .child(page.build(build, controls[page as usize])),
                )
            }))
        }))
}

fn inspector(build: &mut BuildCx<'_>, story: Story, controls: Controls) -> El {
    let size = build.binding(
        move |read| {
            Some(match read.get(controls.size) {
                ControlSize::Small => "small",
                ControlSize::Regular => "regular",
                ControlSize::Large => "large",
            })
        },
        move |write, key| {
            write.set(
                controls.size,
                match key {
                    Some("small") => ControlSize::Small,
                    Some("large") => ControlSize::Large,
                    _ => ControlSize::Regular,
                },
            )
        },
    );
    let control_row = |signal: Signal<bool>, label, id| {
        hstack()
            .spacing(8.0)
            .align(Align::Center)
            .child(checkbox(signal.into()).label(label).test_id(id))
            .child(text(label).font(Font::Subheadline))
    };
    let mut panel = vstack().min_width(0.0).spacing(10.0).child(text("Controls").font(Font::Headline));
    if matches!(story, Story::Actions | Story::Compositions) {
        panel = panel
            .child(group(build, "size", "Size", size, SIZES))
            .child(control_row(controls.disabled, "Disabled", "storybook-disable"))
            .child(control_row(controls.loading, "Loading", "storybook-loading"));
    }
    if story == Story::Actions {
        panel = panel.child(control_row(controls.pill, "Pill", "storybook-pill"));
    }
    if story == Story::Inputs {
        panel = panel.child(control_row(controls.disabled, "Disabled", "storybook-disable")).child(control_row(
            controls.invalid,
            "Invalid",
            "storybook-invalid",
        ));
    }
    if story == Story::Foundations {
        panel = panel.child(super::foundations::inspect(build, controls));
    } else {
        panel = panel.child(text("Last event").font(Font::Caption).foreground(ColorToken::LabelSecondary)).child(
            text(move |read: &mut ReadCx<'_>| {
                let value = read.get(controls.event);
                if value.is_empty() { "No interaction yet".into() } else { value }
            })
            .test_id("storybook-event")
            .font(Font::Subheadline),
        );
    }
    panel
}
