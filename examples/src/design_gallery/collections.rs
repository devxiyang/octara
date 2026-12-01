//! A hierarchy, a sortable table, and resizable surfaces in the Design Gallery.

use super::{section, tiles};
use octara::prelude::*;
use octara_icons as icons;
use octara_kit::{
    PullToRefresh, SplitPaneOptions, SplitPaneState, avatar, badge, data_table, disclosure,
    headless::{
        Control, DataTableState, SelectionModel, SplitPaneValue, TreeViewState,
        data::{
            data_table::{Column, SortMode},
            tree_view::TreeItem,
        },
    },
    icon_button, list, list_header, list_item, pull_to_refresh, scroll_area, separator, split_pane, splitter, tree_view,
};

pub(super) fn view(build: &mut BuildCx<'_>) -> El {
    let files = build.list_from([
        ("assets", TreeItem::new("Assets")),
        ("symbols", TreeItem::new("Symbols").under("assets")),
        ("palette", TreeItem::new("Palette").under("assets")),
        ("docs", TreeItem::new("Documentation")),
        ("notes", TreeItem::new("Release notes").under("docs")),
    ]);
    let active = build.signal(Some("palette"));
    let tree = TreeViewState::new(build, files, Control::Uncontrolled(vec!["assets"]), SelectionModel::Single(active.into()));
    let table = DataTableState::new(
        build,
        [("build", Column::new("Build").sortable()), ("platform", Column::new("Platform").sortable())],
        SortMode::Single,
        Control::Uncontrolled(Vec::new()),
        None,
    );
    let builds = build.list_from([(1_u8, ("Release 3.1", "macOS")), (2, ("Release 3.0", "iOS")), (3, ("Release 2.9", "Web"))]);
    let split = SplitPaneState::new(build, Control::Uncontrolled(SplitPaneValue::new(180.0)), SplitPaneOptions::default());
    let width = build.signal(112.0_f32);
    let marked = build.signal(Some("palette"));
    let refresh = PullToRefresh::new(build, 52.0);
    let refreshed = build.signal(false);
    let files_list = list()
        .label("Assets")
        .header(list_header("Recently changed"))
        .child(
            list_item(row().items_center().gap_2().child(avatar("Avery Chen").size(sp(6.0))).child(text("Palette")))
                .selected(bind(move |read| read.get(marked) == Some("palette")))
                .on_press(move |write| write.set(marked, Some("palette")))
                .actions(icon_button(icons::STAR).label("Star Palette").on_press(move |write| write.set(marked, Some("palette")))),
        )
        .child(
            list_item("Symbols")
                .selected(bind(move |read| read.get(marked) == Some("symbols")))
                .on_press(move |write| write.set(marked, Some("symbols"))),
        )
        .child(
            list_item("Icons")
                .selected(bind(move |read| read.get(marked) == Some("icons")))
                .on_press(move |write| write.set(marked, Some("icons"))),
        );

    col()
        .gap_3()
        .child(
            section("Resizable panes").child(
                split_pane(split)
                    .id("gallery-split")
                    .h(sp(38.0))
                    .primary(tree_view(tree).size(rel(1.0)).test_id("gallery-tree"))
                    .secondary(
                        data_table(table, builds)
                            .test_id("gallery-table")
                            .sort_by(|column, a, b| if column == &"build" { a.0.cmp(b.0) } else { a.1.cmp(b.1) })
                            .cell(|_, column, _, build| {
                                let platform = column == &"platform";
                                text(bind(move |read| {
                                    read.try_with(build, |&(name, target)| if platform { target } else { name }).unwrap_or_default()
                                }))
                            })
                            .size(rel(1.0)),
                    ),
            ),
        )
        .child(
            tiles()
                .child(
                    section("List and refresh")
                        .flex_1()
                        .basis(sp(92.0))
                        .child(pull_to_refresh(refresh).scrollport(col().h(sp(36.0)).scroll_y().child(files_list)).on_refresh(
                            move |write| {
                                write.set(refreshed, true);
                                refresh.finish(write);
                            },
                        ))
                        .child(show(move |read| read.get(refreshed), |_| badge("Up to date"))),
                )
                .child(
                    section("Disclosure")
                        .flex_1()
                        .basis(sp(92.0))
                        .child(disclosure(true).id("gallery-disclosure").header("Details").content(|_| {
                            scroll_area().h(sp(24.0)).child(
                                col()
                                    .gap_2()
                                    .child(text("Draft"))
                                    .child(separator())
                                    .children(["Build checks", "Asset audit", "Release notes", "Reviewers"].map(text)),
                            )
                        }))
                        .child(
                            row()
                                .h(sp(10.0))
                                .items_stretch()
                                .child(
                                    el().style_with(move |read, style| style.w(read.get(width)))
                                        .bg_surface_pressed()
                                        .rounded_concentric()
                                        .items_center()
                                        .justify_center()
                                        .child(text("Drag").text_sm()),
                                )
                                .child(splitter(width.into()).test_id("gallery-splitter"))
                                .child(el().grow(1.0).bg_surface_hover().rounded_concentric()),
                        ),
                ),
        )
}
