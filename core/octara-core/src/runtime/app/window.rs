//! Window lifecycle and positioning within the application.

use super::{AppCommand, AppRuntime, HostCommand};
use crate::model::identity::{TreeId, WindowId};
use crate::model::input::PointerId;
use crate::model::window::WindowGeometry;
use crate::runtime::cycle::AppError;
use crate::runtime::window::{DEFAULT_FRAME_INTERVAL, MountCx, WindowOptions, WindowRoot, WindowRuntime};
use crate::tree::NodeId;
use crate::tree::selection::DocSelection;
use slotmap::Key;
use std::time::Duration;

impl AppRuntime {
    /// Replace the policy used to construct future scroll motion in a window.
    pub fn set_scroll_physics(
        &mut self,
        id: WindowId,
        physics: impl crate::runtime::scroll::ScrollPhysics + 'static,
    ) -> Result<(), AppError> {
        self.require_active()?;
        let window = self.windows.get_mut(&id).ok_or(AppError::UnknownWindow(id))?;
        window.scroll_engine.physics = Box::new(physics);
        Ok(())
    }

    pub fn window(&self, id: WindowId) -> Option<&WindowRuntime> {
        self.windows.get(&id)
    }

    #[doc(hidden)]
    pub fn with_host_engine_mut<T: crate::runtime::HostEngine, R>(
        &mut self,
        id: WindowId,
        run: impl FnOnce(&crate::tree::Tree, &mut T) -> R,
    ) -> Option<R> {
        let window = self.windows.get_mut(&id)?;
        let engine = (&mut *window.engine as &mut dyn std::any::Any).downcast_mut()?;
        Some(run(&window.tree, engine))
    }

    /// Format a host-owned selection when the region supplies a custom clipboard representation.
    pub fn format_document_selection(&mut self, id: WindowId, region: NodeId, selection: DocSelection) -> Option<String> {
        let window = self.windows.get(&id)?;
        window.settled?;
        window.format_document_selection(&mut self.world, region, selection)
    }
    pub fn windows(&self) -> impl Iterator<Item = (&WindowId, &WindowRuntime)> {
        self.windows.iter()
    }

    /// Update one window's reported display cadence. Zero leaves the previous cadence in effect.
    pub fn set_window_frame_interval(&mut self, id: WindowId, interval: Duration) {
        let Some(window) = self.windows.get_mut(&id).filter(|_| !interval.is_zero()) else { return };
        window.has_host_frame_interval = true;
        if window.update_frame_interval(interval) {
            self.update_text_stream_interval();
        }
    }

    /// Use host display ticks to schedule frame-budgeted work in this window.
    pub fn use_display_frames(&mut self, window: WindowId) {
        let now = self.now();
        if let Some(window) = self.windows.get_mut(&window) {
            window.display_frame.get_or_insert(now);
        }
    }

    /// Whether frame-budgeted work is waiting for a display tick.
    pub fn needs_display_frame(&self, window: WindowId) -> bool {
        self.windows.get(&window).is_some_and(|window| !window.frame_requests.is_empty())
    }

    /// Makes work requested for this display frame ready for the next cycle.
    pub fn display_frame(&mut self, id: WindowId, timestamp: Duration) {
        let Some(window) = self.windows.get_mut(&id) else { return };
        if let Some(previous) = &mut window.display_frame
            && timestamp > *previous
        {
            *previous = timestamp;
            for trigger in window.frame_requests.drain() {
                if self.world.is_alive(trigger.id()) {
                    self.world.write(window.scope, Some(id)).notify(trigger);
                }
            }
        }
    }

    pub fn has_start_drag_out(&self, window: WindowId, id: PointerId) -> bool {
        self.staged_host.iter().chain(&self.published_host).any(|command| {
            matches!(command, HostCommand::StartDragOut { window: candidate, contact: Some(contact), .. } if *candidate == window && *contact == id)
        })
    }

