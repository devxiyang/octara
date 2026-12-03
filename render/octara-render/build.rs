use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

#[path = "build/frame.rs"]
mod frame;

struct Field<'a> {
    name: &'a str,
    scalar: &'a str,
    count: Option<usize>,
}

impl<'a> Field<'a> {
    fn parse(line: &'a str) -> Self {
        let (name, ty) = line.split_once(": ").expect("ABI field declaration");
        let ty = ty.strip_suffix(',').expect("ABI field trailing comma");
        let (scalar, count) = match ty.strip_prefix('[') {
            Some(array) => {
                let (scalar, count) = array.strip_suffix(']').unwrap().split_once("; ").unwrap();
                (scalar, Some(count.parse().unwrap()))
            }
            None if ty == "PackedColor" => (ty, Some(2)),
            None => (ty, None),
        };
        Self { name, scalar, count }
    }

    fn shader_declaration(&self, metal: bool) -> String {
        let (scalar, count) = match (metal, self.scalar, self.count) {
            (true, "PackedColor", _) => ("packed_uint2", None),
            (false, "PackedColor", _) => ("uvec2", None),
            (true, "f32", Some(2)) => ("packed_float2", None),
            (true, "f32", Some(4)) => ("packed_float4", None),
            (_, "f32", count) => ("float", count),
            (_, "u32", count) => ("uint", count),
            (_, other, _) => panic!("unsupported frame ABI scalar {other}"),
        };
        let array = count.map_or_else(String::new, |count| format!("[{count}]"));
        format!("    {scalar} {}{array};\n", self.name)
    }
}

fn hash(mut state: u64, input: &str) -> u64 {
    for byte in input.bytes() {
        state = (state ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
    state
}

struct Abi {
    layout: String,
    metal: String,
    glsl: String,
    version: u64,
}

fn generate(source: &str) -> Abi {
    let mut lines = source.lines().map(str::trim);
    let mut layout = String::new();
    let mut metal = String::from("#ifndef OCTARA_FRAME_ABI\n#define OCTARA_FRAME_ABI\n");
    let mut glsl = metal.clone();
    let mut version = 0xcbf2_9ce4_8422_2325;

    while let Some(line) = lines.next() {
        if let Some(constant) = line.strip_prefix("pub const ").filter(|s| s.contains(": u32 = ")) {
            let (name, value) = constant.split_once(" = ").unwrap();
            let (name, _) = name.split_once(':').unwrap();
            let value = value.trim_end_matches(';').replace("u32::MAX", "0xffffffff");
            writeln!(metal, "#define {name} ({value}u)").unwrap();
            writeln!(glsl, "#define {name} ({value}u)").unwrap();
            version = hash(version, &format!("{name}:{value};"));
        }

        let prefix = match line {
            "pub enum FrameStream {" => Some("FRAME_STREAM"),
            "pub enum DrawKind {" => Some("FRAME_DRAW"),
            _ => None,
        };
        if let Some(prefix) = prefix {
            for variant in lines.by_ref().take_while(|line| *line != "}") {
                let (name, value) = variant.trim_end_matches(',').split_once(" = ").unwrap();
                writeln!(metal, "#define {prefix}_{name} {value}u").unwrap();
                writeln!(glsl, "#define {prefix}_{name} {value}u").unwrap();
                version = hash(version, variant);
            }
        }

        let Some(name) = line.strip_prefix("pub struct ").and_then(|s| s.strip_suffix(" {")) else { continue };
        writeln!(metal, "struct alignas(16) {name} {{").unwrap();
        writeln!(glsl, "struct {name} {{").unwrap();
        version = hash(version, &format!("{name}:16;"));
        let mut offset: usize = 0;
        let mut assertions = String::new();

        for line in lines.by_ref().take_while(|line| *line != "}") {
            let Some(line) = line.strip_prefix("pub ") else { continue };
            let field = Field::parse(line);
            assert!(field.scalar != "PackedColor" || offset.is_multiple_of(8), "{name}.{} must satisfy std430 uvec2 alignment", field.name);
            metal.push_str(&field.shader_declaration(true));
            glsl.push_str(&field.shader_declaration(false));
            writeln!(layout, "const _: () = assert!(core::mem::offset_of!({name}, {}) == {offset});", field.name).unwrap();
            writeln!(
                assertions,
                "static_assert(__builtin_offsetof({name}, {}) == {offset}, \"{name}.{} offset\");",
                field.name, field.name,
            )
            .unwrap();
            version = hash(version, &format!("{offset}:{line};"));
            offset += 4 * field.count.unwrap_or(1);
        }

        assert_eq!(offset % 16, 0, "implicit tail padding in {name}");
        metal.push_str("};\n");
        glsl.push_str("};\n");
        writeln!(metal, "static_assert(sizeof({name}) == {offset}, \"{name} size\");").unwrap();
        metal.push_str(&assertions);
        writeln!(layout, "const _: () = assert!(core::mem::size_of::<{name}>() == {offset});").unwrap();
        writeln!(layout, "const _: () = assert!(core::mem::align_of::<{name}>() == 16);").unwrap();
    }

    Abi { layout, metal, glsl, version }
}

impl Abi {
    fn write(mut self, out: &std::path::Path) {
        let hash = self.version;
        writeln!(self.metal, "#define FRAME_ABI_VERSION 0x{hash:016x}ul\n#endif").unwrap();
        writeln!(self.glsl, "#define FRAME_ABI_VERSION uvec2(0x{:08x}u, 0x{:08x}u)\n#endif", hash as u32, (hash >> 32) as u32).unwrap();
        writeln!(self.layout, "pub const FRAME_ABI_VERSION: u64 = 0x{hash:016x};").unwrap();
        for (name, contents) in
            ["frame_abi.h", "frame_abi.glsl", "frame_abi_layout.rs"].into_iter().zip([self.metal, self.glsl, self.layout])
        {
            fs::write(out.join(name), contents).unwrap();
        }
    }
}

fn main() {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let frame_file = "src/frame/abi.rs";
    println!("cargo:rerun-if-changed={frame_file}");
    println!("cargo:rerun-if-changed=build/frame.rs");
    println!("cargo:rerun-if-changed=build/color_math.h");
    fs::write(out.join("octara_color_math.h"), include_str!("build/color_math.h")).unwrap();
    let frame_source = fs::read_to_string(frame_file).unwrap();
    let mut direct = generate(&frame_source);
    let payloads = frame::emit_payloads(&mut direct.metal, &mut direct.glsl, &mut direct.version);
    fs::write(out.join("frame_payloads.rs"), payloads).unwrap();
    direct.write(&out);
    println!("cargo::metadata=ABI_DIR={}", out.display());
}
