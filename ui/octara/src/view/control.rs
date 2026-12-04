//! View regions whose factories run in explicit child scopes.

use super::style::{Styled, fraction};
use super::{Component, El, IntoView, Kind, NodeHandle, Prop, Target, View, el::build_el, hstack};
use octara_core::model::{CacheLine, geometry::Placement, overlay::AnchorTarget, style::Position};
use octara_core::runtime::{BuildCx, MountCx, ReadCx, ScopeId};
use octara_core::tree::{NodeChange, NodeRef, Retirement, transaction::OverlaySpec};
use std::{
    fmt::Display,
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) fn next_region() -> u64 {
    static NEXT: CacheLine<AtomicU64> = CacheLine(AtomicU64::new(1));
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)).expect("region identifier exhausted")
}

/// Builds one child scope with its own state and cleanup lifetime.
#[track_caller]
pub fn scope<V: IntoView + 'static>(key: impl Display, factory: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> View {
    scoped_view(Some(key.to_string()), Box::new(move |cx| factory(cx).into_view()))
}

/// Builds one anonymous child scope with its own state and cleanup lifetime.
#[track_caller]
pub fn scoped<V: IntoView + 'static>(factory: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> View {
    scoped_view(None, Box::new(move |cx| factory(cx).into_view()))
}

#[inline(never)]
fn scoped_view(key: Option<String>, factory: ScopeContent) -> View {
    View::region(move |cx, target| {
        with_branch_scope(cx, key.as_deref(), |cx| {
            let view = cx.build(factory);
            target.mount(cx, view);
        });
    })
}

/// Mounts the content while the tracked predicate is true and honors visible exit motion.
/// Each activation owns fresh state.
#[track_caller]
pub fn show<V: IntoView + 'static>(
    mut condition: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
    mut factory: impl FnMut(&mut BuildCx<'_>) -> V + 'static,
) -> View {
    switch(Box::new(move |r| condition(r).then_some(())), |_| None, Box::new(move |cx, _| factory(cx).into_view()), Retirement::VisibleExit)
}

