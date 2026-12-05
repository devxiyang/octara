#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod browser {
    use octara::prelude::*;
    use octara_host_web::WebApp;
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlElement;

    const ONE_PIXEL_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13,
        73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96,
        130,
    ];

    #[wasm_bindgen]
    pub struct WebInputFixture {
        app: WebApp,
        pinches: Rc<RefCell<Vec<GestureEvent>>>,
        unclaimed_gestures: Rc<RefCell<Vec<GestureEvent>>>,
    }

    #[wasm_bindgen]
    impl WebInputFixture {
        #[wasm_bindgen(constructor)]
        pub fn new(mount: HtmlElement) -> Result<Self, JsValue> {
            let pinches = Rc::new(RefCell::new(Vec::new()));
            let captured = Rc::clone(&pinches);
            let unclaimed_gestures = Rc::new(RefCell::new(Vec::new()));
            let unclaimed = Rc::clone(&unclaimed_gestures);
            let app = WebApp::mount(mount, move |cx| {
                let value = cx.signal("a😀b".to_owned());
                let wrapped_value = cx.signal("alpha bravo charlie".to_owned());
                let presses = cx.signal(0);
                let intercepts = cx.signal(0);
                let composition_keys = cx.signal(0);
                let shortcuts = cx.signal(0);
                let dropped = cx.signal(String::new());
                cx.on_chord("f2".parse().unwrap(), move |w| w.update(shortcuts, |count| *count += 1));
                cx.on_chord("tab".parse().unwrap(), move |w| w.update(shortcuts, |count| *count += 1));
                let content = vstack()
                    .child(
                        hstack()
                            .semantic_role(SemanticRole::Button)
                            .focusable()
                            .test_id("press")
                            .on_gesture(move |_, event| {
                                if matches!(event, GestureEvent::Pinch { .. }) {
                                    captured.borrow_mut().push(*event);
                                    return true;
                                }
                                false
                            })
                            .on_tap(move |cx| {
                                let count = cx.get(presses);
                                cx.set(presses, count + 1);
                            })
                            .child(text("Press")),
                    )
                    .child(text(bind(move |cx| cx.get(presses).to_string())).test_id("press-count"))
                    .child(
                        input()
                            .test_id("editor")
                            .value(bind(move |cx| cx.get(value)))
                            .on_input(move |cx, text| {
                                if !text.contains('!') {
                                    cx.set(value, text.to_owned());
                                }
                            })
                            .behavior(move |behavior| {
                                behavior.on_key(move |cx, key| {
                                    if matches!(key.key, Key::Enter | Key::Escape) {
                                        cx.update(composition_keys, |count| *count += 1);
                                        return true;
                                    }
                                    if key.key != Key::Down {
                                        return false;
                                    }
                                    let count = cx.get(intercepts);
                                    cx.set(intercepts, count + 1);
                                    true
                                })
                            }),
                    )
                    .child(text(bind(move |cx| cx.get(intercepts).to_string())).test_id("key-count"))
                    .child(text(bind(move |cx| cx.get(composition_keys).to_string())).test_id("composition-key-count"))
                    .child(text(bind(move |cx| cx.get(shortcuts).to_string())).test_id("shortcut-count"))
                    .child(
                        hstack()
                            .test_id("drop-zone")
                            .on_gesture(move |_, event| {
                                unclaimed.borrow_mut().push(*event);
                                false
                            })
                            .on_file_drop(move |cx, files| {
                                let names = files
                                    .iter()
                                    .filter_map(|file| match file {
                                        DroppedFile::Name(name) => Some(name.as_str()),
                                        DroppedFile::Path(_) => None,
                                    })
                                    .collect::<Vec<_>>()
                                    .join(",");
                                cx.set(dropped, names);
                            })
                            .child(text("Drop files").test_id("drop-label")),
                    )
                    .child(text(bind(move |cx| cx.get(dropped))).test_id("dropped-files"))
                    .child(
                        hstack()
                            .test_id("drag-source")
                            .on_drag_start(|_| {
                                Some(vec![
                                    DragItem::Text("Drag test text".into()),
                                    DragItem::Image { media_type: "image/png".into(), bytes: ONE_PIXEL_PNG.to_vec() },
                                    DragItem::File("/private/drag-fixture.png".into()),
                                ])
                            })
                            .child(text("Drag this item")),
                    )
                    .child(hstack().test_id("declined-drag").on_drag_start(|_| None).child(text("Decline this drag")))
                    .child(
                        textarea()
                            .test_id("wrapped-editor")
                            .width(77)
                            .height(40)
                            .shrink(0.0)
                            .monospaced()
                            .line_height(LineHeight::Relative(1.25))
                            .value(bind(move |cx| cx.get(wrapped_value)))
                            .on_input(move |cx, text| cx.set(wrapped_value, text.to_owned())),
                    );
                #[cfg(feature = "webgpu")]
                let content = content.child(gpu_canvas());
                content
            })?;
            Ok(Self { app, pinches, unclaimed_gestures })
        }

        pub fn take_pinches(&self) -> String {
            serde_json::to_string(&self.pinches.take()).unwrap()
        }

        pub fn take_unclaimed_gestures(&self) -> String {
            serde_json::to_string(&self.unclaimed_gestures.take()).unwrap()
        }

        pub fn value(&self) -> String {
            self.editor("editor", |editor| editor.value().to_owned())
        }

        pub fn wrapped_value(&self) -> String {
            self.editor("wrapped-editor", |editor| editor.value().to_owned())
        }

        pub fn selection(&self) -> Vec<u32> {
            self.editor("editor", |editor| {
                let (anchor, focus) = editor.selection();
                vec![anchor as u32, focus as u32]
            })
        }

        pub fn marked(&self) -> bool {
            self.editor("editor", |editor| editor.composition().is_some())
        }

        pub fn viewport_width(&self) -> f32 {
            self.app.with_app(|app| app.window(self.app.window_id()).unwrap().runtime().options().viewport.size.width).unwrap()
        }
    }

    impl WebInputFixture {
        fn editor<R>(&self, id: &str, read: impl FnOnce(&octara::tree::editor::EditorSlot) -> R) -> R {
            self.app
                .with_app(|app| {
                    let tree = app.window(self.app.window_id()).unwrap().runtime().tree();
                    read(tree.editor(tree.test_ids(id)[0]).unwrap())
                })
                .unwrap()
        }
    }

    #[cfg(feature = "webgpu")]
    fn gpu_canvas() -> El {
        use octara::{CustomPass, CustomPassMode, PaintFallback, PaintInput};
        use octara_host_web::WebGpuPassEncoder;
        use web_sys::{GpuColorDict, GpuLoadOp, GpuRenderPassColorAttachment, GpuRenderPassDescriptor, GpuStoreOp};

        let encoder = WebGpuPassEncoder::try_new(|frame| {
            let target = GpuRenderPassColorAttachment::new_with_gpu_texture_view(GpuLoadOp::Clear, GpuStoreOp::Store, frame.target);
            target.set_clear_value_gpu_color_dict(&GpuColorDict::new(1.0, 0.0, 1.0, 0.0));
            let desc = GpuRenderPassDescriptor::new(&[js_sys::JsNullable::wrap(target)]);
            desc.set_label("fixture canvas");
            frame.encoder.begin_render_pass(&desc).map_err(|_| PaintFallback::EncodingFailed)?.end();
            Ok(())
        });
        let program = CustomPass::new(CustomPassMode::Retained).with_backend(encoder);
        hstack().width(96).height(48).test_id("gpu-canvas").paint(program, PaintInput::default())
    }
}

fn main() {}
