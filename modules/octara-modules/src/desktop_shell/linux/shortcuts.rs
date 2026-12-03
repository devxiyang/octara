use std::collections::HashMap;

use futures_lite::StreamExt;
use octara::{Key, Modifiers};
use zbus::Proxy;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Str};

use super::*;

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.GlobalShortcuts";

type Options = HashMap<String, OwnedValue>;
type Shortcuts = Vec<(String, Options)>;

pub(super) struct Hotkey {
    activation: Sender<()>,
    bus: Bus,
    trigger: String,
}

impl Hotkey {
    pub(super) async fn register(
        id: String,
        trigger: String,
        parent: &str,
        dispatcher: ModuleDispatcher,
        scope: ScopeId,
        task: &TaskCx,
    ) -> Result<Self, ModuleError> {
        // Each registration owns its own session. The portal accepts only one
        // BindShortcuts request per session. A disconnected client releases
        // its session, including an in-flight user approval request.
        let bus = Bus::connect(Builder::session().map_err(bus_error)?, scope, task).await?;
        let portal = Proxy::new(&bus.connection, DESTINATION, DESKTOP, INTERFACE).await.map_err(bus_error)?;
        let mut activations = portal.receive_signal("Activated").await.map_err(bus_error)?;
        let create_token = token()?;
        let session_token = token()?;
        let (request, mut response) = response_stream(&bus.connection, &create_token).await?;
        let options =
            Options::from([("handle_token".into(), string(&create_token)), ("session_handle_token".into(), string(&session_token))]);
        let handle: OwnedObjectPath = portal.call("CreateSession", &(options,)).await.map_err(bus_error)?;
        let mut results = portal_response(&request, &handle, &mut response).await?;
        let path = results.remove("session_handle").and_then(|value| String::try_from(value).ok()).ok_or(ModuleError::Unavailable)?;
        let session = OwnedObjectPath::try_from(path).map_err(|_| ModuleError::Unavailable)?;
        let session_proxy =
            Proxy::new(&bus.connection, DESTINATION, &session, "org.freedesktop.portal.Session").await.map_err(bus_error)?;
        let mut closed = session_proxy.receive_signal("Closed").await.map_err(bus_error)?;

        let bind_token = token()?;
        let (request, mut response) = response_stream(&bus.connection, &bind_token).await?;
        let preferred = Options::from([("description".into(), string(&id)), ("preferred_trigger".into(), string(&trigger))]);
        let options = Options::from([("handle_token".into(), string(&bind_token))]);
        let bound: OwnedObjectPath =
            portal.call("BindShortcuts", &(&session, [(id.as_str(), preferred)], parent, options)).await.map_err(bus_error)?;
        let mut results = portal_response(&request, &bound, &mut response).await?;
        let accepted = results.remove("shortcuts").and_then(|value| Shortcuts::try_from(value).ok()).unwrap_or_default();
        if !accepted.iter().any(|(bound_id, _)| *bound_id == id) {
            return Err(ModuleError::PermissionDenied);
        }

        let connection = bus.connection.clone();
        let activation = subscribe(scope, task, "desktop-shell portal activation", async move {
            race(
                async {
                    while let Some(message) = activations.next().await {
                        if let Ok((path, shortcut, _, _)) = message.body().deserialize::<(OwnedObjectPath, String, u64, Options)>()
                            && path == session
                            && shortcut == id
                        {
                            let _ = dispatcher.emit(GlobalHotkeyPressed { id: shortcut });
                        }
                    }
                },
                async {
                    let _ = closed.next().await;
                    let _ = connection.close().await;
                },
            )
            .await;
        })?;
        Ok(Self { bus, activation, trigger })
    }

    pub(super) fn trigger(&self) -> &str {
        &self.trigger
    }

    pub(super) fn is_closed(&self) -> bool {
        self.bus.connection.is_closed()
    }

    pub(super) async fn close(self) {
        drop(self.activation);
        self.bus.close().await;
    }
}

fn token() -> Result<String, ModuleError> {
    let mut entropy = [0; 16];
    getrandom::fill(&mut entropy).map_err(|_| ModuleError::Failed("could not generate a portal request token".into()))?;
    Ok(format!("octara_desktop_shell_{:032x}", u128::from_ne_bytes(entropy)))
}

