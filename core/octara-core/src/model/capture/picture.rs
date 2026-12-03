use crate::model::image;
use serde::{Deserialize, Serialize};

/// A painted frame in straight-alpha sRGB RGBA8, ordered from top row to bottom row.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Picture {
    /// Creates a picture if the byte length matches the given dimensions.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        (image::rgba_len(width, height)? == rgba.len()).then_some(Self { width, height, rgba })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }

    /// The pixel at the given coordinates, if they are inside the picture.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = y as usize * self.width as usize + x as usize;
        Some(self.rgba.as_chunks::<4>().0[index])
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}×{})", self.width, self.height)
    }
}

impl<'de> Deserialize<'de> for Picture {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Rgba {
            width: u32,
            height: u32,
            rgba: Vec<u8>,
        }
        let Rgba { width, height, rgba } = Rgba::deserialize(deserializer)?;
        Self::new(width, height, rgba).ok_or_else(|| serde::de::Error::custom("invalid RGBA8 dimensions or byte count"))
    }
}
