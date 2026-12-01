//! Additive authoring profiles. The application selects its host independently.

#[cfg(feature = "preset-mobile")]
pub mod mobile {
    use crate::{WindowOptions, WindowViewport};

    /// Uses the host's scale and safe area with touch interaction enabled.
    pub fn window_options(viewport: WindowViewport) -> WindowOptions {
        WindowOptions { viewport, touch: true, ..WindowOptions::default() }
    }
}

#[cfg(feature = "preset-web-lite")]
pub mod web_lite {
    use crate::{WindowOptions, WindowViewport};

    /// Uses DOM-supplied viewport geometry and pointer capabilities.
    pub fn window_options(viewport: WindowViewport, touch: bool) -> WindowOptions {
        WindowOptions { viewport, touch, ..WindowOptions::default() }
    }
}

#[cfg(feature = "preset-tui")]
pub mod tui {
    use crate::{MaterialStyle, MaterialToken, Motion, MotionToken, Theme};

    pub fn material(theme: &Theme, token: MaterialToken) -> MaterialStyle {
        token.resolve(theme, true, true)
    }

    pub fn motion(theme: &Theme, token: MotionToken) -> Motion {
        theme.motion_of(token, true, true)
    }
}

#[cfg(feature = "preset-dst")]
pub mod dst {
    use crate::{App, HostEngine, WindowId, WindowOptions};

    /// Builds a manually advanced app with an explicit namespace, seeded
    /// randomness, and the default inline worker executor.
    pub fn app(namespace: [u64; 2], seed: u64, engine: impl Fn(WindowId, &WindowOptions) -> Box<dyn HostEngine> + 'static) -> App {
        let mut app = App::with_namespace(namespace, engine);
        app.runtime_mut().init_deterministic_random(seed);
        app
    }
}
