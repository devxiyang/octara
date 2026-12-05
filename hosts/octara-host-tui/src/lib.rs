//! Octara's layout-only terminal host.

mod ansi;
mod cell;
mod measure;

pub use cell::{Cell, ColorTier};
pub use measure::{CellTextMeasure, UnitScale, WidthPolicy};

pub use ansi::{CursorShape, FrameWriter};

mod clipboard;
mod compositor;
mod config;
mod effects;
mod engine;
mod history;
#[cfg(all(unix, feature = "inspect"))]
mod inspect;
mod raster;
mod screen;
mod scrollback;
mod wheel;

pub use config::{Capabilities, TuiOptions};
pub use engine::TuiHostEngine;
pub use octara::tui::{InlineExitPolicy, ScreenMode};
pub use scrollback::ScrollbackSink;

mod encoding;
mod input;
#[cfg(any(unix, windows))]
mod integration;
mod protocol;

pub use input::{InputDecoder, KeyPhase, MouseEvent, TerminalEvent};

mod session;
pub mod testing;
#[cfg(any(unix, windows))]
mod tty;

pub use session::TuiSession;

#[cfg(any(unix, windows))]
mod driver;
#[cfg(any(unix, windows))]
pub use driver::run;

#[cfg(feature = "inline-images")]
mod graphics;

#[cfg(all(test, any(unix, windows)))]
mod tests;
