//! Author views and applications using explicit reactive capabilities.

extern crate self as octara;

mod app;
mod authoring;
#[doc(hidden)]
pub mod component_search {
    pub use octara_kernel::{BitPattern, BitSearchIndex};
}
pub mod declarative;
#[cfg(any(feature = "preset-mobile", feature = "preset-web-lite", feature = "preset-tui", feature = "preset-dst"))]
pub mod preset;
mod router;
pub mod module {
    //! Explicit application modules and platform view extension points.
    pub use octara_model::identity::NativeId;
    pub use octara_model::native::{
        NativeChange, NativeMeasureRequest, NativePlacement, NativeSlot, NativeSnapshot, NativeSnapshotRequest, TypedNativeCommand,
        TypedNativeEvent, TypedNativeProps,
    };
    pub use octara_runtime::module::*;
}
pub mod view;

pub use app::{App, AppDefinition, PreparedApp, Window, WindowActions, WindowDefinition};
pub use octara_model as model;
pub use octara_model::diagnostics;
pub use octara_runtime as runtime;
pub use octara_tree as tree;
pub use router::{RouteCodec, Router};
pub use view::*;

pub use authoring::*;
pub use octara_model::{
    capture::{CaptureSource, FrameReceipt, PaintFallback, PaintOutcome, PaintSample},
    identity::{EditorSessionId, TargetGuard},
    input::{
        BackPhase, ContactTarget, EditorEvent, GestureEvent, GesturePhase, HostReply, InteractionEvent, PointerId, PointerKind, WheelPhase,
    },
    memory::{CacheBudget, CachePriority, CacheTrim, ManagedCache, MemoryPressure},
    paint::{FrameScene, Item as PaintItem, Picture},
    privacy::{Redacted, SensitiveCx},
    text::{AtomicRange, CommitKind, TextEdit},
};
pub use octara_runtime::cycle::{AppError, CycleReceipt};
pub use octara_runtime::media::{CancellationToken, LoadedMedia, MediaFuture, MediaLoader, MediaProgress, MediaRequest, VideoAdapter};
pub use octara_runtime::{AppRuntime, CommitOutput, HostCommand, HostEngine, Input, ProjectError, ProjectFeedback, WindowRuntime};
pub use octara_tree::{
    NodeId, Tree, TreeDelta,
    editor::{EditorBackend, EditorRichText, EditorRope, EditorSession, EditorState},
};

/// Imports for authoring views with Octara.
pub mod prelude {
    pub use crate::authoring::*;
    pub use crate::view::*;
    pub use crate::{
        App, AppDefinition, AppError, AtomicRange, EditorBackend, EditorRichText, EditorRope, EditorState, GestureEvent, GesturePhase,
        RouteCodec, Router, Store, Window, WindowActions, WindowDefinition, ui,
    };
}
