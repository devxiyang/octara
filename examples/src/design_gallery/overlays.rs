//! Anchored and modal glass surfaces in the Design Gallery.

use super::{controls, section};
use octara::prelude::*;
use octara_icons as icons;
use octara_kit::{
    BottomSheetState, Command, CommandPaletteState, ContextMenuState, DialogState, DrawerSide, DrawerState, MenuState, PopoverState,
    ToastOptions, ToastQueue, alert_dialog, button, callout, command_palette, context_menu, dialog, drawer, icon_button, menu, popover,
    sheet, toast_viewport, tooltip,
};

pub(super) fn view(build: &mut BuildCx<'_>, preview: bool) -> El {
    let popover_open = build.signal(preview);
    let dialog_open = build.signal(false);
    let alert_open = build.signal(false);
    let sheet_open = build.signal(false);
    let drawer_open = build.signal(false);
    let palette_open = build.signal(false);
    let last_command = build.signal(String::new());
    let commands = build.list_from([
        ("inspect".to_owned(), Command::new("Inspect bundle").group("Release")),
        ("compare".to_owned(), Command::new("Compare revisions").group("Release")),
    ]);
    let actions = ToastQueue::new(build);
    let menu_state = MenuState::new(build, false, |_| sample_menu());
    let context_source = MenuState::new(build, false, |_| sample_menu());
    let context_state = ContextMenuState::new(build, context_source);
    let sheet_state = BottomSheetState::new(build, sheet_open, 232.0);
    let drawer_state = DrawerState::new(build, drawer_open, DrawerSide::Right, 292.0);
    let palette_state = CommandPaletteState::new(build, palette_open, commands, move |write, command| {
        write.set(last_command, format!("Command: {command}"));
    });
    let notify = move |write: &mut WriteCx<'_>| {
        actions.push(write, "Review moved to the release queue.".into(), ToastOptions::default());
    };

    let option = |label| button(label).primary();
    let open = |label, signal| option(label).on_press(move |write| write.set(signal, true));
    let popover = popover(PopoverState::controlled(popover_open.into()))
        .test_id("gallery-glass")
        .trigger(button("Glass popover").primary().leading(icon(icons::STACK.into())).build())
        .placement(Placement::BELOW)
        .content(move |_| {
            col()
                .w(sp(58.0))
                .gap_2()
                .child(text("Release preview").text_sm().text_weight(650))
                .child(text("Draft version 3.1 is ready for review.").text_sm().text_muted())
                .child(button("Done").sm().on_press(move |write| write.set(popover_open, false)))
        });
    let gradient =
        linear_gradient(110.0, linear_color_stop(ColorToken::AccentPressed, 0.0), linear_color_stop(ColorToken::AccentSubtle, 1.0));
    let stage = el()
        .test_id("gallery-glass-stage")
        .h(sp(66.0))
        .relative()
        .rounded_concentric()
        .bg(gradient)
        .child(el().absolute().top(sp(22.0)).left(sp(9.0)).size(sp(24.0)).rounded_full().bg(ColorToken::Warning.alpha(0.78)))
        .child(el().absolute().top(sp(29.0)).left(sp(36.0)).size(sp(25.0)).rounded_xl().bg(ColorToken::AccentText.alpha(0.40)))
        .child(col().absolute().top(sp(6.0)).left(sp(6.0)).child(popover));

    let menus = controls()
        .child(
            menu(menu_state)
                .test_id("gallery-menu")
                .trigger(button("Release menu").build())
                .action_icon("copy", icons::COPY)
                .on_press(notify),
        )
        .child(
            tooltip("Right-click or press Shift+F10").group("gallery-tip").trigger(
                context_menu(context_state)
                    .test_id("gallery-context-menu")
                    .trigger(button("Context menu").build())
                    .on_press(notify)
                    .build(build),
            ),
        )
        .child(
            tooltip("Menus and modal panels use regular glass")
                .group("gallery-tip")
                .trigger(icon_button(icons::INFO).label("About overlays").build()),
        )
        .child(button("Send notification").on_press(notify));

    col()
        .relative()
        .gap_3()
        .child(section("Anchored surfaces").configure(|card| card.test_id("gallery-glass-card")).child(stage).child(menus))
        .child(
            section("Modal surfaces")
                .child(
                    controls()
                        .child(open("Dialog", dialog_open).test_id("gallery-open-dialog"))
                        .child(open("Alert dialog", alert_open).test_id("gallery-open-alert"))
                        .child(open("Bottom sheet", sheet_open).test_id("gallery-open-sheet"))
                        .child(open("Drawer", drawer_open).test_id("gallery-open-drawer"))
                        .child(open("Command palette", palette_open).test_id("gallery-open-palette")),
                )
                .child(text(last_command).role(Role::Status).text_sm().text_muted()),
        )
        .child(
            dialog(DialogState::controlled(dialog_open.into()))
                .test_id("gallery-dialog")
                .title("Release review")
                .adaptive_sheet(true)
                .content(|_| callout("Ready for review").detail("The draft includes the latest assets.")),
        )
        .child(
            alert_dialog(DialogState::controlled(alert_open.into()))
                .test_id("gallery-alert")
                .title("Confirm publication")
                .description("The release will appear on the public feed.")
                .content(move |_| button("Confirm").primary().on_press(move |write| write.set(alert_open, false))),
        )
        .child(
            sheet(sheet_state)
                .test_id("gallery-sheet")
                .title("Review notes")
                .height(232.0)
                .content(|_| text("Swipe the header down or use the Close button.").text_sm().text_muted()),
        )
        .child(
            drawer(drawer_state)
                .test_id("gallery-drawer")
                .title("Release details")
                .width(292.0)
                .content(|_| text("Swipe the header toward the window edge to dismiss.").text_sm().text_muted()),
        )
        .child(command_palette(palette_state).test_id("gallery-palette").title("Release commands"))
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
