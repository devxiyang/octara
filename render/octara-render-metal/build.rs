use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=src/shaders");
    for variable in ["DEVELOPER_DIR", "MACOSX_DEPLOYMENT_TARGET", "IPHONEOS_DEPLOYMENT_TARGET"] {
        println!("cargo::rerun-if-env-changed={variable}");
    }
    let target = env::var("TARGET").expect("Cargo provides TARGET");
    let (sdk, deployment_var, required, version_flag) = match target.as_str() {
        "aarch64-apple-darwin" | "x86_64-apple-darwin" => ("macosx", "MACOSX_DEPLOYMENT_TARGET", "15.4", "-mmacosx-version-min"),
        "aarch64-apple-ios" | "arm64e-apple-ios" => ("iphoneos", "IPHONEOS_DEPLOYMENT_TARGET", "18.4", "-mios-version-min"),
        "aarch64-apple-ios-sim" | "x86_64-apple-ios" => {
            ("iphonesimulator", "IPHONEOS_DEPLOYMENT_TARGET", "18.4", "-mios-simulator-version-min")
        }
        _ => return,
    };
    let headers = PathBuf::from(env::var_os("DEP_OCTARA_SCENE_ABI_ABI_DIR").expect("octara-render generates shader headers"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let minimum = env::var(deployment_var).ok().filter(|version| parts(version) >= parts(required)).unwrap_or_else(|| required.into());
    let compile = |source: &str| {
        let object = out_dir.join(format!("{source}.air"));
        run(Command::new("xcrun")
            .args(["--sdk", sdk, "metal", "-std=metal3.2", "-O2"])
            .arg(format!("{version_flag}={minimum}"))
            .arg("-I")
            .arg(&headers)
            .arg("-c")
            .arg(format!("src/shaders/{source}.metal"))
            .arg("-o")
            .arg(&object));
        object
    };
    let legacy = ["render", "stage1_motion_spatial", "stage15_expand", "stage2_cull_icb", "glyph_atlas", "media", "effects"];
    for (library, sources) in
        [("OctaraCore.metallib", legacy.as_slice()), ("OctaraFrame.metallib", ["frame", "frame_effects", "media"].as_slice())]
    {
        let objects = sources.iter().map(|source| compile(source)).collect::<Vec<_>>();
        run(Command::new("xcrun").args(["--sdk", sdk, "metallib"]).args(objects).arg("-o").arg(out_dir.join(library)));
    }
}

fn parts(value: &str) -> (u32, u32) {
    let mut components = value.split('.').map(|part| part.parse().unwrap_or(0));
    (components.next().unwrap_or(0), components.next().unwrap_or(0))
}

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|error| panic!("running {command:?}: {error}"));
    assert!(status.success(), "{command:?} failed: {status}");
}
