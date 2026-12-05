use std::mem::size_of;

use crate::model::style::{CompiledStyle, Direction, LayoutLength, LayoutStyle, State, StyleCondition, StyleProp, Visual};
use crate::model::text::TextStyle;
use crate::model::theme::{Breakpoint, ColorScheme, ColorToken, ResponsiveBreakpoint, Theme, rgb};
use crate::model::window::SystemPreferences;

use crate::tree::style::{StyleIds, sensitivity};
use crate::tree::tables::AuthoredStyle;
use crate::tree::{NodeChange, NodeContent, NodeFlags, NodeSpec, Retirement, RuntimeOp, Tree, TreeId};

fn authored(base: &[StyleProp], overrides: &[(StyleCondition, Vec<StyleProp>)], group: Option<&'static str>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle {
        compiled: None,
        base: base.iter().cloned().collect(),
        overrides: overrides.iter().cloned().collect(),
        group,
    }))
}

#[test]
fn locale_script_overrides_the_language_default_and_survives_theme_changes() {
    let mut tree = Tree::new(TreeId::new([63, 91], 5), Theme::system(crate::model::theme::ColorScheme::Light));
    for (locale, direction) in [("ar", Direction::Rtl), ("ar-Latn", Direction::Ltr), ("en-Arab-u-nu-arab", Direction::Rtl)] {
        let prefs = SystemPreferences { locale: locale.into(), text_scale: 1.5, ..SystemPreferences::default() };
        let delta = tree.set_system_preferences(&prefs);
        assert!(delta.paint_dirty.contains(&tree.root()));
        assert_eq!(tree.text_style(tree.root()).direction, direction);
        assert!(tree.set_system_preferences(&prefs).paint_dirty.is_empty());
    }
    tree.apply_runtime(RuntimeOp::ThemeChanged(Box::new(Theme::system(crate::model::theme::ColorScheme::Dark))));
    let text = tree.text_style(tree.root());
    assert_eq!(text.direction, Direction::Rtl);
    assert_eq!(text.font_size, tree.theme().text_scale_of(crate::model::theme::Font::Body).size * 1.5);
}

