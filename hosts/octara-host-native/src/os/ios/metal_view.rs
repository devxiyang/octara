//! A render-only layer above the native subviews owned by the UIKit container.

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, NSObjectProtocol};
use objc2::{ClassType, MainThreadOnly, define_class, msg_send};
use objc2_quartz_core::CAMetalLayer;
use objc2_ui_kit::{UIView, UIViewAutoresizing};

define_class!(
    // SAFETY: UIKit creates and uses this view on the UI thread.
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraMetalView"]
    pub(super) struct MetalView;

    // SAFETY: UIView provides the protocol implementation.
    unsafe impl NSObjectProtocol for MetalView {}

    impl MetalView {
        #[unsafe(method(layerClass))]
        fn layer_class() -> &'static AnyClass {
            CAMetalLayer::class()
        }
    }
);

impl MetalView {
    pub(super) fn new(container: &UIView) -> Retained<Self> {
        // SAFETY: The parent and render view are owned by the same UIKit main thread.
        let view: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(container.mtm()).set_ivars(())), initWithFrame: container.bounds()] };
        view.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
        view.setUserInteractionEnabled(false);
        view.layer().setZPosition(1.0);
        container.addSubview(&view);
        view
    }
}
