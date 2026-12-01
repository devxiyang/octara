#[path = "src/shader_source.rs"]
mod shader_source;

use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
};

const LIBRARY: &str = "OctaraCore";
const BUILD_FLAG: &str = "OCTARA_BUILD_METALLIB";

fn main() {
    for variable in [BUILD_FLAG, "DEVELOPER_DIR", "MACOSX_DEPLOYMENT_TARGET", "IPHONEOS_DEPLOYMENT_TARGET"] {
        println!("cargo::rerun-if-env-changed={variable}");
    }
    println!("cargo::rerun-if-changed=src/shader_source.rs");
    println!("cargo::rerun-if-changed=src/shaders");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let library = out_dir.join(format!("{LIBRARY}.metallib"));
    // A later build without the toolchain must not publish the previous library.
    if let Err(error) = fs::remove_file(&library)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        panic!("removing {}: {error}", library.display());
    }
    if env::var_os(BUILD_FLAG).as_deref() != Some("1".as_ref()) {
        return;
    }
    let target = env::var("TARGET").expect("Cargo provides TARGET");
    let (sdk, deployment_var, fallback, version_flag) = match target.as_str() {
        "aarch64-apple-darwin" => ("macosx", "MACOSX_DEPLOYMENT_TARGET", "15.4", "-mmacosx-version-min"),
        "aarch64-apple-ios" => ("iphoneos", "IPHONEOS_DEPLOYMENT_TARGET", "18.4", "-mios-version-min"),
        "aarch64-apple-ios-sim" | "x86_64-apple-ios" => {
            ("iphonesimulator", "IPHONEOS_DEPLOYMENT_TARGET", "18.4", "-mios-simulator-version-min")
        }
        _ => return,
    };
    let installed = Command::new("xcrun")
        .args(["--sdk", sdk, "metal", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !installed {
        println!("cargo::warning=Apple Metal Toolchain is unavailable. Octara will compile its shaders at runtime.");
        return;
    }

    let minimum = env::var(deployment_var).unwrap_or_else(|_| fallback.into());
    let source = out_dir.join("OctaraCore.metal");
    let object = out_dir.join("OctaraCore.air");
    fs::write(&source, shader_source::CORE_SOURCE).unwrap_or_else(|error| panic!("writing {}: {error}", source.display()));
    run(Command::new("xcrun")
        .args(["--sdk", sdk, "metal", "-std=metal3.2", "-fno-fast-math"])
        .arg(format!("{version_flag}={minimum}"))
        .arg("-c")
        .arg(&source)
        .arg("-o")
        .arg(&object));
    run(Command::new("xcrun").args(["--sdk", sdk, "metallib"]).arg(&object).arg("-o").arg(&library));
    println!("cargo::rustc-env=OCTARA_CORE_METAL_LIBRARY={LIBRARY}");
}

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|error| panic!("running {command:?}: {error}"));
    assert!(status.success(), "{command:?} failed: {status}");
}
