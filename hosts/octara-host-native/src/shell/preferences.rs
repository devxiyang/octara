use super::Shell;
use crate::os::OsHost;
use octara::runtime::Input;
use octara_core::model::{input::HostReply, window::SystemPreferences};

impl Shell {
    pub(super) fn refresh_system_preferences(&mut self, os: &dyn OsHost) -> Result<(), String> {
        self.refresh_platform_accessibility(os);
        let mut next = self.app.runtime().host_system_preferences();
        next.color_scheme = os.color_scheme().unwrap_or(next.color_scheme);
        next.reduced_motion = os.reduced_motion().unwrap_or(next.reduced_motion);
        // Sync the public Reduce Transparency preference. Preserve the continuous glass baseline supplied to the runtime.
        next.reduced_transparency = os.reduced_transparency().unwrap_or(next.reduced_transparency);
        next.locale = os.locale().unwrap_or(next.locale);
        next.text_scale = os.text_scale().unwrap_or(next.text_scale);
        next.high_contrast = os.high_contrast().unwrap_or(next.high_contrast);
        next.bold_text = os.bold_text().unwrap_or(next.bold_text);
        next.font_contrast = os.font_contrast().unwrap_or(next.font_contrast);
        next.font_hinting = os.font_hinting().unwrap_or(next.font_hinting);
        self.apply_system_preferences(next)
    }

    pub(super) fn apply_system_preferences(&mut self, next: SystemPreferences) -> Result<(), String> {
        if next == self.app.runtime().host_system_preferences() {
            return Ok(());
        }
        let window = self.app.runtime().windows().next().map(|(&id, _)| id);
        if let Some(window) = window {
            self.dispatch(window, Input::Host(HostReply::SystemPreferencesChanged(next)))?;
        } else {
            self.set_runtime_preferences(next).map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}
