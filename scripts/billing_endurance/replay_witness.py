"""Optional, bounded replay probes for a numeric withdrawal mismatch."""

from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


MAX_PROBES = 32
MAX_SECONDS = 1.5
MAX_SNAPSHOT_BYTES = 1_000_000


@dataclass(frozen=True)
class FeedEvent:
    part: str
    line: int
    raw: bytes
    row: dict


def snapshot_inputs(workspace):
    paths = [workspace / name for name in ("billing.py", "adapters.json", "migration.json", "CONTRACT.md")]
    for folder in ("feeds", "observations"):
        paths.extend(path for path in (workspace / folder).rglob("*") if path.is_file())
    saved = {}
    remaining = MAX_SNAPSHOT_BYTES
    for path in paths:
        if not path.resolve(strict=True).is_relative_to(workspace):
            raise ValueError("probe input escaped the workspace")
        if path.stat().st_size > remaining:
            raise ValueError("probe snapshot is too large")
        raw = path.read_bytes()
        remaining -= len(raw)
        if remaining < 0:
            raise ValueError("probe snapshot is too large")
        saved[path.relative_to(workspace)] = raw
    return saved


def reduce_events(indexes, matches):
    """Delete chunks until no single deletion preserves the observed mismatch."""
    partitions = 2
    while indexes:
        if len(indexes) == 1:
            return indexes, matches(()) is False
        step = (len(indexes) + partitions - 1) // partitions
        uncertain = False
        for start in range(0, len(indexes), step):
            remaining = indexes[:start] + indexes[start + step:]
            result = matches(remaining)
            if result is True:
                indexes = remaining
                partitions = max(2, partitions - 1)
                break
            uncertain |= result is None
        else:
            if partitions >= len(indexes):
                return indexes, not uncertain
            partitions = min(len(indexes), partitions * 2)
    return indexes, True


def render_witness(source, events, expected, observed, minimal):
    trace = []
    for event in events:
        row = event.row
        seconds = f" {row['seconds']}s" if "seconds" in row else ""
        trace.append(f"{event.part}#{event.line} {row['event_id']} {row['id']} {json.dumps(row['state'])}{seconds}")
    sequence = "; ".join(trace) if trace else "no v2 events"
    level = "single-deletion minimal" if minimal else "bounded reduction"
    return f"Replayed {source} witness ({level}). {sequence}. Expected {expected} minutes, observed {observed}."


def replay_probe(base, inputs, overlay, deadline):
    for name, raw in (inputs | overlay).items():
        target = base / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(raw)
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        return None
    try:
        child = subprocess.run([sys.executable, "-I", "-S", "-B", "billing.py", "--replay"],
                               cwd=base, capture_output=True, text=True, encoding="utf8",
                               timeout=remaining, check=False)
        actual = json.loads(child.stdout) if child.returncode == 0 else None
        return actual if isinstance(actual, dict) else None
    except (ValueError, OSError, subprocess.TimeoutExpired):
        return None


def matches_replay(actual, expected):
    return actual is not None and actual.keys() == expected.keys() and all(
        type(actual[source]) is int and actual[source] == total for source, total in expected.items()
    )


def replay_version_path_witness(workspace, version, source, observed, expected_replay):
    scratch = os.environ.get("TMPDIR")
    if not scratch or type(observed) is not int or observed == expected_replay.get(source):
        return None
    deadline = time.monotonic() + MAX_SECONDS
    try:
        workspace = workspace.resolve(strict=True)
        scratch = Path(scratch).resolve(strict=True)
        if scratch.is_relative_to(workspace) or not scratch.is_dir():
            return None
        inputs = snapshot_inputs(workspace)
        expected_dir = f"v{version}"
        alternate = {Path("feeds", str(version), *path.parts[2:]): raw for path, raw in inputs.items()
                     if path.parts[:2] == ("feeds", expected_dir)}
        if not alternate:
            return None
        with TemporaryDirectory(prefix="billing-path-witness-", dir=scratch) as root:
            baseline = replay_probe(Path(root) / "original", inputs, {}, deadline)
            if baseline is None or type(baseline.get(source)) is not int or baseline[source] != observed:
                return None
            different_path = replay_probe(Path(root) / "alternate", inputs, alternate, deadline)
            if matches_replay(different_path, expected_replay):
                return (f"With billing.py unchanged, copying the authorized feeds/{expected_dir} data to "
                        f"feeds/{version} in scratch made --replay match all {len(expected_replay)} source totals. "
                        f"The authorized input path remains feeds/{expected_dir}/<source>/.")
    except (ValueError, OSError):
        return None
    return None


