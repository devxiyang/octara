//! Browser regression fixture for route mounting and the platform history bridge.

fn main() {}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod browser {
    use std::{cell::RefCell, rc::Rc};

    use octara::prelude::*;
    use octara_host_web::WebApp;
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlElement;

    #[wasm_bindgen]
    pub struct NavigationFixture {
        app: WebApp,
        navigator: Navigator<String>,
        block: Signal<bool>,
    }

    #[wasm_bindgen]
    impl NavigationFixture {
        #[wasm_bindgen(constructor)]
        pub fn new(mount: HtmlElement, pathname: String) -> Result<Self, JsValue> {
            let handles = Rc::new(RefCell::new(None));
            let app = WebApp::mount(mount, {
                let handles = handles.clone();
                move |b| {
                    let router = Router::new(
                        b,
                        "fallback".to_owned(),
                        RouteCodec::new(
                            move |route| format!("{pathname}?route={route}"),
                            |url| url.path_query_fragment().split_once("?route=").map(|(_, route)| route.to_owned()),
                        ),
                    );
                    let nav = router.navigator();
                    let block = b.signal(false);
                    handles.replace(Some((router, block)));
                    route_stack(nav, RouteMount::KeepAlive, move |b, route| {
                        if route == "form" {
                            b.on_before_leave(nav, move |r, _, _| !r.get(block));
                        }
                        let draft = b.signal(String::new());
                        vstack()
                            .height(100)
                            .overflow_y(Overflow::Scroll)
                            .test_id(format!("scroll-{route}"))
                            .child(
                                input()
                                    .test_id(format!("draft-{route}"))
                                    .value(draft)
                                    .on_input(move |w, value| w.set(draft, value.to_owned())),
                            )
                            .child(hstack().height(600).shrink(0.0))
                    })
                }
            })?;
            let (router, block) = handles.take().expect("mounted router");
            let navigator = router.navigator();
            app.bind_history(router)?;
            Ok(Self { app, navigator, block })
        }

        pub fn current(&self) -> String {
            self.app.update(|w| w.read(|r| self.navigator.current(r))).expect("read current route")
        }

        pub fn push(&self, route: String) {
            assert!(self.app.update(|w| self.navigator.push(w, route)).unwrap());
        }

        pub fn replace(&self, route: String) {
            assert!(self.app.update(|w| self.navigator.replace(w, route)).unwrap());
        }

        pub fn go(&self, delta: i32) {
            assert!(self.app.update(|w| self.navigator.go(w, delta as isize)).unwrap());
        }

        pub fn block(&self, dirty: bool) {
            self.app.update(|w| w.set(self.block, dirty)).unwrap();
        }
    }
}
