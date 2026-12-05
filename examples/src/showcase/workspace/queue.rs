use super::{panel, subheading};
use crate::showcase::menus::action;
use octara::prelude::*;
use octara_kit::icons::{DOTS_SIX_VERTICAL, DOTS_THREE};
use octara_kit::{ContextMenuState, MenuState, ToastOptions, ToastQueue, context_menu, icon_button};

const CHECKS: [(&str, &str); 3] = [("smoke", "Run smoke tests"), ("notes", "Review release notes"), ("sign-off", "Collect sign-off")];

pub(super) fn view(b: &mut BuildCx<'_>, toasts: ToastQueue<String>) -> El {
    let checks = b.list_from(CHECKS);
    let notify = b.signal(true);
    let open = b.signal(false);
    let menu =
        MenuState::new(b, open, |_| Menu { name: "Queue actions".into(), items: vec![action("queue.reset", "Reset review order", None)] });
    let actions = context_menu(ContextMenuState::new(b, menu))
        .test_id("queue-actions")
        .trigger(icon_button(DOTS_THREE).label("Queue actions").on_tap(move |w| w.set(open, true)).build())
        .build(b);
    panel()
        .test_id("review-queue")
        .padding(spacing_steps(3.0))
        .spacing(spacing_steps(2.0))
        .on_command("queue.reset", move |w| {
            for (position, (key, _)) in CHECKS.iter().enumerate() {
                w.move_row(checks, key, position);
            }
            toasts.push(w, "Review order reset".into(), ToastOptions::default());
        })
        .child(
            hstack()
                .align(octara::Align::Center)
                .distribute(octara::Distribute::Between)
                .wrap(FlexWrap::Wrap)
                .spacing(spacing_steps(2.0))
                .child(subheading("Review queue"))
                .child(hstack().align(octara::Align::Center).spacing(spacing_steps(2.0)).child(notify_on_move(notify)).child(actions)),
        )
        .child(text("Drag to prioritize, or use Space, ↑/↓ and Enter.").font(Font::Caption).foreground(ColorToken::LabelSecondary))
        .child(vstack().semantic_role(SemanticRole::List).spacing(spacing_steps(1.0)).child(each(checks, move |b, &key, item| {
            let label = b.sample(item);
            check_row(b, checks, key, label, notify, toasts)
        })))
}

fn check_row(
    b: &mut BuildCx<'_>,
    checks: StateList<&'static str, &'static str>,
    key: &'static str,
    label: &'static str,
    notify: Signal<bool>,
    toasts: ToastQueue<String>,
) -> El {
    const KIND: &str = "release-workspace.check";
    let hover = b.signal(None);
    hstack()
        .test_id(format!("queue-{key}"))
        .label(label)
        .semantic_role(SemanticRole::Item)
        .position(Position::Relative)
        .align(octara::Align::Center)
        .spacing(spacing_steps(2.0))
        .padding(octara::Edges::horizontal(spacing_steps(2.0)))
        .min_height(32.0)
        .corner_radius(RadiusToken::Medium)
        .border(1)
        .border_color(ColorToken::Border)
        .for_input_mode(InputMode::Touch, |p| p.min_height(44.0))
        .for_state(State::HOVER, |p| p.background(ColorToken::FillHover))
        .for_state(State::FOCUS_VISIBLE, |p| p.border_color(ColorToken::Focus))
        .for_state(State::DRAGGING, |p| p.opacity(0.55))
        .for_state(State::DROP_HOVER, |p| p.background(ColorToken::FillPressed))
        .draggable(DragPayload::new(KIND, key).preview_label(label))
        .drop_target([KIND], DropAxis::Vertical, move |w, drop| {
            let order = w.keys(checks);
            let Some(from) = order.iter().position(|candidate| Some(*candidate) == drop.data.as_str()) else { return };
            let anchor = order.iter().position(|candidate| *candidate == key).expect("the receiving check");
            if from == anchor {
                return;
            }
            let after = drop.position == DropPosition::After || (drop.position == DropPosition::Inside && from < anchor);
            let to = anchor - usize::from(from < anchor) + usize::from(after);
            if from != to {
                let source = order[from];
                w.move_row(checks, &source, to);
                if w.get(notify) {
                    let label = w.get_row(checks, &source).expect("the moved check");
                    toasts.push(w, format!("Moved \"{label}\" to position {}", to + 1), ToastOptions::default());
                }
            }
        })
        .on_drop_hover(move |w, event| {
            w.set_if_changed(hover, event.position);
        })
        .reorder_keys()
        .child(icon(DOTS_SIX_VERTICAL.into()).size(16.0).foreground(ColorToken::LabelSecondary).decorative())
        .child(text(label).font(Font::Subheadline).select_none())
        .children([DropPosition::Before, DropPosition::After].map(|position| {
            let indicator = hstack()
                .position(Position::Absolute)
                .left(0.0)
                .right(0.0)
                .height(2.0)
                .corner_radius(RadiusToken::Medium)
                .background(ColorToken::Accent)
                .decorative()
                .style_with(move |r, p| p.display(if r.get(hover) == Some(position) { Display::Flex } else { Display::None }));
            if position == DropPosition::Before { indicator.top(0.0) } else { indicator.bottom(0.0) }
        }))
}

fn notify_on_move(notify: Signal<bool>) -> El {
    octara_kit::checkbox(notify.into()).label("Notify on move").test_id("queue-notify").build()
}
