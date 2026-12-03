//! Backend-neutral compute dispatch and indirect draw arguments.

/// Layouts shared by native and WebGPU draw-indirect commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndirectDrawKind {
    /// Vertex count, instance count, first vertex, first instance.
    NonIndexed,
    /// Index count, instance count, first index, signed base vertex, first instance.
    Indexed,
}

impl IndirectDrawKind {
    pub const fn argument_bytes(self) -> u64 {
        match self {
            Self::NonIndexed => 16,
            Self::Indexed => 20,
        }
    }
}

/// A single indirect draw from an extension-owned argument buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndirectDrawSpec {
    kind: IndirectDrawKind,
    buffer_slot: u32,
    byte_offset: u64,
}

impl IndirectDrawSpec {
    /// Validates the alignment and representable end of the argument record.
    pub const fn new(kind: IndirectDrawKind, buffer_slot: u32, byte_offset: u64) -> Option<Self> {
        if !byte_offset.is_multiple_of(4) || byte_offset.checked_add(kind.argument_bytes()).is_none() {
            return None;
        }
        Some(Self { kind, buffer_slot, byte_offset })
    }

    pub const fn kind(self) -> IndirectDrawKind {
        self.kind
    }

    pub const fn buffer_slot(self) -> u32 {
        self.buffer_slot
    }

    pub const fn byte_offset(self) -> u64 {
        self.byte_offset
    }

    /// Backends check this range against the registered buffer's actual byte length.
    pub const fn end(self) -> u64 {
        self.byte_offset + self.kind.argument_bytes()
    }
}

/// An optional compute dispatch consumed by a scoped Tier-3 backend encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomComputePass {
    workgroups: [u32; 3],
    indirect: Option<IndirectDrawSpec>,
}

impl CustomComputePass {
    pub const fn new([x, y, z]: [u32; 3]) -> Option<Self> {
        if x == 0 || y == 0 || z == 0 {
            return None;
        }
        Some(Self { workgroups: [x, y, z], indirect: None })
    }

    pub const fn with_indirect_draw(mut self, spec: IndirectDrawSpec) -> Self {
        self.indirect = Some(spec);
        self
    }

    pub const fn workgroups(self) -> [u32; 3] {
        self.workgroups
    }

    pub const fn indirect_draw(self) -> Option<IndirectDrawSpec> {
        self.indirect
    }
}
