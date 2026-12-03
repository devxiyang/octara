use std::ptr::{self, NonNull};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSNumber, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNErrorCode, UNErrorDomain, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier, UNNotificationPresentationOptions, UNNotificationRequest,
    UNNotificationResponse, UNNotificationSettings, UNNotificationSound, UNNotificationTrigger, UNTimeIntervalNotificationTrigger,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use octara::module::RemotePushRegistration;

use super::*;

type CenterDelegate = ProtocolObject<dyn UNUserNotificationCenterDelegate>;

pub(crate) struct Apple {
    center: Retained<UNUserNotificationCenter>,
    delegate: Retained<Delegate>,
    push_waiters: Vec<CallTicket>,
}

impl Apple {
    pub(crate) fn new(dispatcher: ModuleDispatcher) -> Option<Self> {
        MainThreadMarker::new()?;
        // The macOS center requires an application bundle.
        NSBundle::mainBundle().bundleIdentifier()?;
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let previous = center.delegate().as_ref().map(Weak::from_retained);
        let delegate = Delegate::alloc().set_ivars(DelegateState { dispatcher, previous });
        // SAFETY: Delegate inherits NSObject's zero-argument initializer.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some(Self { center, delegate, push_waiters: Vec::new() })
    }

    pub(crate) fn call(&mut self, ticket: CallTicket, call: Call, cx: &mut ModuleCallCx<'_>) {
        let dispatcher = cx.dispatcher();
        match call {
            Call::Permission(PermissionQuery::Get) => {
                let completion = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
                    // SAFETY: The system passes live settings for the duration of the callback.
                    let status = permission(unsafe { settings.as_ref() }.authorizationStatus());
                    PermissionQuery::Get.resolve(&dispatcher, ticket, Ok(status));
                });
                self.center.getNotificationSettingsWithCompletionHandler(&completion);
            }
            Call::Permission(PermissionQuery::Request) => {
                let completion = RcBlock::new(move |granted: Bool, error: *mut NSError| {
                    let status = match notification_result(error) {
                        Ok(()) if granted.as_bool() => Ok(PermissionStatus::Granted),
                        Ok(()) | Err(ModuleError::PermissionDenied) => Ok(PermissionStatus::Denied),
                        Err(error) => Err(error),
                    };
                    PermissionQuery::Request.resolve(&dispatcher, ticket, status);
                });
                let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Badge | UNAuthorizationOptions::Sound;
                self.center.requestAuthorizationWithOptions_completionHandler(options, &completion);
            }
            Call::Schedule(notification) => {
                let request = request(notification);
                let completion = RcBlock::new(move |error: *mut NSError| {
                    let _ = dispatcher.resolve::<ScheduleNotification>(ticket, notification_result(error));
                });
                self.center.addNotificationRequest_withCompletionHandler(&request, Some(&completion));
            }
            Call::Cancel(id) => {
                let ids = NSArray::from_retained_slice(&[NSString::from_str(&id)]);
                self.center.removePendingNotificationRequestsWithIdentifiers(&ids);
                self.center.removeDeliveredNotificationsWithIdentifiers(&ids);
                let _ = cx.reply::<CancelNotification>(Ok(()));
            }
            Call::CancelAll => {
                self.center.removeAllPendingNotificationRequests();
                self.center.removeAllDeliveredNotifications();
                let _ = cx.reply::<CancelAllNotifications>(Ok(()));
            }
            Call::RemotePush => {
                let Some(main) = MainThreadMarker::new() else {
                    let _ = cx.reply::<RegisterRemotePush>(Err(ModuleError::Unavailable));
                    return;
                };
                self.push_waiters.push(ticket);
                if self.push_waiters.len() == 1 {
                    #[cfg(target_os = "macos")]
                    objc2_app_kit::NSApplication::sharedApplication(main).registerForRemoteNotifications();
                    #[cfg(target_os = "ios")]
                    objc2_ui_kit::UIApplication::sharedApplication(main).registerForRemoteNotifications();
                }
            }
        }
    }

    pub(crate) fn cancel(&mut self, ticket: CallTicket) {
        self.push_waiters.retain(|&pending| pending != ticket);
    }

    pub(crate) fn push_registered(&mut self, registration: &RemotePushRegistration, dispatcher: &ModuleDispatcher) {
        let result = match registration {
            RemotePushRegistration::Token(token) => Ok(RemotePushToken::Apns(token.clone())),
            RemotePushRegistration::Failed => Err(ModuleError::Failed("Apple Push Notification service registration failed".into())),
        };
        for ticket in self.push_waiters.drain(..) {
            let _ = dispatcher.resolve::<RegisterRemotePush>(ticket, result.clone());
        }
    }
}

impl Drop for Apple {
    fn drop(&mut self) {
        if self.center.delegate().is_some_and(|current| ptr::eq(&*current, ProtocolObject::from_ref(&*self.delegate))) {
            self.center.setDelegate(self.delegate.ivars().previous().as_deref());
        }
    }
}

