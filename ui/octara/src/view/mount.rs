//! Streams element content, properties, and callbacks into a mount transaction.

use super::super::{
    Component,
    control::OverlayBinding,
    mount_children,
    prop::{Prop, bind},
    text::{TextContent, mount_buffer, resolve_image_source},
};
use super::{Content, EditorContent, El, HotProps, Semantics, StyleEntry};
use octara_core::model::{
    geometry::LayoutBox,
    image::ImageSource,
    motion::Animation,
    paint::{Canvas, ObjectFit, PaintInput, PaintMount, PaintProgram},
    style::{CompiledStyle, StyleCondition, StyleProp},
};
use octara_core::runtime::{MountCx, ReadCx};
use octara_core::tree::{
    NodeChange, NodeContent, NodeFlags, NodeRef, NodeSpec, RowKey,
    overlay::{LayerGroupId, LayerPolicy},
    tables::{AuthoredStyle, CustomPaintBinding, PaintSlot, TransitionBinding},
};
use smallvec::SmallVec;
use std::{mem, sync::Arc};

fn mount_prop<T: 'static>(cx: &mut MountCx<'_>, node: NodeRef, value: Option<Prop<T>>, change: impl Fn(T) -> NodeChange + 'static) {
    match value {
        Some(Prop::Static(value)) => cx.change(node, change(value)),
        Some(Prop::Dyn(mut read)) => cx.bind(node, move |r| change(read(r))),
        None => {}
    }
}

fn mount_style(
    cx: &mut MountCx<'_>,
    node: NodeRef,
    compiled: Option<&'static CompiledStyle>,
    styles: SmallVec<[StyleEntry; 4]>,
    overrides: SmallVec<[(StyleCondition, Vec<StyleProp>); 2]>,
    group: Option<&'static str>,
) {
    let static_base = styles
        .iter()
        .filter_map(|entry| match entry {
            StyleEntry::Static(property) => Some(property.clone()),
            StyleEntry::Dynamic(_) | StyleEntry::Environment(_) => None,
        })
        .collect::<SmallVec<_>>();
    let is_dynamic = styles.len() != static_base.len();
    if compiled.is_some() || !static_base.is_empty() || !overrides.is_empty() || group.is_some() {
        let authored = AuthoredStyle { compiled, base: static_base, overrides: overrides.clone(), group };
        cx.change(node, NodeChange::Style(Box::new(authored)));
    }
    if is_dynamic {
        let env = styles.iter().any(|entry| matches!(entry, StyleEntry::Environment(_))).then(|| cx.build(|build| build.env()));
        let mut styles = styles;
        cx.bind(node, move |r| {
            let mut base = SmallVec::new();
            for entry in &mut styles {
                match entry {
                    StyleEntry::Static(property) => base.push(property.clone()),
                    StyleEntry::Dynamic(read) => base.extend(read(r).0),
                    StyleEntry::Environment(read) => base.extend(read(r, env.expect("environment style")).0),
                }
            }
            NodeChange::Style(Box::new(AuthoredStyle { compiled, base, overrides: overrides.clone(), group }))
        });
    }
}

fn mount_semantics(cx: &mut MountCx<'_>, node: NodeRef, semantics: Semantics) {
    let Semantics { authored, mut dynamic } = semantics;
    if dynamic.is_empty() {
        cx.change(node, NodeChange::Semantics(Box::new(authored)));
        return;
    }
    cx.change(node, NodeChange::Semantics(Box::new(authored.clone())));
    cx.bind(node, move |r| {
        let mut value = authored.clone();
        for apply in &mut dynamic {
            apply(r, &mut value);
        }
        NodeChange::Semantics(Box::new(value))
    });
}

type Paint<U> = Option<(PaintProgram, Prop<U>)>;

fn mount_paint(cx: &mut MountCx<'_>, node: NodeRef, custom: Paint<PaintInput>, transition: Option<(PaintProgram, Prop<u64>, Animation)>) {
    fn value<T: Clone>(value: &mut Prop<T>, read: Option<&mut ReadCx<'_>>) -> Option<T> {
        match value {
            Prop::Static(value) => Some(value.clone()),
            Prop::Dyn(f) => read.map(f),
        }
    }
    if custom.is_none() && transition.is_none() {
        return;
    }
    let mut custom = custom;
    let mut transition = transition;
    let dynamic = matches!(custom, Some((_, Prop::Dyn(_)))) || matches!(transition, Some((_, Prop::Dyn(_), _)));
    let (custom_mount, transition_mount) = (PaintMount::default(), PaintMount::default());
    let mut change = move |mut read: Option<&mut ReadCx<'_>>| {
        let custom = custom.as_mut().and_then(|(program, input)| {
            value(input, read.as_deref_mut()).map(|input| CustomPaintBinding {
                program: program.clone(),
                input,
                mount: custom_mount.clone(),
            })
        });
        let transition = transition.as_mut().and_then(|(program, key, curve)| {
            value(key, read).map(|key| TransitionBinding { program: program.clone(), curve: *curve, key, mount: transition_mount.clone() })
        });
        NodeChange::Paint(Box::new(PaintSlot { custom, transition }))
    };
    cx.change(node, change(None));
    if dynamic {
        cx.bind(node, move |r| change(Some(r)));
    }
}

