//! Projects the host window API into X11 requests.

use super::*;

// SAFETY: This window owns the XID and retains the Xlib display. Closing it unmaps
// and unregisters it. The display remains valid through drop even if the server
// destroys the XID first, in which case the raw handle methods stop exposing it.
unsafe impl OsWindow for X11Window {
    fn raw_handles(&self) -> Result<(RawDisplayHandle, RawWindowHandle), String> {
        if self.state.destroyed.get() {
            return Err("The X11 window has been destroyed".into());
        }
        let display = XlibDisplayHandle::new(Some(self.native.display.as_ptr()), self.native.screen as i32);
        let mut window = XlibWindowHandle::new(self.state.xid.into());
        window.visual_id = self.visual.into();
        Ok((display.into(), window.into()))
    }

    fn host_surface(&self) -> HostSurface<'_> {
        let surface = HostSurface::new(HostSurfaceKind::Linux, Some(self.state.id));
        if self.state.destroyed.get() {
            return surface;
        }
        let handles = RawNativeSurface::Xlib { display: self.native.display.as_ptr(), window: self.state.xid.into() };
        // SAFETY: The display and window belong to this X11Window.
        unsafe { surface.with_raw_native(handles) }
    }

    fn physical_size(&self) -> [u32; 2] {
        if self.state.destroyed.get() { [0, 0] } else { self.state.size.get() }
    }

    fn scale_factor(&self) -> f32 {
        self.native.scale.get()
    }

    fn request_redraw(&mut self) {
        self.sender.send_event(PlatformEvent::WindowRedrawRequested(self.state.id));
    }

    fn is_focused(&self) -> bool {
        self.state.focused.get()
    }

    fn set_cursor(&mut self, style: CursorStyle) {
        if self.cursor_style == style {
            return;
        }
        let native = &self.native;
        let xid = self.state.xid;
        let cursor = if style == CursorStyle::None {
            hidden_cursor(native, xid).ok()
        } else {
            native.cursor.as_ref().and_then(|handle| handle.load_cursor(&native.conn, cursor_name(style)).ok())
        };
        let Some(cursor) = cursor else { return };
        let _ = native.conn.change_window_attributes(xid, &ChangeWindowAttributesAux::new().cursor(cursor));
        self.free_cursor();
        self.cursor = cursor;
        self.cursor_style = style;
    }

    fn request_user_attention(&mut self, attention: UserAttention) {
        let native = &self.native;
        self.change_state(true, &[native.atoms._NET_WM_STATE_DEMANDS_ATTENTION]);
        if attention == UserAttention::Critical {
            self.state.set_urgency(native, true);
        }
    }

    fn apply_presentation(
        &mut self,
        title: &str,
        scheme: ColorScheme,
        _material: WindowMaterial,
        _status: StatusBarStyle,
        level: WindowLevel,
    ) {
        let native = &self.native;
        let conn = &native.conn;
        let atoms = &native.atoms;
        let xid = self.state.xid;
        let _ = conn.change_property8(PropMode::REPLACE, xid, atoms._NET_WM_NAME, atoms.UTF8_STRING, title.as_bytes());
        let legacy: Vec<_> = title.chars().map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?')).collect();
        let _ = conn.change_property8(PropMode::REPLACE, xid, AtomEnum::WM_NAME, AtomEnum::STRING, &legacy);
        let variant: &[u8] = if scheme == ColorScheme::Dark { b"dark" } else { b"light" };
        let _ = conn.change_property8(PropMode::REPLACE, xid, atoms._GTK_THEME_VARIANT, atoms.UTF8_STRING, variant);
        self.set_level(level);
    }

    fn configure_chrome(&mut self, options: &WindowOptions) {
        let atoms = &self.native.atoms;
        match options.titlebar {
            TitlebarStyle::System => {
                let _ = self.native.conn.delete_property(self.state.xid, atoms._MOTIF_WM_HINTS);
            }
            TitlebarStyle::HiddenInset { .. } => {
                let _ = self.native.conn.change_property32(
                    PropMode::REPLACE,
                    self.state.xid,
                    atoms._MOTIF_WM_HINTS,
                    atoms._MOTIF_WM_HINTS,
                    &[2, 0, 0, 0, 0],
                );
            }
        }
    }

    fn window_geometry(&mut self, viewport: WindowViewport) -> WindowGeometry {
        let native = &self.native;
        let atoms = &native.atoms;
        let scale = native.scale.get();
        let states = self.states();
        let position = self.state.bounds(native).map(|(outer, inner)| {
            self.state.accessibility.borrow_mut().set_bounds(outer, inner);
            Point::new(outer.x / scale, outer.y / scale)
        });
        WindowGeometry {
            position,
            size: viewport.size,
            scale,
            maximized: states.contains(&atoms._NET_WM_STATE_MAXIMIZED_VERT) && states.contains(&atoms._NET_WM_STATE_MAXIMIZED_HORZ),
            fullscreen: states.contains(&atoms._NET_WM_STATE_FULLSCREEN),
            ..WindowGeometry::default()
        }
    }

    fn set_window_geometry(&mut self, geometry: WindowGeometryRequest) {
        let native = &self.native;
        let atoms = &native.atoms;
        let scale = native.scale.get();
        let fullscreen = [atoms._NET_WM_STATE_FULLSCREEN];
        let maximized = [atoms._NET_WM_STATE_MAXIMIZED_VERT, atoms._NET_WM_STATE_MAXIMIZED_HORZ];
        if geometry.fullscreen == Some(false) {
            self.change_state(false, &fullscreen);
        }
        if geometry.maximized == Some(false) {
            self.change_state(false, &maximized);
        }
        let position = geometry.position.filter(|point| point.x.is_finite() && point.y.is_finite());
        let size = geometry.size.filter(|size| size.width.is_finite() && size.height.is_finite() && size.width > 0.0 && size.height > 0.0);
        if position.is_some() || size.is_some() {
            let (x, y) = position.map_or((0, 0), |point| (pixel_coordinate(point.x, scale), pixel_coordinate(point.y, scale)));
            let [width, height] = size.map_or([0, 0], |size| pixel_size(size, scale));
            if self.shown && native.supports(atoms._NET_MOVERESIZE_WINDOW) {
                let flags = u32::from(Gravity::NORTH_WEST)
                    | (u32::from(position.is_some()) * 0x300)
                    | (u32::from(size.is_some()) * 0xc00)
                    | (1 << 12);
                self.message(atoms._NET_MOVERESIZE_WINDOW, [flags, i32::from(x) as u32, i32::from(y) as u32, width.into(), height.into()]);
            } else {
                let mut values = ConfigureWindowAux::new();
                if position.is_some() {
                    values = values.x(i32::from(x)).y(i32::from(y));
                }
                if size.is_some() {
                    values = values.width(u32::from(width)).height(u32::from(height));
                }
                let _ = native.conn.configure_window(self.state.xid, &values);
            }
        }
        if geometry.maximized == Some(true) {
            self.change_state(true, &maximized);
        }
        if geometry.fullscreen == Some(true) {
            self.change_state(true, &fullscreen);
        }
    }

    fn focus(&mut self) {
        let native = &self.native;
        if self.state.options.non_activating_panel || self.closed {
            return;
        }
        let time = native.timestamp.get();
        if native.supports(native.atoms._NET_ACTIVE_WINDOW) {
            self.message(native.atoms._NET_ACTIVE_WINDOW, [1, time, 0, 0, 0]);
        } else if self.state.mapped.get() {
            let _ = native.conn.set_input_focus(InputFocus::PARENT, self.state.xid, time);
        }
    }

    fn minimize(&mut self) {
        // ICCCM IconicState.
        self.message(self.native.atoms.WM_CHANGE_STATE, [3, 0, 0, 0, 0]);
    }

    fn toggle_maximize(&mut self) {
        let atoms = &self.native.atoms;
        if self.shown {
            self.message(atoms._NET_WM_STATE, [2, atoms._NET_WM_STATE_MAXIMIZED_VERT, atoms._NET_WM_STATE_MAXIMIZED_HORZ, 1, 0]);
        } else {
            let maximized = self.states().contains(&atoms._NET_WM_STATE_MAXIMIZED_VERT);
            self.change_state(!maximized, &[atoms._NET_WM_STATE_MAXIMIZED_VERT, atoms._NET_WM_STATE_MAXIMIZED_HORZ]);
        }
    }

    fn start_window_drag(&mut self) {
        let native = &self.native;
        let Some(pointer) = self.state.pointer.get().filter(|_| self.state.primary_down.get()) else { return };
        if !native.supports(native.atoms._NET_WM_MOVERESIZE) {
            return;
        }
        self.state.primary_down.set(false);
        let _ = native.conn.ungrab_pointer(native.timestamp.get());
        self.message(native.atoms._NET_WM_MOVERESIZE, [i32::from(pointer.root_x) as u32, i32::from(pointer.root_y) as u32, 8, 1, 1]);
    }

    fn start_drag_out(&mut self, items: Vec<DragItem>) -> bool {
        let native = &self.native;
        let mut source = native.source.borrow_mut();
        source.start(native, &self.state, &items).unwrap_or(false)
    }

    fn show(&mut self) {
        if self.closed || self.shown || self.state.destroyed.get() {
            return;
        }
        self.message(self.native.atoms._NET_REQUEST_FRAME_EXTENTS, [0; 5]);
        let _ = self.native.conn.map_window(self.state.xid);
        self.shown = true;
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.native.unregister(self.state.xid);
        if !self.state.destroyed.get() {
            let _ = self.native.conn.unmap_window(self.state.xid);
        }
    }

    fn text_input(&mut self) -> &mut dyn WindowTextInput {
        self
    }

    fn accessibility(&mut self) -> Option<&mut dyn WindowAccessibility> {
        Some(self)
    }

    fn request_service(&mut self, id: ServiceId, request: ServiceRequest) -> Option<ServiceCleanup> {
        let sender = self.sender.clone();
        let window = self.state.id;
        if let ServiceRequest::Print { document } = request {
            let outcome = crate::os::linux::printing::present(&document);
            crate::os::reply(&sender, window, octara_core::model::input::HostReply::ServiceReply { id, outcome });
            return Some(Box::new(|| {}));
        }
        self.clipboard.request(id, request, move |reply| crate::os::reply(&sender, window, reply))
    }
}
