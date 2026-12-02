use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=src/shaders");
    println!("cargo::rerun-if-env-changed=GLSLANG_VALIDATOR");
    let os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS");
    if !matches!(os.as_str(), "linux" | "windows" | "android") {
        return;
    }
    let compiler = env::var_os("GLSLANG_VALIDATOR").unwrap_or_else(|| "glslangValidator".into());
    let headers = PathBuf::from(env::var_os("DEP_OCTARA_GPU_SCENE_ABI_DIR").expect("octara-render generates shader headers"));
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    for shader in [
        "extension_ranges.comp",
        "stages.comp",
        "cull.comp",
        "prefix.comp",
        "render.vert",
        "render.frag",
        "atlas_prepare.comp",
        "atlas.vert",
        "atlas.frag",
        "backdrop_ranges.comp",
        "backdrop.vert",
        "backdrop.frag",
        "media.comp",
    ] {
        let command = Command::new(&compiler)
            .args(["--target-env", "vulkan1.3", "-V", "-Os"])
            .arg(format!("-I{}", headers.display()))
            .arg(format!("src/shaders/{shader}"))
            .arg("-o")
            .arg(output.join(format!("{shader}.spv")))
            .output()
            .unwrap_or_else(|error| panic!("cannot run glslangValidator to compile Octara Vulkan shaders: {error}"));
        assert!(
            command.status.success(),
            "{shader}: {}{}",
            String::from_utf8_lossy(&command.stdout),
            String::from_utf8_lossy(&command.stderr)
        );
    }
}
