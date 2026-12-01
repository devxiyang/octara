// Compiled in the generated Web runner against the application's DOM host.

use octara::{App, AppDefinition};
use octara_host_web::WebApp;
use wasm_bindgen::prelude::*;
use web_sys::HtmlElement;

#[wasm_bindgen]
pub struct Running(WebApp);

#[wasm_bindgen]
impl Running {
    pub fn snapshot(&self) -> Option<String> {
        #[cfg(debug_assertions)]
        let state = self.0.with_app(App::export_dev_restart)?;
        #[cfg(not(debug_assertions))]
        let state = self.0.with_app(App::export_persisted)?;
        serde_json::to_string(&state).ok()
    }
}

pub fn mount(element: HtmlElement, startup: fn() -> AppDefinition, state: Option<String>) -> Result<Running, JsValue> {
    let state = state.and_then(|state| serde_json::from_str(&state).ok());
    WebApp::launch(element, startup(), state).map(Running)
}
