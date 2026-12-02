use super::OctaraView;
use crate::os::{PlatformEvent, PlatformSender, WindowAccessibility};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, Message};
use objc2_foundation::{NSArray, NSPoint};
use octara_model::identity::{TargetGuard, WindowId};
use octara_model::semantics::A11yAction;
use octara_pipeline::NativePublication;

struct AccessibilityHandler {
    window: WindowId,
    sender: PlatformSender,
}

impl accesskit::ActivationHandler for AccessibilityHandler {
    fn request_initial_tree(&mut self) -> Option<accesskit::TreeUpdate> {
        self.sender.send_event(PlatformEvent::AccessibilityEnabledChanged { window: self.window, enabled: true });
        None
    }
}

impl accesskit::ActionHandler for AccessibilityHandler {
    fn do_action(&mut self, request: accesskit::ActionRequest) {
        self.sender.send_event(PlatformEvent::AccessKitAction { window: self.window, request });
    }
}

pub(super) struct AccessibilityState {
    pub(super) adapter: accesskit_macos::Adapter,
    activation: AccessibilityHandler,
    published: Option<u64>,
}

impl AccessibilityState {
    fn new(view: &OctaraView, sender: PlatformSender) -> Self {
        let window = view.ivars().id;
        let actions = AccessibilityHandler { window, sender: sender.clone() };
        let focused = view.window().is_some_and(|window| window.isKeyWindow());
        // SAFETY: objc2 0.2 and 0.3 use the same Objective-C object pointers. The view is
        // a live NSView on the main thread, and the adapter keeps a weak reference to it.
        let adapter = unsafe { accesskit_macos::Adapter::new(std::ptr::from_ref(view).cast_mut().cast(), focused, actions) };
        Self { adapter, activation: AccessibilityHandler { window, sender }, published: None }
    }

    pub(super) fn children(&mut self) -> Option<Retained<NSArray<AnyObject>>> {
        let children = self.adapter.view_children(&mut self.activation);
        // SAFETY: AccessKit returns an autoreleased NSArray of Objective-C objects.
        unsafe { Retained::retain(children.cast()) }
    }

    pub(super) fn focus(&mut self) -> Option<Retained<AnyObject>> {
        let focus = self.adapter.focus(&mut self.activation);
        // SAFETY: AccessKit returns an autoreleased Objective-C object or null.
        unsafe { Retained::retain(focus.cast()) }
    }

    pub(super) fn hit_test(&mut self, point: NSPoint) -> Option<Retained<AnyObject>> {
        let point = accesskit_macos::NSPoint::new(point.x, point.y);
        let hit = self.adapter.hit_test(point, &mut self.activation);
        // SAFETY: AccessKit returns an autoreleased Objective-C object or null.
        unsafe { Retained::retain(hit.cast()) }
    }
}

pub(in super::super) struct Accessibility(Retained<OctaraView>);

impl Accessibility {
    pub(in super::super) fn new(view: &OctaraView, sender: PlatformSender) -> Self {
        view.ivars().accessibility.replace(Some(AccessibilityState::new(view, sender)));
        Self(view.retain())
    }
}

impl WindowAccessibility for Accessibility {
    fn synchronize(&mut self, publication: &NativePublication) {
        let mut slot = self.0.ivars().accessibility.borrow_mut();
        let Some(state) = slot.as_mut() else { return };
        let mut queued = Vec::new();
        if let Some(previous) = state.published {
            for (version, update) in publication.take_accessibility_updates() {
                if version >= previous {
                    queued.extend(state.adapter.update_if_active(|| update.as_ref().clone()));
                    state.published = Some(version);
                }
            }
        } else if let Some(frame) = publication.latest()
            && let Some(snapshot) = publication.snapshot_full()
        {
            queued.extend(state.adapter.update_if_active(|| {
                publication.take_accessibility_updates();
                state.published = Some(frame.number);
                snapshot
            }));
        }
        drop(slot);
        for events in queued {
            events.raise();
        }
    }

    fn clear(&mut self) {
        let sender = self.0.ivars().accessibility.borrow().as_ref().map(|state| state.activation.sender.clone());
        if let Some(sender) = sender {
            let state = AccessibilityState::new(&self.0, sender);
            let old = self.0.ivars().accessibility.replace(Some(state));
            // AccessKit may send destroyed notifications as it drops the old tree.
            drop(old);
        }
    }

    fn accepts_action(&self, _: &NativePublication, _: TargetGuard, _: &A11yAction) -> bool {
        // The driver validates AccessKit action requests against the published tree.
        false
    }
}
