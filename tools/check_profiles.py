#!/usr/bin/env python3
"""Check target-specific dependency budgets and production artifacts."""

import argparse
from pathlib import Path
import re
import subprocess
import sys

CORE = r"octara-host|octara-render|octara-pipeline|octara-inspect"
GPU = r"wgpu|naga|metal|ash|vulkan"
FONTS = r"parley|fontique|swash|skrifa|harfrust|read-fonts|fontconfig|yeslogic-fontconfig-sys"
OS = r"libc|rustix|getrandom|web-time|wasm-bindgen|objc2|windows|js-sys|web-sys|zbus|winit|wayland|x11rb"
WASM = "wasm32-unknown-unknown"
AUTHORING_FORBIDDEN = f"{CORE}|{GPU}|{FONTS}"
TUI_FORBIDDEN = f"{GPU}|{FONTS}|octara-render|accesskit|crossterm|ratatui|octara-host-native|octara-host-web"
TUI_HOST_FORBIDDEN = f"{TUI_FORBIDDEN}|octara-pipeline|octara-kit|octara-tui-kit|octara-markdown|accesskit|cc|cmake|pkg-config|tree-sitter"
TUI_KIT_FORBIDDEN = f"{AUTHORING_FORBIDDEN}|accesskit|libc|cc|cmake|pkg-config|tree-sitter"
GPU_BACKENDS = f"{GPU}|octara-host-native|octara-render-metal|octara-render-vulkan|octara-shader-compiler|objc2-metal"

# None selects defaults. An empty feature string disables all default features.
PROFILES = [
    ("octara", "aarch64-apple-ios-sim", "preset-mobile", 30, f"{CORE}|{GPU}"),
    ("octara", WASM, "preset-web-lite", 45, AUTHORING_FORBIDDEN),
    ("octara", "aarch64-unknown-linux-gnu", "preset-tui", 30, AUTHORING_FORBIDDEN),
    ("octara", "aarch64-unknown-linux-gnu", "preset-dst", 30, f"{CORE}|{OS}"),
    ("octara", WASM, "preset-dst", 30, f"{CORE}|{OS}"),
    ("octara-kit", "aarch64-apple-darwin", "headless", 30, f"{AUTHORING_FORBIDDEN}|roxmltree"),
    ("octara-kit", WASM, "headless", 45, f"{AUTHORING_FORBIDDEN}|roxmltree|web-sys"),
    ("octara-kit", WASM, "svg", 46, f"{AUTHORING_FORBIDDEN}|web-sys"),
    ("octara-modules", "aarch64-unknown-linux-gnu", "", 30, f"{AUTHORING_FORBIDDEN}|{OS}"),
    ("octara-modules", WASM, "", 45, f"{AUTHORING_FORBIDDEN}|web-sys"),
    ("octara-inspect", "aarch64-apple-darwin", None, 110, GPU_BACKENDS),
    ("octara-inspect", "aarch64-unknown-linux-gnu", None, 110, GPU_BACKENDS),
    ("octara-inspect", "aarch64-apple-darwin", "software", 110, GPU_BACKENDS),
    ("octara-inspect", "aarch64-unknown-linux-gnu", "software", 110, GPU_BACKENDS),
    ("octara-host-native", "aarch64-apple-darwin", None, 140, r"wgpu|naga"),
    ("octara-host-native", "aarch64-apple-ios", None, 140, r"wgpu|naga"),
    ("octara-host-native", "aarch64-apple-ios-sim", None, 140, r"wgpu|naga"),
    ("octara-host-native", "aarch64-unknown-linux-gnu", None, 250, r"wgpu|naga"),
    ("octara-host-tui", "aarch64-apple-darwin", None, 35, TUI_HOST_FORBIDDEN),
    ("octara-host-tui", "aarch64-unknown-linux-gnu", "inline-images", 35, TUI_HOST_FORBIDDEN),
    ("octara-host-tui", "x86_64-pc-windows-gnu", "inline-images", 40, TUI_HOST_FORBIDDEN),
    ("octara-tui-kit", "aarch64-apple-darwin", None, 30, f"{TUI_KIT_FORBIDDEN}|octara-markdown|roxmltree|portable-pty|vt100|vte|toml|shell-words"),
    ("octara-tui-kit", "aarch64-apple-darwin", "external-editor", 31, f"{TUI_KIT_FORBIDDEN}|portable-pty|vt100|vte|toml"),
    ("octara-tui-kit", "aarch64-apple-darwin", "theme-files", 40, f"{TUI_KIT_FORBIDDEN}|portable-pty|vt100|vte"),
    ("octara-tui-kit", "aarch64-apple-darwin", "pty", 50, AUTHORING_FORBIDDEN),
    ("octara-host-tui", "aarch64-apple-darwin", "inspect", 35, TUI_HOST_FORBIDDEN),
    ("octara-tui-kit", "aarch64-unknown-linux-gnu", "markdown", 45, TUI_KIT_FORBIDDEN),
    ("octara-tui-kit", WASM, "markdown", 46, TUI_KIT_FORBIDDEN),
    ("tui_inline", "aarch64-apple-darwin", None, 45, TUI_FORBIDDEN),
    ("tui_inline", "aarch64-apple-darwin", "syntax-highlight", 60, TUI_FORBIDDEN),
    ("tui_agent", "aarch64-apple-darwin", None, 45, TUI_FORBIDDEN),
    ("tui_agent", "aarch64-apple-darwin", "syntax-highlight", 60, TUI_FORBIDDEN),
    ("tui_dashboard", "aarch64-apple-darwin", None, 40, TUI_FORBIDDEN),
    ("octara-host-web", WASM, None, 50, f"{GPU}|{FONTS}"),
]

