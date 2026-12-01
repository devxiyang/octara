//! Editors, pickers, and validation in the Design Gallery.

use super::{controls, section, tiles};
use octara::prelude::*;
use octara_kit::{
    ClockTime, ComboboxState, Date, FormDefinition, FormField, FormState, ListboxState, Rgba8, button, checkbox, choice_row, color_picker,
    combobox, date_picker, field, fieldset, file_dropzone, form, form_field, form_submit,
    headless::{Choice, Control, SelectionModel},
    number_field, password_field, radio_group, search_field, select, slider, switch, text_area, text_field, time_picker,
};

pub(super) fn view(build: &mut BuildCx<'_>) -> El {
    let name = build.signal("Avery Chen".to_owned());
    let password = build.signal("review-draft".to_owned());
    let query = build.signal(String::new());
    let notes = build.signal("Verify metadata before publishing.".to_owned());
    let draft = build.signal("5".to_owned());
    let amount = build.signal(0.45_f64);
    let checked = build.signal(true);
    let enabled = build.signal(false);
    let date = build.signal(Date::new(2026, 12, 2).unwrap());
    let time = build.signal(ClockTime::new(9, 30).unwrap());
    let color = build.signal(Rgba8::new(60, 112, 240, 255));
    let watched = build.signal(Some("weekly"));
    let release = build.signal(Some("beta"));
    let target = build.signal(Some("macos"));
    let status = build.signal("".to_owned());
    let frequencies = build.list_from([("daily", Choice::new("Daily")), ("weekly", Choice::new("Weekly"))]);
    let tracks = build.list_from([("beta", Choice::new("Beta")), ("stable", Choice::new("Stable"))]);
    let targets = build.list_from([("macos", Choice::new("macOS")), ("ios", Choice::new("iOS")), ("web", Choice::new("Web"))]);
    let release_state = ListboxState::new(build, tracks, SelectionModel::Single(release.into()));
    let target_state = ComboboxState::new(build, targets, SelectionModel::Single(target.into()));
    let profile = FormState::new(
        build,
        FormDefinition::new().field(
            FormField::new("gallery-name", "Display name", name.into())
                .validate(|name: &String| if name.trim().is_empty() { Err("Enter a display name.".to_owned()) } else { Ok(()) }),
        ),
    );
    let fields = form(profile).content(
        col()
            .gap_2()
            .child(form_field(profile).test_id("gallery-name").label("Display name").control(text_field(name.into()).w_full().build()))
            .child(field("Passphrase").control(password_field(password.into()).w_full().build(build)))
            .child(field("Release notes").control(text_area(notes.into()).min_h(sp(14.0)).w_full().build()))
            .child(
                controls()
                    .child(
                        form_submit(profile)
                            .content(button("Save profile").primary().build())
                            .on_valid(move |write| write.set(status, "Profile saved.".into())),
                    )
                    .child(text(status).role(Role::Status).text_sm().text_muted()),
            ),
    );
    let editors =
        section("Editors").flex_1().basis(sp(90.0)).child(fields).child(search_field(query.into()).label("Search releases").w_full());
    let picks = section("Choices and pickers")
        .flex_1()
        .basis(sp(100.0))
        .child(fieldset("Notifications").content(move |_| {
            col()
                .gap_2()
                .child(
                    controls()
                        .child(checkbox(checked.into()).label("Send a summary"))
                        .child(text("Send a summary").text_sm())
                        .child(switch(enabled.into()).label("Mute alerts"))
                        .child(text("Mute alerts").text_sm()),
                )
                .child(radio_group(Control::Controlled(watched.into())).label("Frequency").options(frequencies))
        }))
        .child(
            controls()
                .child(select(release_state).options(tracks).label("Release channel").render(choice_row))
                .child(combobox(target_state).options(targets).label("Target platform").render(choice_row)),
        )
        .child(
            controls()
                .child(date_picker(date).label("Deployment date"))
                .child(time_picker(time).label("Deployment time"))
                .child(color_picker(color).label("Accent swatch")),
        )
        .child(
            controls().child(field("Retry count").control(number_field(draft).range(1.0, 20.0).w_full().build(build)).w(sp(24.0))).child(
                field("Opacity").control(slider(amount).step(0.05).test_id("gallery-slider").build(build)).grow(1.0).basis(sp(54.0)),
            ),
        )
        .child(
            file_dropzone("Drop release notes here")
                .on_files(move |write, files| write.set(status, format!("Received {} file(s).", files.len())))
                .on_choose(move |write| write.set(status, "Ready to receive a dropped file.".into())),
        );
    tiles().child(editors).child(picks)
}
