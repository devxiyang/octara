//! The shared window overlay for authored hover tooltips.

use super::control::{OverlayBinding, mount_portal, next_region};
use super::{El, NodeHandle, Styled, el, sp, text};
use octara_core::model::{
    geometry::{Placement, Vec2},
    motion::FlipMode,
    overlay::AnchorTarget,
    semantics::Role,
    theme::{ColorToken, FontSizeToken, RadiusToken},
};
use octara_core::runtime::{BuildCx, HoveredTooltip, MountCx, ReadCx, ScopeId};
use octara_core::tree::{NodeChange, NodeFlags, NodeRef, Retirement, transaction::OverlaySpec};

type RenderTooltip = Box<dyn FnMut(&mut BuildCx<'_>, &HoveredTooltip) -> El>;

/// A window's shared tooltip renderer. The portal inherits from the hovered node.
#[derive(Default)]
pub struct WindowTooltipLayer(Option<RenderTooltip>);

#[derive(Clone, PartialEq, Eq)]
enum Surface {
    Single(HoveredTooltip),
    Group(&'static str),
}

impl WindowTooltipLayer {
    pub fn new(render: impl FnMut(&mut BuildCx<'_>, &HoveredTooltip) -> El + 'static) -> Self {
        Self(Some(Box::new(render)))
    }

    pub(crate) fn mount(self, cx: &mut MountCx<'_>) {
        let Self(mut render) = self;
        let shared = render.is_none();
        let tooltip = cx.build(|build| build.hovered_tooltip());
        let order = next_region();
        let mut active: Option<(ScopeId, NodeHandle)> = None;
        cx.structure(
            move |read| {
                read.get(tooltip).map(|tip| match tip.group {
                    Some(group) if shared => Surface::Group(group),
                    _ => Surface::Single(tip),
                })
            },
            move |cx, surface| {
                if let Some((scope, handle)) = active.take() {
                    if let Some(NodeRef::Existing { id, .. }) = cx.resolve_node(handle)
                        && let Some(node) = cx.live_node(id)
                    {
                        cx.retire(node, Retirement::Destroy);
                    }
                    cx.retire_scope(scope);
                }
                let Some(surface) = surface else { return };
                let Some(tip) = cx.build(|build| build.sample(tooltip)) else { return };
                let Some(owner) = cx.live_node(tip.node) else { return };
                active = Some(cx.with_scope(|cx| {
                    let view = match &mut render {
                        Some(render) => cx.build(|build| render(build, &tip)),
                        None => el()
                            .max_w(sp(70.0))
                            .px_2()
                            .py_1()
                            .rounded(RadiusToken::Md)
                            .border(1)
                            .border_color(ColorToken::Border)
                            .glass_regular()
                            .motion_snappy()
                            .flip_mode(FlipMode::Clip)
                            .enter_from(0.96, Vec2::new(0.0, 4.0))
                            .child(
                                text(move |read: &mut ReadCx<'_>| read.get(tooltip).map_or_else(String::new, |tip| tip.text.to_string()))
                                    .text_color(ColorToken::Text)
                                    .text_size(FontSizeToken::Sm),
                            ),
                    }
                    .role(Role::Tooltip)
                    .flags(NodeFlags::INERT)
                    .select_none();
                    let placement = Placement::ABOVE.fit(true);
                    let mut overlay = OverlayBinding {
                        spec: OverlaySpec {
                            target: Some((AnchorTarget::Node(owner), placement)),
                            mount: Some((owner, order)),
                            ..Default::default()
                        },
                        target: None,
                    };
                    if matches!(surface, Surface::Group(_)) {
                        let tree = cx.tree_id();
                        overlay.target = Some(Box::new(move |read, mut spec| {
                            if let Some(tip) = read.get(tooltip) {
                                let owner = NodeRef::Existing { id: tip.node, tree };
                                spec.target = Some((AnchorTarget::Node(owner), placement));
                                spec.mount = Some((owner, order));
                            }
                            NodeChange::Overlay(spec)
                        }));
                    }
                    mount_portal(cx, view, None, overlay)
                }));
            },
        );
    }
}
