//! Device-free, insertion-ordered SSA frame graph for a single graphics queue.

mod filter;
mod scene;
pub use filter::{FilterGraph, FilterPlan};
pub use scene::SceneGraph;

use octara_kernel::{BumpVec, FrameBump};

use crate::RenderOptFlags;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resource(usize);

impl Resource {
    pub const fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    resource: Resource,
    number: u32,
    writer: Option<usize>,
}

impl Version {
    pub const fn resource(self) -> Resource {
        self.resource
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Texture,
    Buffer,
}

/// A backend-defined class identifies allocations with compatible storage requirements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transient {
    pub kind: ResourceKind,
    pub class: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Undefined,
    ColorAttachment,
    DepthAttachment,
    FragmentSample,
    VertexRead,
    TransferRead,
    TransferWrite,
    ComputeRead,
    ComputeWrite,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hazard {
    Initial,
    ReadAfterWrite,
    WriteAfterRead,
    WriteAfterWrite,
    ReadTransition,
    Alias,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Barrier {
    pub resource: Resource,
    pub previous_resource: Resource,
    pub source_pass: Option<usize>,
    pub before: Access,
    pub after: Access,
    pub hazard: Hazard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifetime {
    pub first: usize,
    pub last: usize,
    pub slot: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AliasSlot {
    pub allocation: Transient,
    last: usize,
    state: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Capacity {
    pub passes: usize,
    pub resources: usize,
    pub uses: usize,
}

impl Capacity {
    /// Reserve for building and compiling one graph. Repeat with the same
    /// capacity to keep compilation allocation-free after the first frame.
    pub fn reset(self, arena: &mut FrameBump) {
        self.reset_with_extra(arena, 0);
    }

    fn reset_with_extra(self, arena: &mut FrameBump, extra: usize) {
        let bytes = self.passes * (size_of::<Pass>() + size_of::<CompiledPass>())
            + self.resources * (size_of::<Description>() + size_of::<Option<Lifetime>>() + size_of::<AliasSlot>() + size_of::<State>())
            + self.uses * (size_of::<Use>() + size_of::<Barrier>())
            + 10 * align_of::<u64>();
        arena.reserve_capacity(bytes + extra);
        arena.reset();
    }
}

#[derive(Clone, Copy)]
struct Description {
    current: Version,
    transient: Option<Transient>,
    initial: Access,
}

struct Pass {
    label: usize,
    start: usize,
    side_effect: bool,
    live: bool,
}

#[derive(Clone, Copy)]
struct Use {
    version: Version,
    access: Access,
    write: bool,
    dependency: Option<usize>,
}

#[derive(Clone, Copy)]
struct State {
    resource: Resource,
    pass: Option<usize>,
    access: Access,
    write: bool,
}

pub struct FrameGraph<'a> {
    arena: &'a FrameBump,
    passes: BumpVec<'a, Pass>,
    resources: BumpVec<'a, Description>,
    uses: BumpVec<'a, Use>,
}

pub struct PassBuilder<'g, 'a> {
    graph: &'g mut FrameGraph<'a>,
    index: usize,
}

#[derive(Clone, Debug)]
pub struct CompiledPass {
    pub index: usize,
    pub label: usize,
    barriers: std::ops::Range<usize>,
}

pub struct CompiledGraph<'a> {
    passes: BumpVec<'a, CompiledPass>,
    barriers: BumpVec<'a, Barrier>,
    lifetimes: BumpVec<'a, Option<Lifetime>>,
    slots: BumpVec<'a, AliasSlot>,
    unaliased_bytes: u64,
}

impl<'a> FrameGraph<'a> {
    pub fn new(arena: &'a FrameBump, capacity: Capacity) -> Self {
        Self {
            arena,
            passes: scratch(arena, capacity.passes),
            resources: scratch(arena, capacity.resources),
            uses: scratch(arena, capacity.uses),
        }
    }

    pub fn import(&mut self, initial: Access) -> Version {
        self.resource(None, initial)
    }

    pub fn transient(&mut self, allocation: Transient) -> Version {
        self.resource(Some(allocation), Access::Undefined)
    }

    fn resource(&mut self, transient: Option<Transient>, initial: Access) -> Version {
        let version = Version { resource: Resource(self.resources.len()), number: 0, writer: None };
        push(&mut self.resources, Description { current: version, transient, initial });
        version
    }

    /// Declare a pass in painter or producer order. Passes without a consumer or
    /// side effect are removed. An occluded pass must be omitted before declaring
    /// its writes, so downstream samples continue to see the previous version.
    pub fn pass(&mut self, label: usize, side_effect: bool) -> PassBuilder<'_, 'a> {
        let index = self.passes.len();
        push(&mut self.passes, Pass { label, start: self.uses.len(), side_effect, live: false });
        PassBuilder { graph: self, index }
    }

    pub fn compile(self, outputs: &[Version]) -> CompiledGraph<'a> {
        self.compile_with_optimizations(outputs, RenderOptFlags::ALL)
    }

    /// Compile dependency barriers with optional elimination and aliasing.
    pub fn compile_with_optimizations(mut self, outputs: &[Version], optimizations: RenderOptFlags) -> CompiledGraph<'a> {
        let optimize = optimizations.contains(RenderOptFlags::GRAPH_DCE_ALIASING);
        for &version in outputs {
            assert_eq!(self.resources[version.resource.0].current, version, "output must be the current SSA version");
            if let Some(writer) = version.writer {
                self.passes[writer].live = true;
            }
        }
        for index in (0..self.passes.len()).rev() {
            if !optimize || self.passes[index].side_effect || self.passes[index].live {
                self.passes[index].live = true;
                for at in self.uses_for(index) {
                    let usage = self.uses[at];
                    if let Some(writer) = usage.dependency {
                        self.passes[writer].live = true;
                    }
                }
            }
        }

        let mut result = CompiledGraph {
            passes: scratch(self.arena, self.passes.len()),
            barriers: scratch(self.arena, self.uses.len()),
            lifetimes: filled(self.arena, self.resources.len(), None),
            slots: scratch(self.arena, self.resources.len()),
            unaliased_bytes: 0,
        };
        for index in 0..self.passes.len() {
            if self.passes[index].live {
                for &usage in &self.uses[self.uses_for(index)] {
                    let lifetime =
                        result.lifetimes[usage.version.resource.0].get_or_insert(Lifetime { first: index, last: index, slot: None });
                    lifetime.last = index;
                }
            }
        }
        for version in outputs {
            if let Some(lifetime) = &mut result.lifetimes[version.resource.0] {
                lifetime.last = self.passes.len();
            }
        }
        let mut states = scratch(self.arena, self.resources.len());
        for (index, resource) in self.resources.iter().enumerate() {
            push(&mut states, State { resource: Resource(index), pass: None, access: resource.initial, write: true });
        }
        for (index, pass) in self.passes.iter().enumerate().filter(|(_, pass)| pass.live) {
            let start = result.barriers.len();
            for &usage in &self.uses[self.uses_for(index)] {
                let resource = usage.version.resource;
                let lifetime = result.lifetimes[resource.0].as_mut().expect("live resource");
                if let Some(allocation) = self.resources[resource.0].transient
                    && lifetime.slot.is_none()
                {
                    lifetime.slot = Some(assign_slot(&mut result.slots, *lifetime, allocation, resource.0, optimize));
                    result.unaliased_bytes += allocation.bytes;
                }
                // Imports use their own state cell. A transient slot uses the
                // state cell indexed by its first resource, leaving imports untouched.
                let physical = lifetime.slot.map_or(resource.0, |slot| result.slots[slot].state);
                let state = &mut states[physical];
                if let Some(barrier) = transition(*state, usage) {
                    push(&mut result.barriers, barrier);
                }
                *state = State { resource, pass: Some(index), access: usage.access, write: usage.write };
            }
            let end = result.barriers.len();
            push(&mut result.passes, CompiledPass { index, label: pass.label, barriers: start..end });
        }
        result
    }

    fn uses_for(&self, index: usize) -> std::ops::Range<usize> {
        self.passes[index].start..self.passes.get(index + 1).map_or(self.uses.len(), |pass| pass.start)
    }
}

impl PassBuilder<'_, '_> {
    pub fn read(&mut self, version: Version, access: Access) {
        let desc = self.graph.resources[version.resource.0];
        assert_eq!(desc.current, version, "read requires the current SSA version");
        assert!(version.writer != Some(self.index), "read must precede a write in the same pass");
        assert!(version.writer.is_some() || desc.transient.is_none(), "transient read requires a producer");
        let start = self.graph.passes[self.index].start;
        if let Some(existing) = self.graph.uses[start..].iter().find(|usage| usage.version.resource == version.resource) {
            assert_eq!(existing.access, access, "a pass must use one access mode per resource");
            return;
        }
        push(&mut self.graph.uses, Use { version, access, write: false, dependency: version.writer });
    }

