//! GPU page culling, painter-order compaction, and indirect command encoding.

use crate::{
    GpuContext, MetalError,
    context::PassPipelines,
    effects::Effects,
    extensions::{ProfileStage, WindowExtensions},
    residency::Residency,
    submit::{ComputeEncoder, FrameEncoder, RenderEncoder},
    target::{self, Buffer, Device, Library},
};
use bytemuck::bytes_of;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use octara_render::abi::{PRIMS_PER_PAGE, SceneRootPush};

type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
type ArgumentFunction = Retained<ProtocolObject<dyn MTLFunction>>;
type Icb = Retained<ProtocolObject<dyn MTLIndirectCommandBuffer>>;
type Fence = ProtocolObject<dyn MTLFence>;

const OPAQUE_COMMAND_SLOTS: usize = 2;
const SCAN_THREADS: usize = 256;
const SIMD_LANES: usize = 32;
const PAGE_COUNTS_BYTES: usize = 64;
const RUN_BYTES: usize = size_of::<[u32; 2]>();
const RANGE_BYTES: usize = size_of::<MTLIndirectCommandBufferExecutionRange>();

pub(crate) struct CullCompute {
    classify: Pipeline,
    scan: Pipeline,
    scatter: Pipeline,
    encode_alpha: Pipeline,
    arguments: ArgumentFunction,
}

pub(crate) struct CullState {
    pub(crate) read_spatial: Retained<Fence>,
    pub(crate) read_commands: Retained<Fence>,
    commands: Icb,
    arguments: Vec<(MTLPixelFormat, Buffer)>,
    ranges: Buffer,
    counters: Buffer,
    page_counts: Buffer,
    ranks: Buffer,
    runs: Buffer,
    dispatch: Buffer,
    pages: usize,
    prim_capacity: usize,
    material_generation: u64,
}

impl CullCompute {
    pub(crate) fn new(device: &Device, library: &Library) -> Result<Self, MetalError> {
        let function = |name: &str| {
            library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| MetalError::from(format!("Missing Metal shader {name}")))
        };
        let pipeline = |function: &ProtocolObject<dyn MTLFunction>| {
            device.newComputePipelineStateWithFunction_error(function).map_err(|error| error.to_string())
        };
        let arguments = function("octara_scan_pages")?;
        let classify = pipeline(&*function("octara_cull_pages")?)?;
        let scan = pipeline(&arguments)?;
        let scatter = pipeline(&*function("octara_scatter_pages")?)?;
        let encode_alpha = pipeline(&*function("octara_encode_alpha")?)?;
        if classify.threadExecutionWidth() != SIMD_LANES
            || scan.threadExecutionWidth() != SIMD_LANES
            || scan.maxTotalThreadsPerThreadgroup() < SCAN_THREADS
        {
            return Err("Metal pipeline cannot run Octara's 32-lane SIMD prefix scan".into());
        }
        Ok(Self { classify, scan, scatter, encode_alpha, arguments })
    }

    pub(crate) fn encode(
        &self,
        frame: &impl FrameEncoder,
        root: &Buffer,
        state: &CullState,
        format: MTLPixelFormat,
        pages: u32,
        (effects, extensions): (&Effects, &WindowExtensions),
    ) -> Result<(), MetalError> {
        let args = state
            .arguments
            .iter()
            .find(|(key, _)| *key == format)
            .map(|(_, buffer)| buffer)
            .ok_or_else(|| format!("Unsupported Metal display pixel format {format:?}"))?;
        let encoder = frame.compute(extensions.profiler.as_ref(), ProfileStage::Cull)?;
        encoder.wait_fence(&state.read_spatial);
        let push = SceneRootPush { scene_root_ptr: root.gpuAddress() };
        let config = effects.configuration();
        let checkpoints = effects.checkpoint_buffer().unwrap_or(&state.counters);
        let config_data = bytes_of(&config);
        encoder.set_bytes(0, bytes_of(&push));
        encoder.set_buffer(1, &state.page_counts, 0);
        if pages != 0 {
            encoder.set_pipeline(&self.classify);
            encoder.set_buffer(2, &state.ranks, 0);
            encoder.set_buffer(3, checkpoints, 0);
            encoder.set_bytes(4, config_data);
            encoder.set_buffer(5, args, 0);
            encoder.dispatch_groups(size(pages as usize), size(PRIMS_PER_PAGE));
            encoder.barrier(MTLBarrierScope::Buffers);
        }
        encoder.set_pipeline(&self.scan);
        encoder.set_buffer(2, args, 0);
        encoder.set_buffer(3, &state.ranges, 0);
        encoder.set_buffer(4, &state.counters, 0);
        encoder.set_buffer(5, &state.dispatch, 0);
        encoder.set_bytes(6, config_data);
        encoder.dispatch_groups(size(1), size(SCAN_THREADS));
        if pages != 0 {
            encoder.barrier(MTLBarrierScope::Buffers);
            encoder.set_pipeline(&self.scatter);
            encoder.set_buffer(2, &state.ranks, 0);
            encoder.set_buffer(3, &state.counters, 0);
            encoder.set_buffer(4, &state.counters, size_of::<u32>());
            encoder.set_buffer(5, &state.runs, 0);
            encoder.set_buffer(6, checkpoints, 0);
            encoder.set_bytes(7, config_data);
            encoder.dispatch_groups(size(pages as usize), size(PRIMS_PER_PAGE));
        }
        encoder.barrier(MTLBarrierScope::Buffers);
        encoder.set_pipeline(&self.encode_alpha);
        encoder.set_buffer(1, &state.counters, size_of::<u32>());
        encoder.set_buffer(2, args, 0);
        encoder.set_buffer(3, &state.ranges, 0);
        encoder.set_buffer(4, &state.runs, 0);
        encoder.set_bytes(5, config_data);
        encoder.dispatch_indirect(&state.dispatch, 0, size(PRIMS_PER_PAGE));
        encoder.update_fence(&state.read_commands);
        encoder.finish();
        Ok(())
    }

    fn arguments(
        &self,
        context: &GpuContext,
        format: MTLPixelFormat,
        commands: &Icb,
        pipelines: &PassPipelines,
    ) -> Result<Buffer, MetalError> {
        // The scan shader's indirect command/pipeline argument buffer is at binding 2.
        let encoder = unsafe { self.arguments.newArgumentEncoderWithBufferIndex(2) };
        let buffer = target::shared_buffer(context.device(), encoder.encodedLength())?;
        unsafe {
            encoder.setArgumentBuffer_offset(Some(&buffer), 0);
            encoder.setIndirectCommandBuffer_atIndex(Some(commands), 0);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.opaque), 1);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.cutout), 2);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.quad), 3);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.shadow), 4);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.glyph), 5);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.curve), 6);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.effects.backdrop), 7);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.effects.ordered_cutout), 72);
            let mut mask = 0u64;
            for (slot, material) in context.legacy().extensions.material_slots(format) {
                encoder.setRenderPipelineState_atIndex(Some(&material), 8 + slot);
                mask |= 1u64 << slot;
            }
            encoder.constantDataAtIndex(73).cast::<u64>().as_ptr().write(mask);
        }
        Ok(buffer)
    }
}

