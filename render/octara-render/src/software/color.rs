use crate::pixels::{linear_to_srgb, srgb_to_linear};
use octara_core::model::image::ImageFrame;
use std::sync::OnceLock;

#[derive(Clone, Copy, Default)]
pub(super) struct Pixel([f32; 4]);

fn linear(channel: u8) -> f32 {
    static SRGB: OnceLock<[f32; 256]> = OnceLock::new();
    SRGB.get_or_init(|| std::array::from_fn(|value| srgb_to_linear(value as f32 / 255.0)))[channel as usize]
}

impl Pixel {
    pub(super) fn from_ink(ink: u32) -> Self {
        let [r, g, b, a] = ink.to_le_bytes();
        Self([linear(r), linear(g), linear(b), f32::from(a) / 255.0])
    }

    fn from_rgba([r, g, b, a]: [u8; 4]) -> Self {
        let alpha = f32::from(a) / 255.0;
        Self([linear(r) * alpha, linear(g) * alpha, linear(b) * alpha, alpha])
    }

    pub(super) fn scaled(self, scale: f32) -> Self {
        Self(self.0.map(|channel| channel * scale))
    }

    pub(super) fn add(self, next: Self) -> Self {
        Self(std::array::from_fn(|channel| self.0[channel] + next.0[channel]))
    }

    pub(super) fn multiply(self, tint: Self) -> Self {
        Self(std::array::from_fn(|channel| self.0[channel] * tint.0[channel]))
    }

    pub(super) fn mixed(self, next: Self, weight: f32) -> Self {
        self.scaled(1.0 - weight).add(next.scaled(weight))
    }

    pub(super) fn over(self, destination: Self) -> Self {
        self.add(destination.scaled(1.0 - self.0[3]))
    }

    pub(super) fn straight_rgba(self) -> [u8; 4] {
        let [r, g, b, alpha] = self.0;
        let to_byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        let a = to_byte(alpha);
        if a == 0 {
            return [0; 4];
        }
        let [r, g, b] = [r, g, b].map(|value| to_byte(linear_to_srgb((value / alpha).clamp(0.0, 1.0))));
        [r, g, b, a]
    }
}

/// Clamp-to-edge bilinear filtering in premultiplied linear light.
pub(super) fn sample_image(image: &ImageFrame, uv: [f64; 2]) -> Pixel {
    if image.width == 0 || image.height == 0 {
        return Pixel::default();
    }
    let axis = |uv: f64, size: u32| {
        let pos = (uv * f64::from(size) - 0.5).clamp(0.0, f64::from(size - 1));
        let lo = pos.floor() as u32;
        (lo, (lo + 1).min(size - 1), pos.fract() as f32)
    };
    let (x0, x1, tx) = axis(uv[0], image.width);
    let (y0, y1, ty) = axis(uv[1], image.height);
    let pixel = |x: u32, y: u32| {
        let index = (y as usize * image.width as usize + x as usize) * 4;
        Pixel::from_rgba(image.rgba[index..index + 4].try_into().expect("immutable RGBA image"))
    };
    let top = pixel(x0, y0).mixed(pixel(x1, y0), tx);
    let bottom = pixel(x0, y1).mixed(pixel(x1, y1), tx);
    top.mixed(bottom, ty)
}
