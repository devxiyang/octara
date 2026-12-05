//! Standalone editors, a composer, selection controls, and form validation.

use super::{Controls, section};
use octara::prelude::*;
use octara_kit::{
    Choice, FormRowInfo, ListboxState, SelectSearch, button, checkbox, form_row, form_section, headless::SelectionModel, radio_group,
    search_field, secure_field, select, slider, switch, text_area, text_field, theme::parts::input_group_outline,
};

pub(super) fn view(build: &mut BuildCx<'_>, controls: Controls) -> El {
    vstack()
        .test_id("inputs-page")
        .min_width(0.0)
        .spacing(spacing_steps(4.0))
        .child(
            card_row()
                .child(editors(build, controls).grow(1.0).basis(spacing_steps(68.0)))
                .child(grouped_fields(build, controls).grow(1.0).basis(spacing_steps(60.0))),
        )
        .child(composer(build, controls))
        .child(
            card_row()
                .child(toggles(build, controls).grow(1.0).basis(spacing_steps(68.0)))
                .child(pickers(build, controls).grow(1.0).basis(spacing_steps(60.0))),
        )
        .child(validation(build, controls))
}

fn card_row() -> El {
    hstack().wrap(FlexWrap::Wrap).align(Align::Stretch).spacing(spacing_steps(4.0))
}

fn labeled(label: &str, control: impl IntoView) -> El {
    vstack().min_width(0.0).spacing(spacing_steps(1.5)).child(text(label).font(Font::Subheadline).font_weight(500)).child(control)
}

fn editors(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let title = build.signal("Field notes".to_owned());
    let notes = build.signal("Review the draft before sharing it with the team.".to_owned());

    section("Text editors")
        .child(labeled(
            "Title",
            text_field(title.into())
                .test_id("inputs-text-field")
                .label("Title")
                .placeholder("Untitled note")
                .fill_width()
                .disabled(controls.disabled)
                .submit_on_enter()
                .on_submit(move |write| controls.report(write, "Title submitted")),
        ))
        .child(labeled(
            "Notes",
            text_area(notes.into())
                .test_id("inputs-text-area")
                .label("Notes")
                .placeholder("Add a note…")
                .rows(2, 4)
                .fill_width()
                .disabled(controls.disabled)
                .on_input(move |write, _| controls.report(write, "Notes edited")),
        ))
}

fn grouped_fields(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let query = build.signal(String::new());
    let password = build.signal("sample-passphrase".to_owned());
    let query_field = build.binding(
        move |read| read.get(query),
        move |write, next: String| {
            let event = if next.is_empty() { "Search cleared" } else { "Search query edited" };
            write.set(query, next);
            controls.report(write, event);
        },
    );

    section("Search and secure fields")
        .child(labeled(
            "Search notes",
            search_field(query_field)
                .test_id("inputs-search-field")
                .input_id("inputs-search")
                .label("Search notes")
                .placeholder("Search by title")
                .fill_width()
                .disabled(controls.disabled)
                .on_submit(move |write| controls.report(write, "Search submitted")),
        ))
        .child(labeled(
            "Passphrase",
            secure_field(password.into())
                .test_id("inputs-secure-field")
                .input_id("inputs-secure")
                .label("Passphrase")
                .placeholder("Enter a passphrase")
                .fill_width()
                .disabled(controls.disabled)
                .on_input(move |write, _| controls.report(write, "Passphrase edited")),
        ))
}

fn composer(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let draft = build.signal("The field notes are ready for review.".to_owned());
    let can_send = build.memo(move |read| {
        !read.get(controls.disabled) && !read.get(controls.loading) && read.with(draft, |draft| !draft.trim().is_empty())
    });
    let send = move |write: &mut WriteCx<'_>| {
        if write.get(can_send) {
            write.set(draft, String::new());
            controls.report(write, "Message sent");
        }
    };
    let action = keyed(
        move |read| read.get(controls.size) as u8,
        move |build, _| {
            button("Send")
                .test_id("inputs-send")
                .primary()
                .control_size(build.read(|read| read.get(controls.size)))
                .disabled(move |read: &mut ReadCx<'_>| !read.get(can_send))
                .loading(controls.loading)
                .on_tap(send)
        },
    );

    section("Compound editor").child(
        input_group_outline(vstack())
            .test_id("inputs-composer")
            .min_width(0.0)
            .padding(spacing_steps(3.0))
            .spacing(spacing_steps(2.0))
            .background(ColorToken::Elevated)
            .shadow(Elevation::Subtle)
            .corner_radius(RadiusToken::Window)
            .border(hairline())
            .border_color(ColorToken::Border)
            .child(
                text_area(draft.into())
                    .plain()
                    .test_id("inputs-plain-editor")
                    .label("Message")
                    .placeholder("Write a message…")
                    .rows(2, 5)
                    .fill_width()
                    .disabled(controls.disabled)
                    .submit_on_enter()
                    .on_submit(send),
            )
            .child(
                hstack()
                    .wrap(FlexWrap::Wrap)
                    .align(Align::Center)
                    .distribute(Distribute::Between)
                    .spacing(spacing_steps(2.0))
                    .child(text("Enter to send").font(Font::Caption).foreground(ColorToken::LabelSecondary))
                    .child(action),
            ),
    )
}