fn mount_flags(cx: &mut MountCx<'_>, node: NodeRef, flags: NodeFlags) {
    if !flags.is_empty() {
        cx.change(node, NodeChange::Flags(flags));
    }
}

fn mount_overlay(
    cx: &mut MountCx<'_>,
    node: NodeRef,
    overlay: Option<OverlayBinding>,
    layer: Option<LayerPolicy>,
    group: Option<LayerGroupId>,
) {
    if overlay.is_some() || layer.is_some() || group.is_some() {
        let (mut spec, target) = overlay.map_or_else(|| (Default::default(), None), |binding| (binding.spec, binding.target));
        spec.layer = layer.or(spec.layer);
        spec.group = group.or(spec.group);
        cx.change(node, NodeChange::Overlay(spec));
        if let Some(mut target) = target {
            cx.bind(node, move |read| target(read, spec));
        }
    }
}

pub(crate) fn build_el(
    cx: &mut MountCx<'_>,
    mut element: El,
    component: Option<Component>,
    row_key: Option<RowKey>,
    overlay: Option<OverlayBinding>,
) -> NodeRef {
    let Some(rare) = element.props.rare.as_mut() else {
        return mount_element(cx, element, component, row_key, overlay);
    };
    let environment = rare.environment.take();
    let disabled = rare.disabled.take();
    let theme_override = rare.theme_override.take();
    if environment.is_none() && disabled.is_none() && theme_override.is_none() {
        return mount_element(cx, element, component, row_key, overlay);
    }
    cx.with_element_scope(|cx| {
        if let Some(overrides) = environment {
            let changes_theme = overrides.changes_theme();
            let disables = overrides.is_enabled == Some(false);
            let env = cx.configure_element_environment(*overrides);
            if changes_theme {
                element.props.rare_mut().theme_source = Some(env.theme);
            }
            if disables {
                element = element.disabled(true);
            }
        }
        if let Some(configure) = theme_override {
            let env = cx.configure_element_theme(configure);
            element.props.rare_mut().theme_source = Some(env.theme);
        }
        if let Some(disabled) = disabled {
            let env = match disabled {
                Prop::Static(value) => cx.configure_element_disabled(move |_| value),
                Prop::Dyn(condition) => cx.configure_element_disabled(condition),
            };
            element = element.disabled_when(bind(move |read| !read.get(env.is_enabled)));
        }
        mount_element(cx, element, component, row_key, overlay)
    })
}

