use std::fmt::Write as _;

use super::hash;

#[derive(Clone, Copy, Debug)]
enum Encoding {
    Word,
    Param,
    Float,
    Float2,
    Float4,
    Half4,
    Packed,
    CurveSpace,
}

use Encoding::*;

struct Payload {
    kind: &'static str,
    fields: &'static [(&'static str, Encoding)],
}

const PAYLOADS: &[Payload] = &[
    Payload {
        kind: "Quad",
        fields: &[
            ("radii", Half4),
            ("border_width", Float),
            ("border_color", Packed),
            ("flags", Word),
            ("param_offset", Param),
            ("blur_sigma", Float),
        ],
    },
    Payload { kind: "Glyph", fields: &[("atlas_page", Word), ("uv_min", Float2), ("uv_max", Float2), ("flags", Word)] },
    Payload {
        kind: "Image",
        fields: &[("texture_slot", Word), ("uv_min", Float2), ("uv_max", Float2), ("sampler_flags", Word), ("param_offset", Param)],
    },
    Payload {
        kind: "Curve",
        fields: &[
            ("curve_space_id", CurveSpace),
            ("first_band", Word),
            ("band_count", Word),
            ("fill_flags", Word),
            ("curve_bounds", Float4),
        ],
    },
    Payload { kind: "Cutout", fields: &[("radii", Half4), ("depth", Float), ("flags", Word)] },
];

impl Encoding {
    fn width(self) -> usize {
        match self {
            Word | Param | Float | CurveSpace => 1,
            Float2 | Half4 | Packed => 2,
            Float4 => 4,
        }
    }

    fn rust_type(self) -> &'static str {
        match self {
            Word | Param => "u32",
            Float => "f32",
            Float2 => "[f32; 2]",
            Float4 | Half4 => "[f32; 4]",
            Packed => "PackedColor",
            CurveSpace => "CurveSpaceId",
        }
    }

    fn rust_store(self, field: &str, start: usize) -> String {
        match self {
            Word | Param => format!("words[{start}] = self.{field};"),
            CurveSpace => format!("words[{start}] = self.{field}.0;"),
            Float => format!("words[{start}] = self.{field}.to_bits();"),
            Float2 | Float4 | Half4 | Packed => {
                let end = start + self.width();
                let expression = match self {
                    Half4 => format!("pack_half4(self.{field})"),
                    Packed => format!("self.{field}"),
                    _ => format!("self.{field}.map(f32::to_bits)"),
                };
                format!("words[{start}..{end}].copy_from_slice(&{expression});")
            }
        }
    }

    fn rust_load(self, start: usize) -> String {
        match self {
            Word | Param => format!("words[{start}]"),
            CurveSpace => format!("CurveSpaceId(words[{start}])"),
            Float => format!("f32::from_bits(words[{start}])"),
            Float2 | Float4 | Half4 | Packed => {
                let words = (start..start + self.width()).map(|word| format!("words[{word}]")).collect::<Vec<_>>().join(", ");
                match self {
                    Half4 => format!("unpack_half4([{words}])"),
                    Packed => format!("[{words}]"),
                    _ => format!("[{words}].map(f32::from_bits)"),
                }
            }
        }
    }

    fn shader_load(self, start: usize, metal: bool) -> (&'static str, String) {
        let word = format!("draw.payload[{start}]");
        if matches!(self, Word | Param | CurveSpace) {
            return ("uint", word);
        }
        let (scalar, vec2, vec4) = if metal { ("as_type<float>", "float2", "float4") } else { ("uintBitsToFloat", "vec2", "vec4") };
        match self {
            Float => ("float", format!("{scalar}({word})")),
            Float2 | Float4 => {
                let ty = if matches!(self, Float2) { vec2 } else { vec4 };
                let values =
                    (start..start + self.width()).map(|word| format!("{scalar}(draw.payload[{word}])")).collect::<Vec<_>>().join(", ");
                (ty, format!("{ty}({values})"))
            }
            Half4 => {
                let next = format!("draw.payload[{}]", start + 1);
                let unpack = if metal { "as_type<half2>" } else { "unpackHalf2x16" };
                (vec4, format!("{vec4}({vec2}({unpack}({word})), {vec2}({unpack}({next})))"))
            }
            Packed => {
                let ty = if metal { "uint2" } else { "uvec2" };
                (ty, format!("{ty}({word}, draw.payload[{}])", start + 1))
            }
            Word | Param | CurveSpace => unreachable!(),
        }
    }
}

