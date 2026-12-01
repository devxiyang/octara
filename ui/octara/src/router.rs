//! Connects scope-owned navigation history to incoming URLs.

use crate::{BuildCx, Navigator, UrlPayload, UrlSource};
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;

type DecodeRoute<R> = dyn Fn(&UrlPayload) -> Option<R>;
type EncodeRoute<R> = dyn Fn(&R) -> String;

/// Encodes routes as same-origin browser paths and decodes incoming app or browser URLs.
pub struct RouteCodec<R> {
    encode: Box<EncodeRoute<R>>,
    decode: Box<DecodeRoute<R>>,
}

impl<R> RouteCodec<R> {
    pub fn new(encode: impl Fn(&R) -> String + 'static, decode: impl Fn(&UrlPayload) -> Option<R> + 'static) -> Self {
        Self { encode: Box::new(encode), decode: Box::new(decode) }
    }
}

/// Optional URL binding for a window's typed navigation history.
///
/// Use the navigator with `route_stack` for page mounting, transitions and leave guards.
/// Match accepted schemes and authorities in the decoder before returning a route.
pub struct Router<R> {
    navigator: Navigator<R>,
    codec: Arc<RouteCodec<R>>,
}

impl<R> Clone for Router<R> {
    fn clone(&self) -> Self {
        Self { navigator: self.navigator, codec: Arc::clone(&self.codec) }
    }
}

impl<R: Clone + 'static> Router<R> {
    pub fn new(build: &mut BuildCx<'_>, initial: R, codec: RouteCodec<R>) -> Self {
        let navigator = build.navigator(initial);
        Self::bind(build, navigator, codec)
    }

    /// Persist the navigator's active route and history across restarts.
    pub fn persisted(build: &mut BuildCx<'_>, key: &'static str, initial: impl FnOnce() -> R, codec: RouteCodec<R>) -> Self
    where
        R: Serialize + DeserializeOwned,
    {
        let navigator = build.persisted_navigator(key, initial);
        Self::bind(build, navigator, codec)
    }

    /// Attach a URL decoder to an existing navigator in this window.
    pub fn bind(build: &mut BuildCx<'_>, navigator: Navigator<R>, codec: RouteCodec<R>) -> Self {
        let router = Self { navigator, codec: Arc::new(codec) };
        let ingress = router.clone();
        build.on_open_url(move |write, url| {
            if url.source() == UrlSource::BrowserTraversal {
                return false;
            }
            let Some(route) = (ingress.codec.decode)(url) else { return false };
            if ingress.path(&route) == write.read(|read| ingress.path(&navigator.current(read))) {
                return true;
            }
            if matches!(url.source(), UrlSource::Platform | UrlSource::SingleInstance) {
                navigator.push(write, route);
            } else {
                navigator.replace(write, route);
            }
            true
        });
        router
    }

    pub fn navigator(&self) -> Navigator<R> {
        self.navigator
    }

    pub fn path(&self, route: &R) -> String {
        (self.codec.encode)(route)
    }
}