# Include web-sys transitive features such as the inherited DOM interfaces.
WEB_MODULE_BUDGETS = {
    "audio": (45, 36),
    "biometrics": (45, 19),
    "camera": (45, 24),
    "haptics": (45, 5),
    "location": (45, 13),
    "network": (45, 6),
    "notifications": (45, 19),
    "picker": (45, 18),
    "share": (80, 9),
    "video": (45, 10),
    "webview": (80, 10),
}


def cargo_tree(package, target, feature, *options):
    command = ["cargo", "tree", "--locked", "-p", package, "--target", target, "--prefix", "none"]
    if feature is not None:
        command.append("--no-default-features")
    if feature:
        command += ["--features", feature]
    return subprocess.check_output(command + list(options), text=True).splitlines()


def check_package_budget(label, rows, budget, forbidden):
    packages = {tuple(row.split()[:2]) for row in rows if row}
    violations = sorted({name for name, _ in packages if re.match(rf"^(?:{forbidden})(?:[-_]|$)", name)})
    print(f"{label}: {len(packages)}/{budget} packages")
    if violations or len(packages) > budget:
        raise SystemExit(f"{label} dependency gate failed, forbidden packages {violations}")


def check_dependencies():
    for package, target, feature, budget, forbidden in PROFILES:
        rows = cargo_tree(package, target, feature, "-e", "normal,build", "--format", "{p}")
        label = f"{package}/{feature}" if feature else package
        if feature == "":
            label += " without default features"
        check_package_budget(f"{label} ({target})", rows, budget, forbidden)

    for feature in ("headless", "svg"):
        rows = cargo_tree("octara-kit", WASM, feature, "-e", "build", "--depth", "1", "--format", "{p}")
        if any(row.startswith("octara-core ") for row in rows):
            raise SystemExit(f"octara-kit/{feature} must not build the icon filter")

    for feature, (package_budget, web_budget) in WEB_MODULE_BUDGETS.items():
        rows = cargo_tree("octara-modules", WASM, f"platform,{feature}", "-e", "normal,build", "--format", "{p}|{f}")
        package_rows = [row.partition("|")[0] for row in rows]
        label = f"octara-modules/{feature} ({WASM})"
        check_package_budget(label, package_rows, package_budget, AUTHORING_FORBIDDEN)
        web_features = {
            name for row in rows if row.startswith("web-sys ")
            for name in row.partition("|")[2].removesuffix(" (*)").split(",") if name
        }
        print(f"{label}: {len(web_features)}/{web_budget} web-sys features")
        if not web_features or len(web_features) > web_budget:
            raise SystemExit(f"{label} web-sys feature gate failed, enabled features {sorted(web_features)}")


def check_artifact(path: Path, budget: int, check_symbols: bool):
    size = path.stat().st_size
    print(f"{path}: {size}/{budget} bytes")
    if size > budget:
        raise SystemExit(f"{path} exceeds the release size budget")
    if check_symbols:
        result = subprocess.run(["nm", str(path)], check=True, text=True, capture_output=True)
        if not result.stdout.strip():
            raise SystemExit(f"{path} has no symbol table to verify")
        if re.search(r"octara_kit.*devtools|DevtoolsExt|devtools_observation|octara_inspect8devtools", result.stdout):
            raise SystemExit(f"{path} contains release DevTools symbols")


def check_web_modules():
    for feature in WEB_MODULE_BUDGETS:
        subprocess.run(
            ["cargo", "check", "--locked", "-p", "octara-modules", "--lib", "--target", WASM,
             "--no-default-features", "--features", f"platform,{feature}"],
            check=True,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=Path)
    parser.add_argument("--wasm", type=Path)
    parser.add_argument("--check-web-modules", action="store_true", help="compile each browser module separately")
    args = parser.parse_args()
    if args.native:
        check_artifact(args.native, (32 if sys.platform.startswith("linux") else 24) * 1024 * 1024, True)
    if args.wasm:
        check_artifact(args.wasm, 4 * 1024 * 1024, False)
    if not (args.native or args.wasm):
        check_dependencies()
    if args.check_web_modules:
        check_web_modules()


if __name__ == "__main__":
    main()