/// Retains a branch while its key is unchanged and creates a fresh child scope on a key change.
#[track_caller]
pub fn keyed<K: Display + PartialEq + 'static, V: IntoView + 'static>(
    mut key: impl FnMut(&mut ReadCx<'_>) -> K + 'static,
    mut factory: impl FnMut(&mut BuildCx<'_>, &K) -> V + 'static,
) -> View {
    switch(
        Box::new(move |r| Some(key(r))),
        |key: &K| Some(key.to_string()),
        Box::new(move |cx, key| factory(cx, key).into_view()),
        Retirement::Destroy,
    )
}

/// Retains the fallback scope while successive keys produce no view.
#[doc(hidden)]
pub fn keyed_or_else<K: Display + PartialEq + 'static, V: IntoView + 'static>(
    key: impl FnMut(&mut ReadCx<'_>) -> K + 'static,
    mut factory: impl FnMut(&mut BuildCx<'_>, &K) -> Option<V> + 'static,
    mut fallback: impl FnMut(&mut BuildCx<'_>) -> V + 'static,
) -> View {
    View::region(move |cx, target| {
        let mut active: Option<(ScopeId, bool)> = None;
        cx.with_scope(|cx| {
            cx.structure(key, move |cx, key| {
                let retire = |cx: &mut MountCx<'_>, scope| {
                    target.remove(cx, Retirement::Destroy);
                    cx.retire_scope(scope);
                };
                let (candidate, mounted) = cx.with_named_scope(&key.to_string(), |cx| {
                    let Some(view) = cx.build(|b| factory(b, key)) else { return false };
                    if let Some((scope, _)) = active.take() {
                        retire(cx, scope);
                    }
                    target.mount(cx, view.into_view());
                    true
                });
                if mounted {
                    active = Some((candidate, false));
                    return;
                }
                cx.retire_scope(candidate);
                if active.is_some_and(|(_, is_fallback)| is_fallback) {
                    return;
                }
                if let Some((scope, _)) = active.take() {
                    retire(cx, scope);
                }
                let (scope, ()) = cx.with_scope(|cx| {
                    let view = cx.build(&mut fallback);
                    target.mount(cx, view.into_view());
                });
                active = Some((scope, true));
            });
        });
    })
}

#[inline(never)]
fn switch<K: PartialEq + 'static>(
    key: BranchKey<K>,
    name: fn(&K) -> Option<String>,
    mut factory: BranchContent<K>,
    retirement: Retirement,
) -> View {
    View::region(move |cx, target| {
        let mut active = None;
        let mut exiting = Vec::new();
        cx.with_scope(|cx| {
            cx.structure(key, move |cx, key| {
                if let Some(previous) = active.take() {
                    exiting = target.remove(cx, retirement);
                    cx.retire_scope(previous);
                }
                if let Some(key) = key {
                    for node in exiting.drain(..) {
                        cx.cancel_exit(node);
                    }
                    active = Some(mount_branch(cx, &target, name(key).as_deref(), &mut |cx| factory(cx, key)));
                }
            })
        });
    })
}

fn with_branch_scope(cx: &mut MountCx<'_>, name: Option<&str>, build: impl FnOnce(&mut MountCx<'_>)) -> ScopeId {
    let (scope, ()) = match name {
        Some(name) => cx.with_named_scope(name, build),
        None => cx.with_scope(build),
    };
    scope
}

#[inline(never)]
fn mount_branch(cx: &mut MountCx<'_>, target: &Target, name: Option<&str>, factory: &mut dyn FnMut(&mut BuildCx<'_>) -> View) -> ScopeId {
    with_branch_scope(cx, name, |cx| {
        let view = cx.build(factory);
        target.mount(cx, view);
    })
}

type Open = Box<dyn FnMut(&mut ReadCx<'_>) -> bool>;
type Content = Box<dyn FnMut(&mut BuildCx<'_>) -> View>;
type ScopeContent = Box<dyn FnOnce(&mut BuildCx<'_>) -> View>;
type BranchKey<K> = Box<dyn FnMut(&mut ReadCx<'_>) -> Option<K>>;
type BranchContent<K> = Box<dyn FnMut(&mut BuildCx<'_>, &K) -> View>;

type TargetBinding = Box<dyn FnMut(&mut ReadCx<'_>, OverlaySpec) -> NodeChange>;

pub(crate) struct OverlayBinding {
    pub spec: OverlaySpec,
    pub target: Option<TargetBinding>,
}

pub(crate) struct Portal {
    placement: Option<Placement>,
    target: Option<Prop<Option<AnchorTarget>>>,
    direct: bool,
    open: Open,
    content: Content,
}

impl Portal {
    pub(crate) fn new<V: IntoView + 'static>(
        placement: Option<Placement>,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        mut content: impl FnMut(&mut BuildCx<'_>) -> V + 'static,
    ) -> Self {
        Self { placement, target: None, direct: false, open: Box::new(open), content: Box::new(move |cx| content(cx).into_view()) }
    }

    pub(crate) fn part(
        placement: Option<Placement>,
        target: Option<Prop<Option<AnchorTarget>>>,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> Self {
        Self { target: target.filter(|target| !matches!(target, Prop::Static(None))), direct: true, ..Self::new(placement, open, content) }
    }

    pub(crate) fn mount(self, cx: &mut MountCx<'_>, owner: NodeHandle, component: Option<Component>) {
        let Self { placement, target, direct, open, mut content } = self;
        let target = target.map(|mut target| {
            cx.build(|b| {
                b.memo(move |read| match &mut target {
                    Prop::Static(value) => *value,
                    Prop::Dyn(value) => value(read),
                })
            })
        });
        let mut active: Option<(_, NodeHandle)> = None;
        let order = next_region();
        cx.structure(open, move |cx, &open| {
            if let Some((scope, node)) = active.take() {
                if let Some(node) = cx.resolve_node(node) {
                    cx.retire(node, Retirement::VisibleExit);
                }
                cx.retire_scope(scope);
            }
            if open {
                active = Some(cx.with_scope(|cx| {
                    let view = cx.build(&mut content);
                    let owner_node = cx.resolve_node(owner).expect("mounted portal owner");
                    let overlay = OverlaySpec {
                        target: placement.map(|placement| (AnchorTarget::Node(owner_node), placement)),
                        mount: Some((owner_node, order)),
                        ..Default::default()
                    };
                    let element = if direct {
                        let Kind::Element(element) = view.kind else { unreachable!("a portal part returns an element") };
                        element
                    } else {
                        let mut element = hstack().child(view);
                        if placement.is_none() {
                            element = element.position(Position::Absolute).inset(0).size(fraction(1.0));
                        }
                        element
                    };
                    let overlay = OverlayBinding {
                        spec: overlay,
                        target: target.map(|target| {
                            let tree = cx.tree_id();
                            Box::new(move |read: &mut ReadCx<'_>, mut spec: OverlaySpec| {
                                let (_, placement) = spec.target.expect("target bindings have a placement");
                                let owner = read.resolve_node(owner).expect("mounted portal owner");
                                let target = read.get(target).map_or_else(
                                    || AnchorTarget::Node(owner),
                                    |target| target.map_node(|id| NodeRef::Existing { tree, id }),
                                );
                                spec.target = Some((target, placement));
                                spec.mount = Some((owner, order));
                                NodeChange::Overlay(spec)
                            }) as TargetBinding
                        }),
                    };
                    mount_portal(cx, element, component, overlay)
                }));
            }
        });
    }
}

pub(crate) fn mount_portal(cx: &mut MountCx<'_>, element: El, component: Option<Component>, overlay: OverlayBinding) -> NodeHandle {
    let node = build_el(cx, element, component, None, Some(overlay));
    cx.place(cx.overlay_root(), usize::MAX, node);
    cx.retain_node(node)
}
