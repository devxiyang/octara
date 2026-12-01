//! Vulkan GPU timestamps scoped to an upload-ring submission.

use crate::{device::Device, ring::FRAME_SLICES};
use ash::vk;
use std::{sync::Arc, time::Duration};

pub(crate) struct Timestamps {
    device: Arc<Device>,
    pool: vk::QueryPool,
    mask: u64,
    period_ns: f64,
}

impl Timestamps {
    pub(crate) fn new(device: Arc<Device>) -> Result<Option<Self>, String> {
        let bits = device.capabilities().timestamp_valid_bits;
        if bits == 0 {
            return Ok(None);
        }
        let info = vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2 * FRAME_SLICES as u32);
        // SAFETY: The graphics queue supports timestamp queries.
        let pool = device.check("create frame timestamp pool", unsafe { device.raw().create_query_pool(&info, None) })?;
        let period_ns = f64::from(device.properties().limits.timestamp_period);
        Ok(Some(Self { device, pool, mask: u64::MAX >> (u64::BITS - bits), period_ns }))
    }

    pub(crate) fn start(&self, command: vk::CommandBuffer, slot: usize) {
        let first = 2 * slot as u32;
        let raw = self.device.raw();
        // SAFETY: The ring waited for the slot before recording this reset.
        unsafe {
            raw.cmd_reset_query_pool(command, self.pool, first, 2);
            raw.cmd_write_timestamp2(command, vk::PipelineStageFlags2::TOP_OF_PIPE, self.pool, first);
        }
    }

    pub(crate) fn end(&self, command: vk::CommandBuffer, slot: usize) {
        // SAFETY: The slot was reset in the current recording and the query index is valid.
        unsafe { self.device.raw().cmd_write_timestamp2(command, vk::PipelineStageFlags2::ALL_COMMANDS, self.pool, 2 * slot as u32 + 1) };
    }

    pub(crate) fn span(&self, slot: usize) -> Option<Duration> {
        let mut values = [0_u64; 2];
        // SAFETY: The host observed the corresponding submission timeline first.
        unsafe { self.device.raw().get_query_pool_results(self.pool, 2 * slot as u32, &mut values, vk::QueryResultFlags::TYPE_64) }.ok()?;
        let ticks = values[1].wrapping_sub(values[0]) & self.mask;
        Duration::try_from_secs_f64(ticks as f64 * self.period_ns * 1.0e-9).ok()
    }
}

impl Drop for Timestamps {
    fn drop(&mut self) {
        // SAFETY: The owning ring retires submitted commands before dropping its fields.
        unsafe { self.device.raw().destroy_query_pool(self.pool, None) };
    }
}
