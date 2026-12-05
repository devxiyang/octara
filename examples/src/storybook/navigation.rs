//! Tab panels, inline disclosure, resizing, and bounded scrolling.

use super::{Controls, section};
use octara::prelude::*;
use octara_kit::{Choice, SplitPaneOptions, SplitPaneState, SplitPaneValue, disclosure, scroll_area, split_pane, tabs};

pub(super) fn view(build: &mut BuildCx<'_>, controls: Controls) -> El {
    vstack()
        .test_id("navigation-page")
        .min_width(0.0)
        .spacing(spacing_steps(4.0))
        .child(
            hstack()
                .wrap(FlexWrap::Wrap)
                .align(Align::Stretch)
                .spacing(spacing_steps(4.0))
                .child(tab_example(build, controls).grow(1.0).basis(spacing_steps(76.0)))
                .child(disclosure_example(build, controls).grow(1.0).basis(spacing_steps(60.0))),
        )
        .child(split_example(build, controls))
        .child(scroll_example(build))
}

fn tab_example(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let active = build.signal(Some("overview"));
    let options =
        build.list_from([("overview", Choice::new("Overview")), ("activity", Choice::new("Activity")), ("access", Choice::new("Access"))]);
    let selection = build.binding(
        move |read| read.get(active),
        move |write, next| {
            write.set(active, next);
            if let Some(tab) = next {
                controls.report(write, &format!("Opened {tab} tab"));
            }
        },
    );

    section("Tabs").child(keyed(
        move |read| read.get(controls.size) as u8,
        move |build, _| {
            tabs(selection, options)
                .id("navigation-tabs")
                .label("Project views")
                .control_size(build.read(|read| read.get(controls.size)))
                .configure(move |element| element.disabled(controls.disabled))
                .style_panel(|style| style.padding(spacing_steps(3.0)).background(ColorToken::Fill))
                .panel(|_, key, _| {
                    let (title, detail) = match *key {
                        "activity" => ("Recent activity", "Morgan updated the release notes."),
                        "access" => ("Project access", "Members can view drafts and leave feedback."),
                        _ => ("Project overview", "Track the current draft and review progress."),
                    };
                    detail_block(title, detail)
                })
        },
    ))
}

fn disclosure_example(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let open = build.signal(false);
    let state = build.binding(
        move |read| read.get(open),
        move |write, next| {
            write.set(open, next);
            controls.report(write, if next { "Keyboard shortcuts revealed" } else { "Keyboard shortcuts hidden" });
        },
    );

    section("Disclosure").child(
        disclosure(state)
            .id("navigation-disclosure")
            .header("Keyboard shortcuts")
            .style_trigger(|style| style.align_self(AlignItems::Start))
            .style_panel(|style| style.padding(spacing_steps(3.0)))
            .content(|_| {
                vstack()
                    .spacing(spacing_steps(1.0))
                    .child(text("← / →   Move between tabs").font(Font::Subheadline))
                    .child(text("Space   Toggle this disclosure").font(Font::Subheadline))
            })
            .build(build)
            .disabled(controls.disabled),
    )
}

fn split_example(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let split_value = build.signal(SplitPaneValue::new(220.0));
    let value = build.binding(
        move |read| read.get(split_value),
        move |write, next: SplitPaneValue| {
            write.set(split_value, next);
            let event = match next.collapsed {
                Some(octara_kit::Pane::Primary) => "Primary pane collapsed",
                Some(octara_kit::Pane::Secondary) => "Secondary pane collapsed",
                None => "Pane layout updated",
            };
            controls.report(write, event);
        },
    );
    let state = SplitPaneState::new(build, value, SplitPaneOptions { min_primary: 88.0, min_secondary: 88.0, ..Default::default() });

    section("Split pane")
        .child(text("Drag the divider or focus it and use the arrow keys.").font(Font::Subheadline).foreground(ColorToken::LabelSecondary))
        .child(
            split_pane(state)
                .id("navigation-split")
                .min_height(spacing_steps(30.0))
                .fill_width()
                .primary(split_panel("Primary", "Project notes"))
                .secondary(split_panel("Secondary", "Draft preview"))
                .build(build)
                .disabled(controls.disabled),
        )
}

fn split_panel(title: &str, detail: &str) -> El {
    detail_block(title, detail).grow(1.0).padding(spacing_steps(3.0)).background(ColorToken::Fill).corner_radius(RadiusToken::Medium)
}

fn detail_block(title: &str, detail: &str) -> El {
    vstack()
        .min_width(0.0)
        .spacing(spacing_steps(1.0))
        .child(text(title).font(Font::Subheadline).font_weight(600))
        .child(text(detail).font(Font::Subheadline).foreground(ColorToken::LabelSecondary))
}

fn scroll_example(build: &mut BuildCx<'_>) -> El {
    let offset = build.signal(Vec2::default());
    let entries = [
        ("Draft", "Created the first release draft."),
        ("Metadata", "Checked the title, summary, and keywords."),
        ("Assets", "Reviewed the icons and screenshots."),
        ("Accessibility", "Verified labels, contrast, and keyboard focus."),
        ("Testing", "Ran the smoke tests on each platform."),
        ("Sign-off", "Collected feedback from the review team."),
        ("Ready", "Prepared the release package."),
    ];

    section("Scroll area")
        .child(
            scroll_area()
                .configure(|element| element.test_id("navigation-scroll-area").label("Release checklist"))
                .observe_scroll(offset)
                .height(spacing_steps(40.0))
                .padding(spacing_steps(3.0))
                .spacing(spacing_steps(3.0))
                .background(ColorToken::Fill)
                .corner_radius(RadiusToken::Medium)
                .child(
                    vstack()
                        .spacing(spacing_steps(3.0))
                        .children(entries.into_iter().map(|(title, detail)| detail_block(title, detail).fixed())),
                ),
        )
        .child(
            text(move |read: &mut ReadCx<'_>| format!("Vertical offset {:.0} px", read.get(offset).y))
                .test_id("navigation-scroll-offset")
                .font(Font::Caption)
                .foreground(ColorToken::LabelSecondary),
        )
}
