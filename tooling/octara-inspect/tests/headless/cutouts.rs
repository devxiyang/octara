use super::{driver, options};
use octara::{
    module::{
        CallTicket, HostSurface, HostSurfaceKind, ModuleCallCx, ModuleError, ModuleId, ModuleInstallCx, NativeViewEmitter,
        NativeViewFactory, NativeViewInstance, OctaraModule,
    },
    prelude::*,
};
use octara_model::{identity::NativeId, native::TypedNativeProps};
use octara_pipeline::GpuProjection;
use octara_render::abi::{SCENE_HAS_NATIVE_CUTOUT, WORLD_VISIBLE, WorldSpatial};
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
    fn place(&mut self, _: &octara_model::native::NativePlacement) {}
    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: octara::module::ModuleDispatcher) {}
}

#[test]
fn native_cutout_routes_hits_at_the_completed_position_and_respects_coverage() {
    let mut driver = driver();
    let moved = driver.app_mut().build(|build| build.signal(false)).unwrap();
    let definition = AppDefinition::new().with_module(CutoutModule).window(WindowDefinition::new(options(), move |_| {
        el().position(Position::Relative).size(rel(1.0)).child((
            typed_native_view(KIND, TypedNativeProps::new((), None))
                .native_slot(NativeSlot::Underlay)
                .test_id("native")
                .position(Position::Absolute)
                .style_with(move |read, style| style.left(if read.get(moved) { 120 } else { 20 }))
                .top(20)
                .w(80)
                .h(50)
                .rounded(6),
            el().position(Position::Absolute).left(32).top(32).w(24).h(24).bg(rgb(0x3264a8)),
        ))
    }));
    let window = driver.launch(definition).unwrap()[0];
    let inspect = |driver: &octara_inspect::HeadlessDriver| {
        let window = driver.app().runtime().window(window).unwrap();
        let node = window.tree().test_ids("native")[0];
        let projection = GpuProjection::from_draw(window.last_commit().unwrap().draw.as_deref().unwrap()).unwrap();
        assert_ne!(projection.scene.flags & SCENE_HAS_NATIVE_CUTOUT, 0);
        let spatial: Vec<_> = projection
            .scene
            .spatial_nodes
            .iter()
            .map(|node| WorldSpatial {
                world_origin: node.local_origin,
                world_scale: [1.0; 2],
                world_clip: node.local_clip,
                clip_radii: node.clip_radii,
                world_opacity: node.base_opacity,
                flags: WORLD_VISIBLE,
                ..Default::default()
            })
            .collect();
        (NativeId::from(node), projection, spatial)
    };

    let (view, before, spatial_before) = inspect(&driver);
    let left = Point::new(76.0, 40.0);
    let right = Point::new(152.0, 40.0);
    assert_eq!(before.native_cutout_at(&spatial_before, left), Some(view));
    assert_eq!(before.native_cutout_at(&spatial_before, Point::new(40.0, 40.0)), None);
    assert_eq!(before.native_cutout_at(&spatial_before, right), None);

    driver.app_mut().update(|write| write.set(moved, true)).unwrap();
    driver.sync_native_views().unwrap();
    let (_, after, spatial_after) = inspect(&driver);
    assert_eq!(after.native_cutout_at(&spatial_after, left), None);
    assert_eq!(after.native_cutout_at(&spatial_after, right), Some(view));
    assert_eq!(before.native_cutout_at(&spatial_before, left), Some(view));
}
