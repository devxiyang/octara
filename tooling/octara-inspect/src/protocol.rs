//! Command and receipt schemas for semantic and diagnostic inspection.

use octara::runtime::RestartState;
use octara_core::model::{
    audit::AuditFinding,
    capture::{CaptureSource, PaintReceipt, PaintSample, Picture},
    diagnostics::{Code, Diagnostic},
    geometry::{LayoutBox, Point, SlotOrigin, Vec2, WindowViewport},
    identity::{EditorSessionId, TargetGuard, WindowId},
    input::{Button, EditorEvent, KeyEvent, Modifiers, PointerId, PointerKind},
    semantic::{SEMANTIC_PROTOCOL, SemanticAction, SemanticRole, SemanticSnapshot},
    semantics::{Checked, Relations, TextPosition},
    telemetry::FrameTelemetrySnapshot,
};
use serde::{Deserialize, Serialize};
use slotmap::Key as _;

pub mod devtools;
pub mod events;
pub mod repro;
use devtools::{DevtoolsSnapshot, LivePatch};

pub const PROTOCOL: &str = "octara.inspect/1";
pub type TargetRef = TargetGuard;

/// The full allocation identity, including the generation of a reused window slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowRef(pub u64);

impl From<WindowId> for WindowRef {
    fn from(id: WindowId) -> Self {
        Self(id.data().as_ffi())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentRequest {
    pub protocol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowRef>,
    #[serde(flatten)]
    pub command: AgentCommand,
}

impl AgentRequest {
    pub fn new(window: Option<WindowId>, command: AgentCommand) -> Self {
        let protocol = if matches!(command, AgentCommand::PollEvents { .. }) { events::EVENT_PROTOCOL } else { PROTOCOL };
        Self { protocol: protocol.into(), window: window.map(WindowRef::from), command }
    }

    /// Request a compact observation or guarded semantic action.
    pub fn semantic(window: Option<WindowRef>, command: AgentCommand) -> Self {
        Self { protocol: SEMANTIC_PROTOCOL.into(), window, command }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentCommand {
    Observe,
    /// Poll bounded window invalidations. An omitted cursor requests a reset.
    PollEvents {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_seen_seq: Option<u64>,
    },
    /// Enable collection and read the window's bounded frame history.
    FrameTelemetry,
    /// Observe geometry, retained painting, timing, and the reactive graph of a debug window.
    InspectDevtools,
    /// Temporarily override the appearance or geometry of a debug window.
    LivePatch {
        patch: LivePatch,
    },
    /// Arm reproduction capture and optionally capture automatically on a trigger.
    StartRepro {
        #[serde(default)]
        frame_budget_ms: Option<f64>,
        #[serde(default)]
        diagnostic: Option<String>,
    },
    /// Export the current recording or read the first completed automatic capture.
    CaptureRepro {
        #[serde(default)]
        automatic: bool,
    },
    Audit,
    Act {
        target: TargetRef,
        action: AgentAction,
    },
    Capture {
        #[serde(default)]
        source: CaptureSource,
        #[serde(default)]
        settle_ms: u64,
    },
    /// Capture the scoped deterministic CPU output, including unsupported features.
    CaptureSoftware {
        #[serde(default)]
        settle_ms: u64,
    },
    AdvanceClock {
        ms: u64,
    },
    SetPicking {
        enabled: bool,
    },
    ListWindows,
    /// Export the application's explicitly persisted state from a dev host.
    ExportRestartState,
    /// Ask a dev host to exit through its normal shutdown path.
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentAction {
    Tap {
        pos: Point,
        #[serde(default)]
        modifiers: Modifiers,
    },
    PointerDown {
        id: PointerId,
        #[serde(default)]
        pointer: PointerKind,
        pos: Point,
        #[serde(default)]
        button: Button,
        #[serde(default)]
        modifiers: Modifiers,
    },
    PointerMove {
        id: PointerId,
        pos: Point,
        #[serde(default)]
        modifiers: Modifiers,
    },
    PointerUp {
        id: PointerId,
        pos: Point,
        #[serde(default)]
        modifiers: Modifiers,
    },
    PointerCancel {
        id: PointerId,
    },
    Wheel {
        pos: Point,
        delta: Vec2,
        #[serde(default)]
        modifiers: Modifiers,
    },
    Key {
        event: KeyEvent,
    },
    Editor {
        event: Box<EditorEvent>,
    },
    Semantic {
        action: SemanticAction,
    },
    /// Move visible keyboard focus to the guarded node.
    Focus,
    /// Set or clear a retained document selection through the host input route.
    DocumentSelection {
        positions: Option<[TextPosition; 2]>,
    },
    ContextMenu,
    MenuCommand {
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Delivered,
    Refused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub observation_rev: u64,
    pub tree_rev: u64,
    pub settled: bool,
    pub committed_frame: Option<u64>,
    pub presented_frame: Option<u64>,
}

/// The executable identity published by a local launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildIdentity {
    pub digest: String,
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentReceipt {
    pub protocol: String,
    pub ok: bool,
    pub delivery: Delivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowRef>,
    pub progress: Progress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle: Option<octara::CycleReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<TreeSnapshot>,
    /// The compact cross-host outline. Layout and editor diagnostics live in `snapshot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<FrameTelemetrySnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devtools: Option<DevtoolsSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<events::EventBatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repro: Option<repro::ReproRecording>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub findings: Option<Vec<AuditFinding>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture: Option<Capture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software_capture: Option<SoftwareCapture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<Vec<WindowInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_state: Option<RestartState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

impl AgentReceipt {
    /// Report a refusal before dispatch, such as a client-side build precondition.
    pub fn refused(code: &Code, message: impl Into<String>) -> Self {
        let mut receipt = Self::success(None);
        receipt.fail(code, message, false);
        receipt
    }

    pub(crate) fn success(window: Option<WindowRef>) -> Self {
        Self {
            protocol: PROTOCOL.into(),
            ok: true,
            delivery: Delivery::Delivered,
            window,
            progress: Progress::default(),
            build: None,
            code: None,
            message: None,
            handled: None,
            cycle: None,
            snapshot: None,
            semantic: None,
            telemetry: None,
            devtools: None,
            events: None,
            event_sequence: None,
            repro: None,
            findings: None,
            capture: None,
            software_capture: None,
            windows: None,
            restart_state: None,
            diagnostics: Vec::new(),
        }
    }

    pub(crate) fn fail(&mut self, code: &Code, message: impl Into<String>, delivered: bool) {
        self.ok = false;
        self.delivery = if delivered { Delivery::Delivered } else { Delivery::Refused };
        self.code = Some(code.id.into());
        self.message = Some(message.into());
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowRef,
    pub target: TargetRef,
    pub title: String,
    pub viewport: WindowViewport,
    pub progress: Progress,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeSnapshot {
    pub viewport: WindowViewport,
    pub target: TargetRef,
    pub focus: Option<TargetRef>,
    pub modal: Option<TargetRef>,
    pub picking: bool,
    pub nodes: Vec<NodeSnapshot>,
    pub editor: Option<EditorSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeSnapshot {
    pub target: TargetRef,
    pub parent: Option<TargetRef>,
    /// Authoring scopes that supply this node's built-in environment fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_sources: Vec<octara_core::runtime::EnvSource>,
    pub test_id: Option<String>,
    pub role: Option<SemanticRole>,
    pub label: Option<String>,
    pub checked: Option<Checked>,
    pub relations: Relations<TargetRef>,
    pub value: Option<String>,
    pub text: Option<String>,
    /// The native view's optional inspection summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_props: Option<serde_json::Value>,
    pub geometry: Option<LayoutBox>,
    /// A virtual resident's content-space placement, separate from its local layout box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_origin: Option<SlotOrigin>,
    pub scroll_offset: Option<Vec2>,
    pub shown: bool,
    pub interactive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorSnapshot {
    pub session: EditorSessionId,
    pub document_rev: u64,
    pub secure: bool,
    pub value: Option<String>,
    pub selection: Option<(usize, usize)>,
    pub marked: Option<std::ops::Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capture {
    pub source: CaptureSource,
    pub sample: PaintSample,
    pub picture: Picture,
    pub effects: Vec<PaintReceipt>,
}

/// A CPU capture of one committed sample. Unsupported features are explicit in its outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftwareCapture {
    pub sample: PaintSample,
    #[serde(flatten)]
    pub outcome: SoftwareCaptureOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SoftwareCaptureOutcome {
    Complete { picture: Picture },
    Partial { picture: Picture, unsupported: Vec<String> },
}