fn mount_element(
    cx: &mut MountCx<'_>,
    element: El,
    component: Option<Component>,
    row_key: Option<RowKey>,
    overlay: Option<OverlayBinding>,
) -> NodeRef {
    let HotProps { content, origin, mut flags, preset, children, styles, mut rare } = *element.props;
    if matches!(&content, Content::Node(NodeContent::Box))
        && children.is_empty()
        && rare
            .as_ref()
            .is_some_and(|rare| rare.custom_paint.is_none() && rare.transition_paint.is_none() && flags.contains(NodeFlags::CHECKBOX_STYLE))
    {
        flags.insert(NodeFlags::NATIVE_CHECKBOX);
    }
    let component = rare.as_ref().and_then(|rare| rare.component).or(component);
    let allocate = |cx: &mut MountCx<'_>, content| NodeRef::from(cx.create(NodeSpec { content, origin, component, row_key }));
    let node = match content {
        Content::Node(content) => allocate(cx, content),
        Content::Media { source, fit } => {
            let resolver = cx.build(|build| build.env_key::<octara_core::runtime::MediaResolverKey>());
            let resolve = move |source| resolve_image_source(source, resolver.as_deref());
            match source {
                Prop::Static(source) => allocate(cx, NodeContent::ImageSource { source: resolve(source), fit }),
                dynamic => {
                    let node = allocate(cx, NodeContent::ImageSource { source: ImageSource::Uri(Arc::from("")), fit });
                    mount_prop(cx, node, Some(dynamic), move |source| NodeChange::ImageSource { source: resolve(source), fit });
                    node
                }
            }
        }
        Content::Video(source) => {
            let adapter = cx.build(|build| build.env_key::<octara_core::runtime::VideoAdapterKey>());
            if let Some(adapter) = adapter {
                rare.get_or_insert_with(Box::default).native_props = Some(Prop::Static((adapter.props)(source)));
                allocate(cx, NodeContent::Native { kind: adapter.kind, slot: adapter.slot })
            } else if let Some(poster) = source.poster {
                let resolver = cx.build(|build| build.env_key::<octara_core::runtime::MediaResolverKey>());
                let source = resolve_image_source(ImageSource::Uri(poster.into()), resolver.as_deref());
                allocate(cx, NodeContent::ImageSource { source, fit: ObjectFit::Contain })
            } else {
                allocate(cx, NodeContent::Box)
            }
        }
        Content::Text(text) => {
            let node = allocate(cx, NodeContent::Text(Arc::from("")));
            match text {
                TextContent::Rich(value) => {
                    let resolver = cx.build(|build| build.env_key::<octara_core::runtime::MediaResolverKey>());
                    mount_prop(cx, node, Some(value), move |text| text.change(resolver.as_deref()));
                }
                TextContent::Buffer(buffer) => mount_buffer(cx, node, buffer),
            }
            node
        }
        Content::Editor(EditorContent { slot, value, rich, backend, placeholder, mut secure, composing, editor_state }) => {
            let scoped = cx.build(|build| build.env_key::<octara_core::runtime::EditorBackendKey>());
            let node = allocate(cx, NodeContent::TextInput(slot));
            match (value, rich) {
                (Some(mut value), mut rich) if scoped.is_some() || backend.is_some() => {
                    let mut secure = secure.take();
                    let mut was_plain = false;
                    cx.bind_changes(node, move |read| {
                        let text = match &mut value {
                            Prop::Static(value) => value.clone(),
                            Prop::Dyn(value) => value(read),
                        };
                        let secure = secure.as_mut().map(|secure| match secure {
                            Prop::Static(secure) => *secure,
                            Prop::Dyn(secure) => secure(read),
                        });
                        let generated = if secure == Some(true) {
                            None
                        } else {
                            scoped
                                .as_ref()
                                .and_then(|backend| backend.rich_text(&text))
                                .or_else(|| backend.as_ref().and_then(|backend| backend.rich_text(&text)))
                        };
                        let presentation = generated
                            .or_else(|| match &mut rich {
                                Some(Prop::Static(rich)) => Some(rich.clone()),
                                Some(Prop::Dyn(rich)) => Some(rich(read)),
                                None => None,
                            })
                            .unwrap_or_default();
                        let is_plain =
                            presentation.decorations.is_empty() && presentation.attachments.is_empty() && presentation.atoms.is_empty();
                        let was_plain = std::mem::replace(&mut was_plain, is_plain);
                        let changed_presentation = !is_plain || !was_plain;
                        let mut changes = Vec::with_capacity(1 + usize::from(secure.is_some()) + usize::from(changed_presentation));
                        changes.extend(secure.map(NodeChange::EditorSecure));
                        changes.push(NodeChange::EditorValue(text));
                        if changed_presentation {
                            changes.push(NodeChange::EditorRichText(Box::new(presentation)));
                        }
                        changes
                    });
                }
                (Some(Prop::Dyn(mut value)), Some(Prop::Static(rich))) => {
                    let mut initial_rich = Some(rich);
                    cx.bind_changes(node, move |read| {
                        let mut changes = vec![NodeChange::EditorValue(value(read))];
                        if let Some(rich) = initial_rich.take() {
                            changes.push(NodeChange::EditorRichText(Box::new(rich)));
                        }
                        changes
                    });
                }
                (Some(Prop::Dyn(mut value)), Some(Prop::Dyn(mut rich))) => {
                    cx.bind_changes(node, move |read| {
                        vec![NodeChange::EditorValue(value(read)), NodeChange::EditorRichText(Box::new(rich(read)))]
                    });
                }
                (value, rich) => {
                    mount_prop(cx, node, value, NodeChange::EditorValue);
                    mount_prop(cx, node, rich, |rich| NodeChange::EditorRichText(Box::new(rich)));
                }
            }
            mount_prop(cx, node, placeholder, NodeChange::EditorPlaceholder);
            mount_prop(cx, node, secure, NodeChange::EditorSecure);
            if let Some(composing) = composing {
                cx.observe_composition(node, composing);
            }
            if let Some(editor_state) = editor_state {
                cx.observe_editor(node, editor_state);
            }
            node
        }
        Content::Canvas(mut draw) => {
            let node = allocate(cx, NodeContent::Canvas(Arc::from([])));
            let geometry = cx.build(|cx| cx.signal(None::<LayoutBox>));
            cx.observe_geometry(node, geometry);
            cx.bind(node, move |r| {
                let bounds = r.get(geometry).unwrap_or_default();
                let width =
                    (bounds.rect.w - bounds.padding.left - bounds.padding.right - bounds.border.left - bounds.border.right).max(0.0);
                let height =
                    (bounds.rect.h - bounds.padding.top - bounds.padding.bottom - bounds.border.top - bounds.border.bottom).max(0.0);
                let mut canvas = Canvas::new(width, height);
                draw(r, &mut canvas);
                NodeChange::Canvas(canvas.into_ops().into())
            });
            node
        }
    };

    let (overrides, group) = rare.as_mut().map(|rare| (mem::take(&mut rare.overrides), rare.group)).unwrap_or_default();
    mount_style(cx, node, preset, styles, overrides, group);
    let Some(rare) = rare else {
        mount_flags(cx, node, flags);
        mount_overlay(cx, node, overlay, None, None);
        mount_children(cx, node, 0, children, component);
        return node;
    };
    if let Some(theme) = rare.theme_source {
        cx.bind(node, move |read| NodeChange::Theme(Some(Box::new(read.get(theme)))));
    }
    for geometry in rare.geometry {
        cx.observe_geometry(node, geometry);
    }
    if let Some(bounds) = rare.layout_bounds {
        cx.observe_layout_bounds(node, bounds);
    }
    if let Some(scroll) = rare.scroll {
        cx.observe_scroll(node, scroll);
    }
    if let Some((window, signal)) = rare.scroll_window {
        cx.observe_scroll_window(node, window, signal);
    }
    if let Some(scroll_state) = rare.scroll_state {
        cx.observe_scroll_state(node, scroll_state);
    }
    if let Some(format) = rare.copy_selection {
        cx.on_copy_selection(node, format);
    }
    mount_prop(cx, node, rare.id, |id| NodeChange::Id(Some(id)));
    mount_prop(cx, node, rare.test_id, |id| NodeChange::TestId(Some(id)));
    mount_prop(cx, node, rare.disabled, NodeChange::Disabled);
    mount_prop(cx, node, rare.busy, NodeChange::Busy);
    mount_prop(cx, node, rare.native_props, NodeChange::NativeProps);
    if let Some(metadata) = rare.terminal {
        let (mut frame, mut caret) = (rare.terminal_frame, rare.terminal_caret);
        if frame.is_some() || caret.is_some() {
            cx.bind(node, move |read| {
                let mut metadata = metadata.clone();
                if let Some(frame) = &mut frame {
                    metadata.frame = Some(frame(read));
                }
                if let Some(caret) = &mut caret {
                    metadata.caret = Some(caret(read));
                }
                NodeChange::Terminal(metadata)
            });
        } else {
            cx.change(node, NodeChange::Terminal(metadata));
        }
    }
    if let Some(signal) = rare.image_state {
        cx.observe_image_state(node, signal);
    }
    mount_paint(cx, node, rare.custom_paint, rare.transition_paint);
    mount_flags(cx, node, flags);
    if let Some(semantics) = rare.semantics {
        mount_semantics(cx, node, *semantics);
    }
    if let Some(semantics) = rare.agent_semantics {
        cx.register_semantics(node, *semantics);
    }
    if rare.drag_drop.is_some() {
        cx.change(node, NodeChange::DragDrop(rare.drag_drop));
    }
    for (kind, format) in rare.copy_formats {
        cx.on_copy_format(node, Some(kind), format);
    }
    mount_prop(cx, node, rare.text_reveal, NodeChange::TextReveal);
    mount_overlay(cx, node, overlay, rare.layer, rare.layer_group);
    if let Some(context) = rare.key_context {
        cx.key_context(node, context);
    }
    for (name, callback) in rare.commands {
        cx.on_command(node, name, callback);
    }
    rare.behavior.mount(cx, node);
    mount_children(cx, node, 0, children, component);
    if !rare.portals.is_empty() {
        let owner = cx.retain_node(node);
        for portal in rare.portals {
            portal.mount(cx, owner, component);
        }
    }
    node
}
