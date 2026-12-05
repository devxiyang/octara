//! Explicit reactive capabilities and host-independent UI cycles.

mod animation;
pub mod app;
pub mod arena;
mod authoring;
pub mod cx;
pub mod cycle;
#[cfg(debug_assertions)]
pub mod devtools;
pub mod engine;
pub mod env;
pub mod graph;
#[cfg(feature = "retained-layout")]
pub mod layout;
pub mod media;
pub mod memory;
pub mod module;
pub mod navigation;
pub mod scroll;
#[doc(hidden)]
pub mod semantic;
pub mod task;
mod telemetry;
pub mod terminal;
mod tooltip;
pub mod window;

pub use animation::{with_animation, with_velocity, without_animation};
pub use app::{AppRuntime, HostCommand, Input, RestartState};
#[doc(hidden)]
pub use arena::ScopedState;
pub use arena::{ReactiveId, ReactiveWorld, ScopeId};
pub use cx::{Binding, BuildCx, CleanupCx, CloseHandle, PreparedRead, ReadCx, Readable, Writable, WriteCx};
pub use engine::{CommitOutput, HostEngine, ProjectError, ProjectFeedback};
pub use env::{
    Contrast, EditorBackendKey, Env, EnvKey, EnvOverrides, EnvSource, InputMode, LegibilityWeight, Locale, MediaResolverKey, SizeClass,
    VideoAdapterKey,
};
pub use graph::list::{ReadList, RowSignal, StateList};
pub use graph::store::{Field, Store};
pub use graph::stream_signal::{StreamChanges, StreamCursor, StreamSignal};
pub use graph::text_buf::TextBuffer;
pub use graph::text_stream::{TextStreamError, TextStreamOp, TextStreamSink};
pub use graph::value::{ReadSignal, Signal, Trigger, Watch};
pub use navigation::Navigator;
pub use scroll::{PlatformScrollPhysics, ScrollPhysics, ScrollWindow, ScrollWindowSubscription};
pub use task::{Resource, ResourceState, TaskCx, VirtualClock};
pub use tooltip::HoveredTooltip;
pub use window::{
    HandlerEvent, HandlerOutcome, MountCx, StatusBarStyle, SystemPreferences, TitlebarStyle, UserAttention, VibrancyMaterial, WindowChrome,
    WindowGeometry, WindowGeometryRequest, WindowId, WindowMaterial, WindowOptions, WindowPresentation, WindowRuntime,
};