    pub fn write(&mut self, previous: Version, access: Access) -> Version {
        let desc = &mut self.graph.resources[previous.resource.0];
        assert_eq!(desc.current, previous, "write requires the current SSA version");
        assert!(previous.writer != Some(self.index), "a pass writes a resource once");
        let version =
            Version { number: previous.number.checked_add(1).expect("resource version exhausted"), writer: Some(self.index), ..previous };
        desc.current = version;
        let start = self.graph.passes[self.index].start;
        if let Some(existing) = self.graph.uses[start..].iter_mut().find(|usage| usage.version.resource == version.resource) {
            assert_eq!(existing.access, access, "in-place reads and writes require a single access mode");
            existing.version = version;
            existing.write = true;
        } else {
            push(&mut self.graph.uses, Use { version, access, write: true, dependency: None });
        }
        version
    }
}

impl CompiledGraph<'_> {
    pub fn passes(&self) -> &[CompiledPass] {
        &self.passes
    }

    pub fn barriers(&self, pass: &CompiledPass) -> &[Barrier] {
        &self.barriers[pass.barriers.clone()]
    }

    pub fn lifetime(&self, resource: Resource) -> Option<Lifetime> {
        self.lifetimes[resource.0]
    }

    pub fn slots(&self) -> &[AliasSlot] {
        &self.slots
    }

