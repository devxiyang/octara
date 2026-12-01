mod menu;

use std::io::Cursor;
use std::sync::Mutex;

use futures_lite::StreamExt;
use png::{ColorType, Decoder, Transformations};
use zbus::Proxy;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::ObjectPath;

use super::*;
use menu::DbusMenu;

const ITEM: &str = "/StatusNotifierItem";
const MENU: &str = "/MenuBar";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

type Pixmap = (i32, i32, Vec<u8>);

struct Contents {
    title: String,
    tooltip: String,
    icon: Vec<Pixmap>,
}

impl Contents {
    fn new(config: &TrayConfig, icon: Option<Pixmap>) -> Self {
        let title = config.title.as_deref().unwrap_or(&config.id).replace('\0', "");
        let tooltip = config.tooltip.as_deref().unwrap_or_default().replace('\0', "");
        Self { title, tooltip, icon: icon.into_iter().collect() }
    }
}

pub(super) struct Tray {
    watch_registration: Sender<()>,
    bus: Bus,
    contents: Arc<Mutex<Contents>>,
    menu: DbusMenu,
}

impl Tray {
    pub(super) async fn create(
        config: TrayConfig,
        icon: Option<Pixmap>,
        dispatcher: ModuleDispatcher,
        scope: ScopeId,
        task: &TaskCx,
    ) -> Result<Self, ModuleError> {
        let menu = DbusMenu::new(dispatcher.clone(), config.id.clone());
        menu.update(config.menu.as_ref())?;
        let contents = Arc::new(Mutex::new(Contents::new(&config, icon)));
        let item = StatusNotifier { id: config.id, dispatcher, contents: contents.clone() };
        let builder = Builder::session()
            .map_err(bus_error)?
            .serve_at(ITEM, item)
            .map_err(bus_error)?
            .serve_at(MENU, menu.clone())
            .map_err(bus_error)?;
        let bus = Bus::connect(builder, scope, task).await?;
        let watcher = Proxy::new_owned(bus.connection.clone(), WATCHER, "/StatusNotifierWatcher", WATCHER).await.map_err(bus_error)?;
        let mut owners = watcher.receive_owner_changed().await.map_err(bus_error)?;
        watcher.call::<_, _, ()>("RegisterStatusNotifierItem", &(ITEM,)).await.map_err(bus_error)?;
        let watch_registration = subscribe(scope, task, "desktop-shell tray watcher", async move {
            // Desktop panels can restart while the application remains open.
            while let Some(owner) = owners.next().await {
                if owner.is_some() {
                    let _ = watcher.call::<_, _, ()>("RegisterStatusNotifierItem", &(ITEM,)).await;
                }
            }
        })?;
        Ok(Self { bus, contents, menu, watch_registration })
    }

    pub(super) async fn update(&mut self, config: TrayConfig, icon: Option<Pixmap>) -> Result<(), ModuleError> {
        let revision = self.menu.update(config.menu.as_ref())?;
        *self.contents.lock().expect("desktop tray contents") = Contents::new(&config, icon);
        let item = SignalEmitter::new(&self.bus.connection, ITEM).map_err(bus_error)?;
        let menu = SignalEmitter::new(&self.bus.connection, MENU).map_err(bus_error)?;
        DbusMenu::layout_updated(&menu, revision, 0).await.map_err(bus_error)?;
        StatusNotifier::new_title(&item).await.map_err(bus_error)?;
        StatusNotifier::new_icon(&item).await.map_err(bus_error)?;
        StatusNotifier::new_tool_tip(&item).await.map_err(bus_error)?;
        Ok(())
    }

    pub(super) fn is_closed(&self) -> bool {
        self.bus.connection.is_closed()
    }

    pub(super) async fn close(self) {
        drop(self.watch_registration);
        self.bus.close().await;
    }
}

struct StatusNotifier {
    id: String,
    dispatcher: ModuleDispatcher,
    contents: Arc<Mutex<Contents>>,
}

impl StatusNotifier {
    fn click(&self) {
        let _ = self.dispatcher.emit(TrayClicked { id: self.id.clone() });
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem", spawn = false)]
impl StatusNotifier {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        &self.id
    }

    #[zbus(property)]
    fn title(&self) -> String {
        self.contents.lock().expect("desktop tray contents").title.clone()
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }

    #[zbus(property, name = "WindowId")]
    fn window_id(&self) -> u32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        if self.contents.lock().expect("desktop tray contents").icon.is_empty() { "application-x-executable" } else { "" }
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Pixmap> {
        self.contents.lock().expect("desktop tray contents").icon.clone()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<Pixmap> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<Pixmap> {
        Vec::new()
    }

    #[zbus(property, name = "ToolTip")]
    fn tool_tip(&self) -> (String, Vec<Pixmap>, String, String) {
        let contents = self.contents.lock().expect("desktop tray contents");
        (String::new(), Vec::new(), contents.title.clone(), contents.tooltip.clone())
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU)
    }

    fn activate(&self, _x: i32, _y: i32) {
        self.click();
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        self.click();
    }

    fn context_menu(&self, _x: i32, _y: i32) {
        self.click();
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal, name = "NewToolTip")]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

pub(super) fn decode_icon(icon: &TrayIcon) -> Result<Pixmap, ModuleError> {
    let invalid = || ModuleError::InvalidArgs("tray icon could not be decoded as PNG".into());
    let mut decoder = Decoder::new(Cursor::new(icon.bytes()));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or_else(invalid)?];
    let frame = reader.next_frame(&mut buffer).map_err(|_| invalid())?;
    let width = i32::try_from(frame.width).map_err(|_| invalid())?;
    let height = i32::try_from(frame.height).map_err(|_| invalid())?;
    let input = &buffer[..frame.buffer_size()];
    let mut argb = Vec::new();
    match frame.color_type {
        ColorType::Grayscale => argb.extend(input.iter().flat_map(|&g| [255, g, g, g])),
        ColorType::GrayscaleAlpha => argb.extend(input.as_chunks::<2>().0.iter().flat_map(|&[gray, alpha]| [alpha, gray, gray, gray])),
        ColorType::Rgb => argb.extend(input.as_chunks::<3>().0.iter().flat_map(|&[red, green, blue]| [255, red, green, blue])),
        ColorType::Rgba => argb.extend(input.as_chunks::<4>().0.iter().flat_map(|&[red, green, blue, alpha]| [alpha, red, green, blue])),
        ColorType::Indexed => return Err(invalid()),
    }
    Ok((width, height, argb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_pixels_are_transmitted_as_network_order_argb() {
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 1, 1);
            encoder.set_color(ColorType::Rgba);
            encoder.write_header().unwrap().write_image_data(&[10, 20, 30, 40]).unwrap();
        }
        assert_eq!(decode_icon(&TrayIcon::RgbaPng(png.into())).unwrap(), (1, 1, vec![40, 10, 20, 30]));
    }
}
