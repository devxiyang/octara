//! Values and capabilities used to author views.
//!
//! The shader macro compiles WebGPU materials and backdrop effects. Native
//! applications provide a scoped `CustomPass` encoder.
//!
//! ```ignore
//! use octara::ShaderArtifact;
//! use octara_macros::octara_shader;
//!
//! const TINT: ShaderArtifact = octara_shader!(material, r#"
//!     fn material(input: MaterialInput) -> vec4f {
//!         return vec4f(input.uv, input.params.x, 1.0);
//!     }
//! "#);
//!
//! const GLASS: ShaderArtifact = octara_shader!(backdrop, r#"
//!     fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
//!         let color = textureLoad(bg, vec2i(input.pixel), 0);
//!         return vec4f(color.rgb / max(color.a, 0.00001), color.a);
//!     }
//! "#);
//! ```
//!

pub use octara_core::model::ask::{
    Answer, Ask, ClipboardItem, ClipboardKinds, Menu, MenuItem, PrintDocument, PrintOutcome, PromptLevel, ServiceError, ServiceOutcome,
    ServiceRequest,
};
pub use octara_core::model::backdrop::{BackdropBlendMode, BackdropFilter};
pub use octara_core::model::custom::{
    BackdropEffect, CustomComputePass, CustomPass, CustomPassMode, ShaderArtifact, ShaderMaterial, TransitionEffect,
};
pub use octara_core::model::geometry::{
    Align, Edges, LayoutBox, Placement, Point, Rect, Side, Size, SlotOrigin, Vec2, VirtualExtent, WindowViewport, point,
};
pub use octara_core::model::identity::LogicalGroupKey;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use octara_core::model::image::CoreVideoFrame;
pub use octara_core::model::image::{
    AssetHandle, CachePolicy, ExternalTextureHandle, ExternalTextureKind, HttpMediaEntry, ImageSource, ImageState, VideoSource,
};
pub use octara_core::model::input::{
    Button, Chord, ContextMenuEvent, ContextMenuItem, CopyFormat, CursorStyle, DragItem, DragPayload, DragPointer, DragPreview, DropAxis,
    DropEvent, DropHover, DropPosition, DroppedFile, EditorCommand, Key, KeyEvent, LinkEvent, LinkEventKind, Modifiers, PasteEvent,
};
pub use octara_core::model::input::{OverscrollEvent, ScrollDismissesKeyboard};
pub use octara_core::model::motion::{Curve, FlipMode, Motion, PropClass, Spring, TextReveal, TextRevealKind, Track, TranslationTrack};
pub use octara_core::model::native::{NativeSlot, TypedNativeCommand, TypedNativeEvent, TypedNativeProps};
pub use octara_core::model::overlay::AnchorTarget;
pub use octara_core::model::paint::{
    Canvas, CanvasOp, CanvasText, FillRule, Icon, Image, LineCap, LineJoin, NodeIcon, ObjectFit, PaintInput, PaintProgram, Path, PathCmd,
    PathStyle, Stroke, Transform,
};
pub use octara_core::model::scroll::{
    OverscrollBehavior, ScrollActivity, ScrollAnchorPolicy, ScrollAxes, ScrollChaining, ScrollPolicy, ScrollSnap, ScrollState, ScrollWindow,
};
pub use octara_core::model::semantics::{A11yAction, Checked, Live, Orientation, Role, SortDirection, TextPosition};
pub use octara_core::model::style::{
    AlignItems, ColorTarget, Contain, Direction, Display, FlexDirection, FlexWrap, GridPos, JustifyContent, LayoutLength, Overflow,
    Position, ScrollbarVisibility, StyleProp, Transform3D, TransformOrigin, UserSelect,
};
pub use octara_core::model::system::{SystemEvent, UrlPayload, UrlSource};
pub use octara_core::model::text::{
    AutoCapitalize, Autocorrect, ClauseStyle, FontStyle, FontWeight, InlineAlign, InlineAttachment, InlineContent, InlinePill, InputTraits,
    KeyboardType, MarkedClause, PillStyle, ReturnKeyType, RichSpan, TextAlign, TextContentType, TextPreShaper, TextShapeRequest, TextStyle,
    Wrap as TextWrap,
};
pub use octara_core::model::theme::{
    BoxShadow, Breakpoint, Color, ColorExt, ColorScheme, ColorToken, ColorValue, ContainerWidthToken, Density, Family as FontFamilyToken,
    Fill, FontSizeToken, FontWeightToken, Gradient, GradientSpace, HapticToken, LeadingToken, LinearGradient, MaterialStyle, MaterialToken,
    MotionToken, OklchColor, RadiusToken, ResponsiveBreakpoint, ShadowToken, TextScale, Theme, ThemePack, ThemePatch, ThemeTokenOverlay,
    contrast, linear_color_stop, linear_gradient, oklch, over, p3, palette, rgb,
};
pub use octara_core::model::window::{
    StatusBarStyle, SystemPreferences, TitlebarStyle, UserAttention, VibrancyMaterial, WindowChrome, WindowColorSpace, WindowGeometry,
    WindowGeometryRequest, WindowLevel, WindowMaterial, WindowPresentation,
};
#[doc(hidden)]
pub use octara_core::runtime::ScopedState;
pub use octara_core::runtime::graph::{
    delta::{Changes, Cursor},
    list::{FlatItem, FlatKey, GroupInfo, Groups, IntoReadList, ListDelta, ReadList, RowSignal, StateList},
    text_buf::TextEdit as TextBufferEdit,
    text_stream::{TextStreamError, TextStreamOp, TextStreamSink},
    value::Memo,
};
pub use octara_core::runtime::media::{MediaCacheBackend, MediaResolver};
pub use octara_core::runtime::task::{Receiver, Sender, TaskId, WorkPriority, bounded_channel, channel};
pub use octara_core::runtime::{
    Binding, BuildCx, CleanupCx, CloseHandle, Field, HandlerEvent, HandlerOutcome, HoveredTooltip, Navigator, ReadCx, ReadSignal, Readable,
    RestartState, ScopeId, Signal, Store, TaskCx, TextBuffer, Trigger, Watch, WindowId, WindowOptions, Writable, WriteCx,
};
pub use octara_core::runtime::{Resource, ResourceState, StreamChanges, StreamCursor, StreamSignal};
pub use octara_core::tree::{
    arbiter::{Drag as DragEvent, DragPhase, InteractionPayload, TouchScrollStage},
    external::{ExtentAxis, ExternalExtentSource, ExternalTextSource, InvalidExternalText, external_extent_range, external_text_chunks},
    focus::FocusGroup,
    overlay::{FocusTrapFeatures, LayerGroupId, LayerPolicy},
    tables::HandlerKind,
};

/// Paint a single line at its full width or ellipsize it at its available width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOverflow {
    Visible,
    Ellipsis,
}

impl From<TextOverflow> for TextWrap {
    fn from(value: TextOverflow) -> Self {
        match value {
            TextOverflow::Visible => Self::None,
            TextOverflow::Ellipsis => Self::Truncate,
        }
    }
}
