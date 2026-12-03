use crate::model::system::SystemEvent;
use crate::model::window::SystemPreferences;
use crate::model::{input::TimedPacket, module::HostLifecycleEvent};
use crate::runtime::{Input, RestartState, WindowId};
use std::time::Duration;

/// Native startup settings available before the application definition is prepared.
#[derive(Clone, Copy)]
pub struct HostTraceStartup<'a> {
    /// The restart state supplied to the application definition.
    pub restart: Option<&'a RestartState>,
    /// Whether the native projection can use platform vibrancy materials.
    pub supports_window_vibrancy: bool,
}

/// One native host operation in runtime order. Timestamps use the app clock's origin.
#[derive(Clone, Copy)]
pub enum HostTraceEvent<'a> {
    /// Inputs admitted together after native input normalization and coalescing.
    FrameInputs {
        window: WindowId,
        inputs: &'a [TimedPacket<Input>],
        /// The host clock value to apply before dispatch, if present.
        time: Option<Duration>,
        /// The keyboard state supplied by a native scene for this dispatch, if available.
        keyboard_open: Option<bool>,
    },
    /// A timestamp advances the host clock. With no timestamp the host settles at the current time.
    HostClock {
        time: Option<Duration>,
    },
    System {
        window: Option<WindowId>,
        event: &'a SystemEvent,
    },
    Lifecycle(&'a HostLifecycleEvent),
    /// An externally paced tick and its current display interval.
    DisplayFrame {
        window: WindowId,
        time: Duration,
        interval: Duration,
    },
    UseDisplayFrames(WindowId),
    CloseWindow(WindowId),
    Preferences(&'a SystemPreferences),
}
