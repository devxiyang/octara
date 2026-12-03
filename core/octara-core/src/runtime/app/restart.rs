//! Process restart state for application persistence and the development loop.

#[cfg(debug_assertions)]
mod dev;
#[cfg(test)]
mod tests;

use super::AppRuntime;
use crate::model::geometry::Vec2;
use crate::model::window::WindowGeometry;
use crate::runtime::arena::PersistedState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RestartState {
    pub state_schema: String,
    pub values: PersistedState,
    pub window_geometry: BTreeMap<String, WindowGeometry>,
    pub normal_window_geometry: BTreeMap<String, WindowGeometry>,
    /// Optional development handoff carried by both debug and release CLI builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<Box<DevRestartState>>,
}

#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DevRestartState {
    windows: BTreeMap<String, WindowState>,
    single_window: Option<WindowState>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct WindowState {
    scroll: Vec<ScrollState>,
    focus: Option<FocusState>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NodeIdentity {
    Id(String),
    TestId(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ScrollState {
    node: NodeIdentity,
    offset: Vec2,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FocusState {
    node: NodeIdentity,
    visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection: Option<SelectionState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SelectionState {
    bytes: usize,
    offsets: (usize, usize),
}

impl AppRuntime {
    pub fn set_state_schema(&mut self, schema: impl Into<String>) {
        self.state_schema = schema.into();
    }

    pub fn export_persisted(&self) -> RestartState {
        RestartState {
            state_schema: self.state_schema.clone(),
            values: self.world.export_persisted(),
            window_geometry: self.window_geometry.clone(),
            normal_window_geometry: self.normal_window_geometry.clone(),
            dev: None,
        }
    }

    pub fn import_persisted(&mut self, saved: RestartState) -> bool {
        if saved.state_schema != self.state_schema {
            return false;
        }
        self.world.import_persisted(saved.values);
        self.window_geometry = saved.window_geometry;
        self.normal_window_geometry = saved.normal_window_geometry;
        true
    }
}
