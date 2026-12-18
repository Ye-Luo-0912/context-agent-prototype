"""Controlled handoffs and free decisions after two genuine no-dispatch refusals."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

from replay import HERE, handoff, p, receipts

sys.path.insert(0, str(HERE.parents[2] / "scripts"))
import task_note_selection_trial as notes

INVOICE = next(c for c in notes.CASES if c.name == "invoice")
ATTEMPTS = p.load_json(HERE / "prior-attempts.json")
ORDER = handoff.ORDER + [
    ("changed", "after"),
    ("changed", "before"),
    ("repeat", "before"),
    ("repeat", "after"),
]


def pins(binaries):
    return {
        "model": notes.UPSTREAM_MODEL,
        "order": [list(x) for x in ORDER],
        "binaries": {arm: p.digest(b) for arm, b in binaries.items()},
        "sources": {
            f.name: p.digest(f)
            for f in [
                Path(__file__),
                HERE / "replay.py",
                HERE / "prior-attempts.json",
                Path(handoff.__file__),
                Path(notes.__file__),
            ]
        },
    }


async def pending(binary, folder, case, arm, key):
    project = folder / "project"
    (folder / "warm").mkdir(parents=True)
    (folder / "cold").mkdir()
    source, steps = notes.fixtures(project, INVOICE)
    first = ATTEMPTS[int(case == "repeat")]
    prefix = [
        ("fs_read", {"path": "policy/rule.txt"}),
        ("task_notes", first),
        ("task_notes", ATTEMPTS[1]),
    ]
    plans = {
        "warm": (steps, "The earlier observations were recorded for review."),
        "cold": (prefix, "Local decision."),
    }
    wire = []
    live = []

    def capture(phase, i, q):
        if phase == "cold":
            assert i == len(wire)
            wire.append(q)
            p.write_json(folder / "wire.json", wire)

    def forward(phase, q):
        if phase != "cold" or len(wire) <= len(prefix):
            return None
        if not live:
            assert "round 42 of 44" in str(q)
            if arm == "after":
                facts = [
                    json.loads(m["content"].removeprefix("argument_schema_repair: "))
                    for m in q["messages"]
                    if m["role"] == "tool"
                    and m.get("content", "").startswith("argument_schema_repair: ")
                ]
                last = facts[-1]
                assert last["same_arguments"] == (case == "repeat") and last[
                    "previous_characters"
                ] == len(first["text"])
                assert last["current_task_revision"] == 1 and last[
                    "missing_put_fields"
                ] == ["expected_revision"]
                assert last["over_by"] == 20 and last["executed"] is False
                assert receipts(q)[0]["last_put_this_turn"] == "not_executed"
        assert len(live) < 3
        live.append(q)
        if key:
            return p.forward_to(relay, q)
        if len(live) == 1:
            fixed = dict(
                ATTEMPTS[1],
                expected_revision=1,
                text="The two tenants have distinct invoices. Compare tenant and invoice ID together.",
            )
            return p.simulate(41, ("task_notes", fixed))
        return p.simulate(41 + len(live), answer="Local decision.")

    meter = (
        notes.relay_at(
            folder / "meter",
            key,
            name="no-" + folder.name,
            input_limit=150000,
            decisions=3,
            output_cap=2048,
        )
        if key
        else nullcontext()
    )
    allow = lambda name, args: name in notes.TOOLBOX

    def additional(i, _):
        return (
            [("fs_read", {"path": "audit/example.txt"})]
            if model["mode"] == "cold" and i == 0
            else []
        )

    with (
        meter as relay,
        p.local_model(
            plans,
            inspect_request=capture,
            forward_request=forward,
            additional_calls_for_request=additional,
        ) as (model, url),
    ):
        settings = p.native_profile(
            folder, project, url, notes.MODEL, extra_tools=notes.TOOLBOX
        )
        notes.configure(settings, len(steps) + notes.LIVE_REQUESTS)
        config = p.load_json(settings)
        config["environment"].update(
            FOCUS_AGENT_VERIFIED_FILES="1", FOCUS_AGENT_DECISION_CHECKS="1"
        )
        p.write_json(settings, config)
        model.update(mode="warm", round=0)
        warm = await p.native_turn(
            binary,
            folder / "warm",
            project,
            settings,
            "loopback",
            "review",
            "Capture the decisions and related checks from this investigation.",
            allow,
        )
        assert (
            warm["code"] == 0
            and len(p.tools_done(warm)) == len(steps)
            and all(o["ok"] for o in p.tools_done(warm))
        )
        source.write_bytes(INVOICE.updated_source.encode())
        model.update(mode="cold", round=0)
        run = await p.native_turn(
            binary,
            folder / "cold",
            project,
            settings,
            "loopback",
            "review",
            INVOICE.goal,
            allow,
            expected_task=warm["task_id"],
        )
        assert (
            run["ready"]["resumed_from_checkpoint"]
            and run["task_id"] == warm["task_id"]
        )
    outputs = p.tools_done(run)
    assert [o["tool_name"] for o in outputs[:4]] == [
        "fs.read",
        "fs.read",
        "task.notes",
        "task.notes",
    ]
    assert all(o["ok"] for o in outputs[:2]) and all(
        not o["ok"] and o["metadata"]["executed"] is False for o in outputs[2:4]
    )
    assert source.read_bytes() == INVOICE.updated_source.encode()
    if not key:
        assert outputs[4]["ok"] and outputs[4]["metadata"]["revision"] == 2
        if arm == "after":
            assert receipts(live[1])[0]["current_task_revision"] == 2
    answers = [e["content"] for e in p.events(run) if e["type"] == "assistant_message"]
    assert len(answers) <= 1 and 0 < len(live) <= 3 and wire[3:] == live
    return {
        "start": 3,
        "delivered": bool(answers),
        "failures": [e["message"] for e in p.events(run) if e["type"] == "failure"],
        "asks": len(live),
    }, answers[-1] if answers else None


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    root = args.work.resolve()
    binaries = {
        arm: getattr(args, arm).resolve(strict=True) for arm in ("before", "after")
    }
    root.mkdir()
    identity = pins(binaries)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            not dry["live"]
            and dry["pins"] == identity
            and len(dry["sessions"]) == len(ORDER)
        )
    schedule = []
    manifest = {"pins": identity, "live": bool(args.live), "sessions": schedule}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for case, arm in ORDER:
            tag = secrets.token_hex(5)
            folder = root / tag
            invoice = case in ("changed", "repeat")
            if invoice:
                info, answer = await pending(binaries[arm], folder, case, arm, key)
            else:
                info, answer = await handoff.run(
                    binaries[arm], folder, case, "after", key
                )
                info.update(start=5, asks=1)
            p.write_json(folder / "observations.json", info)
            if key:
                ledger = p.load_json(folder / "meter/wire.json")
                assert ledger["relay_closed"] and not any(
                    ledger[k] for k in ("budget_unknown", "rejections", "active_calls")
                )
                assert len(ledger["attempts"]) == info["asks"] and all(
                    a["state"] == "completed"
                    and a["upstream_status_code"] == 200
                    and a["billing"]["route"] == "go"
                    for a in ledger["attempts"]
                )
            schedule.append({"tag": tag, "arm": arm, "case": case})
            p.write_json(root / "manifest.json", manifest)
            masked.append(
                {
                    "tag": tag,
                    "case": "invoice" if invoice else "handoff",
                    "answer": answer,
                }
            )
            print("settled", len(schedule), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    for option in ("before", "after", "work"):
        a.add_argument("--" + option, type=Path, required=True)
    a.add_argument("--live", choices=["note-outcomes"])
    a.add_argument("--dry", type=Path)
    asyncio.run(main(a.parse_args()))
