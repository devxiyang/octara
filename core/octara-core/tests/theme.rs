use octara_core::model::style::{FontSize, Length, LineHeight, Radius, StyleCondition, StyleProp};
use octara_core::model::theme::{Color, ColorScheme, ColorToken, Fill, Font, RadiusToken, TextScale, Theme, rgb};
use octara_core::tree::transaction::OverlaySpec;
use octara_core::tree::{NodeChange, NodeContent, NodeFlags, NodeSpec, Retirement, RuntimeOp, Tree, TreeId, tables::AuthoredStyle};

fn scope(theme: Theme) -> NodeChange {
    NodeChange::Theme(Some(Box::new(theme)))
}

fn accent_style() -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle {
        base: [
            StyleProp::PaddingLeft(Length::Spacing(2.0)),
            StyleProp::RadiusTopLeft(Radius::Token(RadiusToken::Medium)),
            StyleProp::RadiusTopRight(Radius::Token(RadiusToken::Medium)),
            StyleProp::RadiusBottomRight(Radius::Token(RadiusToken::Medium)),
            StyleProp::RadiusBottomLeft(Radius::Token(RadiusToken::Medium)),
            StyleProp::background(Some(Fill::Solid(ColorToken::Accent.alpha(0.5)))),
        ]
        .into_iter()
        .collect(),
        overrides: [
            (StyleCondition::Dark, vec![StyleProp::text_color(ColorToken::Info.into())]),
            (StyleCondition::Light, vec![StyleProp::text_color(ColorToken::Label.into())]),
        ]
        .into_iter()
        .collect(),
        ..AuthoredStyle::default()
    }))
}

#[test]
fn scope_changes_follow_subtrees_and_keep_replacement_themes_local() {
    let mut tree = Tree::new(TreeId::new([7, 1], 1), Theme::system(octara_core::model::theme::ColorScheme::Light));
    let root = tree.node_ref(tree.root());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let nested = tx.create(NodeSpec::new(NodeContent::Box));
    let replacement = tx.create(NodeSpec::new(NodeContent::Box));
    let sibling = tx.create(NodeSpec::new(NodeContent::Box));
    let red = rgb(0xb62125);
    let parent_theme = Theme::system(ColorScheme::Dark).color(ColorToken::Accent, red).spacing(8.0).radius(RadiusToken::Medium, 12.0);
    tx.change(parent, scope(parent_theme.clone()));
    tx.change(nested, scope(parent_theme.spacing(2.0)));
    tx.change(replacement, scope(Theme::system(ColorScheme::Light).spacing(3.0)));
    for node in [child, nested, replacement, sibling] {
        tx.change(node, accent_style());
    }
    tx.place(root, 0, parent);
    tx.place(root, 1, sibling);
    tx.place(parent, 0, child);
    tx.place(parent, 1, nested);
    tx.place(parent, 2, replacement);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [parent, child, nested, replacement, sibling] =
        [parent, child, nested, replacement, sibling].map(|node| receipt.node(node).unwrap());

    assert_eq!(tree.theme_at(child).scheme, ColorScheme::Dark);
    assert_eq!(tree.visual(child).text, tree.theme_at(parent).get(ColorToken::Info));
    assert_eq!(tree.visual(child).background, Some(red.with_alpha(0.5)));
    assert_eq!(tree.visual(child).radius, [12.0; 4]);
    assert_eq!(tree.layout_style(child).padding.left, Length::Px(16.0).resolved(tree.theme()).unwrap());
    assert_eq!(tree.theme_at(nested).get(ColorToken::Accent), red);
    assert_eq!(tree.theme_at(nested).metrics.spacing, 2.0);
    assert_eq!(tree.theme_at(replacement).scheme, ColorScheme::Light);
    assert_eq!(tree.theme_at(replacement).metrics.spacing, 3.0);
    assert!(std::ptr::eq(tree.theme_at(sibling), tree.theme()));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(parent), NodeChange::Theme(None));
    tx.change(tree.node_ref(nested), scope(Theme::system(ColorScheme::Light).spacing(2.0)));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(std::ptr::eq(tree.theme_at(child), tree.theme()));
    assert_eq!(tree.visual(child).text, tree.theme().get(ColorToken::Label));
    assert_eq!(tree.visual(child).radius, [6.0; 4]);
    assert_eq!(tree.theme_at(nested).scheme, ColorScheme::Light);
    assert_eq!(tree.theme_at(nested).metrics.spacing, 2.0);
    assert!(delta.paint_dirty.contains(&child));
    assert!(delta.paint_dirty.contains(&nested));
    assert!(!delta.paint_dirty.contains(&replacement));
    assert!(!delta.paint_dirty.contains(&sibling));

    let mut tx = tree.transaction();
    tx.place(tree.node_ref(replacement), 0, tree.node_ref(nested));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.theme_at(nested).metrics.spacing, 2.0);
    assert_eq!(tree.theme_at(nested).scheme, ColorScheme::Light);
    assert!(!delta.paint_dirty.contains(&nested));

    let blue = rgb(0x2255aa);
    let dark = Theme::system(octara_core::model::theme::ColorScheme::Dark).color(ColorToken::Accent, blue);
    tree.apply_runtime(RuntimeOp::ThemeChanged(Box::new(dark)));
    assert_eq!(tree.visual(child).background, Some(blue.with_alpha(0.5)));
    assert_eq!(tree.visual(sibling).background, Some(blue.with_alpha(0.5)));
    assert_eq!(
        tree.visual(nested).background,
        Some(Theme::system(octara_core::model::theme::ColorScheme::Light).get(ColorToken::Accent).with_alpha(0.5))
    );
}