pub(super) fn emit_payloads(metal: &mut String, glsl: &mut String, version: &mut u64) -> String {
    let mut rust = String::new();
    let mut kind_lookup = String::new();
    let mut payload_size = String::new();
    let mut variants = String::new();
    let mut encode = String::new();
    let mut decode = String::new();

    for (index, payload) in PAYLOADS.iter().enumerate() {
        let kind = payload.kind;
        let name = format!("{kind}Draw");
        let shader_kind = kind.to_ascii_lowercase();
        let param = payload.fields.iter().any(|(_, ty)| matches!(ty, Param));
        let default = if param { "" } else { ", Default" };
        let mut defaults = String::new();
        let mut store = String::new();
        let mut load = String::new();

        writeln!(rust, "const _: () = assert!(DrawKind::{kind} as u32 == {index});").unwrap();
        writeln!(rust, "#[derive(Clone, Copy, Debug, PartialEq{default})]\npub struct {name} {{").unwrap();
        let mut start = 0;
        for (field, ty) in payload.fields {
            if (kind, *field) == ("Curve", "band_count") {
                writeln!(rust, "    /// Bands per axis, with horizontal bands followed by vertical bands.").unwrap();
            }
            writeln!(rust, "    pub {field}: {},", ty.rust_type()).unwrap();
            let default = if matches!(ty, Param) { "NO_PARAM" } else { "Default::default()" };
            writeln!(defaults, "            {field}: {default},").unwrap();
            writeln!(store, "        {}", ty.rust_store(field, start)).unwrap();
            writeln!(load, "            {field}: {},", ty.rust_load(start)).unwrap();

            let shader_fn = format!("octara_draw_{shader_kind}_{field}");
            let (metal_type, metal_value) = ty.shader_load(start, true);
            let (glsl_type, glsl_value) = ty.shader_load(start, false);
            writeln!(metal, "static inline {metal_type} {shader_fn}(DrawItem draw) {{ return {metal_value}; }}").unwrap();
            writeln!(glsl, "{glsl_type} {shader_fn}(DrawItem draw) {{ return {glsl_value}; }}").unwrap();
            *version = hash(*version, &format!("{kind}:{start}:{field}:{ty:?};"));
            start += ty.width();
        }
        assert!(start <= 8, "{name} exceeds the draw payload");
        writeln!(rust, "}}").unwrap();
        if param {
            writeln!(rust, "impl Default for {name} {{\n    fn default() -> Self {{\n        Self {{\n{defaults}        }}\n    }}\n}}")
                .unwrap();
        }

        writeln!(
            rust,
            "impl {name} {{\n    fn encode(self) -> [u32; 8] {{\n        let mut words = [0; 8];\n{store}        words\n    }}\n    fn decode(words: [u32; 8]) -> Self {{\n        Self {{\n{load}        }}\n    }}\n}}"
        )
        .unwrap();
        writeln!(kind_lookup, "            {index} => Some(DrawKind::{kind}),").unwrap();
        writeln!(payload_size, "            Self::{kind} => {start},").unwrap();
        writeln!(variants, "    {kind}({name}),").unwrap();
        writeln!(encode, "            DrawPayload::{kind}(value) => (DrawKind::{kind}, value.encode()),").unwrap();
        writeln!(decode, "            DrawKind::{kind} => DrawPayload::{kind}({name}::decode(self.payload)),").unwrap();
    }

    writeln!(
        rust,
        r#"
impl DrawKind {{
    pub const fn payload_words(self) -> usize {{
        match self {{
{payload_size}        }}
    }}
}}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawPayload {{
{variants}}}

impl DrawItem {{
    pub fn new(bounds: [f32; 4], clip_chain_id: u32, transform_id: u32, color: PackedColor, payload: DrawPayload) -> Self {{
        let (kind, payload) = match payload {{
{encode}        }};
        Self {{ bounds, kind: kind as u32, clip_chain_id, transform_id, color, payload, _pad: [0; 3] }}
    }}

    pub const fn kind(&self) -> Option<DrawKind> {{
        match self.kind {{
{kind_lookup}            _ => None,
        }}
    }}

    pub fn decoded_payload(&self) -> Option<DrawPayload> {{
        Some(match self.kind()? {{
{decode}        }})
    }}
}}
"#
    )
    .unwrap();
    rust
}
