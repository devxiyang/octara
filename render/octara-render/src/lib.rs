//! Cross-backend frame records, rendering assets, and presentation receipts.

mod bitmap;
pub mod capabilities;
mod color_glyph;
pub mod curves;
pub mod device;
pub mod frame;
pub mod pixels;
pub mod presentation;
mod raster;
pub mod video;

pub use pixels::OutputColor;

#[cfg(feature = "software")]
pub mod software;

#[cfg(feature = "cjk-fonts")]
pub mod fonts;