impl CullState {
    pub(crate) fn new(context: &GpuContext, residency: &mut Residency) -> Result<Self, MetalError> {
        let device = context.device();
        let fence = || device.newFence().ok_or("Could not allocate a Metal scene fence");
        let read_spatial = fence()?;
        let read_commands = fence()?;
        let (commands, arguments) = command_storage(context, 1)?;
        residency.add(ProtocolObject::from_ref(&*commands));
        for (_, args) in &arguments {
            residency.add(ProtocolObject::from_ref(&**args));
        }
        let ranges = target::gpu_buffer(device, 2 * RANGE_BYTES)?;
        let counters = target::gpu_buffer(device, 2 * size_of::<u32>())?;
        let page_counts = target::gpu_buffer(device, PAGE_COUNTS_BYTES)?;
        let ranks = target::gpu_buffer(device, PRIMS_PER_PAGE * size_of::<u32>())?;
        let runs = target::gpu_buffer(device, RUN_BYTES)?;
        let dispatch = target::gpu_buffer(device, size_of::<MTLDispatchThreadgroupsIndirectArguments>())?;
        for buffer in [&ranges, &counters, &page_counts, &ranks, &runs, &dispatch] {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
        Ok(Self {
            read_spatial,
            read_commands,
            commands,
            arguments,
            ranges,
            counters,
            page_counts,
            ranks,
            runs,
            dispatch,
            pages: 1,
            prim_capacity: 1,
            material_generation: context.legacy().extensions.material_generation(),
        })
    }

    pub(crate) fn reserve(
        &mut self,
        context: &GpuContext,
        residency: &mut Residency,
        pages: usize,
        primitives: usize,
        checkpoints: usize,
    ) -> Result<(), MetalError> {
        let device = context.device();
        let material_generation = context.legacy().extensions.material_generation();
        let page_growth = if pages > self.pages {
            let pages = pages.next_power_of_two();
            let page_counts = target::gpu_buffer(device, pages * PAGE_COUNTS_BYTES)?;
            let ranks = target::gpu_buffer(device, pages * PRIMS_PER_PAGE * size_of::<u32>())?;
            Some((pages, page_counts, ranks))
        } else {
            None
        };
        let commands_growth = if primitives > self.prim_capacity {
            let capacity = primitives.next_power_of_two();
            let (commands, arguments) = command_storage(context, capacity)?;
            let runs = target::gpu_buffer(device, capacity * RUN_BYTES)?;
            Some((capacity, commands, arguments, runs))
        } else {
            None
        };
        let required_ranges = if checkpoints == 0 { 2 } else { checkpoints + 3 };
        let range_growth = if self.ranges.length() < required_ranges * RANGE_BYTES {
            Some(target::gpu_buffer(device, required_ranges.next_power_of_two() * RANGE_BYTES)?)
        } else {
            None
        };
        let material_arguments = if commands_growth.is_none() && material_generation != self.material_generation {
            Some(command_arguments(context, &self.commands)?)
        } else {
            None
        };
        let changed = page_growth.is_some() || commands_growth.is_some() || range_growth.is_some() || material_arguments.is_some();
        if let Some((pages, page_counts, ranks)) = page_growth {
            for (old, new) in [(&self.page_counts, &page_counts), (&self.ranks, &ranks)] {
                residency.remove(ProtocolObject::from_ref(&**old));
                residency.add(ProtocolObject::from_ref(&**new));
            }
            self.page_counts = page_counts;
            self.ranks = ranks;
            self.pages = pages;
        }
        if let Some((capacity, commands, arguments, runs)) = commands_growth {
            residency.remove(ProtocolObject::from_ref(&*self.commands));
            residency.add(ProtocolObject::from_ref(&*commands));
            for ((_, old), (_, new)) in self.arguments.iter().zip(&arguments) {
                residency.remove(ProtocolObject::from_ref(&**old));
                residency.add(ProtocolObject::from_ref(&**new));
            }
            residency.remove(ProtocolObject::from_ref(&*self.runs));
            residency.add(ProtocolObject::from_ref(&*runs));
            self.commands = commands;
            self.arguments = arguments;
            self.runs = runs;
            self.prim_capacity = capacity;
        }
        if let Some(ranges) = range_growth {
            residency.remove(ProtocolObject::from_ref(&*self.ranges));
            residency.add(ProtocolObject::from_ref(&*ranges));
            self.ranges = ranges;
        }
        if let Some(arguments) = material_arguments {
            for ((_, old), (_, new)) in self.arguments.iter().zip(&arguments) {
                residency.remove(ProtocolObject::from_ref(&**old));
                residency.add(ProtocolObject::from_ref(&**new));
            }
            self.arguments = arguments;
        }
        self.material_generation = material_generation;
        if changed {
            residency.commit();
        }
        Ok(())
    }

    pub(crate) fn wait_for_commands(&self, pass: &impl RenderEncoder, tile: bool) {
        let mut stages = MTLRenderStages::Vertex | MTLRenderStages::Fragment;
        if tile {
            stages |= MTLRenderStages::Tile;
        }
        pass.wait_fence(&self.read_commands, stages);
    }

    pub(crate) fn execute_opaque(&self, pass: &impl RenderEncoder, context: &GpuContext) {
        pass.set_depth(&context.legacy().opaque_depth);
        // Each range is a GPU-produced pair (first command, command count).
        pass.execute_icb(&self.commands, &self.ranges, 0);
    }

    pub(crate) fn execute_alpha(&self, pass: &impl RenderEncoder, context: &GpuContext, slice: Option<usize>) {
        pass.set_depth(&context.legacy().alpha_depth);
        let offset = slice.map_or(1, |index| index + 2) * RANGE_BYTES;
        pass.execute_icb(&self.commands, &self.ranges, offset);
    }
}

type BoundArguments = Vec<(MTLPixelFormat, Buffer)>;

fn command_storage(context: &GpuContext, prim_capacity: usize) -> Result<(Icb, BoundArguments), MetalError> {
    let device = context.device();
    let descriptor = MTLIndirectCommandBufferDescriptor::new();
    descriptor.setCommandTypes(MTLIndirectCommandType::Draw);
    descriptor.setInheritBuffers(true);
    descriptor.setInheritPipelineState(false);
    // Two opaque slots and at most one alpha command per scene primitive.
    let commands = unsafe {
        device.newIndirectCommandBufferWithDescriptor_maxCommandCount_options(
            &descriptor,
            OPAQUE_COMMAND_SLOTS + prim_capacity,
            MTLResourceOptions::empty(),
        )
    }
    .ok_or("Could not allocate Metal indirect commands")?;
    let arguments = command_arguments(context, &commands)?;
    Ok((commands, arguments))
}

fn command_arguments(context: &GpuContext, commands: &Icb) -> Result<BoundArguments, MetalError> {
    context
        .legacy()
        .pipelines
        .iter()
        .map(|(format, pipelines)| Ok((*format, context.legacy().cull_compute.arguments(context, *format, commands, pipelines)?)))
        .collect()
}

fn size(width: usize) -> MTLSize {
    MTLSize { width, height: 1, depth: 1 }
}
