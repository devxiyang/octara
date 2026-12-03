//! Checked dimensions and pixel conversions shared by capture renderers.

use octara_core::model::capture::Picture;

/// Captures preserve the existing one-pixel minimum, including an empty logical viewport.
pub fn dimensions(size: (f32, f32), scale: f32) -> Result<(u32, u32), String> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err("capture scale must be finite and positive".into());
    }
    if !size.0.is_finite() || !size.1.is_finite() || size.0 < 0.0 || size.1 < 0.0 {
        return Err("capture dimensions must be finite and non-negative".into());
    }
    let width = (size.0 * scale).ceil().max(1.0);
    let height = (size.1 * scale).ceil().max(1.0);
    if !width.is_finite() || !height.is_finite() || f64::from(width) > f64::from(u32::MAX) || f64::from(height) > f64::from(u32::MAX) {
        return Err("capture dimensions exceed the pixel coordinate range".into());
    }
    Ok((width as u32, height as u32))
}

pub fn count(width: u32, height: u32) -> Option<usize> {
    (width as usize).checked_mul(height as usize)
}

pub(crate) fn srgb_to_linear(srgb: f32) -> f32 {
    if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) }
}

pub(crate) fn linear_to_srgb(linear: f32) -> f32 {
    if linear <= 0.0031308 { linear * 12.92 } else { 1.055 * linear.powf(1.0 / 2.4) - 0.055 }
}

/// Converts premultiplied `RGBA8Unorm_sRGB` pixels from a GPU readback into
/// straight-alpha sRGB `RGBA8` in place using linear-light unpremultiplication.
pub fn premultiplied_srgb_to_straight(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha != 255 {
            let scale = 255.0 / f32::from(alpha);
            for component in &mut pixel[..3] {
                let value = f32::from(*component) / 255.0;
                let linear = srgb_to_linear(value);
                let straight = (linear * scale).min(1.0);
                let srgb = linear_to_srgb(straight);
                *component = (srgb * 255.0).round() as u8;
            }
        }
    }
}

/// Converts a GPU premultiplied `RGBA8Unorm_sRGB` buffer into a straight-alpha [`Picture`].
pub fn premultiplied_srgb_to_picture(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Picture> {
    if count(width, height)?.checked_mul(4)? != rgba.len() {
        return None;
    }
    premultiplied_srgb_to_straight(&mut rgba);
    Picture::new(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_round_and_keep_the_one_pixel_minimum() {
        assert_eq!(dimensions((3.25, 2.5), 2.0).unwrap(), (7, 5));
        assert_eq!(dimensions((0.0, 0.0), 1.0).unwrap(), (1, 1));
        assert_eq!(dimensions((0.0, 3.25), 2.0).unwrap(), (1, 7));
    }

    #[test]
    fn dimensions_reject_invalid_or_unrepresentable_inputs() {
        for scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0] {
            assert!(dimensions((1.0, 1.0), scale).is_err());
        }
        for size in [
            (f32::NAN, 1.0),
            (1.0, f32::INFINITY),
            (-1.0, 1.0),
            (1.0, -1.0),
            (u32::MAX as f32, 1.0),
            (1.0, u32::MAX as f32),
            (f32::MAX, f32::MAX),
        ] {
            assert!(dimensions(size, 1.0).is_err());
        }
        assert!(dimensions((f32::MAX, 1.0), 2.0).is_err());
    }

    #[test]
    fn premultiplied_srgb_converts_translucent_white_and_corners_to_straight_srgb() {
        // Premultiplied sRGB white at alpha=251 encodes linear 251/255 as sRGB 253.
        // Premultiplied sRGB white at alpha=23 encodes linear 23/255 as sRGB 84.
        let raw = vec![0, 0, 0, 0, 255, 255, 255, 255, 253, 253, 253, 251, 84, 84, 84, 23];
        let picture = premultiplied_srgb_to_picture(4, 1, raw).expect("valid dimensions");
        assert_eq!(picture.pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(picture.pixel(1, 0), Some([255, 255, 255, 255]));
        assert_eq!(picture.pixel(2, 0), Some([255, 255, 255, 251]));
        assert_eq!(picture.pixel(3, 0), Some([253, 253, 253, 23]));
    }
}

/// Color encoding of a GPU presentation or capture target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutputColor {
    /// Extended linear sRGB with premultiplied alpha.
    Linear,
    /// sRGB display color with alpha ignored by the compositor.
    SrgbOpaque,
    /// Straight-alpha sRGB.
    SrgbStraight,
    /// sRGB display color with premultiplied alpha.
    SrgbPremultiplied,
    /// Extended linear Display P3 with premultiplied alpha.
    DisplayP3Extended,
    /// Display P3 primaries with the sRGB transfer function.
    DisplayP3Nonlinear,
}

/// Binary16 premultiplied extended linear Display P3 pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinearP3Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<[u16; 4]>,
}

impl LinearP3Picture {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[f32; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = (y as usize).checked_mul(self.width as usize)?.checked_add(x as usize)?;
        self.rgba.get(index).map(|pixel| pixel.map(|bits| half::f16::from_bits(bits).to_f32()))
    }
}
