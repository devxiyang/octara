#!/usr/bin/env python3
"""Check workspace package placement, dependency direction, and Rust file sizes."""

import json
import os
import re
from pathlib import Path
import subprocess
import sys


# Spec 30 assigns each crate a canonical directory without changing its Cargo name.
CRATE_DOMAINS = {
    "core": {
        "octara-kernel", "octara-model", "octara-macros", "octara-shader-compiler", "octara-shader-macros",
        "octara-tree", "octara-runtime",
    },
    "ui": {
        "octara", "octara-headless", "octara-kit", "octara-markdown",
        "octara-icons", "octara-fonts", "octara-svg",
    },
    "render": {
        "octara-pipeline", "octara-render", "octara-render-metal", "octara-render-vulkan", "octara-gpu",
    },
    "hosts": {"octara-host-native", "octara-host-web"},
    "tooling": {"octara-devtools", "octara-inspect", "octara-release", "octara-cli"},
}

APP_DIRS = {
    "octara-chat": "apps/chat",
    "octara-chat-desktop": "apps/chat/desktop",
    "octara-examples": "examples",
    "octara-examples-desktop": "examples/desktop",
}

CANONICAL_DIRS = {
    **{name: f"{domain}/{name}" for domain, names in CRATE_DOMAINS.items() for name in names},
    **APP_DIRS,
}

# Explicit edges make a new package or an upward dependency a reviewable decision.
# Dev dependencies can host integration tests without entering the shipped library graph.
# Applications and examples may opt into optional modules.
ALLOWED = {
    "octara-kernel": set(),
    "octara-model": {"octara-kernel"},
    "octara-macros": set(),
    "octara-shader-compiler": set(),
    "octara-shader-macros": {"octara-shader-compiler"},
    "octara-fonts": set(),
    "octara-release": set(),
    "octara-icons": {"octara-kernel", "octara-model"},
    "octara-svg": {"octara-model"},
    "octara-tree": {"octara-kernel", "octara-model"},
    "octara-runtime": {"octara-kernel", "octara-model", "octara-tree"},
    "octara": {"octara-kernel", "octara-model", "octara-tree", "octara-runtime", "octara-macros"},
    "octara-headless": {"octara"},
    "octara-kit": {"octara", "octara-headless", "octara-icons"},
    "octara-markdown": {"octara", "octara-headless", "octara-icons"},
    "octara-pipeline": {"octara-kernel", "octara-model", "octara-tree", "octara-runtime"},
    "octara-render": {"octara-kernel", "octara-model"},
    "octara-render-metal": {"octara-kernel", "octara-model", "octara-render"},
    "octara-render-vulkan": {"octara-kernel", "octara-model", "octara-render"},
    "octara-gpu": {"octara-model", "octara-render", "octara-render-metal", "octara-render-vulkan"},
    "octara-host-native": {
        "octara", "octara-model", "octara-pipeline", "octara-render", "octara-gpu",
    },
    "octara-host-web": {"octara", "octara-model", "octara-render"},
    "octara-inspect": {"octara", "octara-kernel", "octara-model", "octara-pipeline", "octara-render", "octara-shader-compiler"},
    "octara-devtools": {"octara", "octara-kit", "octara-inspect"},
    "octara-cli": {"octara", "octara-model", "octara-inspect", "octara-release"},
    "octara-chat": {"octara", "octara-icons", "octara-kit", "octara-markdown"},
    "octara-chat-desktop": {"octara", "octara-chat", "octara-host-native"},
    "octara-examples": {
        "octara", "octara-fonts", "octara-icons",
        "octara-kit", "octara-markdown", "octara-pipeline", "octara-render", "octara-inspect",
    },
    "octara-examples-desktop": {
        "octara", "octara-devtools", "octara-examples", "octara-host-native", "octara-icons",
        "octara-inspect", "octara-kit", "octara-pipeline", "octara-render", "octara-release",
    },
}

MODULE_ALLOWED = {"octara", "octara-icons", "octara-kit"}
MODULE_CROSS_PLATFORM_DEPS = {"serde", "serde_json", "url"}
OFFICIAL_MODULES = {
    "octara-audio",
    "octara-biometrics",
    "octara-camera",
    "octara-desktop-shell",
    "octara-haptics",
    "octara-location",
    "octara-network",
    "octara-notifications",
    "octara-picker",
    "octara-secure-store",
    "octara-share",
    "octara-storage",
    "octara-video",
    "octara-webview",
}
SHARED_STATE = re.compile(r"\b(?:Rc\s*::\s*new\b|RefCell\b|todo\s*!)")
CORE_RC = re.compile(r"\bRc\b")
RENDER_THREADS = re.compile(r"\bstd\s*::\s*thread\b")


