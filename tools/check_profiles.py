#!/usr/bin/env python3
"""Check target-specific dependency budgets and production artifacts."""

import argparse
from pathlib import Path
import re
import subprocess
import sys

CORE = r"octara-host|octara-gpu|octara-render|octara-pipeline|octara-inspect|octara-devtools"
GPU = r"wgpu|naga|metal|ash|vulkan"
FONTS = r"octara-fonts|parley|fontique|swash|skrifa|harfrust|read-fonts|fontconfig|yeslogic-fontconfig-sys"
OS = r"libc|rustix|getrandom|web-time|wasm-bindgen|objc2|windows|js-sys|web-sys|zbus|winit|wayland|x11rb"

PROFILES = [
    ("octara", "aarch64-apple-ios-sim", "preset-mobile", 30, f"{CORE}|{GPU}"),
    ("octara", "wasm32-unknown-unknown", "preset-web-lite", 45, f"{CORE}|{GPU}|{FONTS}"),
    ("octara", "aarch64-unknown-linux-gnu", "preset-tui", 30, f"{CORE}|{GPU}|{FONTS}"),
    ("octara", "aarch64-unknown-linux-gnu", "preset-dst", 30, f"{CORE}|{OS}"),
    ("octara", "wasm32-unknown-unknown", "preset-dst", 30, f"{CORE}|{OS}"),
    ("octara-host-native", "aarch64-apple-darwin", None, 140, r"wgpu|naga|octara-devtools"),
    ("octara-host-native", "aarch64-apple-ios", None, 140, r"wgpu|naga|octara-devtools"),
    ("octara-host-native", "aarch64-apple-ios-sim", None, 140, r"wgpu|naga|octara-devtools"),
    ("octara-host-native", "aarch64-unknown-linux-gnu", None, 250, r"wgpu|naga|octara-devtools"),
    ("octara-host-web", "wasm32-unknown-unknown", None, 50, f"{GPU}|{FONTS}|octara-devtools"),
]


def check_dependencies():
    for package, target, feature, budget, forbidden in PROFILES:
        command = [
            "cargo", "tree", "--locked", "-p", package, "--target", target,
            "-e", "normal,build", "--prefix", "none", "--format", "{p}",
        ]
        if feature:
            command += ["--no-default-features", "--features", feature]
        rows = subprocess.check_output(command, text=True).splitlines()
        packages = {tuple(row.split()[:2]) for row in rows if row}
        label = f"{feature or package} ({target})"
        violations = sorted({name for name, _ in packages if re.match(rf"^(?:{forbidden})(?:[-_]|$)", name)})
        print(f"{label}: {len(packages)}/{budget} packages")
        if violations or len(packages) > budget:
            raise SystemExit(f"{label} dependency gate failed, forbidden packages {violations}")


def check_artifact(path: Path, budget: int, check_symbols: bool):
    size = path.stat().st_size
    print(f"{path}: {size}/{budget} bytes")
    if size > budget:
        raise SystemExit(f"{path} exceeds the release size budget")
    if check_symbols:
        result = subprocess.run(["nm", str(path)], check=True, text=True, capture_output=True)
        if not result.stdout.strip():
            raise SystemExit(f"{path} has no symbol table to verify")
        if re.search(r"octara_devtools|DevtoolsExt|devtools_observation|octara_inspect8devtools", result.stdout):
            raise SystemExit(f"{path} contains release DevTools symbols")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=Path)
    parser.add_argument("--wasm", type=Path)
    args = parser.parse_args()
    if args.native:
        check_artifact(args.native, (32 if sys.platform.startswith("linux") else 24) * 1024 * 1024, True)
    if args.wasm:
        check_artifact(args.wasm, 4 * 1024 * 1024, False)
    if not (args.native or args.wasm):
        check_dependencies()


if __name__ == "__main__":
    main()