#[test]
fn sparse_interaction_and_theme_changes_prune_over_ninety_percent_of_subtrees() {
    let mut tree = Tree::new(TreeId::new([63, 91], 1), Theme::system(crate::model::theme::ColorScheme::Light));
    let mut tx = tree.transaction();
    let group = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(group, authored(&[], &[], Some("sample")));
    tx.place(tree.node_ref(tree.root()), 0, group);
    for index in 0..100 {
        let branch = tx.create(NodeSpec::new(NodeContent::Box));
        tx.place(group, index, branch);
        for child in 0..10 {
            let leaf = tx.create(NodeSpec::new(NodeContent::Box));
            tx.place(branch, child, leaf);
        }
    }
    let target = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(target, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(
        target,
        authored(
            &[StyleProp::background(Some(ColorToken::Accent.into()))],
            &[
                (StyleCondition::GroupHover("sample"), vec![StyleProp::Width(42.into())]),
                (StyleCondition::Screen(Breakpoint::Medium), vec![StyleProp::Height(30.into())]),
                (StyleCondition::Responsive(ResponsiveBreakpoint::Small), vec![StyleProp::MinHeight(50.into())]),
                (StyleCondition::Touch, vec![StyleProp::MaxHeight(90.into())]),
                (StyleCondition::State(State::FOCUS_WITHIN), vec![StyleProp::Opacity(0.5)]),
                (StyleCondition::Dark, vec![StyleProp::border_color(ColorToken::Danger.into())]),
            ],
            None,
        ),
    );
    tx.place(group, 100, target);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [group, target] = [group, target].map(|node| receipt.node(node).unwrap());
    let full_visit = tree.subtree(group).count();
    let background = rgb(0x559123);
    let mut counts = Vec::new();

    for op in [
        RuntimeOp::SetState { node: group, state: State::HOVER, on: true },
        RuntimeOp::SetViewportContext { breakpoint: Breakpoint::Medium, width: 650.0, touch: true },
        RuntimeOp::SetFocus { node: Some(target), visible: true },
        RuntimeOp::ThemeChanged(Box::new(Theme::system(crate::model::theme::ColorScheme::Light).color(ColorToken::Accent, background))),
    ] {
        tree.style_visits = 0;
        tree.style_prunes = 0;
        tree.apply_runtime(op);
        assert!(tree.style_visits < full_visit / 10);
        counts.push((tree.style_visits, tree.style_prunes));
    }
    assert!(counts[0].1 > 90);
    assert!(counts[1].1 > 90);
    assert!(counts[3].1 > 90);
    assert_eq!(tree.layout_style(target).size.width, Some(LayoutLength::Px(42.0)));
    assert_eq!(tree.layout_style(target).size.height, Some(LayoutLength::Px(30.0)));
    assert_eq!(tree.layout_style(target).min_size.height, Some(LayoutLength::Px(50.0)));
    assert_eq!(tree.layout_style(target).max_size.height, Some(LayoutLength::Px(90.0)));
    assert_eq!(tree.visual(target).opacity, 0.5);
    assert_eq!(tree.visual(target).background, Some(background));

    tree.style_visits = 0;
    tree.style_prunes = 0;
    let mut tx = tree.transaction();
    let theme = tree.theme().clone().override_with(|theme| theme.scheme = ColorScheme::Dark);
    tx.change(tree.node_ref(group), NodeChange::Theme(Some(Box::new(theme))));
    tree.apply(tx.finish()).unwrap();
    counts.push((tree.style_visits, tree.style_prunes));
    assert!(tree.style_visits < full_visit / 10);
    assert!(tree.style_prunes > 90);
    assert_eq!(tree.visual(target).border, tree.theme().get(ColorToken::Danger));
    println!(
        "Style traversal baseline {full_visit} nodes in the group. Hover, viewport, focus, root token and scoped scheme (visited, pruned): {counts:?}"
    );
}

#[test]
fn bloom_tracks_reparenting_style_replacement_and_scoped_palettes() {
    const TARGET: ColorToken = ColorToken::custom("target");
    let mut tree = Tree::new(TreeId::new([63, 91], 2), Theme::system(crate::model::theme::ColorScheme::Light));
    let mut tx = tree.transaction();
    let before = tx.create(NodeSpec::new(NodeContent::Box));
    let after = tx.create(NodeSpec::new(NodeContent::Box));
    let styled = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(before, authored(&[], &[], Some("row")));
    tx.change(after, authored(&[], &[], Some("row")));
    tx.change(
        styled,
        authored(
            &[StyleProp::background(Some(TARGET.into()))],
            &[(StyleCondition::GroupHover("row"), vec![StyleProp::Width(63.into())])],
            None,
        ),
    );
    let root = tree.node_ref(tree.root());
    tx.place(root, 0, before);
    tx.place(root, 1, after);
    tx.place(before, 0, styled);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [before, after, styled] = [before, after, styled].map(|node| receipt.node(node).unwrap());
    assert_ne!(tree.nodes[before].style_bloom & sensitivity::group("row"), 0);

    let mut tx = tree.transaction();
    tx.place(tree.node_ref(after), 0, tree.node_ref(styled));
    tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.nodes[before].style_bloom & sensitivity::group("row"), 0);
    assert_ne!(tree.nodes[after].style_bloom & sensitivity::group("row"), 0);
    tree.apply_runtime(RuntimeOp::SetState { node: after, state: State::HOVER, on: true });
    assert_eq!(tree.layout_style(styled).size.width, Some(LayoutLength::Px(63.0)));

    let red = rgb(0xff0011);
    let scope = tree.theme().clone().color(TARGET, red);
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(after), NodeChange::Theme(Some(Box::new(scope))));
    tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.theme_at(styled).try_get(TARGET), Some(red));
    assert_eq!(tree.visual(styled).background, Some(red));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(styled), authored(&[], &[], None));
    tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.nodes[after].style_bloom & sensitivity::group("row"), 0);
    assert_eq!(tree.visual(styled).background, None);
}

