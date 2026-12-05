//! The shared snapshot and command model for Octara UI.

use crate::model::{geometry::Vec2, identity::TargetGuard};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::fmt;

pub use serde_json::Value as SemanticValue;

pub const SEMANTIC_PROTOCOL: &str = "octara.semantic/1";
pub const REDACTED: &str = "<redacted>";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticRole {
    #[default]
    Container,
    Window,
    Region,
    Heading,
    Text,
    Code,
    Diff,
    Button,
    Toggle,
    Input,
    Select,
    TabList,
    Tab,
    List,
    Table,
    Tree,
    Item,
    Dialog,
    Menu,
    Progress,
    Status,
    Link,
    Splitter,
    Terminal,
    Media,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollTarget {
    Start,
    End,
    Offset(Vec2),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticAction {
    Activate,
    SetText(String),
    Select(Vec<String>),
    ScrollTo(ScrollTarget),
    Invoke {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<SemanticValue>,
    },
}

impl fmt::Debug for SemanticAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Activate => "Activate",
            Self::SetText(_) => "SetText",
            Self::Select(_) => "Select",
            Self::ScrollTo(_) => "ScrollTo",
            Self::Invoke { .. } => "Invoke",
        };
        formatter.debug_struct(name).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticActionHint {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SemanticNode {
    pub target: TargetGuard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<TargetGuard>,
    pub role: SemanticRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<SemanticValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<SemanticActionHint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SemanticSnapshot {
    pub protocol: String,
    pub target: TargetGuard,
    pub revision: u64,
    pub nodes: Vec<SemanticNode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SemanticDelta {
    pub protocol: String,
    pub target: TargetGuard,
    pub base_revision: u64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upserted: Vec<SemanticNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<TargetGuard>,
    /// Complete outline order, supplied only when the order or membership changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Vec<TargetGuard>>,
}

impl SemanticSnapshot {
    /// A different tree incarnation needs a new snapshot.
    pub fn delta_from(&self, previous: &Self) -> Option<SemanticDelta> {
        if self.target != previous.target || self.protocol != previous.protocol {
            return None;
        }
        let old: FxHashMap<_, _> = previous.nodes.iter().map(|node| (node.target, node)).collect();
        let current: FxHashMap<_, _> = self.nodes.iter().map(|node| (node.target, node)).collect();
        let order = self.nodes.iter().map(|node| node.target);
        let reordered = !order.clone().eq(previous.nodes.iter().map(|node| node.target));
        Some(SemanticDelta {
            protocol: self.protocol.clone(),
            target: self.target,
            base_revision: previous.revision,
            revision: self.revision,
            upserted: self.nodes.iter().filter(|node| old.get(&node.target) != Some(node)).cloned().collect(),
            removed: previous.nodes.iter().filter(|node| !current.contains_key(&node.target)).map(|node| node.target).collect(),
            order: reordered.then(|| order.collect()),
        })
    }
}
