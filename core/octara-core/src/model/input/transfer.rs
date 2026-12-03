use super::{Modifiers, PointerKind};
use crate::model::geometry::Point;
use crate::model::identity::TargetGuard;
use std::{fmt, path::PathBuf, sync::Arc};

/// Data offered to the platform for a drag that can leave this application.
#[derive(Clone, PartialEq, Eq)]
pub enum DragItem {
    Text(String),
    File(PathBuf),
    Image { media_type: String, bytes: Vec<u8> },
}

impl fmt::Debug for DragItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Text(_) => "Text(<redacted>)",
            Self::File(_) => "File(<redacted>)",
            Self::Image { .. } => "Image(<redacted>)",
        })
    }
}

/// Authored data carried for the lifetime of an in-app drag.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPayload {
    pub kind: Arc<str>,
    pub data: Arc<serde_json::Value>,
    pub preview_label: Option<Arc<str>>,
}

impl DragPayload {
    pub fn new(kind: impl Into<Arc<str>>, data: impl Into<serde_json::Value>) -> Self {
        Self { kind: kind.into(), data: Arc::new(data.into()), preview_label: None }
    }

    pub fn preview_label(mut self, label: impl Into<Arc<str>>) -> Self {
        self.preview_label = Some(label.into());
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    Inside,
    After,
}

/// A change in a receiver's drag hover. A missing position indicates departure.
#[derive(Clone, Debug, PartialEq)]
pub struct DropHover {
    pub source: TargetGuard,
    pub payload: DragPayload,
    pub position: Option<DropPosition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DropEvent {
    pub source: TargetGuard,
    pub kind: Arc<str>,
    pub data: Arc<serde_json::Value>,
    pub position: DropPosition,
    pub modifiers: Modifiers,
}

/// Window-space pointer coordinates for an active drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragPointer {
    pub kind: PointerKind,
    pub origin: Point,
    pub position: Point,
}

/// The active in-app transfer, available to caller-owned preview views.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPreview {
    pub source: TargetGuard,
    pub payload: DragPayload,
    /// Keyboard transfers have no pointer position.
    pub pointer: Option<DragPointer>,
}
