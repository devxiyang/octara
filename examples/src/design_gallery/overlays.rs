//! Anchored and modal glass surfaces in the Design Gallery.

use super::{controls, section};
use octara::prelude::*;
use octara_kit::icons;
use octara_kit::{
    ContextMenuState, DialogState, MenuState, PopoverState, SheetEdge, SheetState, ToastOptions, ToastQueue, alert_dialog, button,
    context_menu, dialog, icon_button, menu, popover, sheet, toast_viewport, tooltip,
};

pub(super) fn view(build: &mut BuildCx<'_>, preview: bool) -> El {
    let popover_open = build.signal(preview);
    let dialog_open = build.signal(false);
    let alert_open = build.signal(false);
    let sheet_open = build.signal(false);
    let drawer_open = build.signal(false);
    let actions = ToastQueue::new(build);
    let menu_state = MenuState::new(build, false, |_| sample_menu());
    let context_source = MenuState::new(build, false, |_| sample_menu());
    let context_state = ContextMenuState::new(build, context_source);
    let sheet_state = SheetState::new(build, sheet_open, SheetEdge::Bottom, 232.0);
    let drawer_state = SheetState::new(build, drawer_open, SheetEdge::Trailing, 292.0);
    let notify = move |write: &mut WriteCx<'_>| {
        actions.push(write, "Review moved to the release queue.".into(), ToastOptions::default());
    };

    let option = |label| button(label).primary();
    let open = |label, signal| option(label).on_tap(move |write| write.set(signal, true));
    let popover = popover(PopoverState::controlled(popover_open.into()))
        .test_id("gallery-glass")
        .trigger(button("Glass popover").primary().leading(icon(icons::STACK.into())).build())
        .placement(Placement::BELOW)
        .content(move |_| {
            vstack()
                .width(spacing_steps(58.0))
                .spacing(spacing_steps(2.0))
                .child(text("Release preview").font(octara::Font::Subheadline).font_weight(650))
                .child(
                    text("Draft version 3.1 is ready for review.").font(octara::Font::Subheadline).foreground(ColorToken::LabelSecondary),
                )
                .child(button("Done").control_size(octara_kit::ControlSize::Small).on_tap(move |write| write.set(popover_open, false)))
        });
    let gradient =
        linear_gradient(110.0, linear_color_stop(ColorToken::AccentPressed, 0.0), linear_color_stop(ColorToken::AccentSubtle, 1.0));
    let stage = hstack()
        .test_id("gallery-glass-stage")
        .height(spacing_steps(66.0))
        .relative()
        .shape(Shape::Concentric)
        .background(gradient)
        .child(
            hstack()
                .absolute()
                .top(spacing_steps(22.0))
                .left(spacing_steps(9.0))
                .size(spacing_steps(24.0))
                .shape(Shape::Capsule)
                .background(ColorToken::Warning.alpha(0.78)),
        )
        .child(
            hstack()
                .absolute()
                .top(spacing_steps(29.0))
                .left(spacing_steps(36.0))
                .size(spacing_steps(25.0))
                .corner_radius(RadiusToken::ExtraLarge)
                .background(ColorToken::OnAccent.alpha(0.40)),
        )
        .child(vstack().absolute().top(spacing_steps(6.0)).left(spacing_steps(6.0)).child(popover));

    let menus = controls()
        .child(
            menu(menu_state)
                .test_id("gallery-menu")
                .trigger(button("Release menu").build())
                .action_icon("copy", icons::COPY)
                .on_tap(notify),
        )
        .child(tooltip("Right-click or press Shift+F10").group("gallery-tip").trigger(
            context_menu(context_state).test_id("gallery-context-menu").trigger(button("Context menu").build()).on_tap(notify).build(build),
        ))
        .child(
            tooltip("Menus and modal panels use regular glass")
                .group("gallery-tip")
                .trigger(icon_button(icons::INFO).label("About overlays").build()),
        )
        .child(button("Send notification").on_tap(notify));

    vstack()
        .relative()
        .spacing(spacing_steps(3.0))
        .child(section("Anchored surfaces").test_id("gallery-glass-card").child(stage).child(menus))
        .child(
            section("Modal surfaces").child(
                controls()
                    .child(open("Dialog", dialog_open).test_id("gallery-open-dialog"))
                    .child(open("Alert dialog", alert_open).test_id("gallery-open-alert"))
                    .child(open("Bottom sheet", sheet_open).test_id("gallery-open-sheet"))
                    .child(open("Trailing sheet", drawer_open).test_id("gallery-open-drawer")),
            ),
        )
        .child(
            dialog(DialogState::controlled(dialog_open.into()))
                .test_id("gallery-dialog")
                .title("Release review")
                .adaptive_sheet(true)
                .content(|_| {
                    vstack().child(text("Ready for review").font(Font::Headline)).child(text("The draft includes the latest assets."))
                }),
        )
        .child(
            alert_dialog(DialogState::controlled(alert_open.into()))
                .test_id("gallery-alert")
                .title("Confirm publication")
                .description("The release will appear on the public feed.")
                .content(move |_| button("Confirm").primary().on_tap(move |write| write.set(alert_open, false))),
        )
        .child(sheet(sheet_state).test_id("gallery-sheet").title("Review notes").extent(232.0).content(|_| {
            text("Swipe the header down or use the Close button.").font(octara::Font::Subheadline).foreground(ColorToken::LabelSecondary)
        }))
        .child(sheet(drawer_state).test_id("gallery-drawer").title("Release details").extent(292.0).content(|_| {
            text("Swipe the header toward the window edge to dismiss.")
                .font(octara::Font::Subheadline)
                .foreground(ColorToken::LabelSecondary)
        }))
        .child(toast_viewport(actions).test_id("gallery-toasts"))
}

fn sample_menu() -> Menu {
    Menu {
        name: "Release actions".to_owned(),
        items: vec![
            MenuItem::Action { id: "copy".to_owned(), label: "Copy build number".to_owned(), enabled: true, checked: None, shortcut: None },
            MenuItem::Action {
                id: "follow".to_owned(),
                label: "Follow updates".to_owned(),
                enabled: true,
                checked: Some(true),
                shortcut: None,
            },
        ],
    }
}
