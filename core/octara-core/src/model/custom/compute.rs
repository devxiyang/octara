//! Backend-neutral compute dispatch dimensions.

/// An optional compute dispatch consumed by a scoped backend encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomComputePass {
    workgroups: [u32; 3],
}

impl CustomComputePass {
    pub const fn new([x, y, z]: [u32; 3]) -> Option<Self> {
        if x == 0 || y == 0 || z == 0 {
            return None;
        }
        Some(Self { workgroups: [x, y, z] })
    }

    pub const fn workgroups(self) -> [u32; 3] {
        self.workgroups
    }
}
