//! Pointer routing, links, layers, modals, and semantics.

use super::{VIEWPORT, element, settle, style};
use js_sys::Function;
use octara::runtime::engine::HostEngine;
use octara::tree::tables::{AuthoredStyle, SemanticsSlot};
use octara::tree::{NodeChange, NodeContent, NodeSpec, Retirement, RuntimeOp, Tree, TreeId};
use octara_core::model::geometry::Point;
use octara_core::model::semantics::Relations;
use octara_core::model::style::{Length, Position, StyleProp};
use octara_core::model::theme::Theme;
use octara_host_web::DomEngine;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use web_sys::{HtmlElement, HtmlInputElement};

#[wasm_bindgen]
pub fn run_dom_links() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let original_url = browser.location().href()?;
    let original_hash = browser.location().hash()?;
    let app = WebApp::mount(surface.clone(), |b| {
        let activations = b.signal(0);
        vstack()
            .on_link(move |w, link| {
                if link.kind == LinkEventKind::Press && &*link.href == "#internal-link" {
                    w.update(activations, |n| *n += 1);
                    true
                } else {
                    false
                }
            })
            .child(
                text(rich().link_span("internal", "#internal-link", Span::default()).text(" ").link("external", "#external-link"))
                    .test_id("links"),
            )
            .child(text(move |r: &mut ReadCx<'_>| r.get(activations).to_string()).test_id("activations"))
    })?;
    let links = element(&surface, "links");
    let anchor = |selector| -> Result<HtmlElement, JsValue> { links.query_selector(selector)?.unwrap().dyn_into().map_err(Into::into) };
    let internal = anchor("a[href='#internal-link']")?;
    let external = anchor("a[href='#external-link']")?;
    let decoration = |link: &HtmlElement| browser.get_computed_style(link)?.unwrap().get_property_value("text-decoration-line");
    assert_eq!(decoration(&internal)?, "none");
    assert_eq!(decoration(&external)?, "underline");

    let activations = element(&surface, "activations");
    internal.click();
    assert_eq!(activations.text_content().as_deref(), Some("1"));
    assert_eq!(browser.location().hash()?, original_hash);
    let pointer = Function::new_with_args(
        "name,target",
        "const r = target.getBoundingClientRect(); return new PointerEvent(name, {bubbles:true,cancelable:true,
            clientX:r.x+r.width/2,clientY:r.y+r.height/2,pointerId:1,pointerType:'mouse',isPrimary:true});",
    );
    for name in ["pointerdown", "pointerup"] {
        let event = pointer.call2(&JsValue::UNDEFINED, &name.into(), internal.as_ref())?.dyn_into::<web_sys::Event>()?;
        internal.dispatch_event(&event)?;
    }
    let click = Function::new_no_args("return new MouseEvent('click', {bubbles:true,cancelable:true,detail:1});");
    let event = click.call0(&JsValue::UNDEFINED)?.dyn_into::<web_sys::Event>()?;
    assert!(!internal.dispatch_event(&event)?);
    assert_eq!(activations.text_content().as_deref(), Some("2"));
    assert_eq!(browser.location().hash()?, original_hash);

    external.click();
    assert_eq!(browser.location().hash()?, "#external-link");
    browser.history()?.replace_state_with_url(&JsValue::NULL, "", Some(&original_url))?;
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_layers() -> Result<(), JsValue> {
    use octara::prelude::*;
    use octara_host_web::WebApp;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |b| {
        let open = b.signal(false);
        let button = |name| hstack().test_id(name).semantic_role(SemanticRole::Button).focusable().child(text(name));
        vstack().child(button("outside")).child(button("trigger").on_tap(move |w| w.set(open, true)).overlay(
            Placement::BELOW,
            move |r| r.get(open),
            move |_| {
                vstack()
                    .layer(LayerPolicy { focus_trap: FocusTrapFeatures::ALL, ..LayerPolicy::non_modal() }, move |w| w.set(open, false))
                    .child(button("panel-first"))
                    .child(button("panel-last"))
            },
        ))
    })?;
    let trigger = element(&surface, "trigger");
    let outside = element(&surface, "outside");
    let focused = |name| {
        assert_eq!(document.active_element().and_then(|element| element.get_attribute("data-octara-id")).as_deref(), Some(name));
    };
    trigger.focus()?;
    trigger.click();
    focused("panel-first");
    outside.focus()?;
    focused("panel-first");

    let last = element(&surface, "panel-last");
    last.focus()?;
    focused("panel-last");
    let key = Function::new_with_args("key", "return new KeyboardEvent('keydown', {key, bubbles: true, cancelable: true});");
    let tab = key.call1(&JsValue::UNDEFINED, &"Tab".into())?.dyn_into::<web_sys::Event>()?;
    assert!(!last.dispatch_event(&tab)?);
    focused("trigger");
    let escape = key.call1(&JsValue::UNDEFINED, &"Escape".into())?.dyn_into::<web_sys::Event>()?;
    assert!(!trigger.dispatch_event(&escape)?);
    assert!(surface.query_selector("[data-octara-id=panel-first]")?.is_none());
    focused("trigger");
    drop(app);
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub struct ModalFixture {
    app: octara_host_web::WebApp,
    open: octara::prelude::Signal<bool>,
}