fn toggles(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let summary = build.signal(true);
    let live = build.signal(false);
    let frequency = build.signal(Some("weekly"));
    let frequencies = build.list_from([("daily", Choice::new("Daily")), ("weekly", Choice::new("Weekly"))]);
    let selected_frequency = build.binding(
        move |read| read.get(frequency),
        move |write, next| {
            write.set(frequency, next);
            if let Some(frequency) = next {
                controls.report(write, &format!("Summary frequency set to {frequency}"));
            }
        },
    );

    section("Toggles and radio choices")
        .child(
            hstack()
                .align(Align::Center)
                .spacing(spacing_steps(2.0))
                .child(
                    checkbox(summary.into()).test_id("inputs-checkbox").label("Include a summary").disabled(controls.disabled).on_toggle(
                        move |write| {
                            let event = if write.get(summary) { "Summary enabled" } else { "Summary disabled" };
                            controls.report(write, event);
                        },
                    ),
                )
                .child(text("Include a summary").font(Font::Subheadline)),
        )
        .child(
            hstack()
                .align(Align::Center)
                .spacing(spacing_steps(2.0))
                .child(switch(live.into()).test_id("inputs-switch").label("Live updates").disabled(controls.disabled).on_toggle(
                    move |write| {
                        let event = if write.get(live) { "Live updates enabled" } else { "Live updates disabled" };
                        controls.report(write, event);
                    },
                ))
                .child(text("Live updates").font(Font::Subheadline)),
        )
        .child(
            radio_group(selected_frequency)
                .test_id("inputs-radio-group")
                .label("Summary frequency")
                .options(frequencies)
                .build(build)
                .disabled(controls.disabled),
        )
}

fn pickers(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let volume = build.signal(60.0_f64);
    let volume_control = build.binding(
        move |read| read.get(volume),
        move |write, next| {
            write.set(volume, next);
            controls.report(write, &format!("Volume set to {next:.0}%"));
        },
    );
    let channel = build.signal(Some("beta"));
    let platform = build.signal(Some("macos"));
    let channels = build.list_from([("beta", Choice::new("Beta")), ("stable", Choice::new("Stable"))]);
    let platforms = build.list_from([
        ("macos", Choice::new("macOS")),
        ("ios", Choice::new("iOS")),
        ("windows", Choice::new("Windows")),
        ("linux", Choice::new("Linux")),
        ("web", Choice::new("Web")),
    ]);
    let channel_selection = build.binding(
        move |read| read.get(channel),
        move |write, next| {
            write.set(channel, next);
            controls.report(write, "Release channel changed");
        },
    );
    let platform_selection = build.binding(
        move |read| read.get(platform),
        move |write, next| {
            write.set(platform, next);
            controls.report(write, "Target platform changed");
        },
    );
    let channel_picker = ListboxState::new(build, channels, SelectionModel::Single(channel_selection));
    let platform_picker = SelectSearch::new(build, platforms, SelectionModel::Single(platform_selection));

    section("Slider and selects")
        .child(
            vstack()
                .spacing(spacing_steps(1.5))
                .child(
                    hstack().distribute(Distribute::Between).child(text("Volume").font(Font::Subheadline).font_weight(500)).child(
                        text(move |read: &mut ReadCx<'_>| format!("{:.0}%", read.get(volume)))
                            .test_id("inputs-slider-value")
                            .font(Font::Subheadline)
                            .foreground(ColorToken::LabelSecondary),
                    ),
                )
                .child(
                    slider(volume_control)
                        .test_id("inputs-slider")
                        .label("Volume")
                        .range(0.0, 100.0)
                        .step(5.0)
                        .disabled(controls.disabled)
                        .fill_width(),
                ),
        )
        .child(labeled(
            "Release channel",
            select(channel_picker)
                .test_id("inputs-select")
                .label("Release channel")
                .options(channels)
                .fill_width()
                .build(build)
                .disabled(controls.disabled),
        ))
        .child(labeled(
            "Target platform",
            select(platform_picker)
                .test_id("inputs-searchable-select")
                .label("Target platform")
                .options(platforms)
                .placeholder("Search platforms")
                .fill_width()
                .build(build)
                .disabled(controls.disabled),
        ))
}

fn validation(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let slug = build.signal("field-notes".to_owned());
    let info = build.memo(move |read| {
        let invalid_slug = read.with(slug, |slug| {
            slug.is_empty() || !slug.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        });
        FormRowInfo {
            description: "Used in the note’s share link.".to_owned(),
            error: (read.get(controls.invalid) || invalid_slug).then(|| "Enter a slug with lowercase letters, numbers, or hyphens.".into()),
            required: true,
        }
    });

    form_section("Form validation")
        .test_id("inputs-form")
        .disabled(controls.disabled)
        .background(ColorToken::Elevated)
        .content(move |_| {
            form_row("Slug").test_id("inputs-form-slug").info(info).control(
                text_field(slug.into())
                    .placeholder("field-notes")
                    .fill_width()
                    .on_input(move |write, _| controls.report(write, "Slug edited"))
                    .build()
                    .style_with(move |read, style| {
                        if read.with(info, |info| info.error.is_some()) {
                            style.border(hairline()).border_color(ColorToken::Danger)
                        } else {
                            style
                        }
                    }),
            )
        })
        .build(build)
}
