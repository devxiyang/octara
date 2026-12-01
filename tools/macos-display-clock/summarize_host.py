"""Check a windowed Octara pacing trace and report hardware timings."""

import argparse
import json
import math
from pathlib import Path


def percentile(values, fraction):
    ordered = sorted(values)
    return ordered[math.ceil(len(ordered) * fraction) - 1]


def summarize(paths):
    events = [json.loads(line) for path in paths for line in path.read_text().splitlines() if line.startswith("{")]
    markers = {event["event"]: event for event in events if event["event"].startswith("probe_")}
    display = markers["probe_display"]
    hz = display["hz"]
    animation_hz = min(hz, 60)
    print(f"{display['width']}×{display['height']} drawable at {hz} Hz")
    frames = [event for event in events if event["event"] == "frame_stages"]
    scanouts = [event for event in frames if event["presented_at_s"] is not None]
    assert markers["probe_resize_end"]["updates"] == 121
    for action in ("open", "close"):
        start = markers[f"probe_{action}"]["time_s"]
        first = min(
            (frame for frame in scanouts if start <= frame["cpu_done_s"] < start + 0.5),
            key=lambda frame: frame["presented_at_s"],
        )
        latency = first["presented_at_s"] - start
        assert first["tick_s"] is None, f"cold {action} waited for a display tick"
        print(f"Cold {action}: {1000 * latency:.3f} ms on demand")
        assert 0 < latency <= 3.2 / animation_hz, f"cold {action} took more than 3.2 animation intervals ({1000 * latency:.3f} ms)"

    steady_start = markers["probe_transition"]["time_s"] + 0.25
    steady_end = steady_start + 1.5
    fast = [
        frame
        for frame in scanouts
        if frame["tick_s"] is not None
        and steady_start <= frame["cpu_done_s"] < steady_end
        and 0 < frame["gpu_end_s"] <= frame["presented_at_s"]
    ]
    assert len(fast) >= animation_hz / 2, f"too few steady scanouts: {len(fast)}"
    delays = [1000 * (frame["presented_at_s"] - frame["gpu_end_s"]) for frame in fast]
    tick_delays = [1000 * (frame["presented_at_s"] - frame["tick_s"]) for frame in fast]
    print(
        f"GPU done to scanout ({len(fast)} frames): p50 {percentile(delays, .5):.3f} ms, p95 {percentile(delays, .95):.3f} ms; "
        f"tick to scanout: p50 {percentile(tick_delays, .5):.3f} ms, p95 {percentile(tick_delays, .95):.3f} ms"
    )
    assert percentile(delays, 0.95) <= 3.2 * (1000 / animation_hz), f"GPU-to-scanout p95 exceeded 3.2 intervals: {percentile(delays, 0.95):.3f} ms"

    start = markers["probe_resize_start"]["time_s"]
    end = markers["probe_resize_end"]["time_s"]
    during_resize = [frame for frame in frames if start <= frame["cpu_done_s"] < end]
    progressive = [frame["presented_at_s"] for frame in during_resize if start <= (frame["presented_at_s"] or 0) < end]
    cancelled = sum(frame["presentation_cancelled"] for frame in during_resize)
    print(f"Resize: {len(progressive)} positive timestamps during the sweep, {cancelled} cancellations over {len(during_resize)} renders")
    assert len(progressive) >= hz * (end - start) / 3, "too few progressive resize scanouts"
    assert max(progressive) - min(progressive) >= (end - start) / 2, "scanouts did not continue throughout resize"

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path, nargs="+")
    summarize(parser.parse_args().trace)
