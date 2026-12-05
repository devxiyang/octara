//! Default ordered, unordered, and task-list rendering.

use super::*;

pub fn default_list(build: &mut BuildCx<'_>, block: &RenderBlock) -> El {
    let content = block.clone();
    let spacing = block.clone();
    let start = block.clone();
    let context = block.context.clone();
    let theme = context.theme;
    let items = build.derive_list(move |r| {
        content.project(r, |block| match &block.kind {
            Kind::List { items, .. } => keyed_rows('i', items.iter().cloned()),
            _ => Vec::new(),
        })
    });
    let start = build.memo(move |r| {
        start.project(r, |block| match block.kind {
            Kind::List { start, .. } => start,
            _ => None,
        })
    });
    let gap = build.memo(move |r| {
        let tight = spacing.project(r, |block| matches!(block.kind, Kind::List { tight: true, .. }));
        r.with(theme, |t| if tight { t.tight_list_gap } else { t.loose_list_gap })
    });
    vstack().semantic_role(SemanticRole::List).style_with(move |r, p| p.spacing(r.get(gap))).child(each(items, move |b, key, item| {
        let item = b.memo(move |r| r.try_get(item));
        let index = key.index as u64;
        let bullet = move |r: &mut ReadCx<'_>| {
            r.with2(start, theme, |start, theme| match start {
                Some(n) => format!("{}{}", n.saturating_add(index), theme.list.ordered_suffix),
                None => theme.list.bullet.to_owned(),
            })
        };
        let is_task = move |r: &mut ReadCx<'_>| r.with(item, |item| item.as_ref().is_some_and(|item| item.task.is_some()));
        let done = move |r: &mut ReadCx<'_>| r.with(item, |item| item.as_ref().is_some_and(|item| item.task == Some(true)));
        let renderer = context.renderer.clone();
        hstack()
            .semantic_role(SemanticRole::Item)
            .align(octara::Align::Start)
            .style_with(move |r, p| p.spacing(r.with(theme, |t| t.list.marker_gap)))
            .child(show(
                move |r| r.get(start).is_some() || !is_task(r),
                move |_| {
                    text(bullet).select_none().decorative().monospaced_digits(true).shrink(0.0).style_with(move |r, p| {
                        p.min_width(if r.get(start).is_some() { spacing_steps(5.0) } else { spacing_steps(3.0) })
                            .foreground(r.with(theme, |t| t.list.marker_color))
                    })
                },
            ))
            .child(show(is_task, move |_| {
                let marker = text(move |r: &mut ReadCx<'_>| {
                    let style = r.with(theme, |theme| theme.list);
                    style.task_markers[usize::from(done(r))]
                })
                .shrink(0.0)
                .select_none()
                .checkbox_style()
                .semantic_role(SemanticRole::Toggle)
                .checked(done)
                .label(move |r: &mut ReadCx<'_>| {
                    r.with(item, |item| item.as_ref().map(|item| crate::block_text(item.blocks.iter())).unwrap_or_default())
                });
                if renderer.on_task_toggle().is_some() {
                    let renderer = renderer.clone();
                    focus_outline(marker).focusable().on_toggle(move |w| {
                        let task = w.with(item, |item| item.as_ref().and_then(|i| i.task.zip(i.task_source.clone())));
                        if let Some((checked, source)) = task
                            && let Some(toggle) = renderer.on_task_toggle()
                        {
                            toggle(w, source, !checked);
                        }
                    })
                } else {
                    marker
                }
            }))
            .child(
                blocks_view(b, context.clone(), move |r| {
                    r.with(item, |item| item.as_ref().map(|item| item.blocks.clone()).unwrap_or_default())
                })
                .grow(1.0)
                .min_width(0)
                .style_with(move |r, p| p.spacing(r.get(gap))),
            )
    }))
}