async fn response_stream(
    connection: &Connection,
    token: &str,
) -> Result<(OwnedObjectPath, zbus::proxy::SignalStream<'static>), ModuleError> {
    let sender = connection.unique_name().ok_or(ModuleError::Unavailable)?.as_str().trim_start_matches(':').replace('.', "_");
    let path = OwnedObjectPath::try_from(format!("{DESKTOP}/request/{sender}/{token}")).map_err(|_| ModuleError::Unavailable)?;
    let proxy = Proxy::new(connection, DESTINATION, &path, "org.freedesktop.portal.Request").await.map_err(bus_error)?;
    let responses = proxy.receive_signal("Response").await.map_err(bus_error)?;
    Ok((path, responses))
}

async fn portal_response(
    expected: &OwnedObjectPath,
    returned: &OwnedObjectPath,
    signals: &mut zbus::proxy::SignalStream<'_>,
) -> Result<Options, ModuleError> {
    if expected != returned {
        return Err(ModuleError::Failed("the shortcut portal returned an unexpected request path".into()));
    }
    let message = signals.next().await.ok_or(ModuleError::Unavailable)?;
    let (response, results) = message.body().deserialize::<(u32, Options)>().map_err(bus_error)?;
    match response {
        0 => Ok(results),
        1 => Err(ModuleError::Cancelled),
        _ => Err(ModuleError::PermissionDenied),
    }
}

fn string(value: &str) -> OwnedValue {
    Str::from(value).into()
}

pub(super) fn trigger(chord: Chord) -> Option<String> {
    Some(shortcut_parts(chord, ["CTRL", "ALT", "SHIFT", "LOGO"], xkb_key(chord.key)?).join("+"))
}

pub(super) fn menu_shortcut(chord: Chord) -> Option<Vec<String>> {
    let key = match chord.key {
        Key::Char(ch) if ch.is_ascii_alphabetic() => ch.to_ascii_uppercase().to_string(),
        key => xkb_key(key)?,
    };
    Some(shortcut_parts(chord, ["Control", "Alt", "Shift", "Super"], key))
}

fn shortcut_parts(chord: Chord, names: [&str; 4], key: String) -> Vec<String> {
    let modifiers = if chord.platform_mod { chord.modifiers | Modifiers::CTRL } else { chord.modifiers };
    let mut keys = [Modifiers::CTRL, Modifiers::ALT, Modifiers::SHIFT, Modifiers::META]
        .into_iter()
        .zip(names)
        .filter(|(modifier, _)| modifiers.contains(*modifier))
        .map(|(_, name)| name.to_owned())
        .collect::<Vec<_>>();
    keys.push(key);
    keys
}

fn xkb_key(key: Key) -> Option<String> {
    let name = match key {
        Key::Tab => "Tab",
        Key::Enter => "Return",
        Key::Escape => "Escape",
        Key::Backspace => "BackSpace",
        Key::Delete => "Delete",
        Key::Space => "space",
        Key::Up => "Up",
        Key::Down => "Down",
        Key::Left => "Left",
        Key::Right => "Right",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "Page_Up",
        Key::PageDown => "Page_Down",
        Key::Menu => "Menu",
        Key::F(number @ 1..=35) => return Some(format!("F{number}")),
        Key::Char(ch) if ch.is_ascii_alphanumeric() => return Some(ch.to_ascii_lowercase().to_string()),
        Key::Char('+') => "plus",
        Key::Char('-') => "minus",
        Key::Char('=') => "equal",
        Key::Char('[') => "bracketleft",
        Key::Char(']') => "bracketright",
        Key::Char(';') => "semicolon",
        Key::Char('\'') => "apostrophe",
        Key::Char(',') => "comma",
        Key::Char('.') => "period",
        Key::Char('/') => "slash",
        Key::Char('\\') => "backslash",
        Key::Char('`') => "grave",
        Key::Char(' ') => "space",
        Key::Char(_) | Key::F(_) => return None,
    };
    Some(name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_triggers_preserve_octara_modifiers_and_xkb_names() {
        assert_eq!(trigger("mod+shift+k".parse().unwrap()).as_deref(), Some("CTRL+SHIFT+k"));
        assert_eq!(trigger("meta+f12".parse().unwrap()).as_deref(), Some("LOGO+F12"));
        assert_eq!(trigger("ctrl++".parse().unwrap()).as_deref(), Some("CTRL+plus"));
        assert_eq!(menu_shortcut("mod+meta+k".parse().unwrap()).unwrap(), vec!["Control", "Super", "K"]);
    }
}