AUTHORING_PACKAGES = ("octara-headless", "octara-kit", "octara-markdown", *APP_DIRS)
INTERNAL_IMPORT = re.compile(
    r"\boctara_(?:kernel|model|runtime|tree)\b"
    r"|\boctara\s*::\s*(?:model|runtime|tree)\b"
    r"|\boctara\s*::\s*\{[^;]*?\b(?:model|runtime|tree)\s*(?=::|as\b|[,}])"
)

RUST_LINE_LIMIT = 600
SOURCE_DOMAINS = (*CRATE_DOMAINS, "modules", "apps", "examples")
# Cargo test and benchmark targets use dedicated directories. In-tree unit test
# modules use tests.rs, tests/, or *_tests.rs.
IGNORED_RUST_DIRS = {".git", "target", "tests", "benches"}
EXEMPT_RUST_FILES = {
    "core/octara-kernel/src/test_support.rs",  # Unit test helpers.
    "ui/octara-icons/src/phosphor.rs",  # Generated static icon data.
}

# Wave U0 baselines. Do not grow these files. Remove each entry when the file
# reaches the hard limit or is deleted as part of its assigned cleanup wave.
TEMPORARY_RUST_LIMITS = {
    # U1: Style and theme kernel cleanup.
    "core/octara-model/src/motion.rs": (786, "U1"),
    "core/octara-model/src/scroll.rs": (773, "U1"),
    # U2: Authoring and remaining handwritten source cleanup.
    "apps/chat/src/ui.rs": (1438, "U2"),
    "core/octara-runtime/src/cycle/scroll.rs": (879, "U2"),
    "core/octara-runtime/src/graph/list/mod.rs": (739, "U2"),
    "core/octara-runtime/src/graph/list/seq.rs": (842, "U2"),
    "core/octara-runtime/src/window.rs": (1437, "U2"),
    "core/octara-tree/src/editor/document.rs": (656, "U2"),
    "core/octara-tree/src/editor/rope.rs": (611, "U2"),
    "hosts/octara-host-native/src/media.rs": (680, "U2"),
    "hosts/octara-host-native/src/os/ios/a11y.rs": (685, "U2"),
    "hosts/octara-host-native/src/os/ios/editor.rs": (1117, "U2"),
    "hosts/octara-host-native/src/os/linux/wayland/input.rs": (701, "U2"),
    "hosts/octara-host-native/src/os/linux/x11/clipboard.rs": (657, "U2"),
    "hosts/octara-host-native/src/os/linux/x11/drag.rs": (751, "U2"),
    "hosts/octara-host-native/src/os/linux/x11/window.rs": (705, "U2"),
    "hosts/octara-host-native/src/os/macos/editor.rs": (643, "U2"),
    "hosts/octara-host-native/src/os/macos/view.rs": (702, "U2"),
    "hosts/octara-host-native/src/text_bridge.rs": (629, "U2"),
    "hosts/octara-host-web/src/edit.rs": (1018, "U2"),
    "hosts/octara-host-web/src/engine.rs": (614, "U2"),
    "hosts/octara-host-web/src/lib.rs": (1103, "U2"),
    "modules/octara-audio/src/lib.rs": (602, "U2"),
    "modules/octara-webview/src/linux.rs": (634, "U2"),
    "tooling/octara-cli/src/api/source.rs": (1013, "U2"),
    "ui/octara-markdown/src/ast.rs": (742, "U2"),
    "ui/octara-markdown/src/cache.rs": (650, "U2"),
    "ui/octara-markdown/src/render.rs": (804, "U2"),
    "ui/octara-markdown/src/store.rs": (797, "U2"),
}


def authoring_import_violations(root, directories, authoring_packages):
    for package in authoring_packages:
        for source in sorted((directories[package] / "src").rglob("*.rs")):
            content = source.read_text()
            for match in INTERNAL_IMPORT.finditer(content):
                line = content.count("\n", 0, match.start()) + 1
                yield f"{source.relative_to(root)}:{line}: use the Octara authoring facade"