#[wasm_bindgen]
impl ModalFixture {
    pub fn open(&self) {
        self.app.update(|write| write.set(self.open, true)).unwrap();
    }
}

mod modal_native {
    use octara::module::{
        CallTicket, HostSurface, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleId, ModuleInstallCx, NativeViewEmitter,
        NativeViewFactory, NativeViewInstance, OctaraModule,
    };
    use octara_core::model::identity::NativeId;
    use octara_core::model::native::{NativePlacement, NativeSlot};
    use std::any::Any;
    use web_sys::HtmlElement;

    pub const KIND: &str = "test.modal-native";

    pub struct Fields;

    impl OctaraModule for Fields {
        fn id(&self) -> ModuleId {
            ModuleId(KIND)
        }

        fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
            cx.native_views().register(Fields)
        }

        fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: &mut ModuleCallCx<'_>) {
            unreachable!()
        }
    }

    impl NativeViewFactory for Fields {
        fn kind(&self) -> &'static str {
            KIND
        }

        fn create(
            &mut self,
            surface: HostSurface<'_>,
            _: NativeId,
            _: NativeSlot,
            props: Box<dyn Any>,
            _: NativeViewEmitter,
        ) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
            let host = surface.downcast_ref::<HtmlElement>().unwrap();
            let doc = host.owner_document().unwrap();
            for id in *props.downcast::<Vec<&'static str>>().unwrap() {
                let field = doc.create_element("input").unwrap();
                field.set_id(id);
                host.append_child(&field).unwrap();
            }
            Ok(Box::new(Fields))
        }
    }

    impl NativeViewInstance for Fields {
        fn update(&mut self, _: Box<dyn Any>) {}
        fn place(&mut self, _: &NativePlacement) {}
        fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: ModuleDispatcher) {}
    }
}