#[test]
fn inherited_mutations_cross_unstyled_nodes_and_stop_at_explicit_overrides() {
    let mut tree = Tree::new(TreeId::new([63, 91], 4), Theme::system(crate::model::theme::ColorScheme::Light));
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let passthrough = tx.create(NodeSpec::new(NodeContent::Box));
    let blocked = tx.create(NodeSpec::new(NodeContent::Box));
    let inherited = tx.create(NodeSpec::new(NodeContent::Text("inherited".into())));
    let fixed = tx.create(NodeSpec::new(NodeContent::Text("fixed".into())));
    let active = rgb(0x995522);
    let permanent = rgb(0x446688);
    tx.change(parent, authored(&[], &[(StyleCondition::State(State::HOVER), vec![StyleProp::text_color(active.into())])], None));
    tx.change(blocked, authored(&[StyleProp::text_color(permanent.into())], &[], None));
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, passthrough);
    tx.place(parent, 1, blocked);
    tx.place(passthrough, 0, inherited);
    tx.place(blocked, 0, fixed);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [parent, inherited, fixed] = [parent, inherited, fixed].map(|node| receipt.node(node).unwrap());

    let delta = tree.apply_runtime(RuntimeOp::SetState { node: parent, state: State::HOVER, on: true });
    assert_eq!(tree.visual(inherited).text, active);
    assert_eq!(tree.visual(fixed).text, permanent);
    assert!(delta.paint_dirty.contains(&inherited));
    assert!(!delta.paint_dirty.contains(&fixed));
}

#[test]
fn equal_categories_share_handles_and_token_dependencies_remain_local() {
    const ROWS: usize = 1_000;
    const TOKEN: ColorToken = ColorToken::custom("row-text");
    let original = rgb(0x777799);
    let mut tree = Tree::new(TreeId::new([63, 91], 3), Theme::system(crate::model::theme::ColorScheme::Light).color(TOKEN, original));
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let mut rows = Vec::with_capacity(ROWS);
    for index in 0..ROWS {
        let row = tx.create(NodeSpec::new(NodeContent::Box));
        let text = if index == 0 { TOKEN.into() } else { original.into() };
        tx.change(row, authored(&[StyleProp::text_color(text), StyleProp::Width(36.into())], &[], None));
        tx.place(root, index, row);
        rows.push(row);
    }
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let rows: Vec<_> = rows.into_iter().map(|node| receipt.node(node).unwrap()).collect();
    let ids = tree.style_ids(rows[0]);
    assert_ne!(tree.style(rows[0]).unwrap().inherited.text, tree.style(rows[1]).unwrap().inherited.text);
    assert!(rows.iter().all(|&row| tree.style_ids(row) == ids));
    assert_eq!(tree.style_interner.len(), (2, 2, 1));

    let before = ROWS * size_of::<(LayoutStyle, Visual, TextStyle)>();
    let after = ROWS * size_of::<StyleIds>() + size_of::<(LayoutStyle, Visual, TextStyle)>();
    assert_eq!(size_of::<StyleIds>(), 12);
    assert!(before > after * 10);

    let changed = rgb(0x000012);
    let delta =
        tree.apply_runtime(RuntimeOp::ThemeChanged(Box::new(Theme::system(crate::model::theme::ColorScheme::Light).color(TOKEN, changed))));
    assert_eq!(tree.visual(rows[0]).text, changed);
    assert_eq!(tree.visual(rows[1]).text, original);
    let changed_ids = tree.style_ids(rows[0]);
    assert_eq!(changed_ids.layout, ids.layout);
    assert_eq!(changed_ids.text, ids.text);
    assert_ne!(changed_ids.visual, ids.visual);
    assert!(!delta.layout_dirty.contains(&rows[0]));
    assert!(delta.paint_dirty.contains(&rows[0]));
    assert!(!delta.paint_dirty.contains(&rows[1]));
    assert_eq!(tree.style_interner.len(), (2, 3, 1));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(rows[0]), Retirement::Destroy);
    tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.style_interner.len(), (2, 2, 1));
}

