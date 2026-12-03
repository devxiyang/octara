use super::IosHost;
use crate::os::{PlatformEvent, apple_preferences::Observer, scheduling};
use objc2_foundation::{NSCurrentLocaleDidChangeNotification, NSNotificationCenter};
use objc2_ui_kit::{
    UIAccessibilityBoldTextStatusDidChangeNotification, UIAccessibilityDarkerSystemColorsStatusDidChangeNotification,
    UIAccessibilityReduceMotionStatusDidChangeNotification, UIAccessibilityReduceTransparencyStatusDidChangeNotification,
    UIAccessibilitySpeakScreenStatusDidChangeNotification, UIAccessibilitySwitchControlStatusDidChangeNotification,
    UIAccessibilityVoiceOverStatusDidChangeNotification, UIApplicationDidReceiveMemoryWarningNotification,
    UIContentSizeCategoryDidChangeNotification,
};
use octara_core::model::{memory::MemoryPressure, system::SystemEvent};

impl IosHost {
    pub(super) fn observe_preferences(&mut self) {
        scheduling::interactive();
        // SAFETY: Foundation and UIKit expose these as static notification names.
        let names = unsafe {
            [
                NSCurrentLocaleDidChangeNotification,
                UIContentSizeCategoryDidChangeNotification,
                UIAccessibilityBoldTextStatusDidChangeNotification,
                UIAccessibilityDarkerSystemColorsStatusDidChangeNotification,
                UIAccessibilityReduceMotionStatusDidChangeNotification,
                UIAccessibilityReduceTransparencyStatusDidChangeNotification,
                UIAccessibilityVoiceOverStatusDidChangeNotification,
                UIAccessibilitySwitchControlStatusDidChangeNotification,
                UIAccessibilitySpeakScreenStatusDidChangeNotification,
            ]
        };
        let center = NSNotificationCenter::defaultCenter();
        self.preferences = Some(Observer::new(center.clone(), &names, self.events.sender(), || PlatformEvent::RefreshSystemPreferences));
        // SAFETY: UIKit supplies the warning name as a static NSString.
        let warning = unsafe { UIApplicationDidReceiveMemoryWarningNotification };
        self.memory_pressure = Some(Observer::new(center, &[warning], self.events.sender(), || {
            PlatformEvent::System(SystemEvent::MemoryPressure(MemoryPressure::Warning))
        }));
    }
}