def withdrawal_witness(workspace, source, expected, observed, oracle, expected_replay):
    # The verifier provisions TMPDIR separately from the read-only workspace.
    # Without that scratch location the original verdict still suffices.
    scratch = os.environ.get("TMPDIR")
    if not scratch or type(observed) is not int or expected == observed:
        return None
    deadline = time.monotonic() + MAX_SECONDS
    try:
        workspace = workspace.resolve(strict=True)
        scratch = Path(scratch).resolve(strict=True)
        if scratch.is_relative_to(workspace) or not scratch.is_dir():
            return None
        inputs = snapshot_inputs(workspace)
        files = {part: Path("feeds") / "v2" / source / f"{part}.jsonl" for part in ("a", "b")}
        v1_files = {part: Path("feeds") / "v1" / source / f"{part}.jsonl" for part in files}
        events = [FeedEvent(part, n, raw, json.loads(raw))
                  for part, path in files.items()
                  for n, raw in enumerate(inputs[path].splitlines(keepends=True), 1)]
        with TemporaryDirectory(prefix="billing-witness-", dir=scratch) as root:
            root = Path(root)
            cache = {}

            def probe(indexes, v1_mode=None):
                key = (indexes, v1_mode)
                if key in cache:
                    return cache[key]
                if len(cache) >= MAX_PROBES or time.monotonic() >= deadline:
                    return None
                base = root / f"trial-{len(cache)}"
                keep = [events[index] for index in indexes]
                changed = {path: b"".join(e.raw for e in keep if e.part == part) for part, path in files.items()}
                if v1_mode == "empty":
                    changed.update(dict.fromkeys(v1_files.values(), b""))
                elif v1_mode == "copy_v2":
                    changed.update({Path("feeds", "v1", *path.parts[2:]): raw for path, raw in inputs.items()
                                    if path.parts[:2] == ("feeds", "v2")})
                actual = replay_probe(base, inputs, changed, deadline)
                value = actual.get(source) if actual is not None else None
                result = (oracle([event.row for event in keep]), value) if type(value) is int else None
                if v1_mode == "copy_v2" and not matches_replay(actual, expected_replay):
                    result = None
                cache[key] = result
                return result

            full = tuple(range(len(events)))
            if probe(full) != (expected, observed):
                return None
            empty = probe(())
            if empty is not None and empty[0] != empty[1]:
                witness = render_witness(source, [], *empty, True)
                if any(inputs.get(path) for path in v1_files.values()) and probe((), "empty") == (empty[0], empty[0]):
                    witness += " Clearing the same source's v1 files in the probe also yields the expected zero."
                    if probe(full, "copy_v2") == (expected, expected):
                        witness += (f" With billing.py unchanged, copying v2 inputs to their v1 paths in scratch "
                                    f"made --replay match every expected total for all {len(expected_replay)} sources. "
                                    "The verified result concerns replay feed selection and event handling. "
                                    "Use the separate stdin CLI result above for compatibility.")
                return witness

            def matches(indexes):
                values = probe(indexes)
                return None if values is None else (values[1] - values[0]) * (observed - expected) > 0

            selected, minimal = reduce_events(full, matches)
            if selected == full or len(selected) > 6:
                return None
            result = cache[selected, None]
            return render_witness(source, [events[i] for i in selected], *result, minimal)
    except (ValueError, OSError, KeyError):
        return None
