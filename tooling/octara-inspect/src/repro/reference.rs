use super::ReproError;
use crate::InspectHost;
use octara::{App, runtime::WindowRuntime};
use octara_core::model::{
    capture::{CaptureSource, Picture},
    geometry::{Edges, Rect, WindowViewport},
    identity::WindowId,
    telemetry::FrameTelemetrySnapshot,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub at: Duration,
    pub windows: Vec<WindowReference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowReference {
    pub id: WindowId,
    pub layout: [u8; 32],
    pub observation: [u8; 32],
    /// Pixel digest from the capture host's offscreen GPU readback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixels: Option<[u8; 32]>,
    /// Wall-clock stage timings and host admission data retained for diagnosis.
    pub telemetry: Option<FrameTelemetrySnapshot>,
}

impl Reference {
    pub fn capture(app: &mut App, host: &mut impl InspectHost) -> Result<Self, ReproError> {
        Self::capture_where(app, host, |_| true)
    }

    pub fn capture_where(
        app: &mut App,
        host: &mut impl InspectHost,
        mut include: impl FnMut(WindowId) -> bool,
    ) -> Result<Self, ReproError> {
        let at = app.runtime().now();
        let ids: Vec<_> = app.runtime().windows().map(|(&id, _)| id).filter(|&id| include(id)).collect();
        let mut windows = Vec::with_capacity(ids.len());
        for id in ids {
            let window = app.runtime().window(id).ok_or(ReproError::Invalid("a reference window disappeared during capture"))?;
            let sampled_at = window.committed_at().unwrap_or(at);
            let layout = layout_digest(window);
            let telemetry = window.frame_telemetry().map(|history| history.snapshot());
            let snapshot =
                app.runtime_mut().semantic_snapshot(id).ok_or(ReproError::Invalid("a reference window disappeared during capture"))?;
            let observation = Sha256::digest(serde_json::to_vec(&snapshot)?).into();
            let pixels = if host.supports_capture(CaptureSource::Painted) {
                let capture = host
                    .capture_at(app, id, CaptureSource::Painted, sampled_at)
                    .map_err(|reason| ReproError::Capture { window: id, reason })?;
                Some(pixel_digest(&capture.picture))
            } else {
                None
            };
            windows.push(WindowReference { id, layout, observation, pixels, telemetry });
        }
        Ok(Self { at, windows })
    }
}

fn pixel_digest(picture: &Picture) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(picture.width().to_le_bytes());
    digest.update(picture.height().to_le_bytes());
    digest.update(picture.rgba());
    digest.finalize().into()
}

fn layout_digest(window: &WindowRuntime) -> [u8; 32] {
    let mut digest = Sha256::new();
    let viewport = &window.options().viewport;
    let WindowViewport { size, scale, safe_area, keyboard_inset, .. } = *viewport;
    floats(&mut digest, [size.width, size.height, scale, keyboard_inset]);
    if let Some(rect) = mark_optional(&mut digest, safe_area) {
        floats(&mut digest, rect_coordinates(rect));
    }
    if viewport.horizontal_size_class.is_some()
        || viewport.vertical_size_class.is_some()
        || viewport.fold.is_some()
        || !viewport.occlusions.is_empty()
    {
        digest.update(b"viewport display geometry");
        digest.update(serde_json::to_vec(viewport).expect("serializable viewport display geometry"));
    }
    let tree = window.tree();
    for (node, _) in tree.nodes() {
        digest.update(node.bits().to_le_bytes());
        digest.update(tree.physical_parent(node).unwrap_or_default().bits().to_le_bytes());
        digest.update([u8::from(tree.is_shown(node))]);
        if let Some(geometry) = mark_optional(&mut digest, window.geometry(node)) {
            floats(&mut digest, rect_coordinates(geometry.rect));
            floats(&mut digest, edge_coordinates(geometry.padding));
            floats(&mut digest, edge_coordinates(geometry.border));
        }
        if let Some(origin) = mark_optional(&mut digest, tree.slot_origin(node)) {
            floats(&mut digest, [origin.0.x, origin.0.y]);
        }
        if let Some(scroll) = mark_optional(&mut digest, tree.scroll(node)) {
            floats(&mut digest, [scroll.offset.x, scroll.offset.y]);
        }
    }
    digest.finalize().into()
}

fn mark_optional<T>(digest: &mut Sha256, value: Option<T>) -> Option<T> {
    digest.update([u8::from(value.is_some())]);
    value
}

fn floats(digest: &mut Sha256, values: impl IntoIterator<Item = f32>) {
    for value in values {
        digest.update(value.to_bits().to_le_bytes());
    }
}

fn rect_coordinates(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.w, rect.h]
}

fn edge_coordinates(edges: Edges) -> [f32; 4] {
    [edges.top, edges.right, edges.bottom, edges.left]
}
