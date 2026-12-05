//! Shared interaction and presentation properties.

use crate::model::identity::NodeId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// The state of a checkable control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checked {
    #[default]
    Unchecked,
    Checked,
    Mixed,
}

impl From<bool> for Checked {
    fn from(checked: bool) -> Self {
        if checked { Self::Checked } else { Self::Unchecked }
    }
}

/// Authored references or their resolved node handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relations<T> {
    pub active_descendant: Option<T>,
    pub labelled_by: Option<T>,
    pub described_by: Option<T>,
    pub controls: Option<T>,
}

impl<T> Default for Relations<T> {
    fn default() -> Self {
        Self { active_descendant: None, labelled_by: None, described_by: None, controls: None }
    }
}

impl<T> Relations<T> {
    pub fn is_empty(&self) -> bool {
        self.active_descendant.is_none() && self.labelled_by.is_none() && self.described_by.is_none() && self.controls.is_none()
    }
}

/// Numeric bounds for controls such as sliders and progress indicators.
/// An absent value represents an unknown number, such as indeterminate progress.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericRange {
    pub value: Option<f64>,
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
}

/// A logical UTF-8 byte position within a retained text node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPosition {
    pub node: NodeId,
    pub offset: usize,
}

/// A text limit observed by a host after layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextClip {
    Ellipsis,
    LineClamp(u32),
}
