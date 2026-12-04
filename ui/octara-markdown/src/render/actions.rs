//! Contextual actions attached to document blocks.

use super::*;

pub(super) fn block_actions(build: &mut BuildCx<'_>, block: &RenderBlock, kind: &Kind, node: El) -> El {
    let renderer = block.context.renderer.clone();
    match kind {
        Kind::Image { .. } => {
            let slot = block.slot;
            let node = if renderer.on_image_press().is_some() {
                let renderer = renderer.clone();
                focus_outline(node).focusable().track_interaction().on_tap(move |w| {
                    let record = w.read(|r| r.get(slot));
                    if let Some(SlotRecord { id, placement, content: SlotContent::Image { url, alt, title, occurrence_index } }) = record
                        && let Some(press) = renderer.on_image_press()
                    {
                        press(w, &BlockSlot::Image { id, placement, url, alt, title, occurrence_index });
                    }
                })
            } else {
                node
            };
            if renderer.on_context_menu().is_some() {
                node.on_context_menu(move |w, event| {
                    let url = w.read(|r| {
                        r.with(slot, |record| match record.as_ref().map(|record| &record.content) {
                            Some(SlotContent::Image { url, .. }) => Some(url.clone()),
                            _ => None,
                        })
                    });
                    let Some(handler) = renderer.on_context_menu() else { return false };
                    let Some(url) = url else { return handler(w, event) };
                    let format = crate::SmartCopy::ImageUrl.into();
                    if event
                        .items
                        .iter()
                        .any(|item| matches!(item, ContextMenuItem::Copy { format: item_format, .. } if *item_format == format))
                    {
                        return handler(w, event);
                    }
                    let mut menu = event.clone();
                    menu.items.push(ContextMenuItem::Copy { format, text: url.to_string() });
                    handler(w, &menu)
                })
            } else {
                node
            }
        }
        Kind::Code { .. } if renderer.on_code_block_press().is_some() => {
            let action = code::CodeAction::new(build, block);
            focus_outline(node).focusable().track_interaction().on_tap(move |w| {
                if let Some(slot) = action.slot(w)
                    && let Some(press) = renderer.on_code_block_press()
                {
                    press(w, &slot);
                }
            })
        }
        _ => node,
    }
}

pub(super) fn focus_outline<C>(node: El<C>) -> El<C> {
    node.for_state(State::FOCUS_VISIBLE, |p| p.ring(2).ring_color(ColorToken::Focus))
}
