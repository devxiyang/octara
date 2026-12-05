//! Per-window tree, staging queues and callback lifetimes.

mod mount_state;
mod mounting;
mod runtime_state;
mod selection;
mod transaction;
#[doc(hidden)]
pub use mount_state::NodeHandle;
use mount_state::PendingHandle;

use crate::model::geometry::{LayoutBox, Point, Rect, Size, Vec2, WindowViewport};
pub use crate::model::identity::WindowId;
use crate::model::identity::{LogicalGroupKey, TreeId, ViewportRev, WindowRev};
use crate::model::input::{ContactTarget, DroppedFile, GestureEvent, KeyEvent, Modifiers};
use crate::model::native::TypedNativeEvent;
use crate::model::scroll::ScrollState;
use crate::model::semantics::TextClip;
use crate::model::theme::Theme;
pub use crate::model::window::{
    StatusBarStyle, SystemPreferences, TitlebarStyle, UserAttention, VibrancyMaterial, WindowChrome, WindowColorSpace, WindowGeometry,
    WindowGeometryRequest, WindowMaterial, WindowPresentation,
};
use crate::runtime::app::AppCommands;
use crate::runtime::arena::{ReactiveId, ReactiveWorld, ScopeId, ScopedState};
use crate::runtime::authoring::WindowAuthoring;
use crate::runtime::cx::{BuildCx, InteractionSignals, ReadCx, WriteCx};
use crate::runtime::cycle::TextInteraction;
use crate::runtime::engine::{CommitOutput, HostEngine};
use crate::runtime::graph::value::{ReadSignal, Signal, Trigger};
use crate::runtime::scroll::{ScrollEngine, ScrollWindow, ScrollWindowSubscription};
use crate::runtime::semantic::AgentSemantics;
use crate::runtime::task::TaskSpawner;
use crate::runtime::tooltip::HoverTooltip;
use crate::tree::arbiter::{InteractionArbiter, InteractionPayload, ScrollbarKey};
use crate::tree::delta::RetiredNode;
use crate::tree::editor::{EditorProposal, EditorRichText, EditorState};
use crate::tree::selection::DocSelection;
use crate::tree::tables::{CommandSlot, HandlerId, HandlerKind};
use crate::tree::transaction::{PendingNode, RetirementCache};
use crate::tree::{NodeChange, NodeId, NodeRef, NodeSpec, Retirement, RuntimeOp, TargetGuard, Tree, TreeDelta, TreeReceipt, TxBuilder};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

pub type WindowRoot = Box<dyn FnOnce(&mut MountCx<'_>)>;
pub type EngineFactory = Box<dyn Fn(WindowId, &WindowOptions) -> Box<dyn HostEngine>>;
pub(crate) const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

#[derive(Clone)]
pub struct WindowOptions {
    pub presentation: WindowPresentation,
    /// Color space for the native presentation surface. Defaults to sRGB.
    pub color_space: WindowColorSpace,
    pub viewport: WindowViewport,
    pub touch: bool,
    pub position: Option<Point>,
    pub min_size: Option<Size>,
    pub max_size: Option<Size>,
    pub resizable: bool,
    pub maximized: bool,
    pub titlebar: TitlebarStyle,
    /// Create a panel that can take keyboard focus without activating the application.
    pub non_activating_panel: bool,
    pub persistence_key: Option<String>,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            presentation: WindowPresentation::default(),
            color_space: WindowColorSpace::default(),
            viewport: WindowViewport {
                size: Size::new(800.0, 600.0),
                scale: 1.0,
                safe_area: None,
                keyboard_inset: 0.0,
                ..Default::default()
            },
            touch: false,
            position: None,
            min_size: None,
            max_size: None,
            resizable: true,
            maximized: false,
            titlebar: TitlebarStyle::default(),
            non_activating_panel: false,
            persistence_key: None,
        }
    }
}

impl WindowOptions {
    pub(crate) fn initial_geometry(&self) -> WindowGeometry {
        WindowGeometry {
            position: self.position,
            size: self.viewport.size,
            scale: self.viewport.scale,
            maximized: self.maximized,
            ..WindowGeometry::default()
        }
    }
}

