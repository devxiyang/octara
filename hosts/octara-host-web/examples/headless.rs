//! Runs the headless parts through the DOM host. Open `headless.html?trusted` for browser-generated right clicks.

fn main() {}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod browser {
    use octara::prelude::*;
    use octara_host_web::WebApp;
    use octara_kit::{Activation, Choice, ContextMenuState, MenuState, context_menu, tabs};
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlElement;

    #[wasm_bindgen]
    pub struct HeadlessFixture {
        _app: WebApp,
    }

    #[wasm_bindgen]
    impl HeadlessFixture {
        #[wasm_bindgen(constructor)]
        pub fn new(mount: HtmlElement) -> Result<Self, JsValue> {
            let app = WebApp::mount(mount, |build| {
                let menu = MenuState::new(build, false, |_| Menu {
                    name: "Canvas".into(),
                    items: vec![MenuItem::Action {
                        id: "customize".into(),
                        label: "Customize".into(),
                        enabled: true,
                        checked: None,
                        shortcut: None,
                    }],
                });
                let context = ContextMenuState::new(build, menu);
                let trigger = hstack()
                    .width(200)
                    .height(80)
                    .child(text("Canvas").width(180).height(72).test_id("context-target"))
                    .on_command("customize", |_| {});
                let context =
                    context_menu(context).test_id("context").placement(Placement::BELOW.gap(0.0).viewport_inset(0.0)).trigger(trigger);

                let label = build.signal("Name");
                let value = build.signal("draft".to_owned());
                let field = vstack()
                    .test_id("field")
                    .child(text(label).id("field-label").test_id("field-label"))
                    .child(text("Use your full name").id("field-description").test_id("field-description"))
                    .child(input().test_id("editor").labelled_by("field-label").described_by("field-description").value(value).on_input(
                        move |write, value_text| {
                            write.set(value, value_text.to_owned());
                        },
                    ));
                let rename = hstack()
                    .semantic_role(SemanticRole::Button)
                    .focusable()
                    .test_id("rename-field")
                    .on_tap(move |write| write.set(label, "Display name"))
                    .child(text("Rename field"));

                let selected = build.signal(Some(1));
                let choices = build.list_from([(1, Choice::new("First")), (2, Choice::new("Second"))]);
                let tabs = tabs(selected.into(), choices)
                    .id("tab-list")
                    .activation(Activation::Manual)
                    .panel(|_, key, _| text(if *key == 1 { "First panel" } else { "Second panel" }));

                vstack()
                    .child(context)
                    .child(text("Plain region").width(160).height(30).test_id("plain-region"))
                    .child(field)
                    .child(rename)
                    .child(tabs)
            })?;
            Ok(Self { _app: app })
        }
    }
}
