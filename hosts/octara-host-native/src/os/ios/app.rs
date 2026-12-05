//! UIApplication owns the main loop. Worker events are delivered on its main queue.

use super::{IosHost, scene};
use crate::os::{HostWake, OsHost, PlatformEvent, PlatformSender, ShellDriver};
use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class};
use objc2_foundation::{NSBundle, NSData, NSDictionary, NSError, NSString};
use objc2_ui_kit::{
    UIApplication, UIApplicationDelegate, UIApplicationLaunchOptionsKey, UISceneConfiguration, UISceneConnectionOptions, UISceneSession,
    UIWindowScene,
};
use octara::module::{HostLifecycleEvent, RemotePushRegistration};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::CString;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

#[derive(Default)]
struct Events {
    pending: VecDeque<PlatformEvent>,
    scheduled: bool,
    wake_pending: bool,
}

#[derive(Default)]
pub(super) struct Queue(Mutex<Events>);

impl Queue {
    pub(super) fn sender(self: &Arc<Self>) -> PlatformSender {
        let queue = self.clone();
        PlatformSender::new(move |event| queue.send(event))
    }

    pub(super) fn wake(self: &Arc<Self>) -> HostWake {
        self.sender().wake()
    }

    fn send(self: &Arc<Self>, event: PlatformEvent) {
        let mut events = self.0.lock().expect("UIKit event queue");
        if matches!(event, PlatformEvent::UserWake) {
            if events.wake_pending {
                return;
            }
            events.wake_pending = true;
        }
        events.pending.push_back(event);
        if !events.scheduled {
            events.scheduled = true;
            drop(events);
            DispatchQueue::main().exec_async(drain);
        }
    }

    fn pop(&self) -> Option<PlatformEvent> {
        let mut events = self.0.lock().expect("UIKit event queue");
        let event = events.pending.pop_front();
        if matches!(event, Some(PlatformEvent::UserWake)) {
            events.wake_pending = false;
        }
        event
    }

    fn begin_drain(&self) {
        self.0.lock().expect("UIKit event queue").scheduled = false;
    }
}

struct RunState {
    host: Box<IosHost>,
    driver: Box<dyn ShellDriver>,
    started: bool,
    deadline: Option<Instant>,
    ticket: u64,
}

impl RunState {
    fn start(&mut self, queue: &Arc<Queue>) -> Result<(), String> {
        if !self.started {
            self.host.observe_preferences();
            self.driver.start(&mut *self.host, queue.sender())?;
            self.started = true;
        }
        Ok(())
    }
}

static RUN: OnceLock<MainThreadBound<RefCell<Option<RunState>>>> = OnceLock::new();
static QUEUE: Mutex<Option<Arc<Queue>>> = Mutex::new(None);

fn run_state() -> &'static RefCell<Option<RunState>> {
    let main = MainThreadMarker::new().expect("UIKit dispatcher runs on the main thread");
    RUN.get_or_init(|| MainThreadBound::new(RefCell::new(None), main)).get(main)
}

fn queue() -> Option<Arc<Queue>> {
    QUEUE.lock().expect("UIKit queue registration").clone()
}

pub(super) fn run(host: Box<IosHost>, driver: Box<dyn ShellDriver>) -> Result<(), String> {
    let _main = MainThreadMarker::new().ok_or("UIKit requires the application main thread")?;
    if queue().is_some() {
        return Err("UIKit is already running".into());
    }
    let manifest = NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str("UIApplicationSceneManifest"));
    if manifest.and_then(|value| value.downcast::<NSDictionary>().ok()).is_none() {
        return Err("UIKit requires a UIApplicationSceneManifest dictionary in the app's Info.plist".into());
    }
    let mut arguments: Vec<_> = std::env::args_os()
        .map(|arg| CString::new(arg.as_encoded_bytes()).expect("process arguments cannot contain NUL").into_bytes_with_nul())
        .collect();
    let argc = i32::try_from(arguments.len()).map_err(|_| "too many UIKit launch arguments")?;
    let mut argv: Vec<_> = arguments.iter_mut().map(|arg| arg.as_mut_ptr().cast()).collect();
    argv.push(std::ptr::null_mut());

    *QUEUE.lock().expect("UIKit queue registration") = Some(host.events.clone());
    *run_state().borrow_mut() = Some(RunState { host, driver, started: false, deadline: None, ticket: 0 });
    let delegate = NSString::from_str(AppDelegate::class().name().to_str().expect("UIKit delegate name is ASCII"));
    let _ = scene::SceneDelegate::class();
    // SAFETY: UIKit runs on the main thread. argv has argc writable, NUL-terminated
    // arguments and a null sentinel. Both buffers and the registered class name live through the call.
    #[expect(deprecated, reason = "objc2's UIApplication::__main replacement is crate-private")]
    let code = unsafe { objc2_ui_kit::UIApplicationMain(argc, NonNull::new(argv.as_mut_ptr()).unwrap(), None, Some(&delegate)) };
    shutdown();
    *QUEUE.lock().expect("UIKit queue registration") = None;
    if code == 0 { Ok(()) } else { Err(format!("UIApplicationMain exited with status {code}")) }
}

pub(super) fn send(event: PlatformEvent) {
    if let Some(queue) = queue() {
        queue.send(event);
    }
}

