use super::{HeadlessDriver, options};
use octara::{
    module::{
        CallTicket, HostSurface, HostSurfaceKind, ModuleCallCx, ModuleError, ModuleId, ModuleInstallCx, NativeViewEmitter,
        NativeViewFactory, NativeViewInstance, OctaraModule,
    },
    prelude::*,
};
use octara_core::model::{identity::NativeId, native::TypedNativeProps};
use std::any::Any;

const KIND: &str = "test.cutout";

struct CutoutModule;
struct CutoutFactory;
struct CutoutView;

impl OctaraModule for CutoutModule {
    fn id(&self) -> ModuleId {
        ModuleId(KIND)
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        cx.native_views().register(CutoutFactory)
    }

    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: &mut ModuleCallCx<'_>) {}
}

impl NativeViewFactory for CutoutFactory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn supports_slot(&self, surface: HostSurfaceKind, _: NativeSlot) -> bool {
        surface == HostSurfaceKind::Headless
    }

    fn create(
        &mut self,
        _: HostSurface<'_>,
        _: NativeId,
        _: NativeSlot,
        _: Box<dyn Any>,
        _: NativeViewEmitter,
    ) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
        Ok(Box::new(CutoutView))
    }
}

impl NativeViewInstance for CutoutView {
    fn update(&mut self, _: Box<dyn Any>) {}
    fn place(&mut self, _: &octara_core::model::native::NativePlacement) {}
    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: octara::module::ModuleDispatcher) {}
}

#[test]
fn native_cutout_routes_hits_at_the_completed_position_and_respects_coverage() {
    let mut driver = HeadlessDriver::default();
    let moved = driver.app_mut().build(|build| build.signal(false)).unwrap();
    let definition = AppDefinition::new().with_module(CutoutModule).window(WindowDefinition::new(options(), move |_| {
        hstack().position(Position::Relative).size(fraction(1.0)).child((
            typed_native_view(KIND, TypedNativeProps::new((), None))
                .native_slot(NativeSlot::Underlay)
                .test_id("native")
                .position(Position::Absolute)
                .style_with(move |read, style| style.left(if read.get(moved) { 120 } else { 20 }))
                .top(20)
                .width(80)
                .height(50)
                .corner_radius(6),
            hstack().position(Position::Absolute).left(32).top(32).width(24).height(24).background(rgb(0x3264a8)),
        ))
    }));
    let window = driver.launch(definition).unwrap()[0];
    let node = driver.app().runtime().window(window).unwrap().tree().test_ids("native")[0];
    let view = NativeId::from(node);
    let left = Point::new(76.0, 40.0);
    let right = Point::new(152.0, 40.0);
    let covered = Point::new(40.0, 40.0);
    let hits = |driver: &HeadlessDriver| {
        let (_, submitted) = driver.native_engine(window).unwrap().submitted().expect("headless frame publication");
        let regions = submitted.native_hit_regions();
        assert_eq!(regions.cutout_bounds().count(), 1);
        [left, right, covered].map(|point| regions.native_at(point))
    };
    assert_eq!(hits(&driver), [Some(view), None, None]);

    driver.app_mut().update(|write| write.set(moved, true)).unwrap();
    driver.sync_native_views().unwrap();
    assert_eq!(hits(&driver), [None, Some(view), None]);
}
