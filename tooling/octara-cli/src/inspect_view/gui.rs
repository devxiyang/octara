use super::{Feed, OutlineTarget, caption, details, status};
use octara::{AppDefinition, WindowDefinition, prelude::*};
use octara_core::model::identity::TargetGuard;
use std::collections::HashMap;

pub(super) fn run(feed: Feed) -> Result<(), String> {
    let options = WindowOptions {
        viewport: WindowViewport { size: Size::new(1000.0, 660.0), ..WindowViewport::default() },
        ..WindowOptions::default()
    };
    let window = WindowDefinition::new(options, move |build| view(build, feed)).title_with(|_| "Octara Inspector");
    octara_host_native::run_app(AppDefinition::new().window(window)).map_err(|error| error.to_string())
}

fn view(build: &mut BuildCx<'_>, feed: Feed) -> El {
    let (frame, connection) = feed.subscribe(build);
    let selected = build.signal(None::<TargetGuard>);
    let rows = build.derive_list(move |read| {
        read.with(frame, |frame| {
            let mut depths = HashMap::new();
            frame
                .iter()
                .flat_map(|frame| &frame.semantic.nodes)
                .map(|node| {
                    let depth = node.parent.and_then(|target| depths.get(&target)).map_or(0, |parent| parent + 1);
                    depths.insert(node.target, depth);
                    (OutlineTarget(node.target), (depth, caption(node)))
                })
                .collect()
        })
    });
    let outline = each(rows, move |_, &OutlineTarget(target), row| {
        text(move |read: &mut ReadCx<'_>| {
            let (depth, caption) = read.get(row);
            format!("{}{caption}", "   ".repeat(depth))
        })
        .fill_width()
        .padding(6)
        .foreground(bind(move |read| if read.get(selected) == Some(target) { ColorToken::Accent } else { ColorToken::Label }))
        .on_tap(move |write| write.set(selected, Some(target)))
    });
    let summary = text(move |read: &mut ReadCx<'_>| {
        read.get(connection)
            .unwrap_or_else(|| read.with(frame, |frame| frame.as_deref().map_or_else(|| "Waiting for snapshot".into(), status)))
    })
    .padding(12);
    let detail = text(move |read: &mut ReadCx<'_>| {
        let Some(frame) = read.get(frame) else { return String::new() };
        let selected = read.get(selected);
        let node = selected.and_then(|target| frame.semantic.nodes.iter().find(|node| node.target == target));
        details(&frame, node)
    })
    .fill_width()
    .padding(12);
    vstack().fill().child((
        summary,
        divider(),
        hstack().min_height(0).grow(1.0).child((
            scroll_view(Axis::Vertical).width(370).child(outline),
            divider(),
            scroll_view(Axis::Vertical).min_width(0).grow(1.0).child(detail),
        )),
    ))
}
