use crate::{
    GpuContext, MetalError,
    extensions::{ProfileStage, WindowExtensions},
    target::{Buffer, Command, Device, Library},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBarrierScope, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLComputeCommandEncoder, MTLComputePipelineState, MTLDevice,
    MTLFence, MTLLibrary, MTLSize,
};
use octara_render::{
    abi::{PREFIX_SCAN_THREADS, SceneRootPush},
    extensions::ComputePhase,
};
use std::{ffi::c_void, ptr::NonNull};

type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
type Encoder = ProtocolObject<dyn MTLComputeCommandEncoder>;

#[derive(Clone, Copy, Default)]
pub(crate) struct ComputeCounts {
    pub(crate) tracks: u32,
    pub(crate) spatial_nodes: u32,
    pub(crate) max_spatial_depth: u32,
    pub(crate) anchors: u32,
    pub(crate) scrollbars: u32,
    pub(crate) paragraphs: u32,
    pub(crate) reveal_paragraphs: u32,
    pub(crate) code_grids: u32,
    pub(crate) largest_code_grid: u32,
    pub(crate) selections: u32,
    pub(crate) prefix_lists: u32,
    pub(crate) largest_prefix_list_blocks: u32,
}

pub(crate) struct SpatialCompute {
    clear: Pipeline,
    motion: Pipeline,
    world: Pipeline,
    anchors: Pipeline,
    scrollbars: Pipeline,
    paragraphs: Pipeline,
    reveal: Pipeline,
    code_grids: Pipeline,
    selections: Pipeline,
    prefix_blocks: Pipeline,
    prefix_totals: Pipeline,
    prefix_offsets: Pipeline,
}