def violations(metadata):
    root = Path(metadata["workspace_root"]).resolve()
    modules_root = root / "modules"
    members = set(metadata["workspace_members"])
    packages = [p for p in metadata["packages"] if p["id"] in members]
    modules = OFFICIAL_MODULES | {
        package["name"] for package in packages
        if package["name"] not in CANONICAL_DIRS
        and Path(package["manifest_path"]).resolve().parent.parent == modules_root
    }
    directories = {name: root / directory for name, directory in CANONICAL_DIRS.items()}
    directories.update({name: modules_root / name for name in modules})
    names = {p["name"] for p in packages}
    errors = [f"missing workspace member: {name}" for name in sorted(CANONICAL_DIRS.keys() - names)]
    errors.extend(f"missing workspace module: {name}" for name in sorted(OFFICIAL_MODULES - names))
    for package in packages:
        name = package["name"]
        if name not in directories:
            errors.append(f"unexpected workspace member: {name}")
            continue
        expected_manifest = directories[name] / "Cargo.toml"
        if Path(package["manifest_path"]).resolve() != expected_manifest:
            errors.append(f"workspace member {name}: expected {expected_manifest.relative_to(root)}")

        is_module = name in modules
        is_app = name in APP_DIRS
        allowed = MODULE_ALLOWED if is_module else ALLOWED[name]
        if is_app:
            allowed = allowed | modules

        # Cargo's declared dependencies include optional and target-specific edges.
        for dependency in package["dependencies"]:
            target = dependency["name"]
            path = Path(dependency["path"]) if dependency.get("path") else None
            resolved_path = path.resolve() if path else None
            if dependency["kind"] == "dev":
                if not is_app and not is_module and (
                    target in modules or any(p is not None and p.is_relative_to(modules_root) for p in (path, resolved_path))
                ):
                    errors.append(f"forbidden development dependency: {name} -> {target}")
                continue
            if name == "octara-kernel" or (name == "octara-headless" and target != "octara"):
                errors.append(f"forbidden production dependency: {name} -> {target}")
                continue
            in_repo = path is not None and (
                path.is_relative_to(root) or resolved_path.is_relative_to(root)
            )
            if target not in directories and not in_repo:
                if is_module and dependency["target"] is None and target not in MODULE_CROSS_PLATFORM_DEPS:
                    errors.append(f"production dependency {name} -> {target}: expected a target-specific dependency")
                continue
            if target not in allowed:
                errors.append(f"forbidden production dependency: {name} -> {target}")
            elif resolved_path != directories[target]:
                expected = directories[target].relative_to(root)
                errors.append(f"production dependency {name} -> {target}: expected path {expected}")
    errors.extend(authoring_import_violations(root, directories, (*AUTHORING_PACKAGES, *sorted(modules))))
    component_packages = sorted(modules | {"octara-headless", "octara-kit", "octara-markdown"})
    for name in component_packages:
        errors.extend(state_violations(root, directories[name], SHARED_STATE))
    errors.extend(state_violations(root, root / "core", CORE_RC))
    errors.extend(state_violations(root, directories["octara-render"], RENDER_THREADS))
    return errors


def state_violations(root, directory, pattern):
    for source in sorted(directory.rglob("*.rs")):
        if set(source.relative_to(directory).parts) & {"target", ".git"}:
            continue
        content = source.read_text(encoding="utf-8")
        for match in pattern.finditer(content):
            line = content.count("\n", 0, match.start()) + 1
            yield f"{source.relative_to(root)}:{line}: forbidden state pattern {match[0]}"


def rust_line_violations(root):
    oversized = set()
    for domain in SOURCE_DOMAINS:
        for directory, subdirs, filenames in os.walk(root / domain):
            subdirs[:] = sorted(set(subdirs) - IGNORED_RUST_DIRS)
            for filename in sorted(filenames):
                if not filename.endswith(".rs") or filename == "tests.rs" or filename.endswith("_tests.rs"):
                    continue
                source = Path(directory) / filename
                relative = source.relative_to(root).as_posix()
                if relative in EXEMPT_RUST_FILES:
                    continue
                with source.open(encoding="utf-8") as rust:
                    line_count = sum(1 for _ in rust)
                if line_count <= RUST_LINE_LIMIT:
                    continue
                oversized.add(relative)
                if relative not in TEMPORARY_RUST_LIMITS:
                    yield f"{relative}: {line_count} lines exceed the {RUST_LINE_LIMIT}-line limit"
                    continue
                limit, wave = TEMPORARY_RUST_LIMITS[relative]
                if line_count > limit:
                    yield f"{relative}: {line_count} lines exceed the temporary {limit}-line limit (Wave {wave} cleanup)"

    for relative in sorted(TEMPORARY_RUST_LIMITS.keys() - oversized):
        yield f"{relative}: remove the temporary line limit entry"


def main():
    root = Path(__file__).resolve().parent.parent
    result = subprocess.run(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version", "1"],
        cwd=root, capture_output=True, text=True,
    )
    if result.returncode:
        sys.stderr.write(result.stderr)
        return result.returncode
    errors = violations(json.loads(result.stdout))
    errors.extend(rust_line_violations(root))
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print("Workspace package placement, dependency direction, and Rust file sizes passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
