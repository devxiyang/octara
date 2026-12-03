//! Typed layout probes shared by development hosts and inspection clients.

use crate::model::geometry::Edges;
#[cfg(debug_assertions)]
use crate::model::geometry::Rect;
use crate::model::style::Contain;
use serde::{Deserialize, Serialize};

/// Temporary overrides in logical pixels. Omitted fields keep their authored value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutProbe {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub padding: Option<Edges>,
    pub margin: Option<Edges>,
    pub border: Option<Edges>,
    pub contain: Option<Contain>,
}

#[cfg(debug_assertions)]
#[derive(Default)]
pub struct LayoutDetails {
    pub margin: Edges,
    pub tracks: Vec<Rect>,
}
