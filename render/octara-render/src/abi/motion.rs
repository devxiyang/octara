//! Authored motion parameters before splitting the GPU columns.

use super::GpuMotionTrack;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MotionTrack {
    pub kind: u32,
    pub flags: u32,
    pub start_time_s: f64,
    pub duration_s: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub rest_epsilon: f32,
    pub from: [f32; 4],
    pub to: [f32; 4],
    pub velocity: [f32; 4],
}

impl MotionTrack {
    /// The hot GPU descriptor. Initial velocities have an independent 16-byte column.
    pub fn gpu_descriptor(self) -> GpuMotionTrack {
        GpuMotionTrack {
            kind: self.kind,
            flags: self.flags,
            start_time_s: self.start_time_s,
            duration_s: self.duration_s,
            stiffness: self.stiffness,
            damping: self.damping,
            rest_epsilon: self.rest_epsilon,
            from: self.from,
            to: self.to,
        }
    }
}
