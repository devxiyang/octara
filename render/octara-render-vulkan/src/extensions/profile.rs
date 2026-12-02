use crate::{VulkanError, context::Device};
use ash::vk;
use octara_render::extensions::{FrameGpuTimings, GpuProfilerHook, ResidencyStats, SlabStats};
use std::sync::{Arc, Mutex};

const SAMPLES: u32 = 10;

#[derive(Clone, Copy)]
pub(crate) enum Stage {
    Motion = 0,
    Expand = 2,
    Cull = 4,
    Prepare = 6,
    Render = 8,
}

pub(crate) struct Profiler {
    device: Arc<Device>,
    pool: vk::QueryPool,
    mask: u64,
    pending: Mutex<Pending>,
}

struct Pending {
    hook: Box<dyn GpuProfilerHook>,
    frame: Option<(u64, SlabStats, ResidencyStats)>,
}

impl Profiler {
    pub(crate) fn new(device: Arc<Device>, hook: Box<dyn GpuProfilerHook>) -> Result<Self, VulkanError> {
        // The adapter owns this queue-family index.
        let properties = unsafe { device.probe.instance().get_physical_device_queue_family_properties(device.adapter.physical_device) };
        let bits = properties[device.adapter.queue_family as usize].timestamp_valid_bits;
        if bits == 0 {
            return Err(VulkanError::Invalid("the Vulkan graphics queue provides no timestamp counters"));
        }
        // Query storage is allocated only when a profiler is attached.
        let pool = unsafe {
            device
                .raw
                .create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(SAMPLES), None)
        }?;
        let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
        Ok(Self { device, pool, mask, pending: Mutex::new(Pending { hook, frame: None }) })
    }

    pub(crate) fn begin_frame(&self, command: vk::CommandBuffer) {
        // The last frame has retired before reusing the window's query pool.
        unsafe { self.device.raw.cmd_reset_query_pool(command, self.pool, 0, SAMPLES) };
    }

    pub(crate) fn sample(&self, command: vk::CommandBuffer, stage: Stage, end: bool) {
        let point = if end { vk::PipelineStageFlags2::ALL_COMMANDS } else { vk::PipelineStageFlags2::TOP_OF_PIPE };
        // Each call writes one slot in the currently recording frame.
        unsafe { self.device.raw.cmd_write_timestamp2(command, point, self.pool, stage as u32 + u32::from(end)) };
    }

    pub(crate) fn submitted(&self, frame: u64, slab: SlabStats, residency: ResidencyStats) {
        self.pending.lock().expect("Vulkan extension profiler").frame = Some((frame, slab, residency));
    }

    pub(crate) fn complete(&self) {
        let mut pending = self.pending.lock().expect("Vulkan extension profiler");
        let Some((frame, slab, residency)) = pending.frame.take() else { return };
        let mut results = [0u64; SAMPLES as usize];
        // The timeline has completed and the pool contains all ten timestamp samples.
        if unsafe { self.device.raw.get_query_pool_results(self.pool, 0, &mut results, vk::QueryResultFlags::TYPE_64) }.is_err() {
            return;
        }
        let elapsed = |stage: Stage| -> u64 {
            let index = stage as usize;
            let ticks = results[index + 1].wrapping_sub(results[index]) & self.mask;
            (ticks as f64 * self.device.limits.timestamp_period as f64) as u64
        };
        pending.hook.record(
            frame,
            FrameGpuTimings {
                motion_ns: elapsed(Stage::Motion),
                expand_ns: elapsed(Stage::Expand),
                cull_ns: elapsed(Stage::Cull),
                prepare_ns: elapsed(Stage::Prepare),
                render_ns: elapsed(Stage::Render),
            },
            slab,
            residency,
        );
    }
}

impl Drop for Profiler {
    fn drop(&mut self) {
        // The window retires its prior submission before detaching or dropping a hook.
        unsafe { self.device.raw.destroy_query_pool(self.pool, None) }
    }
}
