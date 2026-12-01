//! Scoped recording contract for compute-driven Tier-3 draws.

use octara_model::{
    capture::PaintFallback,
    custom::{CustomComputePass, IndirectDrawSpec},
};

/// The extension's backend adapter retains pipelines and resources through
/// submission and records on the command scope supplied by Tier 3.
pub trait ComputePassRecorder {
    fn max_workgroups(&self) -> [u32; 3];
    fn indirect_buffer_bytes(&self, slot: u32) -> Option<u64>;

    fn dispatch(&mut self, workgroups: [u32; 3]) -> Result<(), PaintFallback>;

    /// Synchronizes compute writes with indirect argument reads, binds the
    /// extension's graphics resources, and draws into the scoped attachment.
    fn draw_indirect(&mut self, spec: IndirectDrawSpec) -> Result<(), PaintFallback>;
}

/// Validates backend limits before recording any commands, then records compute
/// followed by the optional indirect draw. Failure selects the Tier-3 fallback.
pub fn record_compute_pass(pass: CustomComputePass, backend: &mut impl ComputePassRecorder) -> Result<(), PaintFallback> {
    let groups = pass.workgroups();
    let indirect = pass.indirect_draw();
    if groups.into_iter().zip(backend.max_workgroups()).any(|(count, max)| count > max)
        || indirect.is_some_and(|spec| backend.indirect_buffer_bytes(spec.buffer_slot()).is_none_or(|bytes| spec.end() > bytes))
    {
        return Err(PaintFallback::PreparationFailed);
    }
    backend.dispatch(groups)?;
    if let Some(spec) = indirect {
        backend.draw_indirect(spec)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_model::custom::{CustomPass, CustomPassMode, IndirectDrawKind};

    #[derive(Default)]
    struct Adapter(u8);

    impl ComputePassRecorder for Adapter {
        fn max_workgroups(&self) -> [u32; 3] {
            [8; 3]
        }

        fn indirect_buffer_bytes(&self, slot: u32) -> Option<u64> {
            (slot == 3).then_some(64)
        }

        fn dispatch(&mut self, groups: [u32; 3]) -> Result<(), PaintFallback> {
            assert_eq!(self.0, 0);
            assert_eq!(groups, [2, 4, 8]);
            self.0 = 1;
            Ok(())
        }

        fn draw_indirect(&mut self, spec: IndirectDrawSpec) -> Result<(), PaintFallback> {
            assert_eq!(self.0, 1);
            assert_eq!(spec.end(), 64);
            self.0 = 2;
            Ok(())
        }
    }

    #[test]
    fn validates_layout_and_records_in_dependency_order() {
        let args = IndirectDrawSpec::new(IndirectDrawKind::Indexed, 3, 44).unwrap();
        assert!(IndirectDrawSpec::new(IndirectDrawKind::Indexed, 3, 45).is_none());
        assert!(IndirectDrawSpec::new(IndirectDrawKind::Indexed, 3, u64::MAX - 3).is_none());
        assert!(CustomComputePass::new([1, 0, 1]).is_none());

        let compute = CustomComputePass::new([2, 4, 8]).unwrap().with_indirect_draw(args);
        let pass = CustomPass::new(CustomPassMode::Retained).with_compute(compute);
        let mut adapter = Adapter::default();
        let invalid = compute.with_indirect_draw(IndirectDrawSpec::new(IndirectDrawKind::Indexed, 3, 48).unwrap());
        assert_eq!(record_compute_pass(invalid, &mut adapter), Err(PaintFallback::PreparationFailed));
        assert_eq!(adapter.0, 0);
        record_compute_pass(pass.compute().unwrap(), &mut adapter).unwrap();
        assert_eq!(adapter.0, 2);
    }
}