/// Reproject a resized UIKit view in the current Core Animation transaction.
pub(super) fn layout_changed(window: octara::runtime::WindowId) {
    let event = PlatformEvent::WindowLayout(window);
    let Some(mut state) = run_state().borrow_mut().take() else {
        send(event);
        return;
    };
    let result = if state.started { state.driver.event(&mut *state.host, event).map(|_| ()) } else { Ok(()) };
    *run_state().borrow_mut() = Some(state);
    send(PlatformEvent::UserWake);
    if let Err(error) = result {
        finish(Some(error));
    }
}

/// Answer UIKit's responder before it applies its fallback. Reentrant callbacks
/// join the queue while the driver owns the host.
pub(super) fn send_key(event: PlatformEvent) -> bool {
    let Some(mut state) = run_state().borrow_mut().take() else {
        send(event);
        return false;
    };
    if !state.started {
        *run_state().borrow_mut() = Some(state);
        return false;
    }
    let result = (|| {
        while let Some(pending) = state.host.events.pop() {
            state.driver.event(&mut *state.host, pending)?;
        }
        state.driver.event(&mut *state.host, event)
    })();
    *run_state().borrow_mut() = Some(state);
    send(PlatformEvent::UserWake);
    match result {
        Ok(handled) => handled,
        Err(error) => finish(Some(error)),
    }
}

fn drain() {
    let Some(queue) = queue() else { return };
    queue.begin_drain();
    let Some(mut state) = run_state().borrow_mut().take() else { return };
    let result = (|| {
        if !scene::ready() {
            return Ok(false);
        }
        state.start(&queue)?;
        while let Some(event) = queue.pop() {
            state.driver.event(&mut *state.host, event)?;
        }
        let next = state.driver.idle(&mut *state.host)?;
        if state.deadline != next.deadline {
            state.deadline = next.deadline;
            state.ticket = state.ticket.wrapping_add(1);
            if let Some(deadline) = next.deadline {
                let ticket = state.ticket;
                let delay = DispatchTime::try_from(deadline.saturating_duration_since(Instant::now())).unwrap_or(DispatchTime::FOREVER);
                let _ = DispatchQueue::main().after(delay, move || {
                    let current = run_state().borrow_mut().as_mut().is_some_and(|state| {
                        if state.ticket != ticket {
                            return false;
                        }
                        state.deadline = None;
                        true
                    });
                    if current {
                        drain();
                    }
                });
            }
        }
        Ok(next.exit)
    })();
    *run_state().borrow_mut() = Some(state);
    match result {
        Ok(false) => {}
        Ok(true) => finish(None),
        Err(error) => finish(Some(error)),
    }
}

fn shutdown() {
    let state = run_state().borrow_mut().take();
    if let Some(mut state) = state
        && state.started
    {
        if let Err(error) = state.driver.event(&mut *state.host, PlatformEvent::WillTerminate) {
            state.host.report_error(&error);
        }
        if let Err(error) = state.driver.shutdown(&mut *state.host) {
            state.host.report_error(&error);
        }
    }
}

fn finish(error: Option<String>) -> ! {
    if let Some(error) = &error
        && let Some(state) = run_state().borrow().as_ref()
    {
        state.host.report_error(error);
    }
    shutdown();
    // UIApplicationMain does not return when an application-driven loop is finished.
    std::process::exit(i32::from(error.is_some()));
}

define_class!(
    // SAFETY: NSObject provides the zero-argument initializer used by UIKit for this delegate.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraAppDelegate"]
    struct AppDelegate;

    // SAFETY: NSObject supplies its protocol methods.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: The application delegate selectors match UIKit's signatures and run on the main thread.
    unsafe impl UIApplicationDelegate for AppDelegate {
        #[unsafe(method(application:didFinishLaunchingWithOptions:))]
        fn did_finish_launching(&self, _: &UIApplication, _: Option<&NSDictionary<UIApplicationLaunchOptionsKey, AnyObject>>) -> Bool {
            let Some(queue) = queue() else { return Bool::NO };
            let Some(mut state) = run_state().borrow_mut().take() else { return Bool::NO };
            let result = state.start(&queue);
            *run_state().borrow_mut() = Some(state);
            if let Err(error) = result {
                finish(Some(error));
            }
            Bool::YES
        }

        #[unsafe(method(application:didRegisterForRemoteNotificationsWithDeviceToken:))]
        fn did_register_remote_notifications(&self, _: &UIApplication, token: &NSData) {
            send(PlatformEvent::Lifecycle(HostLifecycleEvent::RemoteNotificationsRegistered(RemotePushRegistration::Token(
                token.to_vec(),
            ))));
        }

        #[unsafe(method(application:didFailToRegisterForRemoteNotificationsWithError:))]
        fn did_fail_to_register_remote_notifications(&self, _: &UIApplication, _: &NSError) {
            send(PlatformEvent::Lifecycle(HostLifecycleEvent::RemoteNotificationsRegistered(RemotePushRegistration::Failed)));
        }

        #[unsafe(method_id(application:configurationForConnectingSceneSession:options:))]
        fn configuration(
            &self,
            _: &UIApplication,
            session: &UISceneSession,
            _: &UISceneConnectionOptions,
        ) -> Retained<UISceneConfiguration> {
            let configuration = UISceneConfiguration::initWithName_sessionRole(self.mtm().alloc(), None, &session.role());
            // SAFETY: The scene and delegate implement UIKit's application-scene contracts.
            unsafe {
                configuration.setSceneClass(Some(UIWindowScene::class()));
                configuration.setDelegateClass(Some(scene::SceneDelegate::class()));
            }
            configuration
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _: &UIApplication) {
            shutdown();
        }
    }
);
