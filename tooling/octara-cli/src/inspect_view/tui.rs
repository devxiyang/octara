use super::{Feed, OutlineTarget, caption, details, status};
use octara::prelude::*;
use octara_host_tui::TuiOptions;
use octara_tui_kit::{SelectionModel, TreeItem, TreeViewState, keybind_bar, scroll_box, split_pane, status_bar, tree_view};

pub(super) fn run(feed: Feed) -> Result<(), String> {
    octara_host_tui::run(TuiOptions { inspect_from_env: false, ..Default::default() }, move |build| view(build, feed))
        .map_err(|error| error.to_string())
}

fn view(build: &mut BuildCx<'_>, feed: Feed) -> El {
    let (frame, connection) = feed.subscribe(build);
    let expanded = build.signal(Vec::<OutlineTarget>::new());
    let selected = build.signal(None::<OutlineTarget>);
    let mut initialized = false;
    build.watch(
        move |read| read.get(frame),
        move |write, frame, _| {
            if let Some(frame) = frame
                && !initialized
            {
                initialized = true;
                write.set(expanded, frame.semantic.nodes.iter().map(|node| OutlineTarget(node.target)).collect());
                let first = frame
                    .semantic
                    .nodes
                    .iter()
                    .find(|node| node.key.is_some() && node.data.is_some())
                    .or_else(|| frame.semantic.nodes.first());
                write.set(selected, first.map(|node| OutlineTarget(node.target)));
            }
        },
    );
    let rows = build.derive_list(move |read| {
        read.with(frame, |frame| {
            frame
                .iter()
                .flat_map(|frame| &frame.semantic.nodes)
                .map(|node| {
                    let item = TreeItem::new(caption(node));
                    let item = match node.parent {
                        Some(parent) => item.under(OutlineTarget(parent)),
                        None => item,
                    };
                    (OutlineTarget(node.target), item)
                })
                .collect()
        })
    });
    let selection = SelectionModel::single(build, selected);
    let tree = TreeViewState::new(build, rows, expanded, selection);
    let region = scroll_box(build, "terminal-inspection-details", false);
    let right = region.view(
        build,
        text(move |read: &mut ReadCx<'_>| {
            let Some(frame) = read.get(frame) else { return String::new() };
            let selected = read.get(selected);
            let node = selected.and_then(|id| frame.semantic.nodes.iter().find(|node| OutlineTarget(node.target) == id));
            details(&frame, node)
        })
        .fill_width(),
    );
    vstack()
        .fill()
        .min_height(0)
        .child(status_bar(hstack().spacing(2).child(text("TUI Inspector").font_weight(Weight::Semibold)).child(text(
            move |read: &mut ReadCx<'_>| {
                read.get(connection)
                    .unwrap_or_else(|| read.with(frame, |frame| frame.as_deref().map_or_else(|| "Waiting for snapshot".into(), status)))
            },
        ))))
        .child(split_pane(tree_view(tree), right, 48.0).grow(1.0))
        .child(keybind_bar(&[("↑ ↓", "Navigate"), ("← →", "Expand"), ("Ctrl+C", "Exit")]))
}
