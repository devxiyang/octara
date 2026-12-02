//! Incremental native layout and projected window geometry.

mod anchor;
mod calc;
mod column;
mod compute;
#[cfg(all(debug_assertions, feature = "paint"))]
mod devtools;
mod kernel;
#[cfg(feature = "text")]
mod parallel;
mod slots;
mod style;
mod text;
mod viewport;
mod work;

#[cfg(all(test, feature = "text"))]
mod tests;
#[cfg(all(test, feature = "text"))]
mod work_tests;

pub use kernel::LayoutKernel;
pub use text::TextMeasure;

#[cfg(feature = "text")]
pub(crate) use text::LayoutText;
#[cfg(feature = "text")]
pub(crate) use work::SubtreeWork;
