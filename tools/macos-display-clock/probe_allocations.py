"""Measure Rust heap allocations in the macOS window probe with an isolated build."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sys
import tempfile


TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parents[1]
HOST = Path("hosts/octara-host-native")
EXAMPLE = "metal_pacing_probe"
SECTIONS = ("host draw", "Metal worker draw")
PROBE_SCOPE = """        unsafe extern "C" {
            fn octara_probe_begin();
            fn octara_probe_end(section: u32);
        }
        // SAFETY: The isolated probe executable provides both symbols.
        unsafe { octara_probe_begin() };
        let _allocations = std::mem::DropGuard::new((), |()| unsafe { octara_probe_end(SECTION) });
"""


def snapshot(destination, revision):
    if revision is not None:
        commit = subprocess.check_output(
            ["git", "rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}"], cwd=ROOT, text=True
        ).strip()
        archive = subprocess.check_output(["git", "archive", commit], cwd=ROOT)
        subprocess.run(["tar", "-xf", "-"], cwd=destination, input=archive, check=True)
        return
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT
    )
    for raw in dict.fromkeys(files.split(b"\0")):
        if not raw:
            continue
        relative = Path(os.fsdecode(raw))
        source = ROOT / relative
        if not (source.is_file() or source.is_symlink()):
            continue
        path = destination / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, path, follow_symlinks=False)


def inject(source):
    boundaries = (
        (HOST / "src/window/render.rs", "        self.presentation.fence(frame.epoch);\n", False),
        (Path("render/octara-gpu/src/metal_backend/worker.rs"),
         "    ) -> Result<DeviceDrawnFrame<MetalGpuDevice>, GpuError> {\n", True),
    )
    for section, (file, anchor, after) in enumerate(boundaries):
        path = source / file
        contents = path.read_text()
        if contents.count(anchor) != 1:
            raise ValueError(f"{file}: allocation probe could not identify a unique {SECTIONS[section]} boundary")
        hook = PROBE_SCOPE.replace("SECTION", str(section))
        path.write_text(contents.replace(anchor, anchor + hook if after else hook + anchor))
    example = source / HOST / "examples"
    counter = example / EXAMPLE / "allocation_counter.rs"
    counter.parent.mkdir(exist_ok=True)
    shutil.copyfile(TOOLS / "allocation_counter.rs", counter)
    with (example / f"{EXAMPLE}.rs").open("a") as file:
        file.write(f'\n#[path = "{EXAMPLE}/allocation_counter.rs"]\nmod allocation_counter;\n')


def capture(output, args):
    source, target = output / "source", output / "target"
    source.mkdir()
    snapshot(source, args.revision)
    inject(source)
    probe = output / "host_probe.dylib"
    subprocess.run(
        [
            "xcrun", "clang", "-dynamiclib", "-fobjc-arc", "-Wall", "-Wextra", "-Werror",
            "-framework", "AppKit", "-framework", "QuartzCore", str(TOOLS / "host_probe.m"), "-o", str(probe),
        ],
        check=True,
    )
    build_env = os.environ | {
        "CARGO_TARGET_DIR": str(target),
        "CARGO_BUILD_BUILD_DIR": str(output / "build"),
        "CARGO_PROFILE_RELEASE_STRIP": "none",
    }
    if args.stack_frame is not None:
        build_env["CARGO_PROFILE_RELEASE_DEBUG"] = "line-tables-only"
    subprocess.run(
        [
            "cargo", "build", "--locked", "--release", "-p", "octara-host-native",
            "--example", EXAMPLE, "--jobs", str(args.jobs),
        ],
        cwd=source,
        env=build_env,
        check=True,
    )
    binary = target / "release" / "examples" / EXAMPLE
    run_env = {key: value for key, value in os.environ.items() if not key.startswith("OCTARA_")}
    run_env["DYLD_INSERT_LIBRARIES"] = str(probe)
    if args.stack_frame is not None:
        run_env["OCTARA_PROBE_STACK_FRAME"] = str(args.stack_frame)
    with (output / "markers.jsonl").open("w") as markers, (output / "trace.jsonl").open("w") as trace:
        subprocess.run([str(binary)], stdout=markers, stderr=trace, env=run_env, check=True, timeout=45)
    return binary


def read_events(path):
    return [json.loads(line) for line in path.read_text().splitlines() if line.startswith("{")]


def symbolize(binary, records):
    if not records:
        return {}
    base = records[0]["base"]
    addresses = sorted({address for record in records for address in record["addresses"] if address >= base})
    symbols = {}
    for offset in range(0, len(addresses), 512):
        chunk = addresses[offset:offset + 512]
        raw = subprocess.check_output(
            ["xcrun", "atos", "-o", str(binary), "-l", hex(base), *map(hex, chunk)], text=True
        )
        symbols.update(zip(chunk, raw.splitlines(), strict=True))
    return symbols


def report(output, binary, expect_zero):
    markers = {row["event"]: row for row in read_events(output / "markers.jsonl")}
    start = markers["probe_transition"]["time_s"] + 0.25
    trace = read_events(output / "trace.jsonl")
    records = [row for row in trace if row["event"] == "allocation_stack"]
    symbols = symbolize(binary, records)
    exceeded = False
    for section, name in enumerate(SECTIONS):
        counts = [
            row["count"] for row in trace if row["event"] == "allocation" and row["section"] == section
            and start <= row["time_s"] < start + 1.5
        ]
        if not counts:
            raise ValueError(f"no steady samples for {name}")
        if expect_zero and len(counts) < min(markers["probe_display"]["hz"], 60) / 2:
            raise ValueError(f"too few steady samples for the zero-allocation check in {name}")
        print(f"{name}: {len(counts)} samples, median {median(counts):g}, maximum {max(counts)} Rust allocator calls per frame")
        exceeded |= max(counts) > 0
    if records:
        with (output / "stacks.txt").open("w") as log:
            for record in records:
                print(f'{SECTIONS[record["section"]]}, frame {record["frame"]}, {record["bytes"]} bytes', file=log)
                for address in record["addresses"]:
                    print(f"  {symbols.get(address, hex(address))}", file=log)
        workers = [record for record in records if record["section"] == 1]
        for size, count in Counter(record["bytes"] for record in workers).most_common(10):
            print(f"sampled worker stack size {size} bytes: {count} calls")
    if expect_zero and exceeded:
        raise SystemExit("a steady frame exceeded the zero-allocation budget")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", help="Git revision to measure, defaulting to the working tree")
    parser.add_argument("--output", type=Path, help="new directory outside the worktree for the isolated build and traces")
    parser.add_argument("--jobs", type=int, default=2, help="Cargo build jobs")
    parser.add_argument("--stack-frame", type=int, help="capture allocator backtraces from this frame number on each thread")
    parser.add_argument("--expect-zero", action="store_true", help="fail if either section allocates in the steady window")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("the window probe requires macOS")
    if args.jobs < 1 or (args.stack_frame is not None and args.stack_frame < 1):
        parser.error("jobs and stack-frame must be positive")
    if args.output is None:
        output = Path(tempfile.mkdtemp(prefix="octara-allocation-")).resolve()
    else:
        output = args.output.resolve()
        if output.is_relative_to(ROOT):
            parser.error("the isolated output directory must be outside the worktree")
        output.mkdir(parents=True)
    print(f"probe output: {output}", flush=True)
    report(output, capture(output, args), args.expect_zero)


if __name__ == "__main__":
    main()
