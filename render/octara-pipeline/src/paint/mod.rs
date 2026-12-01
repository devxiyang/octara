//! Compile incremental local drawings into immutable presentation scenes.

mod chunk;
mod compiler;
mod drawing;
mod scene;
mod scrollbars;
mod storage;
mod tracks;

#[cfg(test)]
mod tests;

pub(crate) use compiler::{CompileOptions, PaintCompiler};
pub(crate) use drawing::radius;
pub use scene::PaintScene;
pub use storage::SampleScratch;
