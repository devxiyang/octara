//! GPU page culling, painter-order compaction, and indirect command encoding.

use crate::{
    GpuContext, MetalError,
    context::PassPipelines,
    residency::Residency,
    target::{self, Buffer, Command, Device, Library},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use octara_render::abi::{PRIMS_PER_PAGE, SceneRootPush};
use std::ptr::NonNull;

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
        command: &Command,
        root: &Buffer,
        state: &CullState,
        format: MTLPixelFormat,
        pages: u32,
    ) -> Result<(), MetalError> {
        let args = state
            .arguments
            .iter()
            .find(|(key, _)| *key == format)
            .map(|(_, buffer)| buffer)
            .ok_or_else(|| format!("Unsupported Metal display pixel format {format:?}"))?;
        let encoder = command.computeCommandEncoder().ok_or("Could not begin Metal page culling")?;
        encoder.waitForFence(&state.read_spatial);
        let push = SceneRootPush { scene_root_ptr: root.gpuAddress() };
        // Each argument index matches the fixed signature of its kernel.
        unsafe {
            encoder.setBytes_length_atIndex(NonNull::from_ref(&push).cast(), size_of::<SceneRootPush>(), 0);
            encoder.setBuffer_offset_atIndex(Some(&state.page_counts), 0, 1);
        }
        if pages != 0 {
            encoder.setComputePipelineState(&self.classify);
            unsafe {
                encoder.setBuffer_offset_atIndex(Some(&state.ranks), 0, 2);
            }
            encoder.dispatchThreadgroups_threadsPerThreadgroup(size(pages as usize), size(PRIMS_PER_PAGE));
            encoder.memoryBarrierWithScope(MTLBarrierScope::Buffers);
        }
        encoder.setComputePipelineState(&self.scan);
        unsafe {
            encoder.setBuffer_offset_atIndex(Some(args), 0, 2);
            encoder.setBuffer_offset_atIndex(Some(&state.ranges), 0, 3);
            encoder.setBuffer_offset_atIndex(Some(&state.counters), 0, 4);
            encoder.setBuffer_offset_atIndex(Some(&state.dispatch), 0, 5);
        }
        encoder.dispatchThreadgroups_threadsPerThreadgroup(size(1), size(SCAN_THREADS));
        if pages != 0 {
            encoder.memoryBarrierWithScope(MTLBarrierScope::Buffers);
            encoder.setComputePipelineState(&self.scatter);
            unsafe {
                encoder.setBuffer_offset_atIndex(Some(&state.ranks), 0, 2);
                encoder.setBuffer_offset_atIndex(Some(&state.counters), 0, 3);
                encoder.setBuffer_offset_atIndex(Some(&state.counters), size_of::<u32>(), 4);
                encoder.setBuffer_offset_atIndex(Some(&state.runs), 0, 5);
            }
            encoder.dispatchThreadgroups_threadsPerThreadgroup(size(pages as usize), size(PRIMS_PER_PAGE));
        }
        encoder.memoryBarrierWithScope(MTLBarrierScope::Buffers);
        encoder.setComputePipelineState(&self.encode_alpha);
        unsafe {
            encoder.setBuffer_offset_atIndex(Some(&state.counters), size_of::<u32>(), 1);
            encoder.setBuffer_offset_atIndex(Some(args), 0, 2);
            encoder.setBuffer_offset_atIndex(Some(&state.ranges), 0, 3);
            encoder.setBuffer_offset_atIndex(Some(&state.runs), 0, 4);
            encoder.dispatchThreadgroupsWithIndirectBuffer_indirectBufferOffset_threadsPerThreadgroup(
                &state.dispatch,
                0,
                size(PRIMS_PER_PAGE),
            );
        }
        encoder.updateFence(&state.read_commands);
        encoder.endEncoding();
        Ok(())
    }

    fn arguments(&self, device: &Device, commands: &Icb, pipelines: &PassPipelines) -> Result<Buffer, MetalError> {
        // The scan shader's indirect command/pipeline argument buffer is at binding 2.
        let encoder = unsafe { self.arguments.newArgumentEncoderWithBufferIndex(2) };
        let buffer = target::shared_buffer(device, encoder.encodedLength())?;
        unsafe {
            encoder.setArgumentBuffer_offset(Some(&buffer), 0);
            encoder.setIndirectCommandBuffer_atIndex(Some(commands), 0);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.opaque), 1);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.cutout), 2);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.quad), 3);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.shadow), 4);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.glyph), 5);
            encoder.setRenderPipelineState_atIndex(Some(&pipelines.curve), 6);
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
        })
    }

    pub(crate) fn reserve(
        &mut self,
        context: &GpuContext,
        residency: &mut Residency,
        pages: usize,
        primitives: usize,
    ) -> Result<(), MetalError> {
        let device = context.device();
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
        let changed = page_growth.is_some() || commands_growth.is_some();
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
        if changed {
            residency.commit();
        }
        Ok(())
    }

    pub(crate) fn execute(&self, pass: &ProtocolObject<dyn MTLRenderCommandEncoder>, context: &GpuContext) {
        pass.waitForFence_beforeStages(&self.read_commands, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        pass.setDepthStencilState(Some(&context.opaque_depth));
        // Each range is a GPU-produced pair (first command, command count).
        unsafe { pass.executeCommandsInBuffer_indirectBuffer_indirectBufferOffset(&self.commands, &self.ranges, 0) };
        pass.setDepthStencilState(Some(&context.alpha_depth));
        unsafe { pass.executeCommandsInBuffer_indirectBuffer_indirectBufferOffset(&self.commands, &self.ranges, RANGE_BYTES) };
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
    let arguments = context
        .pipelines
        .iter()
        .map(|(format, pipelines)| Ok((*format, context.cull_compute.arguments(device, &commands, pipelines)?)))
        .collect::<Result<_, MetalError>>()?;
    Ok((commands, arguments))
}

fn size(width: usize) -> MTLSize {
    MTLSize { width, height: 1, depth: 1 }
}