#[wasm_bindgen]
pub fn mount_dom_modal() -> Result<ModalFixture, JsValue> {
    use octara::prelude::*;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("id", "modal-fixture")?;
    surface.set_attribute("style", "width:400px;height:400px;")?;
    document.body().unwrap().append_child(&surface)?;
    let open = std::rc::Rc::new(std::cell::Cell::new(None));
    let definition = AppDefinition::new().with_module(modal_native::Fields).window(WindowDefinition::new(WindowOptions::default(), {
        let open = open.clone();
        move |build| {
            let outer = build.signal(false);
            let inner = build.signal(false);
            let value = build.signal(String::new());
            open.set(Some(outer));
            let button = |name| hstack().test_id(name).semantic_role(SemanticRole::Button).focusable().child(text(name));
            let fields =
                |ids| typed_native_view(modal_native::KIND, octara::module::TypedNativeProps::new(ids, None)).width(120).height(32);
            vstack()
                .child(vstack().test_id("background").child(button("background-child")))
                .child(fields(vec!["native-opener"]).test_id("outside-native"))
                .child(button("opener").on_tap(move |write| write.set(outer, true)).portal_part(
                    move |read| read.get(outer),
                    move |_| {
                        vstack()
                            .test_id("outer-modal")
                            .semantic_role(SemanticRole::Dialog)
                            .layer(LayerPolicy::modal(), move |write| write.set(outer, false))
                            .child(input().value(value).test_id("modal-first").width(120).height(32))
                            .child(button("inner-opener").on_tap(move |write| write.set(inner, true)).portal_part(
                                move |read| read.get(inner),
                                move |_| {
                                    vstack()
                                        .semantic_role(SemanticRole::Dialog)
                                        .test_id("inner-modal")
                                        .layer(LayerPolicy::modal(), move |write| write.set(inner, false))
                                        .child(button("inner-first"))
                                        .child(button("inner-last"))
                                },
                            ))
                            .child(fields(vec!["native-first", "native-second"]).test_id("inside-native"))
                            .child(hstack().portal_part(|_| true, move |_| button("portalled-stop")))
                    },
                ))
        }
    }));
    let app = octara_host_web::WebApp::launch(surface, definition, None)?;
    Ok(ModalFixture { app, open: open.get().expect("modal binding") })
}

