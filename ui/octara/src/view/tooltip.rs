//! The shared window overlay for authored hover tooltips.

use super::control::{OverlayBinding, mount_portal, next_region};
use super::{El, NodeHandle, Styled, hstack, spacing_steps, text};
use octara_core::model::{
    geometry::Placement,
    motion::{Animation, Transition},
    overlay::AnchorTarget,
    semantic::SemanticRole,
    theme::{ColorToken, Font, Material, RadiusToken},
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
                        cx.retire(node, Retirement::Exit);
                    }
                    cx.retire_scope(scope);
                }
                let Some(surface) = surface else { return };
                let Some(tip) = cx.build(|build| build.sample(tooltip)) else { return };
                let Some(owner) = cx.live_node(tip.node) else { return };
                active = Some(cx.with_scope(|cx| {
                    let view = match &mut render {
                        Some(render) => cx.build(|build| render(build, &tip)),
                        None => hstack()
                            .max_width(spacing_steps(70.0))
                            .padding(crate::Edges::horizontal(spacing_steps(2.0)))
                            .padding(crate::Edges::vertical(spacing_steps(1.0)))
                            .corner_radius(RadiusToken::Medium)
                            .material(Material::GlassRegular)
                            .animation(Animation::snappy())
                            .child(
                                text(move |read: &mut ReadCx<'_>| read.get(tooltip).map_or_else(String::new, |tip| tip.text.to_string()))
                                    .foreground(ColorToken::Label)
                                    .font(Font::Subheadline),
                            ),
                    }
                    .transition(Transition::asymmetric(
                        octara_core::model::motion::TransitionPhase::new(
                            Animation::fade(0.12),
                            1.0,
                            octara_core::model::motion::TransitionOffset::None,
                        ),
                        octara_core::model::motion::TransitionPhase::new(
                            Animation::fade(0.08),
                            1.0,
                            octara_core::model::motion::TransitionOffset::None,
                        ),
                    ))
                    .semantic_role(SemanticRole::Status)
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
