// Compiled in the generated release runner against the application's DOM host.

use octara::AppDefinition;
use octara_host_web::WebApp;
use wasm_bindgen::prelude::*;
use web_sys::HtmlElement;

#[wasm_bindgen]
pub struct Running {
    _app: WebApp,
}

pub fn mount(element: HtmlElement, startup: fn() -> AppDefinition) -> Result<Running, JsValue> {
    WebApp::launch(element, startup(), None).map(|app| Running { _app: app })
}
