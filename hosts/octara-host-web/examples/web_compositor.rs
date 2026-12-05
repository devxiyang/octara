//! Browser fixture for transforms, external canvas composition, and author effects.

fn main() {}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod browser {
    use octara::prelude::*;
    use octara::runtime::engine::HostEngine;
    use octara::tree::tables::{AuthoredStyle, CustomPaintBinding, PaintSlot};
    use octara::tree::{NodeChange, NodeContent, NodeSpec, Retirement, RuntimeOp, Tree, TreeId};
    use octara_core::model::capture::{PaintFallback, PaintOutcome, PaintReceipt};
    use octara_core::model::geometry::{Size, WindowViewport};
    use octara_core::model::image::{ExternalTextureHandle, ImageState, MediaAsset};
    use octara_core::model::motion::Animation;
    use octara_core::model::style::LayoutLength;
    use octara_host_web::{DomEngine, WebApp, WebCanvas};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;
    use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
    use web_sys::{HtmlCanvasElement, HtmlElement};

    #[cfg(feature = "webgpu")]
    thread_local! {
        static CUSTOM_DEVICE: std::cell::RefCell<Option<web_sys::GpuDevice>> = const { std::cell::RefCell::new(None) };
    }

    #[wasm_bindgen]
    pub struct CompositorFixture {
        app: Option<WebApp>,
        registration: Option<WebCanvas>,
        visible: Signal<bool>,
        angle: Signal<Option<f32>>,
        popup: Signal<bool>,
    }

    #[wasm_bindgen]
    impl CompositorFixture {
        pub fn show_canvas(&self, visible: bool) {
            self.app.as_ref().unwrap().update(|write| write.set(self.visible, visible)).unwrap();
        }

        pub fn rotate_card(&self, angle: Option<f32>) {
            self.app.as_ref().unwrap().update(|write| write.set(self.angle, angle)).unwrap();
        }

        pub fn show_popup(&self, visible: bool) {
            self.app.as_ref().unwrap().update(|write| write.set(self.popup, visible)).unwrap();
        }

        pub fn unmount(&mut self) {
            self.app = None;
            #[cfg(feature = "webgpu")]
            CUSTOM_DEVICE.with_borrow_mut(|device| *device = None);
        }

        #[cfg(feature = "webgpu")]
        pub fn lose_gpu_device(&self) {
            CUSTOM_DEVICE.with_borrow_mut(|device| device.take().expect("the custom pass has rendered").destroy());
        }

        #[cfg(feature = "webgpu")]
        pub fn custom_gpu_ready(&self) -> bool {
            CUSTOM_DEVICE.with_borrow(Option::is_some)
        }

        pub fn paint_outcome(&self, test_id: &str) -> String {
            let app = self.app.as_ref().unwrap();
            let node = app.with_app(|inner| inner.runtime().window(app.window_id()).unwrap().tree().test_ids(test_id)[0]).unwrap();
            let receipt = app.paint_receipts().into_iter().find(|receipt| receipt.source == node).unwrap();
            serde_json::to_string(&receipt.outcome).unwrap()
        }

        pub fn unregister(&mut self) {
            self.registration = None;
        }
    }

    #[wasm_bindgen]
    pub fn mount_compositor(surface: HtmlElement, source: HtmlCanvasElement) -> Result<CompositorFixture, JsValue> {
        let registration = WebCanvas::register(source)?;
        let handle = registration.handle();
        let signals = Rc::new(Cell::new(None));
        let app = WebApp::mount(surface, {
            let signals = signals.clone();
            move |build| {
                let visible = build.signal(true);
                let angle = build.signal(None);
                let popup = build.signal(false);
                signals.set(Some((visible, angle, popup)));
                let transform = Transform3D::default()
                    .perspective(420.0)
                    .translate(10.0, 6.0, 12.0)
                    .rotate_x(-18.0)
                    .origin(TransformOrigin { x: LayoutLength::Px(30.0), y: LayoutLength::Pct(0.25), z: 4.0 });
                let card = hstack()
                    .test_id("card")
                    .position(Position::Absolute)
                    .left(32)
                    .top(40)
                    .width(180)
                    .height(120)
                    .opacity(0.75)
                    .style_with(move |read, patch| patch.transform_3d(read.get(angle).map(|angle| transform.rotate_y(angle))))
                    .child(show(
                        move |read| read.get(visible),
                        move |_| {
                            image_source(ImageSource::External(handle.clone()))
                                .test_id("external")
                                .width(180)
                                .height(120)
                                .corner_radius(24)
                                .style(StyleProp::shadow(Elevation::Floating.into()))
                        },
                    ));
                let sibling = hstack()
                    .test_id("sibling")
                    .position(Position::Absolute)
                    .left(90)
                    .top(76)
                    .width(36)
                    .height(36)
                    .style(StyleProp::ZIndex(2))
                    .background(rgb(0x00ff00));
                let local_canvas = canvas(|_, canvas| canvas.fill(&Path::rect(Rect::new(0.0, 0.0, 80.0, 40.0)), rgb(0x004444)))
                    .test_id("local-canvas")
                    .position(Position::Absolute)
                    .left(240)
                    .top(40)
                    .width(80)
                    .height(40)
                    .transform_3d(transform.rotate_y(42.0));
                let surface =
                    hstack().position(Position::Relative).fill_width().fill_height().child((card, sibling, local_canvas, effects()));
                #[cfg(feature = "webgpu")]
                let surface = surface.child(direct_pass());
                surface.portal_part(
                    move |read| read.get(popup),
                    |_| {
                        hstack()
                            .test_id("popup")
                            .position(Position::Absolute)
                            .left(108)
                            .top(92)
                            .width(42)
                            .height(40)
                            .background(rgb(0xff00ff))
                    },
                )
            }
        })?;
        let (visible, angle, popup) = signals.get().unwrap();
        Ok(CompositorFixture { app: Some(app), registration: Some(registration), visible, angle, popup })
    }

    #[cfg(feature = "webgpu")]
    fn direct_pass() -> El {
        use octara_core::model::custom::CustomComputePass;
        use octara_host_web::WebGpuPassEncoder;
        use web_sys::{
            GpuAutoLayoutMode, GpuBindGroupDescriptor, GpuBindGroupEntry, GpuComputePipelineDescriptor, GpuProgrammableStage,
            GpuShaderModuleDescriptor,
        };

        let size = [56_u32, 42_u32];
        let dispatch = CustomComputePass::new([size[0].div_ceil(8), size[1].div_ceil(8), 1]).unwrap();
        let painter = WebGpuPassEncoder::try_new(|frame| {
            CUSTOM_DEVICE.with_borrow_mut(|device| *device = Some(frame.device.clone()));
            let shader = frame.device.create_shader_module(&GpuShaderModuleDescriptor::new(
                r"
                @group(0) @binding(0) var destination_image: texture_storage_2d<rgba16float, write>;
                @compute @workgroup_size(8, 8)
                fn paint(@builtin(global_invocation_id) invocation: vec3u) {
                    if all(invocation.xy < textureDimensions(destination_image)) {
                        textureStore(destination_image, invocation.xy, vec4f(0.0, 1.0, 0.0, 1.0));
                    }
                }",
            ));
            let stage = GpuProgrammableStage::new(&shader);
            let desc = GpuComputePipelineDescriptor::new_with_gpu_auto_layout_mode(GpuAutoLayoutMode::Auto, &stage);
            let pipeline = frame.device.create_compute_pipeline(&desc);
            let entry = GpuBindGroupEntry::new_with_gpu_texture_view(0, frame.target);
            let bind = frame.device.create_bind_group(&GpuBindGroupDescriptor::new(&[entry], &pipeline.get_bind_group_layout(0)));
            let [x, y, z] = frame.compute.ok_or(PaintFallback::EncodingFailed)?.workgroups();
            let pass = frame.encoder.begin_compute_pass();
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, Some(&bind));
            pass.dispatch_workgroups_with_workgroup_count_y_and_workgroup_count_z(x, y, z);
            pass.end();
            Ok(())
        });
        let program = CustomPass::new(CustomPassMode::Retained).with_backend(painter).with_compute(dispatch);
        hstack()
            .test_id("direct-pass")
            .position(Position::Absolute)
            .left(248)
            .top(100)
            .width(size[0] as f32)
            .height(size[1] as f32)
            .background(rgb(0xff00ff))
            .paint(program, PaintInput::default())
    }

    fn effects() -> El {
        const MATERIAL: ShaderMaterial = ShaderMaterial::new(ShaderArtifact::Wgsl(
            "fn octara_material(uv: vec2f, params: vec4f, time: f32) -> vec4f { return vec4f(0.0, 0.0, 1.0, 0.5); }",
        ));
        const ANIMATED: ShaderMaterial = ShaderMaterial::new(ShaderArtifact::Wgsl(
            "fn octara_material(uv: vec2f, params: vec4f, time: f32) -> vec4f { return vec4f(select(0.0, 1.0, sin(time * 8.0) > 0.0), 0.0, 0.0, 1.0); }",
        ))
        .animated();
        let chip = |id, x| {
            hstack()
                .test_id(id)
                .position(Position::Absolute)
                .left(x)
                .top(6)
                .width(50)
                .height(44)
                .corner_radius(12)
                .background(rgb(0xd02171))
        };
        hstack().position(Position::Absolute).left(26).top(197).width(370).height(64).child((
            hstack().position(Position::Absolute).left(0).top(0).size(56).background(rgb(0xff0000)),
            hstack().position(Position::Absolute).left(56).top(0).size(56).background(rgb(0x0000ff)),
            hstack()
                .test_id("glass")
                .position(Position::Absolute)
                .left(16)
                .top(6)
                .width(80)
                .height(44)
                .corner_radius(12)
                .backdrop_filter(BackdropFilter { saturation: 0.0, ..BackdropFilter::new(8.0) }),
            chip("shader", 130).paint(MATERIAL, PaintInput::default()),
            chip("shader-backdrop", 194).paint(BackdropEffect::Shader(MATERIAL), PaintInput::default()),
            chip("pass", 258).paint(CustomPass::new(CustomPassMode::Volatile), PaintInput::default()),
            chip("animated-shader", 322).paint(ANIMATED, PaintInput::default()),
        ))
    }

    #[wasm_bindgen]
    pub fn run_paint_rollback(surface: HtmlElement) -> Result<(), JsValue> {
        let mut engine = DomEngine::new(surface.clone())?;
        let viewport =
            WindowViewport { size: Size::new(420.0, 290.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
        let mut tree = Tree::new(TreeId::new([1, 2], 4), Theme::default());
        let mut tx = tree.transaction();
        let item = tx.create(NodeSpec::new(NodeContent::Box));
        tx.place(tree.node_ref(tree.root()), 0, item);
        tx.change(item, NodeChange::TestId(Some("rollback-paint".into())));
        tx.change(
            item,
            NodeChange::Style(Box::new(AuthoredStyle {
                base: [StyleProp::Width(56.into()), StyleProp::Height(56.into()), StyleProp::background(Some(rgb(0x123456).into()))]
                    .into_iter()
                    .collect(),
                ..Default::default()
            })),
        );
        let paint = |program| {
            NodeChange::Paint(Box::new(PaintSlot {
                custom: Some(CustomPaintBinding { program, input: PaintInput::default(), mount: Default::default() }),
                transition: None,
            }))
        };
        tx.change(item, paint(BackdropFilter::new(14.0).into()));
        let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
        let source = receipt.node(item).unwrap();
        let mut initial = tree.initial_delta();
        initial.merge(mounted);
        engine.project(&tree, &initial, viewport.clone(), 0.0).unwrap();
        assert!(engine.paint_receipts().is_empty());
        engine.commit(&mut tree, viewport.clone(), Duration::ZERO);
        let initial = [PaintReceipt { source, outcome: PaintOutcome::Rendered }];
        assert_eq!(engine.paint_receipts(), initial);
        let element = surface.query_selector("[data-octara-id=rollback-paint]")?.unwrap();
        let initial_style = element.get_attribute("style").unwrap();
        assert!(initial_style.contains("backdrop-filter:blur(14px)"));

        let mut tx = tree.transaction();
        tx.change(tree.node_ref(source), paint(CustomPass::new(CustomPassMode::Retained).into()));
        let (_, changed) = tree.apply(tx.finish()).unwrap();
        engine.project(&tree, &changed, viewport.clone(), 1.0).unwrap();
        assert_eq!(engine.paint_receipts(), initial);
        assert!(!element.get_attribute("style").unwrap().contains("backdrop-filter"));
        engine.rollback();
        assert_eq!(engine.paint_receipts(), initial);
        assert_eq!(element.get_attribute("style").unwrap(), initial_style);

        engine.project(&tree, &changed, viewport.clone(), 1.0).unwrap();
        engine.commit(&mut tree, viewport.clone(), Duration::from_secs(1));
        assert_eq!(
            engine.paint_receipts(),
            [PaintReceipt { source, outcome: PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram } }]
        );
        let mut tx = tree.transaction();
        tx.retire(tree.node_ref(source), Retirement::Destroy);
        let (_, retired) = tree.apply(tx.finish()).unwrap();
        engine.project(&tree, &retired, viewport.clone(), 2.0).unwrap();
        engine.commit(&mut tree, viewport, Duration::from_secs(2));
        assert!(engine.paint_receipts().is_empty());
        Ok(())
    }

    #[wasm_bindgen]
    pub fn run_canvas_rollback(surface: HtmlElement, expect_motion: bool) -> Result<(), JsValue> {
        std::panic::set_hook(Box::new(|panic| {
            let document = web_sys::window().unwrap().document().unwrap();
            document.body().unwrap().set_attribute("data-panic", &panic.to_string()).unwrap();
        }));
        let document = surface.owner_document().unwrap();
        let canvas = || document.create_element("canvas")?.dyn_into::<HtmlCanvasElement>();
        let sources = [canvas()?, canvas()?];
        let registrations = [WebCanvas::register(sources[0].clone())?, WebCanvas::register(sources[1].clone())?];
        let handles = registrations.each_ref().map(WebCanvas::handle);
        let viewport =
            WindowViewport { size: Size::new(420.0, 290.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
        let mut engine = DomEngine::new(surface)?;
        let mut tree = Tree::new(TreeId::new([1, 2], 3), Theme::default());
        let mut tx = tree.transaction();
        let media = handles.each_ref().map(|handle| {
            tx.create(NodeSpec::new(NodeContent::ImageSource { source: ImageSource::External(handle.clone()), fit: ObjectFit::Fill }))
        });
        for (index, media) in media.into_iter().enumerate() {
            tx.place(tree.node_ref(tree.root()), index, media);
        }
        tx.change(
            media[1],
            NodeChange::Style(Box::new(AuthoredStyle {
                base: [
                    StyleProp::Position(Position::Absolute),
                    StyleProp::Left(14.into()),
                    StyleProp::Top(22.into()),
                    StyleProp::Width(100.into()),
                    StyleProp::Height(60.into()),
                    StyleProp::transform_3d(Some(Transform3D::default().perspective(240.0).rotate_y(42.0))),
                    StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                        Transition::fade().insert,
                        TransitionPhase::new(Animation::EaseInOut(0.3), 1.0, TransitionOffset::None),
                    ))),
                ]
                .into_iter()
                .collect(),
                ..Default::default()
            })),
        );
        let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
        let nodes = media.map(|media| receipt.node(media).unwrap());
        let update = |node, handle: &ExternalTextureHandle| RuntimeOp::SetMedia {
            node,
            state: ImageState::Ready { natural_size: handle.size() },
            asset: Some(MediaAsset::External(handle.clone())),
        };
        let mut initial = tree.initial_delta();
        initial.merge(mounted);
        for (node, handle) in nodes.into_iter().zip(&handles) {
            initial.merge(tree.apply_runtime(update(node, handle)));
        }
        engine.project(&tree, &initial, viewport.clone(), 0.0).unwrap();
        assert!(sources.iter().all(|source| source.is_connected()));
        engine.rollback();
        assert!(sources.iter().all(|source| !source.is_connected()));
        engine.project(&tree, &initial, viewport.clone(), 0.0).unwrap();
        engine.commit(&mut tree, viewport.clone(), Duration::ZERO);

        let containers = sources.each_ref().map(|source| source.parent_node().unwrap());
        let placements = containers.each_ref().map(|container| container.parent_node().unwrap());
        let assert_swapped = |swapped| {
            for (index, container) in containers.iter().enumerate() {
                let owner = if swapped { 1 - index } else { index };
                assert_eq!(container.parent_node().as_ref(), Some(&placements[owner]));
            }
        };
        let mut tx = tree.transaction();
        for (node, handle) in nodes.into_iter().zip(handles.iter().rev()) {
            tx.change(tree.node_ref(node), NodeChange::ImageSource { source: ImageSource::External(handle.clone()), fit: ObjectFit::Fill });
        }
        let (_, mut swapped) = tree.apply(tx.finish()).unwrap();
        for (node, handle) in nodes.into_iter().zip(handles.iter().rev()) {
            swapped.merge(tree.apply_runtime(update(node, handle)));
        }
        engine.project(&tree, &swapped, viewport.clone(), 0.0).unwrap();
        assert_swapped(true);
        engine.rollback();
        assert_swapped(false);
        engine.project(&tree, &swapped, viewport.clone(), 0.0).unwrap();
        engine.commit(&mut tree, viewport.clone(), Duration::ZERO);
        assert_swapped(true);

        let transformed = placements[1].unchecked_ref::<HtmlElement>();
        let rect = transformed.get_bounding_client_rect();
        let mut tx = tree.transaction();
        tx.retire(tree.node_ref(nodes[1]), Retirement::VisibleExit);
        let (_, exit) = tree.apply(tx.finish()).unwrap();
        let feedback = engine.project(&tree, &exit, viewport.clone(), 0.0).unwrap();
        if expect_motion {
            assert!(feedback.next_deadline.is_some());
            let exiting = transformed.get_bounding_client_rect();
            let before = [rect.x(), rect.y(), rect.width(), rect.height()];
            let during = [exiting.x(), exiting.y(), exiting.width(), exiting.height()];
            assert!(before.into_iter().zip(during).all(|(old, new)| (old - new).abs() < 0.02));
            assert!(sources[0].is_connected());
        }
        engine.rollback();
        assert_swapped(true);

        let mut tx = tree.transaction();
        tx.retire(tree.node_ref(nodes[1]), Retirement::Destroy);
        let (_, retired) = tree.apply(tx.finish()).unwrap();
        engine.project(&tree, &retired, viewport.clone(), 0.0).unwrap();
        assert!(containers[0].parent_node().is_none());
        engine.rollback();
        assert_swapped(true);
        assert!(sources[0].is_connected());
        engine.project(&tree, &retired, viewport.clone(), 0.0).unwrap();
        engine.commit(&mut tree, viewport, Duration::ZERO);
        assert!(containers[0].parent_node().is_none());
        assert!(!sources[0].is_connected());
        Ok(())
    }
}