#[test]
fn static_preset_cache_reuses_the_three_handles_and_respects_state() {
    use crate::model::style::{ColorTarget, Length};
    static VISUAL: [StyleProp; 1] = [StyleProp::color_token(ColorTarget::Background, ColorToken::Surface)];
    static HOVER: [StyleProp; 1] = [StyleProp::color_token(ColorTarget::Background, ColorToken::FillHover)];
    static PRESET: CompiledStyle = CompiledStyle::new(
        [CompiledStyle::fingerprint("width"), CompiledStyle::fingerprint("surface"), CompiledStyle::fingerprint("caption")],
        &[StyleProp::Width(Length::Px(36.0))],
        &VISUAL,
        &[StyleProp::FontSize(crate::model::style::FontSize::Token(crate::model::theme::Font::Caption))],
        &[(StyleCondition::State(State::HOVER), &HOVER)],
    );
    let mut tree = Tree::new(TreeId::new([63, 92], 1), Theme::system(crate::model::theme::ColorScheme::Light));
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let [first, second] = [0, 1].map(|index| {
        let row = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(row, NodeChange::Style(Box::new(AuthoredStyle { compiled: Some(&PRESET), ..Default::default() })));
        tx.place(root, index, row);
        row
    });
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [first, second] = [first, second].map(|row| receipt.node(row).unwrap());
    let original = tree.style_ids(first);
    assert_eq!(tree.style_ids(second), original);
    assert_eq!(tree.compiled_styles.hits, 1);
    assert_eq!(tree.text_style(first).letter_spacing, tree.theme().text_scale_of(crate::model::theme::Font::Caption).tracking);

    let delta = tree.apply_runtime(RuntimeOp::SetState { node: first, state: State::HOVER, on: true });
    let hovered = tree.style_ids(first);
    assert_eq!(hovered.layout, original.layout);
    assert_eq!(hovered.text, original.text);
    assert_ne!(hovered.visual, original.visual);
    assert!(delta.paint_dirty.contains(&first));
    assert!(!delta.layout_dirty.contains(&first));
    tree.apply_runtime(RuntimeOp::SetState { node: first, state: State::HOVER, on: false });
    assert_eq!(tree.style_ids(first), original);
    assert_eq!(tree.compiled_styles.hits, 2);
}

#[test]
fn geometry_typography_and_scroll_policy_have_independent_invalidation() {
    use crate::model::scroll::{ScrollAnchorPolicy, ScrollAxes, ScrollPolicy};
    let mut tree = Tree::new(TreeId::new([63, 92], 2), Theme::system(crate::model::theme::ColorScheme::Light));
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    let declarations = |width, weight, anchor| {
        authored(
            &[
                StyleProp::Width(crate::model::style::Length::Px(width)),
                StyleProp::FontWeight(weight),
                StyleProp::scroll_policy(ScrollPolicy { axes: ScrollAxes::Y, anchor, ..Default::default() }),
            ],
            &[],
            None,
        )
    };
    tx.change(node, declarations(36.0, 400, ScrollAnchorPolicy::None));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    let original = tree.style_ids(node);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), declarations(40.0, 400, ScrollAnchorPolicy::None));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let resized = tree.style_ids(node);
    assert_ne!(resized.layout, original.layout);
    assert_eq!((resized.visual, resized.text), (original.visual, original.text));
    assert!(delta.layout_dirty.contains(&node));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), declarations(40.0, 500, ScrollAnchorPolicy::None));
    tree.apply(tx.finish()).unwrap();
    let typography = tree.style_ids(node);
    assert_ne!(typography.text, resized.text);
    assert_eq!((typography.layout, typography.visual), (resized.layout, resized.visual));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), declarations(40.0, 500, ScrollAnchorPolicy::MaintainFirstVisible));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.style_ids(node), typography);
    assert!(delta.scroll_dirty.contains(&node));
    assert!(!delta.layout_dirty.contains(&node));
}

