//! Development requests and observations on the shared inspection wire.

pub use octara_core::model::devtools::LayoutProbe;
use octara_core::model::{
    geometry::Rect,
    style::Contain,
    theme::{FontSizeToken, RadiusToken, TextScale},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::TargetRef;

/// Test IDs reserved by the stock HUD for the Inspector's overlay filtering.
pub const HUD_ROOT: &str = "octara-devtools-hud";
pub const HUD_VISUALIZATION: &str = "octara-devtools-visualization";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LivePatch {
    /// Replace the window's temporary theme overrides. An empty patch restores the authored theme.
    Theme {
        #[serde(default)]
        tokens: ThemeTokens,
    },
    /// Replace a node's temporary layout probe. Null restores the authored layout.
    Layout { target: TargetRef, probe: Option<LayoutProbe> },
    /// Recompile an existing author shader, keeping its authored parameters and animation policy.
    Shader { target: TargetRef, wgsl: String },
}

impl LivePatch {
    pub(crate) fn target(&self) -> Option<TargetRef> {
        match self {
            Self::Layout { target, .. } | Self::Shader { target, .. } => Some(*target),
            Self::Theme { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeTokens {
    pub spacing: Option<f32>,
    /// Built-in or currently authored custom color tokens, as 8-bit sRGB RGBA.
    pub colors: BTreeMap<String, [u8; 4]>,
    pub radii: BTreeMap<RadiusToken, f32>,
    pub typography: BTreeMap<FontSizeToken, TextScale>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DevtoolsSnapshot {
    pub hovered: Option<TargetRef>,
    pub nodes: Vec<BoxModel>,
    /// Conservative paint coverage grouped by source node.
    pub pages: Vec<GpuPage>,
    pub damage: Vec<Rect>,
    pub backdrop: Vec<Rect>,
    pub overdraw: Vec<OverdrawTile>,
    pub graph: ReactiveGraph,
}

/// Box edges and track geometry in logical window coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxModel {
    pub target: TargetRef,
    pub margin: Rect,
    pub border: Rect,
    pub padding: Rect,
    pub content: Rect,
    pub contain: Contain,
    pub tracks: Vec<Rect>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GpuPage {
    pub id: u32,
    pub target: Option<TargetRef>,
    pub bounds: Rect,
    /// The region's observed draws and bounds match the previous sample.
    pub reused: bool,
}

/// Conservative draw coverage over a tile, based on submitted primitive bounds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverdrawTile {
    pub bounds: Rect,
    pub draws: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReactiveGraph {
    pub nodes: Vec<ReactiveNode>,
    pub cycle: Option<CausalCycle>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReactiveNode {
    pub id: u64,
    pub kind: ReactiveKind,
    pub sources: Vec<u64>,
    pub target: Option<TargetRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactiveKind {
    Signal,
    Memo,
    List,
    ListView,
    Row,
    TextBuffer,
    Structure,
    Binding,
    Watch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalCycle {
    pub delivered: bool,
    pub handled: bool,
    pub rounds: usize,
    pub writes: Vec<u64>,
    pub early_cutoffs: Vec<u64>,
    pub bindings: Vec<u64>,
}
