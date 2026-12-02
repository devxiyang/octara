use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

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
            None => (ty, None),
        };
        Self { name, scalar, count }
    }

    fn scalar_size(&self) -> usize {
        match self.scalar {
            "u16" => 2,
            "u32" | "f32" => 4,
            "u64" | "f64" => 8,
            other => panic!("unsupported ABI scalar {other}"),
        }
    }

    fn shader_declaration(&self, offset: usize, metal: bool) -> String {
        let (scalar, count) = match (metal, self.scalar, self.count) {
            (true, "f32", Some(2)) => ("packed_float2", None),
            (true, "f32", Some(4)) => ("packed_float4", None),
            (_, "f32", count) => ("float", count),
            (true, "u16", count) => ("ushort", count),
            (false, "u16", _) => {
                // Pack the two halfwords in a core 32-bit type on Vulkan.
                return if offset.is_multiple_of(4) { "    uint depth_flags;\n".into() } else { String::new() };
            }
            (_, "u32", count) => ("uint", count),
            (true, "u64" | "f64", count) => ("ulong", count),
            (false, "u64" | "f64", count) => ("uvec2", count),
            _ => unreachable!(),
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

fn main() {
    let mut source = String::new();
    for file in ["src/abi.rs", "src/abi/primitives.rs"] {
        println!("cargo:rerun-if-changed={file}");
        source.push_str(&fs::read_to_string(file).unwrap());
        source.push('\n');
    }
    let mut lines = source.lines().map(str::trim);
    let mut layout = String::new();
    let mut metal = String::from("#ifndef OCTARA_GPU_SCENE_ABI\n#define OCTARA_GPU_SCENE_ABI\n");
    let mut glsl = metal.clone();
    let mut version = 0xcbf2_9ce4_8422_2325;

    while let Some(line) = lines.next() {
        if let Some(constant) = line.strip_prefix("pub const ").filter(|s| s.contains(": u32 = ") || s.contains(": u16 = ")) {
            let (name, value) = constant.split_once(" = ").unwrap();
            let (name, _) = name.split_once(':').unwrap();
            let value = value.trim_end_matches(';').replace("u32::MAX", "0xffffffff");
            writeln!(metal, "#define {name} ({value}u)").unwrap();
            writeln!(glsl, "#define {name} ({value}u)").unwrap();
            version = hash(version, &format!("{name}:{value};"));
        }

        if line == "pub enum PrimKind {" {
            for variant in lines.by_ref().take_while(|line| *line != "}") {
                let (name, value) = variant.trim_end_matches(',').split_once(" = ").unwrap();
                writeln!(metal, "#define PRIM_{name} {value}u").unwrap();
                writeln!(glsl, "#define PRIM_{name} {value}u").unwrap();
                version = hash(version, variant);
            }
        }

        let Some(name) = line.strip_prefix("pub struct ").and_then(|s| s.strip_suffix(" {")) else { continue };
        let alignment = if name == "SceneRootPush" { 8 } else { 16 };
        writeln!(metal, "struct alignas({alignment}) {name} {{").unwrap();
        writeln!(glsl, "struct {name} {{").unwrap();
        version = hash(version, &format!("{name}:{alignment};"));
        let mut offset: usize = 0;
        let mut assertions = String::new();

        for line in lines.by_ref().take_while(|line| *line != "}") {
            let Some(line) = line.strip_prefix("pub ") else { continue };
            let field = Field::parse(line);
            let size = field.scalar_size();
            assert_eq!(offset % size, 0, "implicit padding before {name}.{}", field.name);
            metal.push_str(&field.shader_declaration(offset, true));
            glsl.push_str(&field.shader_declaration(offset, false));
            writeln!(layout, "const _: () = assert!(core::mem::offset_of!({name}, {}) == {offset});", field.name).unwrap();
            writeln!(
                assertions,
                "static_assert(__builtin_offsetof({name}, {}) == {offset}, \"{name}.{} offset\");",
                field.name, field.name,
            )
            .unwrap();
            version = hash(version, &format!("{offset}:{line};"));
            offset += size * field.count.unwrap_or(1);
        }

        assert_eq!(offset % alignment, 0, "implicit tail padding in {name}");
        metal.push_str("};\n");
        glsl.push_str("};\n");
        writeln!(metal, "static_assert(sizeof({name}) == {offset}, \"{name} size\");").unwrap();
        metal.push_str(&assertions);
        writeln!(layout, "const _: () = assert!(core::mem::size_of::<{name}>() == {offset});").unwrap();
        writeln!(layout, "const _: () = assert!(core::mem::align_of::<{name}>() == {alignment});").unwrap();
    }

    writeln!(metal, "#define GPU_SCENE_ABI_VERSION 0x{version:016x}ul\n#endif").unwrap();
    writeln!(glsl, "#define GPU_SCENE_ABI_VERSION uvec2(0x{:08x}u, 0x{:08x}u)\n#endif", version as u32, (version >> 32) as u32).unwrap();
    writeln!(layout, "pub const GPU_SCENE_ABI_VERSION: u64 = 0x{version:016x};").unwrap();

    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("gpu_scene_abi.metal.h"), metal).unwrap();
    fs::write(out.join("gpu_scene_abi.glsl"), glsl).unwrap();
    fs::write(out.join("gpu_scene_abi_layout.rs"), layout).unwrap();
    println!("cargo::metadata=ABI_DIR={}", out.display());
}
