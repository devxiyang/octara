/// The representation consumed by the output's compositor or reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum OutputColor {
    /// Linear-light, premultiplied RGBA in an `Rgba16Float` texture.
    Linear = 0,
    /// sRGB display color with alpha ignored by the compositor.
    SrgbOpaque = 1,
    /// Straight-alpha sRGB, as used by PNG captures.
    SrgbStraight = 2,
    /// sRGB RGB components multiplied by alpha after encoding.
    SrgbPremultiplied = 3,
    /// Premultiplied extended linear Display P3 in an `Rgba16Float` texture.
    DisplayP3Extended = 4,
}

impl OutputColor {
    /// Whether the target needs a post-composition color conversion pass.
    pub fn requires_resolve(self, attachment_is_srgb: bool) -> bool {
        self != Self::Linear && !(self == Self::SrgbOpaque && attachment_is_srgb)
    }
}