#[wasm_bindgen]
pub fn run_dom_pointer_styles() -> Result<(), JsValue> {
    use octara::tree::NodeFlags;
    use octara_core::model::input::CursorStyle;
    use octara_core::model::semantic::SemanticRole;
    use octara_core::model::style::{State, StyleCondition, UserSelect};

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([4, 7], 21), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let back = tx.create(NodeSpec::new(NodeContent::Box));
    let front = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let bounds = [
        StyleProp::Position(Position::Absolute),
        StyleProp::Left(Length::Px(0.0)),
        StyleProp::Top(Length::Px(0.0)),
        StyleProp::Width(Length::Px(80.0)),
        StyleProp::Height(Length::Px(80.0)),
    ];
    tx.change(back, style(bounds.iter().cloned()));
    tx.change(front, NodeChange::TestId(Some("pointer-front".into())));
    tx.change(child, NodeChange::TestId(Some("pointer-child".into())));
    tx.change(front, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(
        front,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: bounds
                .iter()
                .cloned()
                .chain([StyleProp::PointerEvents(false), StyleProp::UserSelect(UserSelect::None), StyleProp::Cursor(CursorStyle::ZoomIn)])
                .collect(),
            overrides: [(
                StyleCondition::State(State::SELECTED),
                vec![StyleProp::PointerEvents(true), StyleProp::UserSelect(UserSelect::Text), StyleProp::Cursor(CursorStyle::ContextMenu)],
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        })),
    );
    tx.change(child, style([StyleProp::Width(Length::Px(20.0)), StyleProp::Height(Length::Px(20.0))]));
    tx.place(tree.node_ref(tree.root()), 0, back);
    tx.place(tree.node_ref(tree.overlay_root()), 0, front);
    tx.place(front, 0, child);
    let (receipt, added) = tree.apply(tx.finish()).unwrap();
    let [back, front, child] = [back, front, child].map(|node| receipt.node(node).unwrap());
    delta.merge(added);
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(front), visible: true }));
    settle(&mut engine, &mut tree, delta);
    let front_element = element(&surface, "pointer-front");
    let child_element = element(&surface, "pointer-child");
    let child_cursor = || browser.get_computed_style(&child_element)?.unwrap().get_property_value("cursor");
    let hit = |engine: &DomEngine, tree: &Tree, point| engine.hit_test(tree, point).and_then(|target| target.hit.node());
    assert_eq!(hit(&engine, &tree, Point::new(40.0, 40.0)), Some(back));
    assert_eq!(hit(&engine, &tree, Point::new(5.0, 5.0)), Some(child));
    assert_eq!(front_element.style().get_property_value("pointer-events")?, "none");
    assert_eq!(front_element.style().get_property_value("user-select")?, "none");
    assert_eq!(front_element.style().get_property_value("cursor")?, "zoom-in");
    assert_eq!(child_element.style().get_property_value("pointer-events")?, "auto");
    assert_eq!(child_cursor()?, "zoom-in");
    assert_eq!(document.active_element().as_ref(), Some(front_element.as_ref()));

    let delta = tree.apply_runtime(RuntimeOp::SetState { node: front, state: State::SELECTED, on: true });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(hit(&engine, &tree, Point::new(40.0, 40.0)), Some(front));
    assert_eq!(front_element.style().get_property_value("pointer-events")?, "auto");
    assert_eq!(front_element.style().get_property_value("user-select")?, "text");
    assert_eq!(front_element.style().get_property_value("cursor")?, "context-menu");
    assert_eq!(child_element.style().get_property_value("pointer-events")?, "");
    assert_eq!(child_cursor()?, "context-menu");
    assert_eq!(document.active_element().as_ref(), Some(front_element.as_ref()));

    let delta = tree.apply_runtime(RuntimeOp::SetState { node: front, state: State::SELECTED, on: false });
    settle(&mut engine, &mut tree, delta);
    assert_eq!(hit(&engine, &tree, Point::new(40.0, 40.0)), Some(back));
    assert_eq!(child_element.style().get_property_value("pointer-events")?, "auto");

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(front), style(bounds.iter().cloned()));
    tx.change(
        tree.node_ref(front),
        NodeChange::Semantics(Box::new(SemanticsSlot { role: Some(SemanticRole::Button), ..Default::default() })),
    );
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert_eq!(child_cursor()?, "pointer");

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(front), NodeChange::Disabled(true));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert_eq!(child_cursor()?, "not-allowed");

    let mut tx = tree.transaction();
    tx.place(tree.node_ref(back), 0, tree.node_ref(child));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert_eq!(child_cursor()?, "default");

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(front), NodeChange::Disabled(false));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    let point = Point::new(40.0, 40.0);
    assert_eq!(hit(&engine, &tree, point), Some(front));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(front), Retirement::Destroy);
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    let mut tx = tree.transaction();
    let next = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(next, NodeChange::TestId(Some("recycled-pointer".into())));
    tx.change(next, style(bounds));
    tx.place(tree.node_ref(tree.overlay_root()), 0, next);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let next = receipt.node(next).unwrap();
    assert_eq!(front.index(), next.index());
    assert_ne!(front, next);

    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert_eq!(hit(&engine, &tree, point), Some(next));
    let replacement = element(&surface, "recycled-pointer");
    assert_ne!(front_element.id(), replacement.id());
    engine.rollback();
    assert!(front_element.is_connected());
    assert!(!replacement.is_connected());
    assert_eq!(hit(&engine, &tree, point), None);

    settle(&mut engine, &mut tree, delta);
    assert_eq!(hit(&engine, &tree, point), Some(next));
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_local_stacking() -> Result<(), JsValue> {
    use octara_core::model::style::Radius;

    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    surface.set_attribute("style", "width:400px;height:300px;")?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([4, 7], 28), Theme::default());
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let back = tx.create(NodeSpec::new(NodeContent::Box));
    let nested = tx.create(NodeSpec::new(NodeContent::Box));
    let front = tx.create(NodeSpec::new(NodeContent::Box));
    let bounds = [
        StyleProp::Position(Position::Absolute),
        StyleProp::Left(0.into()),
        StyleProp::Top(0.into()),
        StyleProp::Width(80.into()),
        StyleProp::Height(80.into()),
    ];
    for (node, index) in [(back, -5), (nested, 50), (front, 10)] {
        tx.change(node, style(bounds.iter().cloned().chain([StyleProp::ZIndex(index), StyleProp::RadiusTopLeft(Radius::Px(20.0))])));
    }
    tx.change(front, NodeChange::TestId(Some("stack-front".into())));
    tx.place(root, 0, back);
    tx.place(root, 1, front);
    tx.place(back, 0, nested);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let mut delta = tree.initial_delta();
    delta.merge(mounted);
    settle(&mut engine, &mut tree, delta);
    let front_element = element(&surface, "stack-front");
    assert_eq!(front_element.style().get_property_value("z-index")?, "10");
    assert_eq!(front_element.style().get_property_value("border-top-left-radius")?, "20px");
    assert_eq!(front_element.style().get_property_value("border-top-right-radius")?, "0px");
    assert_eq!(engine.hit_test(&tree, Point::new(40.0, 40.0)).unwrap().hit.node(), receipt.node(front));
    surface.remove();
    Ok(())
}