pub enum HandlerEvent<'a> {
    Interaction { target: TargetGuard, kind: HandlerKind, payload: InteractionPayload, local_pos: Option<Point> },
    Gesture(&'a GestureEvent),
    FileDrop(&'a [DroppedFile]),
    Paste(&'a crate::model::input::PasteEvent),
    EditorInput { node: NodeId, value: &'a str },
    Key(KeyEvent),
    Command(&'a str),
    Focus { node: NodeId, focused: bool },
    Hover(bool),
    Link(&'a crate::model::input::LinkEvent),
    ContextMenu(&'a crate::model::input::ContextMenuEvent),
    TypedNative(&'a TypedNativeEvent),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HandlerOutcome {
    pub consumed: bool,
    pub scroll: Vec2,
}

pub(crate) type Handler = Box<dyn Fn(&mut WriteCx<'_>, &HandlerEvent<'_>) -> HandlerOutcome>;
pub(crate) type Reveal = Box<dyn Fn(&mut WriteCx<'_>, &dyn std::any::Any, Vec2)>;
pub(crate) type CopyRows = Box<dyn Fn(&mut ReadCx<'_>, NodeId, NodeId, bool) -> Option<Result<Vec<CopyRow>, ()>>>;

/// Content to copy from a virtual row between the selection endpoints.
pub enum CopyRow {
    Mounted(NodeId),
    Unmounted(String),
    Markdown { group: Option<LogicalGroupKey>, source: String },
}

pub(crate) struct ScopedCopyRows {
    pub node: NodeRef,
    pub scope: ScopeId,
    pub markdown: bool,
    pub call: CopyRows,
}

/// Selection metadata from one retained text node.
pub struct CopiedText {
    /// Outer-to-inner row keys between the selectable region and the text.
    pub rows: Vec<String>,
    /// The nearest logical group shared by a flattened sequence of rows.
    pub logical_group: Option<LogicalGroupKey>,
    /// The entire text node is selected.
    pub whole: bool,
    /// Every selectable text with content in the outermost keyed row is fully selected.
    pub whole_row: bool,
}

type FormatSelection = Box<dyn Fn(&mut ReadCx<'_>, &[CopiedText]) -> Option<String>>;

pub(crate) struct ScopedCopyFormat {
    node: NodeRef,
    scope: ScopeId,
    kind: Option<crate::model::input::CopyFormat>,
    format: FormatSelection,
}

pub(crate) type Binding = Box<dyn FnMut(&mut ReadCx<'_>) -> Vec<NodeChange>>;
type BeforeCommit = Box<dyn FnOnce(&mut MountCx<'_>)>;
type AfterCommit = Box<dyn FnOnce(&TreeReceipt)>;

pub(crate) trait Structure {
    fn check(&mut self, read: &mut ReadCx<'_>) -> bool;
    fn build(&mut self, mount: &mut MountCx<'_>);
}

struct Region<S, R, F> {
    previous: Option<S>,
    read: R,
    build: F,
}

impl<S: PartialEq, R: FnMut(&mut ReadCx<'_>) -> S, F: FnMut(&mut MountCx<'_>, &S)> Structure for Region<S, R, F> {
    fn check(&mut self, read: &mut ReadCx<'_>) -> bool {
        let next = (self.read)(read);
        if self.previous.as_ref() == Some(&next) {
            return false;
        }
        self.previous = Some(next);
        true
    }

    fn build(&mut self, mount: &mut MountCx<'_>) {
        (self.build)(mount, self.previous.as_ref().expect("region is read before build"));
    }
}

/// The latest scroll sample and effective content anchoring for a virtual viewport.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollSnapshot {
    pub state: ScrollState,
    pub maintain_anchor: bool,
    pub follow_tail: bool,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualViewportSample {
    pub size: Size,
    pub live_resize: bool,
}

pub(crate) enum FeedbackSignal {
    Media(Signal<crate::model::image::ImageState>),
    Geometry(Signal<Option<LayoutBox>>),
    LayoutBounds(Signal<Option<Rect>>),
    VirtualViewport(Signal<Option<VirtualViewportSample>>),
    VirtualRowSize(Signal<Option<Size>>),
    Composition(Signal<bool>),
    Editor(Signal<Option<EditorState>>),
    Scroll(Signal<Vec2>),
    ScrollWindow(ScrollWindowSubscription),
    ScrollSnapshot(ScopedState<ScrollSnapshot>),
    ScrollState(Signal<ScrollState>),
    ScrollAnchor(Signal<Option<NodeId>>),
    Pinned(Signal<bool>),
}

pub(crate) struct ScopedHandler {
    pub node: NodeRef,
    pub kind: HandlerKind,
    pub scope: ScopeId,
    pub call: Handler,
}

pub(crate) struct ScopedBinding {
    pub node: NodeRef,
    pub call: Binding,
}

pub(crate) struct ScopedFeedback {
    pub node: NodeRef,
    pub scope: ScopeId,
    pub signal: FeedbackSignal,
}

pub(crate) struct ScopedReveal {
    pub node: NodeRef,
    pub scope: ScopeId,
    pub call: Reveal,
}

#[derive(Default)]
pub(crate) struct MountWork {
    pub bindings: Vec<(ScopeId, ScopedBinding)>,
    pub structures: Vec<(ScopeId, Box<dyn Structure>)>,
    pub before: Vec<(ScopeId, BeforeCommit)>,
    pub after: Vec<AfterCommit>,
    retained_nodes: Vec<PendingHandle>,
    agent_semantics: Vec<(NodeRef, AgentSemantics)>,
    scroll_adjustments: Vec<ScopedState<Option<Vec2>>>,
    pub retire_scopes: Vec<ScopeId>,
    pub created: Vec<(ScopeId, PendingNode)>,
    element_scopes: Vec<(ScopeId, PendingNode)>,
    pub retire_nodes: FxHashSet<NodeRef>,
    retirement_cache: RefCell<RetirementCache>,
    pub parents: FxHashMap<NodeRef, NodeRef>,
    pub portal_owners: FxHashMap<NodeRef, Option<NodeRef>>,
    pub places: Vec<(NodeRef, usize, NodeRef)>,
    pub parked: FxHashSet<NodeRef>,
    pub virtual_scroll_shifts: FxHashMap<NodeRef, (Vec2, Option<bool>)>,
    pub place_by_child: FxHashMap<NodeRef, usize>,
    pub commands: FxHashMap<NodeRef, CommandSlot>,
}

pub struct MountCx<'a> {
    pub(crate) world: &'a mut ReactiveWorld,
    pub(crate) scope: ScopeId,
    pub(crate) window: &'a mut WindowRuntime,
    pub(crate) tasks: &'a TaskSpawner,
    pub(crate) current_structure: Option<ReactiveId>,
}

struct PendingEdit {
    node: NodeId,
    proposal: EditorProposal,
    staged: Option<String>,
    rich: Option<Box<EditorRichText>>,
}

pub struct WindowRuntime {
    pub(crate) id: WindowId,
    pub(crate) options: WindowOptions,
    pub(crate) pending_presentation: Option<WindowPresentation>,
    pub(crate) presentation_published: bool,
    pub(crate) scope: ScopeId,
    pub(crate) tree: Tree,
    pub(crate) engine: Box<dyn HostEngine>,
    pub(crate) authoring: WindowAuthoring,
    pub(crate) shortcut_modifier: Modifiers,
    pub(crate) root: Option<WindowRoot>,
    pub(crate) tx: TxBuilder,
    transaction_delta: TreeDelta,
    pub(crate) work: MountWork,
    pub(crate) arbiter: InteractionArbiter,
    pub(crate) tooltip: HoverTooltip,
    pub(crate) interaction: InteractionSignals,
    pub(crate) env: crate::runtime::env::EnvSignals,
    pub(crate) scrollbar_hovered: Option<ScrollbarKey>,
    pub(crate) pointer_motion: Option<(Point, Point)>,
    pub(crate) viewport_rev: ViewportRev,
    pub(crate) viewport_source: Signal<WindowViewport>,
    pub(crate) chrome_source: Signal<WindowChrome>,
    pub(crate) geometry_source: Signal<WindowGeometry>,
    pub(crate) geometry: WindowGeometry,
    pub(crate) handlers: FxHashMap<HandlerId, ScopedHandler>,
    pub(crate) structures: FxHashMap<ReactiveId, Box<dyn Structure>>,
    pub(crate) bindings: FxHashMap<ReactiveId, ScopedBinding>,
    node_scopes: FxHashMap<NodeId, ScopeId>,
    element_scopes: FxHashMap<NodeId, ScopeId>,
    pub(crate) agent_semantics: FxHashMap<NodeId, AgentSemantics>,
    node_handles: FxHashMap<NodeId, SmallVec<[NodeHandle; 1]>>,
    pub(crate) feedback: Vec<ScopedFeedback>,
    virtual_viewports: Vec<(ScopeId, NodeRef)>,
    /// Zero leaves scroll tracks on demand until the host or simulation supplies a cadence.
    pub(crate) frame_interval: Duration,
    pub(crate) has_host_frame_interval: bool,
    pub(crate) display_frame: Option<Duration>,
    pub(crate) frame_requests: FxHashSet<Trigger>,
    pub(crate) reveal: Vec<ScopedReveal>,
    pub(crate) copy_rows: Vec<ScopedCopyRows>,
    copy_formats: Vec<ScopedCopyFormat>,
    pub(crate) pending: TreeDelta,
    pub(crate) staged: TreeDelta,
    pub(crate) projection_open: bool,
    pub(crate) frame_telemetry: Option<crate::model::telemetry::FrameTelemetry>,
    pub(crate) frame_timings: crate::runtime::telemetry::WindowFrameTimings,
    pub(crate) force_project: bool,
    pub(crate) live_resize: bool,
    pub(crate) next_deadline: Option<Duration>,
    pub(crate) settled: Option<WindowRev>,
    pub(crate) last_commit: Option<CommitOutput>,
    pub(crate) committed_at: Option<Duration>,
    pub(crate) observation_rev: u64,
    pub(crate) transaction_count: u64,
    pub(crate) handler_seq: u64,
    pub(crate) keyboard_open: bool,
    pub(crate) scroll_engine: ScrollEngine,
    pub(crate) text: TextInteraction,
    pub(crate) back: Option<(u64, HandlerId)>,
    edit: Option<PendingEdit>,
}