fn permission(status: UNAuthorizationStatus) -> PermissionStatus {
    match status {
        UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional | UNAuthorizationStatus::Ephemeral => {
            PermissionStatus::Granted
        }
        UNAuthorizationStatus::Denied => PermissionStatus::Denied,
        UNAuthorizationStatus::NotDetermined => PermissionStatus::NotDetermined,
        _ => PermissionStatus::Restricted,
    }
}

fn notification_result(error: *mut NSError) -> Result<(), ModuleError> {
    // SAFETY: The system passes either nil or a live NSError for the callback.
    let Some(error) = (unsafe { error.as_ref() }) else { return Ok(()) };
    // SAFETY: The framework's exported domain is an immutable NSString.
    if unsafe { UNErrorDomain }.is_some_and(|domain| &*error.domain() == domain) && error.code() == UNErrorCode::NotificationsNotAllowed.0 {
        return Err(ModuleError::PermissionDenied);
    }
    Err(ModuleError::Failed(format!("Apple notification operation failed ({})", error.code())))
}

fn request(notification: LocalNotification) -> Retained<UNNotificationRequest> {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&notification.title));
    if let Some(body) = notification.body {
        content.setBody(&NSString::from_str(&body));
    }
    if let Some(subtitle) = notification.subtitle {
        content.setSubtitle(&NSString::from_str(&subtitle));
    }
    if let Some(thread_id) = notification.thread_id {
        content.setThreadIdentifier(&NSString::from_str(&thread_id));
    }
    if let Some(badge) = notification.badge {
        content.setBadge(Some(&NSNumber::numberWithUnsignedInt(badge)));
    }
    if notification.sound == NotificationSound::Default {
        content.setSound(Some(&UNNotificationSound::defaultSound()));
    }

    let (keys, values): (Vec<_>, Vec<_>) =
        notification.data.iter().map(|(key, value)| (NSString::from_str(key), NSString::from_str(value))).unzip();
    let keys = keys.iter().map(|key| &**key).collect::<Vec<_>>();
    let data = NSDictionary::from_retained_objects(&keys, &values);
    // SAFETY: The dictionary contains only immutable property-list strings.
    unsafe { content.setUserInfo(data.cast_unchecked()) };

    let trigger = notification
        .deliver_after
        .filter(|delay| !delay.is_zero())
        .map(|delay| UNTimeIntervalNotificationTrigger::triggerWithTimeInterval_repeats(delay.as_secs_f64(), false));
    UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&notification.id),
        &content,
        trigger.as_deref().map(|trigger| trigger as &UNNotificationTrigger),
    )
}

struct DelegateState {
    dispatcher: ModuleDispatcher,
    previous: Option<Weak<CenterDelegate>>,
}

impl DelegateState {
    fn previous(&self) -> Option<Retained<CenterDelegate>> {
        self.previous.as_ref().and_then(Weak::load)
    }

    fn tap(&self, response: &UNNotificationResponse) {
        let action = response.actionIdentifier();
        // SAFETY: The framework exports immutable NSString action identifiers.
        let (default, dismiss) = unsafe { (UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier) };
        if &*action == dismiss {
            return;
        }
        let request = response.notification().request();
        let user_info = request.content().userInfo();
        let data = user_info
            .keys()
            .filter_map(|key| {
                let value = user_info.objectForKey(&key)?.downcast::<NSString>().ok()?;
                let key = key.downcast::<NSString>().ok()?;
                Some((key.to_string(), value.to_string()))
            })
            .collect();
        let event =
            NotificationTapped { id: request.identifier().to_string(), action_id: (&*action != default).then(|| action.to_string()), data };
        let _ = emit_tap(&self.dispatcher, event);
    }
}

define_class!(
    // SAFETY: The delegate inherits NSObject and holds a synchronized dispatcher and zeroing weak delegate.
    #[unsafe(super(NSObject))]
    #[name = "OctaraNotificationCenterDelegate"]
    #[ivars = DelegateState]
    struct Delegate;

    // SAFETY: NSObject supplies its protocol methods.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: The method signatures match UserNotifications, and the completion handler is delivered once.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            center: &UNUserNotificationCenter,
            notification: &UNNotification,
            complete: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            if let Some(previous) = self.ivars().previous()
                && previous.respondsToSelector(sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:))
            {
                previous.userNotificationCenter_willPresentNotification_withCompletionHandler(center, notification, complete);
            } else {
                complete.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound
                    | UNNotificationPresentationOptions::Badge,));
            }
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_respond(&self, center: &UNUserNotificationCenter, response: &UNNotificationResponse, complete: &DynBlock<dyn Fn()>) {
            self.ivars().tap(response);
            if let Some(previous) = self.ivars().previous()
                && previous.respondsToSelector(sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))
            {
                previous.userNotificationCenter_didReceiveNotificationResponse_withCompletionHandler(center, response, complete);
            } else {
                complete.call(());
            }
        }

        #[unsafe(method(userNotificationCenter:openSettingsForNotification:))]
        fn open_settings(&self, center: &UNUserNotificationCenter, notification: Option<&UNNotification>) {
            if let Some(previous) = self.ivars().previous()
                && previous.respondsToSelector(sel!(userNotificationCenter:openSettingsForNotification:))
            {
                previous.userNotificationCenter_openSettingsForNotification(center, notification);
            }
        }
    }
);
