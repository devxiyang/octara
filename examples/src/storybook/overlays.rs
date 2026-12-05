//! Modal and anchored overlays with their standard Kit behavior.

use super::Controls;
use octara::prelude::*;
use octara_kit::{
    ContextMenuState, DialogState, MenuState, PopoverState, PopupOptions, alert_dialog, button, context_menu, dialog, icon_button, icons,
    popover, tooltip,
};

pub(super) fn view(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let dialog_open = build.signal(false);
    let alert_open = build.signal(false);
    let popover_open = build.signal(false);
    let reviewed = build.signal(false);
    let actions = MenuState::new(build, false, move |read| {
        let reviewed = read.get(reviewed);
        Menu {
            name: "Review note actions".to_owned(),
            items: vec![
                MenuItem::Action {
                    id: "storybook.review".to_owned(),
                    label: "Mark as reviewed".to_owned(),
                    enabled: !reviewed,
                    checked: Some(reviewed),
                    shortcut: None,
                },
                MenuItem::Action {
                    id: "storybook.reopen".to_owned(),
                    label: "Reopen review".to_owned(),
                    enabled: reviewed,
                    checked: None,
                    shortcut: None,
                },
            ],
        }
    });
    let context_state = ContextMenuState::new(build, actions);

    vstack()
        .test_id("storybook-overlays")
        .relative()
        .fill_width()
        .spacing(spacing_steps(4.0))
        .on_command("storybook.review", move |write| {
            write.set(reviewed, true);
            controls.report(write, "Note marked as reviewed");
        })
        .on_command("storybook.reopen", move |write| {
            write.set(reviewed, false);
            controls.report(write, "Review reopened");
        })
        .child(panel("Modal overlays").child(modal_actions(controls, dialog_open, alert_open)))
        .child(panel("Glass popover").child(glass_stage(controls, popover_open)))
        .child(
            hstack()
                .wrap(FlexWrap::Wrap)
                .align(Align::Stretch)
                .spacing(spacing_steps(4.0))
                .child(context_example(controls, context_state, reviewed).grow(1.0).basis(280.0).min_width(0))
                .child(tooltip_example(controls).grow(1.0).basis(240.0).min_width(0)),
        )
        .child(
            dialog(DialogState::controlled(dialog_open.into()))
                .test_id("storybook-overlays-dialog")
                .title("Review details")
                .description("The review is open to everyone in this workspace.")
                .content(move |build| {
                    hstack().distribute(Distribute::End).child(
                        button("Done")
                            .test_id("storybook-overlays-dialog-done")
                            .control_size(build.sample(controls.size))
                            .primary()
                            .on_tap(move |write| {
                                write.set(dialog_open, false);
                                controls.report(write, "Dialog closed");
                            }),
                    )
                }),
        )
        .child(
            alert_dialog(DialogState::controlled(alert_open.into()))
                .test_id("storybook-overlays-alert")
                .title("Reset review?")
                .description("This clears the reviewed status of the sample note.")
                .content(move |build| {
                    let size = build.sample(controls.size);
                    hstack()
                        .distribute(Distribute::End)
                        .spacing(spacing_steps(2.0))
                        .child(button("Cancel").test_id("storybook-overlays-alert-cancel").control_size(size).autofocus().on_tap(
                            move |write| {
                                write.set(alert_open, false);
                                controls.report(write, "Reset canceled");
                            },
                        ))
                        .child(button("Reset").test_id("storybook-overlays-alert-confirm").control_size(size).destructive().on_tap(
                            move |write| {
                                write.set(reviewed, false);
                                write.set(alert_open, false);
                                controls.report(write, "Review reset");
                            },
                        ))
                }),
        )
}