#[test]
fn token_typography_inherits_and_resolves_inside_the_current_scope() {
    let mut tree = Tree::new(TreeId::new([7, 1], 2), Theme::system(octara_core::model::theme::ColorScheme::Light).line_height(1.5));
    let root = tree.node_ref(tree.root());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let token = tx.create(NodeSpec::new(NodeContent::Text("token".into())));
    let numeric = tx.create(NodeSpec::new(NodeContent::Text("numeric".into())));
    let explicit = tx.create(NodeSpec::new(NodeContent::Text("explicit".into())));
    let scoped = tx.create(NodeSpec::new(NodeContent::Text("scoped".into())));
    let style = |declarations: &[StyleProp]| {
        NodeChange::Style(Box::new(AuthoredStyle { base: declarations.iter().cloned().collect(), ..AuthoredStyle::default() }))
    };
    tx.change(parent, style(&[StyleProp::FontSize(Font::Subheadline.into())]));
    tx.change(numeric, style(&[StyleProp::FontSize(FontSize::Len(Length::Px(14.0)))]));
    tx.change(explicit, style(&[StyleProp::LineHeight(LineHeight::Relative(2.0)), StyleProp::FontSize(Font::Subheadline.into())]));
    tx.change(scoped, scope(Theme::system(ColorScheme::Dark).text_scale(Font::Subheadline, TextScale::new(13.0, 19.0))));
    tx.place(root, 0, parent);
    for (index, node) in [token, numeric, explicit, scoped].into_iter().enumerate() {
        tx.place(parent, index, node);
    }
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    assert_ne!(tree.visual(receipt.node(token).unwrap()).text, Color::TRANSPARENT);
    let [token, numeric, explicit, scoped] = [token, numeric, explicit, scoped].map(|node| tree.text_style(receipt.node(node).unwrap()));
    let sem = Theme::default().text_scale_of(Font::Subheadline);
    assert_eq!((token.font_size, token.line_height), (sem.size, sem.line_height));
    assert_eq!((numeric.font_size, numeric.line_height), (14.0, 21.0));
    assert_eq!((explicit.font_size, explicit.line_height), (sem.size, sem.size * 2.0));
    assert_eq!((scoped.font_size, scoped.line_height), (13.0, 19.0));
}