    pub const fn unaliased_bytes(&self) -> u64 {
        self.unaliased_bytes
    }

    pub fn alias_bytes(&self) -> u64 {
        self.slots.iter().map(|slot| slot.allocation.bytes).sum()
    }
}

fn assign_slot(slots: &mut BumpVec<'_, AliasSlot>, lifetime: Lifetime, allocation: Transient, state: usize, alias: bool) -> usize {
    if alias
        && let Some(index) = slots.iter().position(|slot| {
            slot.last < lifetime.first && slot.allocation.kind == allocation.kind && slot.allocation.class == allocation.class
        })
    {
        let slot = &mut slots[index];
        slot.last = lifetime.last;
        slot.allocation.bytes = slot.allocation.bytes.max(allocation.bytes);
        index
    } else {
        let index = slots.len();
        push(slots, AliasSlot { allocation, last: lifetime.last, state });
        index
    }
}

fn transition(state: State, usage: Use) -> Option<Barrier> {
    let resource = usage.version.resource;
    let hazard = if state.resource != resource {
        Hazard::Alias
    } else if state.access == Access::Undefined {
        Hazard::Initial
    } else if state.write && usage.write {
        Hazard::WriteAfterWrite
    } else if state.write {
        Hazard::ReadAfterWrite
    } else if usage.write {
        Hazard::WriteAfterRead
    } else if state.access != usage.access {
        Hazard::ReadTransition
    } else {
        return None;
    };
    Some(Barrier {
        resource,
        previous_resource: state.resource,
        source_pass: state.pass,
        before: state.access,
        after: usage.access,
        hazard,
    })
}

fn scratch<T>(arena: &FrameBump, capacity: usize) -> BumpVec<'_, T> {
    arena.try_vec(capacity).expect("reserved frame graph arena")
}

fn filled<T: Copy>(arena: &FrameBump, capacity: usize, value: T) -> BumpVec<'_, T> {
    let mut result = scratch(arena, capacity);
    for _ in 0..capacity {
        push(&mut result, value);
    }
    result
}

fn push<T>(target: &mut BumpVec<'_, T>, value: T) {
    assert!(target.try_push(value).is_ok(), "frame graph capacity exhausted");
}

#[cfg(test)]
mod tests;