#[test]
fn retained_conditions_follow_platform_state_and_scoped_preview() {
    let mut tree = Tree::new(TreeId::new([63, 92], 3), Theme::system(ColorScheme::Light));
    let mut tx = tree.transaction();
    let scope = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(tree.root()), 0, scope);
    tx.change(scope, NodeChange::InputModePreview(false));
    let [normal, preview] = [tree.node_ref(tree.root()), scope.into()].map(|parent| {
        let control = tx.create(NodeSpec::new(NodeContent::Box));
        tx.place(parent, 0, control);
        tx.change(
            control,
            authored(
                &[],
                &[
                    (StyleCondition::Pointer, vec![StyleProp::Width(24.into())]),
                    (StyleCondition::Touch, vec![StyleProp::Width(44.into())]),
                    (StyleCondition::Terminal, vec![StyleProp::Height(1.into())]),
                    (StyleCondition::TerminalLogicalPixels, vec![StyleProp::Height(16.into())]),
                    (StyleCondition::InactiveWindow, vec![StyleProp::Opacity(0.74)]),
                    (StyleCondition::InactiveState(State::CHECKED), vec![StyleProp::Opacity(0.6)]),
                ],
                None,
            ),
        );
        control
    });
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [scope, normal, preview] = [scope, normal, preview].map(|node| receipt.node(node).unwrap());
    let width = |tree: &Tree, node| tree.layout_style(node).size.width;
    tree.apply_runtime(RuntimeOp::SetInputMode { touch: true });
    assert_eq!(width(&tree, normal), Some(LayoutLength::Px(44.0)));
    assert_eq!(width(&tree, preview), Some(LayoutLength::Px(24.0)));
    tree.apply_runtime(RuntimeOp::SetViewportContext { breakpoint: Breakpoint::Medium, width: 700.0, touch: false });
    assert_eq!(width(&tree, normal), Some(LayoutLength::Px(44.0)));
    tree.apply_runtime(RuntimeOp::SetInputMode { touch: false });
    assert_eq!(width(&tree, normal), Some(LayoutLength::Px(24.0)));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(scope), NodeChange::InputModePreview(true));
    tree.apply(tx.finish()).unwrap();
    assert_eq!(width(&tree, preview), Some(LayoutLength::Px(44.0)));
    tree.apply_runtime(RuntimeOp::SetWindowActive(false));
    assert_eq!(tree.visual(normal).opacity, 0.74);
    tree.apply_runtime(RuntimeOp::SetState { node: normal, state: State::CHECKED, on: true });
    assert_eq!(tree.visual(normal).opacity, 0.6);
    tree.apply_runtime(RuntimeOp::SetWindowActive(true));
    assert_eq!(tree.visual(normal).opacity, 1.0);

    for (theme, height) in [
        (Theme::terminal(ColorScheme::Light), Some(LayoutLength::Px(1.0))),
        (Theme::terminal_logical_pixels(ColorScheme::Light), Some(LayoutLength::Px(16.0))),
        (Theme::system(ColorScheme::Light), None),
    ] {
        tree.apply_runtime(RuntimeOp::ThemeChanged(Box::new(theme)));
        assert_eq!(tree.layout_style(normal).size.height, height);
        assert_eq!(tree.layout_style(preview).size.height, height);
    }
}

#[test]
fn hairline_scale_invalidates_cached_presets_and_inherited_text() {
    use crate::model::style::{FontSize, LineHeight, hairline};

    static PRESET: CompiledStyle = CompiledStyle::new(
        [0; 3],
        &[StyleProp::BorderStart(hairline()), StyleProp::PaddingTop(hairline())],
        &[StyleProp::RingWidth(hairline()), StyleProp::RingOffset(hairline())],
        &[StyleProp::FontSize(FontSize::Len(hairline())), StyleProp::LineHeight(LineHeight::Len(hairline()))],
        &[],
    );
    let mut tree = Tree::new(TreeId::new([63, 92], 3), Theme::system(ColorScheme::Light));
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Text("hairline".into())));
    let plain = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(parent, NodeChange::Style(Box::new(AuthoredStyle { compiled: Some(&PRESET), ..Default::default() })));
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, child);
    tx.place(tree.node_ref(tree.root()), 1, plain);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [parent, child, plain] = [parent, child, plain].map(|node| receipt.node(node).unwrap());

    for scale in [2.0, 3.0, 1.0, 2.0] {
        let delta = tree.apply_runtime(RuntimeOp::SetViewportScale(scale));
        let width = 1.0 / scale;
        let style = tree.layout_style(parent);
        assert_eq!(style.border.left, LayoutLength::Px(width));
        assert_eq!(style.padding.top, LayoutLength::Px(width));
        let ring = tree.visual(parent).ring.unwrap();
        assert_eq!((ring.width, ring.offset), (width, width));
        let text = tree.text_style(child);
        assert_eq!((text.font_size, text.line_height), (width, width));
        assert!(delta.layout_dirty.contains(&parent));
        assert!(delta.paint_dirty.contains(&parent));
        assert!(!delta.layout_dirty.contains(&plain));
    }
    assert_eq!(tree.compiled_styles.hits, 2);
}
