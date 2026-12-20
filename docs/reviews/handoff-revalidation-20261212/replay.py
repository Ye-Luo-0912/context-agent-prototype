"""Use the original shift-handoff driver with one candidate-only operator option."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from hashlib import sha256
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
OPTION = "FOCUS_AGENT_HANDOFF_RESERVE"
ORIGINAL = {
    "trial.py": "b01c9509bd559a748d1a7d14c72bc024a0c2c4e12e26b184b1c787daa7ec3ca6",
    "audit.py": "b04169db102409037f7a21523a27853df092b58a338658b865ad58e172e89dd1",
    "blind.py": "d0969e434d998b9fa9b092764a0ff7c7871bdc954bb3fdaecef36575edd70718",
}


def load_driver(folder):
    for name, expected in ORIGINAL.items():
        if sha256((folder / name).read_bytes()).hexdigest() != expected:
            raise ValueError(f"Unexpected original driver: {name}")
    sys.path.insert(0, str(folder.resolve()))
    import audit
    import trial

    return trial, audit


def common_profile(folder, enabled):
    settings = json.loads((folder / "profile.json").read_bytes())
    del settings["workspace"], settings["state_dir"]
    env = settings["environment"]
    env["OPENAI_BASE_URL"] = "<same-arm-loopback>"
    if env.pop(OPTION, None) != ("1" if enabled else None):
        raise ValueError("Unexpected turn allocation policy")
    return settings


async def run(args, trial):
    binaries = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    hashes = {k: trial.digest(v) for k, v in binaries.items()}
    tested = trial.load(HERE / "native.json")["platforms"]
    p1 = trial.load(HERE.parent / "natural-note-recall-20261212/evidence.json")[
        "platforms"
    ]
    if not any(
        host["binary_sha256"] == hashes
        and p1[label]["binary_sha256"]["candidate"] == hashes["baseline"]
        for label, host in tested.items()
    ):
        raise ValueError("Expected the native-tested binaries for this platform")
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    schedule = [
        {"case": case, "arm": arm, "slot": secrets.token_hex(6)}
        for case, order in trial.SCHEDULE
        for arm in order
    ]
    trial.write_json(
        work / "manifest.json",
        {
            "live": args.live,
            "model": trial.UPSTREAM_MODEL if args.live else "scripted",
            "schedule": schedule,
            "binary_sha256": hashes,
            "driver_sha256": ORIGINAL["trial.py"],
            "replay_sha256": trial.digest(Path(__file__)),
            "requests_per_arm": trial.LIMIT,
            "output_cap": trial.OUTPUT_CAP,
            "input_tokens_per_arm": trial.LIVE_INPUT,
            "window": trial.CONTEXT_WINDOW,
            "temperature": 0,
            "paid_primers": 0,
            "candidate_profile_delta": {OPTION: "1"},
        },
    )
    configure = trial.configure

    def reserve(profile, limit):
        configure(profile, limit)
        settings = trial.load(profile)
        settings["environment"][OPTION] = "1"
        trial.write_json(profile, settings)

    completed = []
    with trial.scoped_key(work) if args.live else nullcontext() as key:
        for entry in schedule:
            folder = work / entry["slot"]
            enabled = entry["arm"] == "candidate"
            with patch.object(trial, "configure", reserve if enabled else configure):
                result = await trial.arm(
                    binaries[entry["arm"]],
                    folder,
                    entry["case"],
                    key,
                    "handoff-" + entry["slot"],
                )
            profile = common_profile(folder, enabled)
            completed.append(
                {
                    **entry,
                    "common_config_sha256": trial.content_hash(profile),
                    **{
                        k: result[k]
                        for k in (
                            "fixture_sha256",
                            "mutated_sources_sha256",
                            "config_sha256",
                            "wire_sha256",
                        )
                    },
                }
            )
            trial.write_json(work / "completed.json", completed)
            if len(completed) % 2 == 0:
                left, right = completed[-2:]
                assert all(
                    left[k] == right[k]
                    for k in (
                        "case",
                        "fixture_sha256",
                        "mutated_sources_sha256",
                        "common_config_sha256",
                    )
                )
            print(f"Settled {len(completed)}/4 two-shift arms", flush=True)


def collect(work, trial, audit):
    manifest = trial.load(work / "manifest.json")
    assert manifest["replay_sha256"] == trial.digest(Path(__file__))
    assert manifest["driver_sha256"] == ORIGINAL["trial.py"]
    expected = [(case, arm) for case, order in trial.SCHEDULE for arm in order]
    entries = trial.load(work / "completed.json")
    assert [(e["case"], e["arm"]) for e in entries] == expected
    cases = []
    for entry, saved in zip(manifest["schedule"], entries, strict=True):
        assert all(saved[k] == v for k, v in entry.items())
        folder = work / entry["slot"]
        row = audit.audit_arm(folder, entry)
        assert row["binary_sha256"] == manifest["binary_sha256"][entry["arm"]]
        assert row["decision_wire_sha256"] == saved["wire_sha256"]
        assert all(
            row[k] == saved[k]
            for k in ("fixture_sha256", "mutated_sources_sha256", "config_sha256")
        )
        enabled = entry["arm"] == "candidate"
        common = common_profile(folder, enabled)
        row["common_config_sha256"] = trial.content_hash(common)
        assert saved["common_config_sha256"] == row["common_config_sha256"]
        if enabled:
            common["environment"][OPTION] = "1"
        assert trial.content_hash(common) == row["config_sha256"]
        wire = trial.load(folder / "wire.json")
        row["first_turn_allocation_visible"] = any(
            "3 reserved for follow-up" in (m.get("content") or "")
            for m in wire["day"][0]["messages"]
        )
        assert row["first_turn_allocation_visible"] == enabled
        assert not any(
            "reserved for follow-up" in (m.get("content") or "")
            for req in wire["evening"]
            for m in req["messages"]
        )
        assert (
            len(wire["day"]) <= trial.LIMIT - 3 * enabled
            and len(wire["day"]) + len(wire["evening"]) <= trial.LIMIT
        )
        row["stops"] = {}
        for phase in ("day", "evening"):
            events = [
                json.loads(line)
                for line in (folder / phase / "native.jsonl").read_bytes().splitlines()
            ]
            row["stops"][phase] = [
                {k: e[k] for k in ("reason", "decisions_used", "decision_limit")}
                for r in events
                if r["kind"] == "event"
                for e in [r["event"]["event"]]
                if e["type"] == "autonomous_execution_stopped"
            ]
        cases.append(row)
    assert len({r["common_config_sha256"] for r in cases}) == 1
    assert len({r["fixture_sha256"] for r in cases}) == 1
    for left, right in zip(cases[::2], cases[1::2], strict=True):
        assert left["mutated_sources_sha256"] == right["mutated_sources_sha256"]
    return {
        "live": manifest["live"],
        "binary_sha256": manifest["binary_sha256"],
        "cases": cases,
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument(
        "--frozen",
        type=Path,
        required=True,
        help="Original shift-handoff-20261212 directory at 6b7a19d5",
    )
    p.add_argument("--work", type=Path, required=True)
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--live", action="store_true")
    mode.add_argument(
        "--collect", type=Path, help="Check local evidence and create a new summary"
    )
    p.add_argument("--baseline", type=Path)
    p.add_argument("--candidate", type=Path)
    options = p.parse_args()
    original_driver, original_audit = load_driver(options.frozen)
    if options.collect:
        value = collect(options.work, original_driver, original_audit)
        with options.collect.open("x", encoding="utf8", newline="\n") as f:
            json.dump(value, f, ensure_ascii=False, indent=2)
            f.write("\n")
    elif not options.baseline or not options.candidate:
        p.error("Both tested binaries are required to start a new run")
    else:
        asyncio.run(run(options, original_driver))
