//! Browser-derived appearance, accessibility, and language preferences.

use crate::Driver;
use octara_core::model::theme::ColorScheme;
use octara_core::model::window::SystemPreferences;
use web_sys::MediaQueryList;

impl Driver {
    pub(super) fn system_preferences(&self) -> SystemPreferences {
        let dark = self.dark_mode.as_ref().is_some_and(MediaQueryList::matches);
        SystemPreferences {
            color_scheme: if dark { ColorScheme::Dark } else { ColorScheme::Light },
            reduced_motion: self.reduced_motion.as_ref().is_some_and(MediaQueryList::matches),
            reduced_transparency: self.reduced_transparency.as_ref().is_some_and(MediaQueryList::matches),
            locale: self.browser.navigator().language().filter(|tag| !tag.is_empty()).unwrap_or_else(|| "en-US".into()).into(),
            text_scale: self.root_text_scale(),
            high_contrast: self.high_contrast.as_ref().is_some_and(MediaQueryList::matches),
            ..SystemPreferences::default()
        }
    }

    fn root_text_scale(&self) -> f32 {
        self.document
            .document_element()
            .and_then(|root| self.browser.get_computed_style(&root).ok().flatten())
            .and_then(|style| style.get_property_value("font-size").ok())
            .and_then(|size| size.strip_suffix("px")?.parse::<f32>().ok())
            .map_or(1.0, |size| size / 16.0)
    }
}
