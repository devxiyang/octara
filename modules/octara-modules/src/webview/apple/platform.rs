use super::{WKWebView, Web};
use crate::webview::protocol::RpcCall;
use crate::webview::{WebViewCommand, WebViewProps};
use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use octara::Rect;
use octara::module::{
    CallTicket, HostSurface, ModuleDispatcher, ModuleError, NativePlacement, NativeViewEmitter, NativeViewInstance, RawNativeSurface,
};
use std::any::Any;

#[path = "corners.rs"]
mod corners;
#[cfg(target_os = "macos")]
use objc2::runtime::AnyObject;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication, NSEventType, NSView, NSWindowOrderingMode};
#[cfg(target_os = "ios")]
use objc2_ui_kit::{UIEvent, UIView};

pub(crate) fn create(
    surface: HostSurface<'_>,
    props: WebViewProps,
    emitter: NativeViewEmitter,
) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
    let mtm = MainThreadMarker::new().ok_or(ModuleError::Unavailable)?;
    #[cfg(target_os = "macos")]
    let Some(RawNativeSurface::AppKit { ns_view: parent, .. }) = surface.raw_native() else { return Err(ModuleError::Unavailable) };
    #[cfg(target_os = "ios")]
    let Some(RawNativeSurface::UiKit { ui_view: parent, .. }) = surface.raw_native() else { return Err(ModuleError::Unavailable) };

    // SAFETY: The host vends a live view of the indicated platform for this call, on the main thread.
    let parent: &PlatformView = unsafe { parent.cast().as_ref() };
    let web = Web::new(mtm, props, emitter);
    let clip = Clip::new(mtm, parent, &web.view);
    Ok(Box::new(Instance { web, clip }))
}

#[cfg(target_os = "macos")]
type PlatformView = NSView;
#[cfg(target_os = "ios")]
type PlatformView = UIView;

#[cfg(target_os = "macos")]
define_class!(
    // SAFETY: AppKit permits subclassing NSView on the main thread.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraModuleAppKitWebViewClip"]
    struct Clip;

    impl Clip {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            if self.accepts_hit() {
                // SAFETY: Forward AppKit's hit test and pass hits outside the web view through.
                let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
                hit.filter(|view| !std::ptr::eq(&**view, self.as_super()))
            } else {
                None
            }
        }
    }
);

#[cfg(target_os = "ios")]
define_class!(
    // SAFETY: UIKit permits subclassing UIView on the main thread.
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraModuleUIKitWebViewClip"]
    struct Clip;

    impl Clip {
        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: NSPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            // SAFETY: Forward UIKit's hit test to UIView and pass hits outside the web view through.
            let hit: Option<Retained<UIView>> = unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            hit.filter(|view| !std::ptr::eq(&**view, self.as_super()))
        }
    }
);

#[cfg(target_os = "macos")]
impl Clip {
    fn new(mtm: MainThreadMarker, parent: &NSView, web: &WKWebView) -> Retained<Self> {
        let allocated = Self::alloc(mtm).set_ivars(());
        // SAFETY: AppKit is initialized and this is its main thread.
        let clip: Retained<Self> = unsafe { msg_send![super(allocated), initWithFrame: NSRect::ZERO] };
        clip.setHidden(true);
        clip.setWantsLayer(true);
        web.setWantsLayer(true);
        if let Some(layer) = web.layer() {
            layer.setMasksToBounds(true);
        }
        if let Some(layer) = clip.layer() {
            layer.setMasksToBounds(true);
            layer.setZPosition(0.0);
        }
        clip.addSubview(web);
        parent.addSubview_positioned_relativeTo(&clip, NSWindowOrderingMode::Below, None);
        clip
    }

    fn accepts_hit(&self) -> bool {
        if self.isHidden() {
            return false;
        }
        !NSApplication::sharedApplication(self.mtm()).currentEvent().is_some_and(|e| e.r#type() == NSEventType::ScrollWheel)
            || self.window().and_then(|w| w.firstResponder()).is_some_and(|r| {
                let any: &AnyObject = &r;
                any.downcast_ref::<NSView>().is_some_and(|view| view.isDescendantOf(self))
            })
    }

    fn place_view(&self, web: &WKWebView, placement: &NativePlacement) {
        let clip = placement.clip;
        let r = placement.rect;
        // SAFETY: Placement runs on the main thread in the host-owned view hierarchy.
        let parent = unsafe { self.superview() };
        let y = parent.filter(|parent| !parent.isFlipped()).map_or(clip.y, |p| p.bounds().size.height as f32 - clip.y - clip.h);
        self.setFrame(rect(Rect::new(clip.x, y, clip.w, clip.h)));
        if let Some(layer) = self.layer() {
            layer.setCornerRadius(f64::from(placement.clip_radius));
        }
        web.setFrame(rect(Rect::new(r.x - clip.x, r.y - clip.y, r.w, r.h)));
        if let Some(layer) = web.layer() {
            corners::apply(&layer, placement.radius, web.isFlipped());
        }
        self.setAlphaValue(f64::from(placement.opacity));
        self.setHidden(!placement.visible);
    }
}

#[cfg(target_os = "ios")]
impl Clip {
    fn new(mtm: MainThreadMarker, parent: &UIView, web: &WKWebView) -> Retained<Self> {
        let allocated = Self::alloc(mtm).set_ivars(());
        // SAFETY: UIKit is initialized and this is its main thread.
        let clip: Retained<Self> = unsafe { msg_send![super(allocated), initWithFrame: NSRect::ZERO] };
        clip.setClipsToBounds(true);
        clip.setHidden(true);
        clip.layer().setZPosition(0.0);
        web.setClipsToBounds(true);
        clip.addSubview(web);
        parent.addSubview(&clip);
        clip
    }

    fn place_view(&self, web: &WKWebView, placement: &NativePlacement) {
        let clip = placement.clip;
        let r = placement.rect;
        self.setFrame(rect(clip));
        self.layer().setCornerRadius(f64::from(placement.clip_radius));
        web.setFrame(rect(Rect::new(r.x - clip.x, r.y - clip.y, r.w, r.h)));
        corners::apply(&web.layer(), placement.radius, true);
        self.setAlpha(f64::from(placement.opacity));
        self.setHidden(!placement.visible);
    }
}

fn rect(r: Rect) -> NSRect {
    NSRect::new(NSPoint::new(f64::from(r.x), f64::from(r.y)), NSSize::new(f64::from(r.w.max(0.0)), f64::from(r.h.max(0.0))))
}

struct Instance {
    web: Web,
    clip: Retained<Clip>,
}

impl NativeViewInstance for Instance {
    fn update(&mut self, props: Box<dyn Any>) {
        if let Ok(props) = props.downcast::<WebViewProps>() {
            self.web.update(*props);
        }
    }

    fn place(&mut self, placement: &NativePlacement) {
        self.clip.place_view(&self.web.view, placement);
    }

    fn call(&mut self, _ticket: CallTicket, command: Box<dyn Any>, _reply: ModuleDispatcher) {
        match command.downcast::<WebViewCommand>() {
            Ok(command) => self.web.command(*command),
            Err(command) => {
                if let Ok(call) = command.downcast::<RpcCall>() {
                    self.web.rpc(*call);
                }
            }
        }
    }

    fn busy_reason(&self) -> Option<String> {
        self.web.busy()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.clip.removeFromSuperview();
    }
}