#[wasm_bindgen]
pub fn run_dom_semantics() -> Result<(), JsValue> {
    let document = web_sys::window().unwrap().document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let mut engine = DomEngine::new(surface.clone())?;
    let mut tree = Tree::new(TreeId::new([4, 7], 9), Theme::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let private_group = tx.create(NodeSpec::new(NodeContent::Box));
    let check = tx.create(NodeSpec::new(NodeContent::Box));
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(octara::tree::editor::EditorSlot::new("")))));
    let inline = tx.create(NodeSpec::new(NodeContent::Text("Source".into())));
    let pill = octara::InlinePill { icon: None, label: "Attachment".into(), style: Default::default() };
    tx.change(
        inline,
        NodeChange::RichText(Box::new(octara::tree::transaction::RichText {
            text: "Source".into(),
            runs: Vec::new(),
            links: Vec::new(),
            attachments: vec![pill.attachment(0..6)],
        })),
    );
    tx.change(editor, NodeChange::TestId(Some("inner-editor".into())));
    tx.change(editor, NodeChange::EditorPlaceholder("Editor placeholder".into()));
    tx.change(inline, NodeChange::TestId(Some("attachment-text".into())));
    let description = tx.create(NodeSpec::new(NodeContent::Text("Partly checked".into())));
    let root = tree.node_ref(tree.root());
    tx.place(root, 0, private_group);
    tx.place(private_group, 0, check);
    tx.place(private_group, 1, editor);
    tx.place(private_group, 2, inline);
    tx.place(root, 1, description);
    tx.change(check, NodeChange::TestId(Some("mixed-check".into())));
    tx.change(check, NodeChange::Flags(octara::tree::NodeFlags::NATIVE_CHECKBOX));
    tx.change(description, NodeChange::TestId(Some("description".into())));
    let semantics = |checked| {
        NodeChange::Semantics(Box::new(SemanticsSlot {
            role: Some(SemanticRole::Toggle),
            checked: Some(checked),
            value: Some("Authored metadata".into()),
            relations: Relations { described_by: Some("description".into()), ..Default::default() },
            ..Default::default()
        }))
    };
    tx.change(check, semantics(Checked::Mixed));
    let (receipt, added) = tree.apply(tx.finish()).unwrap();
    delta.merge(added);
    settle(&mut engine, &mut tree, delta);
    let input = element(&surface, "mixed-check").dyn_into::<HtmlInputElement>()?;
    let label = element(&surface, "description");
    let editor = element(&surface, "inner-editor");
    let pill = element(&surface, "attachment-text").query_selector("[data-octara-inline-source]")?.unwrap();
    assert_eq!(pill.get_attribute("aria-label").as_deref(), Some("Source"));
    assert_eq!(input.get_attribute("aria-describedby"), Some(label.id()));
    assert_eq!(input.get_attribute("aria-checked").as_deref(), Some("mixed"));
    assert!(input.indeterminate());
    assert!(!input.checked());

    let check = receipt.node(check).unwrap();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(check), semantics(Checked::Checked));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, VIEWPORT, 0.0).unwrap();
    assert!(input.checked());
    assert!(!input.indeterminate());
    engine.rollback();
    assert!(input.indeterminate());
    assert_eq!(input.get_attribute("aria-checked").as_deref(), Some("mixed"));
    settle(&mut engine, &mut tree, delta);
    assert_eq!(input.get_attribute("aria-checked").as_deref(), Some("true"));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(check), semantics(Checked::Unchecked));
    tx.change(tree.node_ref(receipt.node(description).unwrap()), NodeChange::TestId(Some("renamed".into())));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert!(!input.checked() && !input.indeterminate());
    assert_eq!(input.get_attribute("aria-checked").as_deref(), Some("false"));
    assert!(input.get_attribute("aria-describedby").is_none());
    let parent = tree.node_ref(receipt.node(private_group).unwrap());
    let mut tx = tree.transaction();
    tx.change(parent, NodeChange::Flags(octara::tree::NodeFlags::SENSITIVE));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert!(input.get_attribute("aria-valuetext").is_none());
    assert!(input.get_attribute("data-octara-id").is_none());
    assert_eq!(input.get_attribute("aria-label").as_deref(), Some("<redacted>"));
    assert!(editor.get_attribute("placeholder").is_none());
    assert_eq!(pill.get_attribute("data-octara-inline-source").as_deref(), Some(""));
    assert_eq!(pill.get_attribute("aria-label").as_deref(), Some("<redacted>"));
    let mut tx = tree.transaction();
    tx.change(parent, NodeChange::Flags(octara::tree::NodeFlags::empty()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    settle(&mut engine, &mut tree, delta);
    assert_eq!(input.get_attribute("aria-valuetext").as_deref(), Some("Authored metadata"));
    assert_eq!(input.get_attribute("data-octara-id").as_deref(), Some("mixed-check"));
    assert_eq!(editor.get_attribute("placeholder").as_deref(), Some("Editor placeholder"));
    assert_eq!(pill.get_attribute("aria-label").as_deref(), Some("Source"));
    surface.remove();

    // A conditional child may start absent. The authored control still owns
    // a child slot and must retain an element that can render the child later.
    use octara::prelude::*;
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let toggles = std::rc::Rc::new(std::cell::Cell::new(None));
    let app = octara_host_web::WebApp::mount(surface.clone(), {
        let toggles = toggles.clone();
        move |b| {
            let show_child = b.signal(false);
            toggles.set(Some(show_child));
            hstack()
                .test_id("composite")
                .semantic_key("test-toggle")
                .checkbox_style()
                .semantic_role(SemanticRole::Toggle)
                .checked(Checked::Mixed)
                .on_tap(move |write| write.set(show_child, true))
                .child(show(move |r| r.get(show_child), |_| text("Now visible").test_id("child")))
        }
    })?;
    let composite = element(&surface, "composite");
    assert_ne!(composite.local_name(), "input");
    let visible = toggles.get().expect("mounted show signal");
    let outline = app.semantic_snapshot().expect("live Web semantic snapshot");
    assert_eq!(outline.protocol, SEMANTIC_PROTOCOL);
    let toggle = outline.nodes.iter().find(|node| node.key.as_deref() == Some("test-toggle")).unwrap();
    assert_eq!(toggle.role, SemanticRole::Toggle);
    assert!(app.dispatch_semantic(toggle.target, SemanticAction::Activate).unwrap().handled);
    assert!(app.update(|read| read.get(visible)).unwrap());
    assert!(composite.contains(Some(&element(&surface, "child"))));
    assert_eq!(composite.get_attribute("aria-checked").as_deref(), Some("mixed"));
    drop(app);
    surface.remove();
    Ok(())
}
