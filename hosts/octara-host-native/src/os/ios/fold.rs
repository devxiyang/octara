//! Runtime-checked UIKit 27.1 display geometry.

use super::editor::ContentView;
use block2::RcBlock;
use dispatch2::MainThreadBound;
use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, NSObjectProtocol, Sel};
use objc2::{DefinedClass, MainThreadOnly, msg_send, sel};
use objc2_foundation::{NSArray, NSRect};
use objc2_ui_kit::{UIEdgeInsets, UITraitEnvironment, UIUserInterfaceSizeClass, UIView};
use octara_core::model::geometry::{DisplayFold, FoldState, InsetRect, Rect, SizeClass, WindowViewport};
use octara_core::model::semantics::Orientation;
use std::sync::OnceLock;

static HINGE: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
static REGION_KIND: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
static REGION_KINDS: OnceLock<MainThreadBound<RegionKinds>> = OnceLock::new();

struct RegionKinds {
    division: Option<Retained<AnyObject>>,
    occlusion: Option<Retained<AnyObject>>,
}

fn kind(class: &AnyClass, selector: Sel) -> Option<Retained<AnyObject>> {
    if !class.metaclass().responds_to(selector) {
        return None;
    }
    // SAFETY: Both kind selectors return a UIViewReservedRegionKind object.
    unsafe { msg_send![class, selector] }
}

impl RegionKinds {
    fn get(view: &UIView) -> &'static Self {
        let main = view.mtm();
        REGION_KINDS
            .get_or_init(|| {
                let class = *REGION_KIND.get_or_init(|| AnyClass::get(c"UIViewReservedRegionKind"));
                MainThreadBound::new(
                    Self {
                        division: class.and_then(|class| kind(class, sel!(divisionRegionKind))),
                        occlusion: class.and_then(|class| kind(class, sel!(occlusionRegionKind))),
                    },
                    main,
                )
            })
            .get(main)
    }
}

pub(super) fn observe(view: &ContentView) {
    let Some(class) = *HINGE
        .get_or_init(|| AnyClass::get(c"UIHingeInteraction").filter(|class| class.instance_method(sel!(initWithUpdateHandler:)).is_some()))
    else {
        return;
    };
    if !view.respondsToSelector(sel!(addInteraction:)) {
        return;
    }
    let view_ref = Weak::new(view);
    let handler = RcBlock::new(move |_: *mut AnyObject, update: *mut AnyObject| {
        let Some(view) = view_ref.load() else { return };
        // SAFETY: UIKit supplies the update object on the main thread.
        let Some(update) = (unsafe { update.as_ref() }) else { return };
        let state = posture(update);
        if view.ivars().posture.replace(state) != state {
            view.setNeedsLayout();
        }
    });
    // SAFETY: The SDK declares the initializer as accepting this two-object
    // void block. UIKit retains the interaction and the block it copies.
    unsafe {
        let object: Allocated<AnyObject> = msg_send![class, alloc];
        let interaction: Option<Retained<AnyObject>> = msg_send![object, initWithUpdateHandler: &*handler];
        if let Some(interaction) = interaction {
            let _: () = msg_send![view, addInteraction: &*interaction];
        }
    }
}

fn posture(update: &AnyObject) -> Option<FoldState> {
    if !responds(update, sel!(hinge)) {
        return None;
    }
    // SAFETY: UIHingeInteractionUpdate.hinge returns a nullable object.
    let hinge: Option<Retained<AnyObject>> = unsafe { msg_send![update, hinge] };
    let hinge = hinge?;
    if !responds(&hinge, sel!(status)) {
        return None;
    }
    // SAFETY: UIHingeStatus is an NSInteger in the SDK.
    let status: isize = unsafe { msg_send![&*hinge, status] };
    fold_state(status)
}

fn fold_state(status: isize) -> Option<FoldState> {
    match status {
        1 => Some(FoldState::Closed),
        2 => Some(FoldState::HalfOpened),
        3 => Some(FoldState::Flat),
        _ => None,
    }
}

