//! Retained conversation navigation for compact and unfolded UIKit windows.

use super::*;
use octara_kit::{AdaptiveCollapse, SplitPaneOptions, SplitPaneState, SplitPaneValue, split_pane};

pub(super) fn panes(
    build: &mut BuildCx<'_>,
    chat: Chat,
    nav: Navigator<Page>,
    compact: ReadSignal<bool>,
    listing: Binding<bool>,
    toasts: ToastQueue<String>,
) -> El {
    let split = SplitPaneState::new(
        build,
        SplitPaneValue::new(260.0),
        SplitPaneOptions { min_primary: 180.0, max_primary: 420.0, ..Default::default() },
    );
    build.watch(move |read| nav.current(read), move |write, page, _| split.show_secondary(write, *page == Page::Conversation));
    let back = || {
        icon_button(icons::CARET_LEFT).label("Back to conversation").build().test_id("chat-listing-back").on_tap(move |write| {
            nav.pop_to_root(write);
            write.request_command_after_commit("chat.focus_composer");
        })
    };
    let primary = vstack()
        .fill()
        .child(hstack().align(Align::Center).padding(8.0).child(back()).visible_when(move |read: &mut ReadCx<'_>| read.get(compact)))
        .child(sidebar(build, chat, nav).fill_width().grow(1.0).basis(0.0).min_height(0))
        .child(
            hstack()
                .size(0)
                .on_command("navigation.back", move |write| {
                    nav.pop_to_root(write);
                    write.request_command_after_commit("chat.focus_composer");
                })
                .visible_when(move |read: &mut ReadCx<'_>| read.get(listing)),
        );
    split_pane(split)
        .id("chat-split")
        .adaptive_collapse(AdaptiveCollapse::Secondary)
        .align_to_fold(true)
        .follow_fold_orientation(true)
        .fill()
        .primary(primary)
        .secondary(conversation(build, chat, listing, compact, toasts).fill())
        .build(build)
        .on_key(move |write, key| {
            if key.key == Key::Escape && write.get(listing) {
                nav.pop_to_root(write);
                write.request_command_after_commit("chat.focus_composer");
                true
            } else {
                false
            }
        })
}