fn modal_actions(controls: Controls, dialog_open: Signal<bool>, alert_open: Signal<bool>) -> View {
    keyed(
        move |read| read.get(controls.size) as u8,
        move |build, _| {
            let size = build.sample(controls.size);
            hstack()
                .wrap(FlexWrap::Wrap)
                .align(Align::Center)
                .spacing(spacing_steps(2.0))
                .child(
                    button("Open dialog")
                        .test_id("storybook-overlays-open-dialog")
                        .control_size(size)
                        .primary()
                        .disabled(controls.disabled)
                        .on_tap(move |write| {
                            write.set(dialog_open, true);
                            controls.report(write, "Dialog opened");
                        }),
                )
                .child(
                    button("Open alert dialog")
                        .test_id("storybook-overlays-open-alert")
                        .control_size(size)
                        .disabled(controls.disabled)
                        .on_tap(move |write| {
                            write.set(alert_open, true);
                            controls.report(write, "Alert dialog opened");
                        }),
                )
        },
    )
}

fn glass_stage(controls: Controls, open: Signal<bool>) -> El {
    let backdrop =
        linear_gradient(105.0, linear_color_stop(ColorToken::AccentSubtle, 0.0), linear_color_stop(ColorToken::FillPressed, 1.0));
    let popover = popover(PopoverState::controlled(open.into()))
        .test_id("storybook-overlays-glass")
        .trigger(button("Open popover").leading(icon(icons::STACK.into())).primary().disabled(controls.disabled).build())
        .popup(PopupOptions::default().placement(Placement::BELOW).width(236.0))
        .on_tap(move |write| {
            let event = if write.get(open) { "Popover opened" } else { "Popover closed" };
            controls.report(write, event);
        })
        .content(move |build| {
            vstack()
                .spacing(spacing_steps(2.0))
                .padding(spacing_steps(2.0))
                .child(text("Review visibility").font(Font::Headline))
                .child(text("Workspace members can view this note.").font(Font::Subheadline).foreground(ColorToken::LabelSecondary))
                .child(button("Done").test_id("storybook-overlays-glass-done").control_size(build.sample(controls.size)).on_tap(
                    move |write| {
                        write.set(open, false);
                        controls.report(write, "Popover closed");
                    },
                ))
        });

    hstack()
        .test_id("storybook-overlays-glass-stage")
        .relative()
        .height(172.0)
        .background(backdrop)
        .corner_radius(RadiusToken::Medium)
        .child(
            hstack()
                .absolute()
                .left(44.0)
                .top(70.0)
                .size(70.0)
                .shape(Shape::Capsule)
                .background(ColorToken::Accent.alpha(0.55))
                .decorative(),
        )
        .child(
            hstack()
                .absolute()
                .left(92.0)
                .top(83.0)
                .width(142.0)
                .height(48.0)
                .corner_radius(RadiusToken::Large)
                .background(ColorToken::Surface.alpha(0.70))
                .decorative(),
        )
        .child(hstack().absolute().top(12.0).left(12.0).child(popover))
}

fn context_example(controls: Controls, state: ContextMenuState, reviewed: Signal<bool>) -> El {
    panel("Context menu")
        .child(
            context_menu(state).test_id("storybook-overlays-context").trigger(
                button(move |read: &mut ReadCx<'_>| if read.get(reviewed) { "Review note · Reviewed" } else { "Review note" })
                    .leading(icon(icons::NOTE.into()))
                    .disabled(controls.disabled)
                    .align_self(AlignItems::Start)
                    .build(),
            ),
        )
        .child(text("Right-click the note or press Shift+F10.").font(Font::Subheadline).foreground(ColorToken::LabelSecondary))
}

fn tooltip_example(controls: Controls) -> El {
    panel("Tooltip").child(
        hstack().align(Align::Center).spacing(spacing_steps(2.0)).child(
            tooltip("Reviewers can comment on the note.").group("storybook-overlays-tooltips").trigger(
                icon_button(icons::INFO)
                    .test_id("storybook-overlays-tooltip")
                    .label("Reviewer permissions")
                    .disabled(controls.disabled)
                    .build(),
            ),
        ),
    )
}

fn panel(title: &str) -> El {
    vstack()
        .spacing(spacing_steps(3.0))
        .padding(spacing_steps(4.0))
        .background(ColorToken::Surface)
        .corner_radius(RadiusToken::Large)
        .border(1.0)
        .border_color(ColorToken::Border)
        .child(text(title).font(Font::Headline).semantic_role(SemanticRole::Heading).level(2))
}
