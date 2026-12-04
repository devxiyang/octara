//! Browser clipboard service fixtures.

use js_sys::{Array, Function, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlElement;

#[wasm_bindgen]
pub async fn run_clipboard_writes() -> Result<(), JsValue> {
    use js_sys::Object;
    use octara_core::model::ask::{ClipboardItem, ServiceError, ServiceOutcome, ServiceRequest};
    use octara_host_web::WebApp;
    use std::{cell::Cell, rc::Rc};

    let browser = web_sys::window().unwrap();
    let document = browser.document().unwrap();
    let surface = document.create_element("div")?.dyn_into::<HtmlElement>()?;
    document.body().unwrap().append_child(&surface)?;
    let app = WebApp::mount(surface.clone(), |_| octara::prelude::vstack())?;
    let navigator: Object = browser.navigator().unchecked_into();
    let key = JsValue::from_str("clipboard");
    let original = Object::get_own_property_descriptor(&navigator, &key);
    let clipboard = Function::new_no_args("return { calls: [], writeText(text) { this.calls.push(text); return Promise.resolve(); } };")
        .call0(&JsValue::UNDEFINED)?;
    let descriptor = Object::new();
    Reflect::set(&descriptor, &"value".into(), &clipboard)?;
    Reflect::set(&descriptor, &"configurable".into(), &true.into())?;
    assert!(Reflect::define_property(&navigator, &key, &descriptor)?);

    let write = async |items| {
        let mut items = Some(items);
        let outcome = Rc::new(Cell::new(None));
        let promise = Promise::new(&mut |resolve, _| {
            let outcome = outcome.clone();
            app.update(|w| {
                w.request_service(ServiceRequest::WriteClipboard { items: items.take().unwrap() }, move |_, result| {
                    outcome.set(Some(result));
                    resolve.call0(&JsValue::UNDEFINED).unwrap();
                });
            })
            .unwrap();
        });
        JsFuture::from(promise).await.unwrap();
        outcome.take().unwrap()
    };
    let result = async {
        let text = ClipboardItem::Text("Clipboard example".into());
        let bytes = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let png = ClipboardItem::Image { media_type: "image/png".into(), bytes: bytes.clone() };
        let calls = Reflect::get(&clipboard, &"calls".into())?.dyn_into::<Array>()?;
        assert_eq!(write(vec![text.clone()]).await, ServiceOutcome::ClipboardWritten);
        assert_eq!(calls.get(0).as_string().as_deref(), Some("Clipboard example"));
        assert_eq!(write(vec![png.clone()]).await, ServiceOutcome::Error(ServiceError::Unavailable));
        assert_eq!(calls.length(), 1);

        let method = Function::new_with_args("items", "this.calls.push(items); return Promise.resolve();");
        Reflect::set(&clipboard, &"write".into(), method.as_ref())?;
        let unsupported = ClipboardItem::Image { media_type: "image/gif".into(), bytes: Vec::new() };
        assert_eq!(write(vec![text.clone(), unsupported]).await, ServiceOutcome::Error(ServiceError::Unavailable));
        assert_eq!(calls.length(), 1);
        assert_eq!(write(vec![text, png]).await, ServiceOutcome::ClipboardWritten);
        let items = calls.get(1).dyn_into::<Array>()?;
        assert_eq!(items.length(), 1);
        let item = items.get(0).dyn_into::<web_sys::ClipboardItem>()?;
        assert_eq!(item.types().length(), 2);
        let text = JsFuture::from(item.get_type("text/plain")).await?.dyn_into::<web_sys::Blob>()?;
        let png = JsFuture::from(item.get_type("image/png")).await?.dyn_into::<web_sys::Blob>()?;
        assert_eq!(JsFuture::from(text.text()).await?.as_string().as_deref(), Some("Clipboard example"));
        let data = JsFuture::from(png.array_buffer()).await?;
        assert_eq!(js_sys::Uint8Array::new(&data).to_vec(), bytes);
        Ok(())
    }
    .await;
    if original.is_undefined() {
        Reflect::delete_property(&navigator, &key)?;
    } else {
        Reflect::define_property(&navigator, &key, &original.unchecked_into())?;
    }
    drop(app);
    surface.remove();
    result
}
