//! The built-in shader source shared by the runtime compiler and the Apple bundle build.

pub(crate) const CORE_SOURCE: &str = concat!(
    include_str!("shaders/shared.metal"),
    "\n",
    include_str!("shaders/quad.metal"),
    "\n",
    include_str!("shaders/glyph.metal"),
    "\n",
    include_str!("shaders/shadow.metal"),
    "\n",
    include_str!("shaders/image.metal"),
    "\n",
    include_str!("shaders/resolve.metal"),
    "\n",
    include_str!("shaders/backdrop.metal"),
    "\n",
    include_str!("shaders/crossfade.metal"),
    "\n",
);
