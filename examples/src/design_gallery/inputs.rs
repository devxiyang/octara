//! Editors and choices in the Design Gallery.

use super::{controls, section, tiles};
use octara::prelude::*;
use octara_kit::{
    Choice, Control, ListboxState, SelectSearch, button, checkbox, form_row, form_section, headless::SelectionModel, radio_group,
    search_field, secure_field, select, slider, switch, text_area, text_field,
};

pub(super) fn view(build: &mut BuildCx<'_>) -> El {
    let name = build.signal("Avery Chen".to_owned());
    let password = build.signal("review-draft".to_owned());
    let query = build.signal(String::new());
    let notes = build.signal("Verify metadata before publishing.".to_owned());
    let amount = build.signal(0.45_f64);
    let checked = build.signal(true);
    let enabled = build.signal(false);
    let watched = build.signal(Some("weekly"));
    let release = build.signal(Some("beta"));
    let target = build.signal(Some("macos"));
    let status = build.signal("".to_owned());
    let frequencies = build.list_from([("daily", Choice::new("Daily")), ("weekly", Choice::new("Weekly"))]);
    let tracks = build.list_from([("beta", Choice::new("Beta")), ("stable", Choice::new("Stable"))]);
    let targets = build.list_from([("macos", Choice::new("macOS")), ("ios", Choice::new("iOS")), ("web", Choice::new("Web"))]);
    let release_state = ListboxState::new(build, tracks, SelectionModel::Single(release.into()));
    let target_state = SelectSearch::new(build, targets, SelectionModel::Single(target.into()));
    let fields = vstack()
        .spacing(8)
        .child(form_row("Display name").test_id("gallery-name").control(text_field(name.into()).fill_width().build()))
        .child(form_row("Passphrase").control(secure_field(password.into()).fill_width().build(build)))
        .child(form_row("Release notes").control(text_area(notes.into()).min_height(56).fill_width().build()))
        .child(
            controls()
                .child(
                    button("Save profile")
                        .primary()
                        .disabled(move |read: &mut ReadCx<'_>| read.with(name, |name| name.trim().is_empty()))
                        .on_tap(move |write| write.set(status, "Profile saved.".into())),
                )
                .child(text(status).semantic_role(SemanticRole::Status).font(Font::Subheadline).foreground(ColorToken::LabelSecondary)),
        );
    let editors = section("Editors")
        .expand()
        .basis(spacing_steps(90.0))
        .child(fields)
        .child(search_field(query.into()).label("Search releases").fill_width());
    let picks = section("Choices")
        .expand()
        .basis(spacing_steps(100.0))
        .child(form_section("Notifications").content(move |_| {
            vstack()
                .spacing(spacing_steps(2.0))
                .child(
                    controls()
                        .child(checkbox(checked.into()).label("Send a summary"))
                        .child(text("Send a summary").font(octara::Font::Subheadline))
                        .child(switch(enabled.into()).label("Mute alerts"))
                        .child(text("Mute alerts").font(octara::Font::Subheadline)),
                )
                .child(radio_group(Control::Controlled(watched.into())).label("Frequency").options(frequencies))
        }))
        .child(
            controls()
                .child(select(release_state).options(tracks).label("Release channel"))
                .child(select(target_state).options(targets).label("Target platform")),
        )
        .child(form_row("Opacity").control(slider(amount).step(0.05).test_id("gallery-slider").build(build)).grow(1.0));
    tiles().child(editors).child(picks)
}