#[test]
fn portal_inherits_from_its_owner_and_refreshes_nested_scopes_after_reparenting() {
    use octara_core::model::{geometry::Placement, overlay::AnchorTarget};

    let mut tree = Tree::new(TreeId::new([7, 1], 3), Theme::system(octara_core::model::theme::ColorScheme::Light));
    let mut tx = tree.transaction();
    let owner = tx.create(NodeSpec::new(NodeContent::Box));
    let anchor = tx.create(NodeSpec::new(NodeContent::Box));
    let portal = tx.create(NodeSpec::new(NodeContent::Box));
    let nested = tx.create(NodeSpec::new(NodeContent::Text("Nested".into())));
    let mount = |owner, anchor| {
        NodeChange::Overlay(OverlaySpec {
            mount: Some((owner, 1)),
            target: Some((AnchorTarget::Node(anchor), Placement::BELOW)),
            ..Default::default()
        })
    };
    let style = |base| NodeChange::Style(Box::new(AuthoredStyle { base, ..Default::default() }));
    let dark = scope(Theme::system(ColorScheme::Dark));
    tx.change(owner, dark);
    tx.change(owner, style([StyleProp::FontSize(FontSize::Len(Length::Px(22.0)))].into_iter().collect()));
    tx.change(portal, mount(owner.into(), anchor.into()));
    tx.change(nested, NodeChange::Overlay(OverlaySpec { mount: Some((portal.into(), 2)), ..Default::default() }));
    tx.change(nested, accent_style());
    tx.place(tree.node_ref(tree.root()), 0, owner);
    tx.place(tree.node_ref(tree.root()), 1, anchor);
    tx.place(tree.node_ref(tree.overlay_root()), 0, portal);
    tx.place(tree.node_ref(tree.overlay_root()), 1, nested);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [owner, anchor, portal, nested] = [owner, anchor, portal, nested].map(|id| receipt.node(id).unwrap());

    assert_eq!(tree.physical_parent(portal), Some(tree.overlay_root()));
    assert_eq!(tree.logical_parent(portal), Some(owner));
    assert_eq!(tree.logical_parent(nested), Some(portal));
    assert_eq!(tree.theme_at(nested).scheme, ColorScheme::Dark);
    assert_eq!(tree.visual(nested).text, tree.theme_at(nested).get(ColorToken::Info));
    assert_eq!(tree.text_style(nested).font_size, 22.0);
    assert!(tree.validate_integrity().is_ok());

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(anchor), NodeChange::Disabled(true));
    tx.change(tree.node_ref(owner), scope(Theme::system(ColorScheme::Light)));
    let (_, changed) = tree.apply(tx.finish()).unwrap();
    assert!(tree.is_interactive(nested));
    assert_eq!(tree.theme_at(nested).scheme, ColorScheme::Light);
    assert!(changed.paint_dirty.contains(&nested));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(portal), mount(tree.node_ref(anchor), tree.node_ref(owner)));
    let (_, changed) = tree.apply(tx.finish()).unwrap();
    assert_eq!(tree.logical_parent(portal), Some(anchor));
    assert_eq!(tree.text_style(nested).font_size, tree.text_style(anchor).font_size);
    assert!(changed.layout_dirty.contains(&nested));
    assert!(!tree.is_interactive(nested));
    assert!(tree.validate_integrity().is_ok());

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(anchor), NodeChange::Disabled(false));
    tx.change(tree.node_ref(anchor), NodeChange::Flags(NodeFlags::INERT));
    tree.apply(tx.finish()).unwrap();
    assert!(!tree.is_interactive(nested));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(anchor), Retirement::Destroy);
    tree.apply(tx.finish()).unwrap();
    assert!(tree.node(owner).is_some());
    assert!(tree.node(portal).is_none());
    assert!(tree.node(nested).is_none());
    assert!(tree.validate_integrity().is_ok());
}