pub(super) fn apply(view: &UIView, posture: Option<FoldState>, viewport: &mut WindowViewport) {
    let traits = view.traitCollection();
    // SAFETY: The view owns these traits and the geometry is read on the UIKit thread.
    let (horizontal, vertical) = unsafe { (traits.horizontalSizeClass(), traits.verticalSizeClass()) };
    viewport.horizontal_size_class = size_class(horizontal);
    viewport.vertical_size_class = size_class(vertical);

    let scale = f64::from(viewport.scale).max(1.0);
    if !view.respondsToSelector(sel!(reservedRegionsOfKind:)) {
        return;
    }
    let kinds = RegionKinds::get(view);
    let division = active_regions(view, kinds.division.as_deref()).into_iter().flatten().find_map(|region| {
        let bounds = frame(&region, scale)?;
        if bounds.w == 0.0 && bounds.h == 0.0 {
            return None;
        }
        let orientation = if bounds.w > bounds.h { Orientation::Horizontal } else { Orientation::Vertical };
        let margins = if responds(&region, sel!(margins)) {
            // SAFETY: UIViewReservedRegion.margins returns UIEdgeInsets.
            let value: UIEdgeInsets = unsafe { msg_send![&*region, margins] };
            InsetRect {
                top: pixels(value.top, scale),
                right: pixels(value.right, scale),
                bottom: pixels(value.bottom, scale),
                left: pixels(value.left, scale),
            }
        } else {
            InsetRect::default()
        };
        Some(DisplayFold { bounds, margins, orientation, state: posture.unwrap_or(FoldState::Flat) })
    });
    viewport.fold = division.or_else(|| {
        posture.map(|state| DisplayFold {
            bounds: Rect::default(),
            margins: InsetRect::default(),
            orientation: Orientation::Vertical,
            state,
        })
    });
    viewport.occlusions.extend(
        active_regions(view, kinds.occlusion.as_deref())
            .into_iter()
            .flatten()
            .filter_map(|region| frame(&region, scale))
            .filter(|rect| !rect.is_empty()),
    );
}

fn size_class(class: UIUserInterfaceSizeClass) -> Option<SizeClass> {
    match class {
        UIUserInterfaceSizeClass::Compact => Some(SizeClass::Compact),
        UIUserInterfaceSizeClass::Regular => Some(SizeClass::Regular),
        _ => None,
    }
}

fn active_regions(view: &UIView, kind: Option<&AnyObject>) -> Option<impl Iterator<Item = Retained<AnyObject>>> {
    let kind = kind?;
    // SAFETY: The view query accepts this UIViewReservedRegionKind and returns
    // an NSArray of UIViewReservedRegion objects.
    let regions: Retained<NSArray<AnyObject>> = unsafe { msg_send![view, reservedRegionsOfKind: kind] };
    Some(regions.into_iter().filter(|region| {
        responds(region, sel!(isActive))
            // SAFETY: UIViewReservedRegion.isActive returns BOOL.
            && unsafe { msg_send![&**region, isActive] }
    }))
}

fn frame(region: &AnyObject, scale: f64) -> Option<Rect> {
    if !responds(region, sel!(frame)) {
        return None;
    }
    // SAFETY: UIViewReservedRegion.frame returns a CGRect in view coordinates.
    let rect: NSRect = unsafe { msg_send![region, frame] };
    Some(Rect::new(
        pixels(rect.origin.x, scale),
        pixels(rect.origin.y, scale),
        pixels(rect.origin.x + rect.size.width, scale) - pixels(rect.origin.x, scale),
        pixels(rect.origin.y + rect.size.height, scale) - pixels(rect.origin.y, scale),
    ))
}

fn responds(object: &AnyObject, selector: Sel) -> bool {
    // SAFETY: UIKit objects inherit NSObject's selector query.
    unsafe { msg_send![object, respondsToSelector: selector] }
}

fn pixels(points: f64, scale: f64) -> f32 {
    ((points * scale).round() / scale) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_kit_status_and_traits_use_only_documented_values() {
        assert_eq!(
            [0, 1, 2, 3, 4].map(fold_state),
            [None, Some(FoldState::Closed), Some(FoldState::HalfOpened), Some(FoldState::Flat), None]
        );
        assert_eq!(size_class(UIUserInterfaceSizeClass::Unspecified), None);
        assert_eq!(size_class(UIUserInterfaceSizeClass::Compact), Some(SizeClass::Compact));
        assert_eq!(size_class(UIUserInterfaceSizeClass::Regular), Some(SizeClass::Regular));
    }

    #[test]
    fn subpixel_region_updates_share_the_same_pixel_aligned_bounds() {
        assert_eq!(pixels(39.09, 3.0), pixels(39.12, 3.0));
        assert_ne!(pixels(39.09, 3.0), pixels(39.25, 3.0));
    }
}
