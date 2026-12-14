"""Matched final delivery and named-note trials. Local only unless explicitly selected."""

import argparse
import asyncio
import json
import re
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "text-delivery-20261214"
sys.path.insert(0, str(PREVIOUS))
import delivery as terminal
import task_note_selection_trial as notes

p = terminal.p
CASES = {case.name: case for case in notes.CASES}
ORDER = terminal.ORDER + [
    (n, arm)
    for i, n in enumerate(CASES)
    for arm in (("after", "before") if i % 2 == 0 else ("before", "after"))
]


def details(q):
    focus = next(
        (
            m.get("content") or ""
            for m in reversed(q["messages"])
            if m["role"] == "user"
            and "TASK PROGRESS anchor_rev=" in (m.get("content") or "")
        ),
        "",
    )
    reads = re.findall(r"^- fs\.read:.+?@([0-9a-f]{64}):", focus, re.MULTILINE)
    rendered = {
        rev
        for m in q["messages"]
        if m["role"] == "tool"
        for rev in re.findall(r"revision=([a-f0-9]{64})", m.get("content") or "")
    }
    return {
        "full_hash_repeated": sum(x in rendered for x in reads),
        "compact_rows": focus.count("current full text"),
        "focus_bytes": len(focus.encode()),
        "request_bytes": len(
            json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode()
        ),
    }


def identity(binaries):
    return {
        "model": p.UPSTREAM_MODEL,
        "runner": p.digest(Path(__file__)),
        "drivers": {
            k: p.digest(Path(v.__file__))
            for k, v in (("delivery", terminal), ("notes", notes))
        },
        "binaries": {arm: p.digest(b) for arm, b in binaries.items()},
        "order": [list(row) for row in ORDER],
    }


def enabled(path, turns):
    configure(path, turns)
    config = p.load_json(path)
    config["environment"]["FOCUS_AGENT_VERIFIED_FILES"] = "1"
    p.write_json(path, config)


configure = notes.configure


async def revisit(binary, folder, case, key):
    captured = []
    original = notes.forward_to

    def send(relay, request):
        captured.append(request)
        p.write_json(folder / "forwarded.json", captured)
        assert len(captured) <= notes.LIVE_REQUESTS + 1
        return original(relay, request)

    meter = (
        notes.relay_at(
            folder / "meter",
            key,
            name="rev-" + folder.name,
            input_limit=notes.LIVE_INPUT,
            decisions=notes.LIVE_REQUESTS + 1,
            output_cap=notes.OUTPUT_CAP,
        )
        if key
        else nullcontext()
    )
    with (
        patch.object(notes, "configure", enabled),
        patch.object(notes, "forward_to", send),
        meter as relay,
    ):
        outcome, wire = await notes.exercise(binary, folder, case, relay)
    p.write_json(folder / "wire.json", wire)
    opening = notes.wire_view(wire[0], case)
    target_visible = notes.compare_opening(outcome, wire[0], case, True)
    if key:
        assert (
            captured[1:] == wire and captured[0]["max_tokens"] == notes.PRIME_OUTPUT_CAP
        )
    else:
        assert target_visible, (case.name, opening)
    outcome.update(
        opening=opening, visible=target_visible, packets=list(map(details, wire))
    )
    answer = outcome.pop("answer")
    return outcome, answer or None


async def run(args):
    if not __debug__:
        raise ValueError("enable assertions")
    root = args.work.resolve()
    binaries = {
        arm: getattr(args, arm).resolve(strict=True) for arm in ("before", "after")
    }
    root.mkdir()
    pins = identity(binaries)
    assert notes.UPSTREAM_MODEL == p.UPSTREAM_MODEL
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            dry["pins"] == pins
            and not dry["live"]
            and len(dry["sessions"]) == len(ORDER)
        )
    manifest = {"pins": pins, "sessions": [], "live": bool(args.live)}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for case, arm in ORDER:
            tag = secrets.token_hex(6)
            folder = root / tag
            if case in CASES:
                result, answer = await revisit(binaries[arm], folder, CASES[case], key)
            else:
                # Both versions already have the previous text-only correction.
                result, answer = await terminal.run(
                    binaries[arm], folder, case, "after", key
                )
                wire = p.load_json(folder / "wire.json")
                result["packets"] = list(map(details, wire))
                assert result["packets"][-1]["full_hash_repeated"] == (
                    5 if arm == "before" else 0
                )
                assert (
                    all(v["compact_rows"] == 0 for v in result["packets"])
                    if arm == "before"
                    else result["packets"][-1]["compact_rows"] >= 5
                )
            if key:
                ledger = p.load_json(folder / "meter/wire.json")
                assert (
                    ledger["relay_closed"]
                    and not ledger["active_calls"]
                    and not ledger["rejections"]
                    and not ledger["budget_unknown"]
                )
                assert len(ledger["attempts"]) == (
                    len(result["packets"]) + 1 if case in CASES else 1
                )
                assert all(
                    a["state"] == "completed"
                    and a["upstream_status_code"] == 200
                    and a["billing"]["route"] == "go"
                    for a in ledger["attempts"]
                )
            p.write_json(folder / "observed.json", result)
            manifest["sessions"].append({"tag": tag, "case": case, "arm": arm})
            p.write_json(root / "manifest.json", manifest)
            masked.append(
                {
                    "tag": tag,
                    "case": case if case in CASES else "handoff",
                    "answer": answer,
                }
            )
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    for arg in ("before", "after", "work"):
        a.add_argument("--" + arg, type=Path, required=True)
    a.add_argument("--live", choices=["matched-evidence"])
    a.add_argument("--dry", type=Path)
    asyncio.run(run(a.parse_args()))
