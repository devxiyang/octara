//! A hierarchy, lists, and resizable surfaces in the Design Gallery.

use super::{section, tiles};
use octara::prelude::*;
use octara_kit::icons;
use octara_kit::{
    Control, SplitPaneOptions, SplitPaneState, SplitPaneValue, TreeItem, disclosure,
    headless::{SelectionModel, TreeViewState},
    icon_button, list, list_header, list_item, scroll_area, split_pane, splitter, tree_view,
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
    let builds = build.list_from([(1_u8, ("Release 3.1", "macOS")), (2, ("Release 3.0", "iOS")), (3, ("Release 2.9", "Web"))]);
    let split = SplitPaneState::new(build, Control::Uncontrolled(SplitPaneValue::new(180.0)), SplitPaneOptions::default());
    let width = build.signal(112.0_f32);
    let marked = build.signal(Some("palette"));
    let files_list = list()
        .label("Assets")
        .header(list_header("Recently changed"))
        .child(
            list_item("Palette")
                .selected(bind(move |read| read.get(marked) == Some("palette")))
                .on_tap(move |write| write.set(marked, Some("palette")))
                .actions(icon_button(icons::STAR).label("Star Palette").on_tap(move |write| write.set(marked, Some("palette")))),
        )
        .child(
            list_item("Symbols")
                .selected(bind(move |read| read.get(marked) == Some("symbols")))
                .on_tap(move |write| write.set(marked, Some("symbols"))),
        )
        .child(
            list_item("Icons")
                .selected(bind(move |read| read.get(marked) == Some("icons")))
                .on_tap(move |write| write.set(marked, Some("icons"))),
        );

    vstack()
        .spacing(spacing_steps(3.0))
        .child(
            section("Resizable panes").child(
                split_pane(split)
                    .id("gallery-split")
                    .height(spacing_steps(38.0))
                    .primary(tree_view(tree).size(fraction(1.0)).test_id("gallery-tree"))
                    .secondary(list().test_id("gallery-builds").label("Builds").size(fraction(1.0)).child(each(
                        builds,
                        move |build, _, entry| {
                            list_item(
                                hstack()
                                    .distribute(Distribute::Between)
                                    .child(text(move |read: &mut ReadCx<'_>| read.try_with(entry, |&(name, _)| name).unwrap_or_default()))
                                    .child(
                                        text(move |read: &mut ReadCx<'_>| read.try_with(entry, |&(_, target)| target).unwrap_or_default())
                                            .foreground(ColorToken::LabelSecondary),
                                    ),
                            )
                            .build(build)
                        },
                    ))),
            ),
        )
        .child(
            tiles()
                .child(
                    section("List").expand().basis(spacing_steps(92.0)).child(scroll_area().height(spacing_steps(36.0)).child(files_list)),
                )
                .child(
                    section("Disclosure")
                        .expand()
                        .basis(spacing_steps(92.0))
                        .child(disclosure(true).id("gallery-disclosure").header("Details").content(|_| {
                            scroll_area().height(spacing_steps(24.0)).child(
                                vstack()
                                    .spacing(spacing_steps(2.0))
                                    .child(text("Draft"))
                                    .child(divider())
                                    .children(["Build checks", "Asset audit", "Release notes", "Reviewers"].map(text)),
                            )
                        }))
                        .child(
                            hstack()
                                .height(spacing_steps(10.0))
                                .align(octara::Align::Stretch)
                                .child(
                                    hstack()
                                        .style_with(move |read, style| style.width(read.get(width)))
                                        .background(ColorToken::FillPressed)
                                        .shape(Shape::Concentric)
                                        .align(octara::Align::Center)
                                        .distribute(octara::Distribute::Center)
                                        .child(text("Drag").font(octara::Font::Subheadline)),
                                )
                                .child(splitter(width.into()).test_id("gallery-splitter"))
                                .child(hstack().grow(1.0).background(ColorToken::FillHover).shape(Shape::Concentric)),
                        ),
                ),
        )
}