impl SpatialCompute {
    pub(crate) fn new(device: &Device, library: &Library) -> Result<Self, MetalError> {
        let create = |name| {
            let function = library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| format!("Missing Metal shader {name}"))?;
            device.newComputePipelineStateWithFunction_error(&function).map_err(|error| format!("Could not create {name}: {error}"))
        };
        Ok(Self {
            clear: create("octara_clear_feedback")?,
            motion: create("octara_motion_tracks")?,
            world: create("octara_world_spatial")?,
            anchors: create("octara_anchors")?,
            scrollbars: create("octara_scrollbars")?,
            paragraphs: create("octara_wrap_paragraphs")?,
            reveal: create("octara_reveal_paragraphs")?,
            code_grids: create("octara_expand_code_grids")?,
            selections: create("octara_expand_selections")?,
            prefix_blocks: create("octara_prefix_list_blocks")?,
            prefix_totals: create("octara_prefix_list_totals")?,
            prefix_offsets: create("octara_prefix_list_offsets")?,
        })
    }

    pub(crate) fn encode(
        &self,
        command: &Command,
        root: &Buffer,
        fence: &ProtocolObject<dyn MTLFence>,
        counts: ComputeCounts,
        extensions: Option<(&GpuContext, &WindowExtensions)>,
    ) -> Result<(), MetalError> {
        let mut encoder = if let Some((_, extensions)) = extensions {
            extensions.compute_encoder(command, ProfileStage::Motion)
        } else {
            command.computeCommandEncoder()
        }
        .ok_or("Could not begin Metal spatial compute")?;
        let push = SceneRootPush { scene_root_ptr: root.gpuAddress() };
        set_bytes(&encoder, 0, &push);

        dispatch(&encoder, &self.clear, 1);
        barrier(&encoder);
        if counts.tracks > 0 {
            dispatch(&encoder, &self.motion, counts.tracks);
            barrier(&encoder);
        }
        self.propagate(&encoder, counts, false);
        if counts.anchors > 0 {
            dispatch(&encoder, &self.anchors, counts.anchors);
            barrier(&encoder);
            self.propagate(&encoder, counts, true);
        }
        if counts.scrollbars > 0 {
            dispatch(&encoder, &self.scrollbars, counts.scrollbars);
        }
        if let Some((_, extensions)) = extensions
            && extensions.profiler.is_some()
        {
            encoder.updateFence(fence);
            encoder.endEncoding();
            encoder = extensions.compute_encoder(command, ProfileStage::Expand).ok_or("Could not begin profiled Metal expansion")?;
            encoder.waitForFence(fence);
            set_bytes(&encoder, 0, &push);
        }
        self.expand(&encoder, counts);
        let result = if let Some((context, extensions)) = extensions {
            if extensions.has_compute(ComputePhase::PreCull) {
                encoder.memoryBarrierWithScope(MTLBarrierScope::Buffers | MTLBarrierScope::Textures);
            }
            extensions.run_compute(context, &encoder, root, ComputePhase::PreCull)
        } else {
            Ok(())
        };
        encoder.updateFence(fence);
        encoder.endEncoding();
        result
    }

    fn expand(&self, encoder: &Encoder, counts: ComputeCounts) {
        if counts.paragraphs > 0 {
            dispatch(encoder, &self.paragraphs, counts.paragraphs);
        }
        if counts.reveal_paragraphs > 0 {
            barrier(encoder);
            dispatch(encoder, &self.reveal, counts.reveal_paragraphs);
        }
        if counts.code_grids > 0 && counts.largest_code_grid > 0 {
            dispatch_grid(encoder, &self.code_grids, counts.largest_code_grid, counts.code_grids);
        }
        if counts.selections > 0 {
            barrier(encoder);
            dispatch(encoder, &self.selections, counts.selections);
        }
        if counts.prefix_lists > 0 {
            self.scan_lists(encoder, counts.prefix_lists, counts.largest_prefix_list_blocks);
        }
    }

    fn propagate(&self, encoder: &Encoder, counts: ComputeCounts, preserve_anchor_offsets: bool) {
        if counts.spatial_nodes == 0 {
            return;
        }
        for depth in 0..=counts.max_spatial_depth {
            set_bytes(encoder, 1, &[depth, u32::from(preserve_anchor_offsets)]);
            dispatch(encoder, &self.world, counts.spatial_nodes);
            barrier(encoder);
        }
    }

    fn scan_lists(&self, encoder: &Encoder, lists: u32, blocks: u32) {
        if blocks > 0 {
            dispatch_scan(encoder, &self.prefix_blocks, blocks, lists);
            barrier(encoder);
        }
        dispatch_scan(encoder, &self.prefix_totals, lists, 1);
        if blocks > 0 {
            barrier(encoder);
            dispatch_scan(encoder, &self.prefix_offsets, blocks, lists);
        }
    }
}

fn set_bytes<T>(encoder: &Encoder, index: usize, value: &T) {
    let bytes = NonNull::from_ref(value).cast::<c_void>();
    // Metal copies the value to encoder-owned storage.
    unsafe { encoder.setBytes_length_atIndex(bytes, size_of::<T>(), index) };
}

fn dispatch(encoder: &Encoder, pipeline: &Pipeline, count: u32) {
    dispatch_grid(encoder, pipeline, count, 1);
}

fn dispatch_grid(encoder: &Encoder, pipeline: &Pipeline, columns: u32, rows: u32) {
    let width = pipeline.threadExecutionWidth().min(columns as usize);
    encoder.setComputePipelineState(pipeline);
    encoder.dispatchThreads_threadsPerThreadgroup(
        MTLSize { width: columns as usize, height: rows as usize, depth: 1 },
        MTLSize { width, height: 1, depth: 1 },
    );
}

fn dispatch_scan(encoder: &Encoder, pipeline: &Pipeline, columns: u32, rows: u32) {
    encoder.setComputePipelineState(pipeline);
    encoder.dispatchThreadgroups_threadsPerThreadgroup(
        MTLSize { width: columns as usize, height: rows as usize, depth: 1 },
        MTLSize { width: PREFIX_SCAN_THREADS as usize, height: 1, depth: 1 },
    );
}

fn barrier(encoder: &Encoder) {
    encoder.memoryBarrierWithScope(MTLBarrierScope::Buffers);
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
