#!/usr/bin/env python3
"""Check that both OSes run the same disjoint Cargo test shards.

The test matrix is a product of runners and package lists. Parse only the
small YAML subset used here, without adding a dependency to the check job.
Reject overrides and unrecognized selectors instead of counting packages
that a runner may never test.

Run with python3 scripts/ci_shard_consistency.py.
"""

import json
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CI = ROOT / ".github" / "workflows" / "ci.yml"

# Any intentional exclusion from both platforms must name its reason.
EXCLUDED: dict[str, str] = {}


def workspace_members() -> set[str]:
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    metadata = json.loads(out)
    names = {pkg["id"]: pkg["name"] for pkg in metadata["packages"]}
    return {names[member] for member in metadata["workspace_members"]}


def block(lines: list[str], header: str) -> list[str]:
    """Return the indented lines under a unique header."""
    if lines.count(header) != 1:
        raise ValueError(f"expected one {header.strip()} block")
    start = lines.index(header) + 1
    prefix = " " * (len(header) - len(header.lstrip()) + 2)
    result = []
    for line in lines[start:]:
        if not line.startswith(prefix):
            break
        result.append(line)
    return result


def parse_shards(text: str) -> dict[str, list[str]]:
    lines = [
        line.rstrip()
        for line in text.splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]
    job = block(lines, "  test:")
    if "    runs-on: ${{ matrix.os }}" not in job:
        raise ValueError("test runner must use the OS axis")
    if not any(
        line.strip().startswith("run: cargo test ")
        and "${{ matrix.shard.cargo_pkgs }}" in line
        for line in job
    ):
        raise ValueError("cargo test must use the shard package list")
    matrix = block(block(job, "    strategy:"), "      matrix:")
    if len(matrix) < 2 or matrix[1] != "        shard:":
        raise ValueError("expected shared os and shard axes")
    runners = re.fullmatch(r"        os: \[([^]]+)\]", matrix[0])
    if not runners or sorted(s.strip() for s in runners[1].split(",")) != [
        "ubuntu-latest",
        "windows-latest",
    ]:
        raise ValueError("expected one Ubuntu runner and one Windows runner")

    shards = {}
    for i in range(2, len(matrix), 2):
        part = re.fullmatch(r"          - part: ([1-9]\d*)", matrix[i])
        if not part or i + 1 >= len(matrix):
            raise ValueError(f"unexpected matrix entry: {matrix[i].strip()}")
        key = part[1]
        if key in shards:
            raise ValueError(f"duplicate test shard {key}")
        args = re.fullmatch(r'            cargo_pkgs: "([^"]*)"', matrix[i + 1])
        if not args or not re.fullmatch(r"-p [\w-]+(?: -p [\w-]+)*", args[1]):
            raise ValueError(f"part {key} needs an explicit list of -p selectors")
        shards[key] = args[1].split()[1::2]
    if len(shards) < 2:
        raise ValueError("expected at least two test shards per platform")
    return shards


def check_coverage(shards: dict[str, list[str]], members: set[str]) -> None:
    counts = Counter(name for packages in shards.values() for name in packages)
    problems = []
    for name, reason in EXCLUDED.items():
        if not reason.strip():
            problems.append(f"exclusion {name} needs a reason")
        if name in counts:
            problems.append(f"excluded package {name} is still selected")
    selected = set(counts) | set(EXCLUDED)
    for label, names in [
        ("duplicate packages", {name for name, count in counts.items() if count > 1}),
        ("missing packages", members - selected),
        ("unknown packages", selected - members),
    ]:
        if names:
            problems.append(f"{label}: {sorted(names)}")
    if problems:
        raise ValueError("\n".join(problems))


def main() -> None:
    try:
        shards = parse_shards(CI.read_text(encoding="utf-8"))
        members = workspace_members()
        check_coverage(shards, members)
    except ValueError as error:
        sys.exit(f"FAIL: {error}")
    for part, packages in sorted(shards.items()):
        print(f"Ubuntu and Windows part {part}: {len(packages)} packages each")
    print(f"OK: {len(members)} workspace members, {len(EXCLUDED)} explicit exclusions")


if __name__ == "__main__":
    main()
