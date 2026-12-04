//! Gradient parameter emission.

use super::*;

impl Emitter<'_> {
    pub(super) fn gradient(&mut self, rect: Rect, gradient: Gradient) -> Result<u32, FrameError> {
        let first_stop = self.writer.push_param(ParamRecord::GradientStop(GradientStop {
            position: gradient.from.1.clamp(0.0, 1.0),
            color: pack(gradient.from.0),
            ..GradientStop::default()
        }))?;
        self.writer.push_param(ParamRecord::GradientStop(GradientStop {
            position: gradient.to.1.clamp(0.0, 1.0),
            color: pack(gradient.to.0),
            ..GradientStop::default()
        }))?;
        let (x, y) = gradient.angle.to_radians().sin_cos();
        let y = -y;
        let half = 0.5 * (x.abs() * rect.w + y.abs() * rect.h);
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        self.writer.push_param(ParamRecord::Gradient(GradientParam {
            geometry: [cx - x * half, cy - y * half, cx + x * half, cy + y * half],
            kind: GRADIENT_LINEAR,
            first_stop,
            stop_count: 2,
            interpolation: gradient.space as u32,
        }))
    }
}