    pub fn open_window(&mut self, options: WindowOptions, root: impl FnOnce(&mut MountCx<'_>) + 'static) -> Result<WindowId, AppError> {
        self.require_active()?;
        let id = self.commands.windows.insert(());
        self.commands.queued.push_back(AppCommand::Open { id, options: Box::new(options), root: Box::new(root) });
        if let Err(error) = self.run_cycle(None) {
            self.remove_window(id);
            self.staged_host
                .retain(|command| !matches!(command, HostCommand::Opened(window) | HostCommand::Closed(window) if *window == id));
            return Err(error);
        }
        Ok(id)
    }

    pub(crate) fn insert_window(&mut self, id: WindowId, mut options: WindowOptions, root: WindowRoot) {
        let restored = options.persistence_key.as_ref().and_then(|key| self.window_geometry.get(key)).copied();
        if let Some(geometry) = restored {
            let normal = options.persistence_key.as_ref().and_then(|key| self.normal_window_geometry.get(key));
            let bounds = normal.filter(|_| geometry.maximized || geometry.fullscreen).copied().unwrap_or(geometry);
            options.position = bounds.position.or(options.position);
            options.viewport.size = bounds.size;
            options.maximized = geometry.maximized;
        }
        if let Some(key) = &options.persistence_key
            && options.maximized
        {
            self.normal_window_geometry
                .entry(key.clone())
                .or_insert_with(|| WindowGeometry { maximized: false, ..options.initial_geometry() });
        }
        if let Some(scheme) = self.host_color_scheme() {
            options.presentation.theme.resolve_system_color_scheme(scheme);
        }
        let mut engine = (self.engine)(id, &options);
        engine.register_caches(&self.world.caches);
        engine.set_window_material(options.presentation.material);
        if let Some(preferences) = &self.host_preferences {
            engine.set_reduced_motion(preferences.reduced_motion);
        }
        let tree_id = TreeId::new(self.namespace, id.data().as_ffi());
        let mut window = WindowRuntime::new(&mut self.world, id, tree_id, options, restored, engine, root);
        if self.frame_telemetry_enabled {
            window.enable_frame_telemetry();
        }
        window.update_frame_interval(self.default_frame_interval);
        if let Some(preferences) = &self.host_preferences {
            window.set_style_preferences(preferences);
        }
        self.windows.insert(id, window);
        self.update_text_stream_interval();
        self.staged_host.push(HostCommand::Opened(id));
    }

    pub fn close_window(&mut self, window: WindowId) -> Result<(), AppError> {
        self.require_active()?;
        self.commands.queued.push_back(AppCommand::Close(window));
        self.run_cycle(None)?;
        Ok(())
    }

    pub(crate) fn remove_window(&mut self, id: WindowId) {
        self.clear_module_native_surface(id);
        if let Some(mut window) = self.windows.remove(&id) {
            self.update_text_stream_interval();
            if window.projection_open {
                window.engine.rollback();
            }
            self.commands.windows.remove(id);
            self.world.dispose(window.scope);
            self.tasks.cancel_retired_scopes(&self.world);
            self.cancel_platform_work();
            self.staged_host.push(HostCommand::Closed(id));
            if self.worker_pool().is_native() {
                // The tree contains retained data. Authoring callbacks and the
                // host projection still retire on this runtime's thread.
                drop(self.worker_pool().try_defer_drop(Box::new(window.tree)));
            }
        }
    }

    pub fn set_keyboard_open(&mut self, window: WindowId, open: bool) {
        if let Some(state) = self.windows.get_mut(&window) {
            state.keyboard_open = open;
        }
    }

    /// Schedule a fresh host projection after externally changed geometry.
    pub fn invalidate_projection(&mut self, window: WindowId) -> Result<(), AppError> {
        self.require_active()?;
        let window = self.windows.get_mut(&window).ok_or(AppError::UnknownWindow(window))?;
        window.force_project = true;
        Ok(())
    }
}

impl WindowRuntime {
    /// The effective window cadence, using 60 Hz while no cadence is configured.
    pub fn frame_interval(&self) -> Duration {
        if self.frame_interval.is_zero() { DEFAULT_FRAME_INTERVAL } else { self.frame_interval }
    }

    /// The most recent cadence reported by this window's display host.
    pub fn host_frame_interval(&self) -> Option<Duration> {
        self.has_host_frame_interval.then_some(self.frame_interval)
    }

    pub(super) fn update_frame_interval(&mut self, interval: Duration) -> bool {
        if self.frame_interval == interval {
            return false;
        }
        self.frame_interval = interval;
        for track in self.scroll_engine.tracks.values_mut() {
            track.set_frame_interval(interval);
        }
        true
    }

    #[doc(hidden)]
    pub fn host_engine<T: crate::runtime::HostEngine>(&self) -> Option<&T> {
        (&*self.engine as &dyn std::any::Any).downcast_ref()
    }
}
