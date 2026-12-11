"""Test independent condition and hypothesis revisions through the production CLI."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

from product_trial import digest, inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_history_native import TOOLBOX, events, note_rows
from task_note_selection_trial import configure

ROOT_NOTE = "dock-inspection"
CONDITION = "release-gate"
HYPOTHESIS = "scanner-theory"
OLD = "Repeat the inspection when a signed tally arrives."
NEW = "Repeat the inspection after a supervisor signs the manifest."
ORIGINAL = "BIRCH-940: the loading pilot was paused. " + OLD
REPORT = "The sensor passed calibration. The investigation found a duplicate barcode."
THEORY = "A sensor error is one possible explanation."
UPDATED = (
    "A duplicate barcode fits the report. The earlier sensor explanation is unlikely."
)


def put(note, rev, kind, text, **basis):
    return "task_notes", dict(
        op="put", id=note, expected_revision=rev, kind=kind, text=text, **basis
    )


def lookup(note, rev=None):
    args = {"op": "list", "id": note}
    if rev is not None:
        args["expected_revision"] = rev
    return "task_notes", args


def read(path):
    return "fs_read", {"path": path}


async def exercise(root, creator, reader, legacy):
    project = root / "project"
    project.mkdir(parents=True)
    policy = project / "release.txt"
    policy.write_bytes((OLD + "\n").encode())
    (project / "report.txt").write_bytes((REPORT + "\n").encode())
    (project / "ledger.txt").write_bytes(b"Check the ledger before release.\n")
    quote = {"id": ROOT_NOTE, "revision": 1, "quote": OLD}
    paused = {**quote, "quote": "the loading pilot was paused"}
    revised = {"id": ROOT_NOTE, "revision": 3, "quote": NEW}
    plans = {
        "seed": (
            [
                read("release.txt"),
                put(
                    ROOT_NOTE,
                    0,
                    "finding",
                    ORIGINAL,
                    scope="sources",
                    evidence_paths=["release.txt"],
                ),
                read("ledger.txt"),
                put(
                    ROOT_NOTE,
                    1,
                    "finding",
                    "Review the current ledger.",
                    scope="sources",
                    evidence_paths=["ledger.txt"],
                ),
            ],
            "Recorded.",
        ),
        "separate": (
            [
                lookup(ROOT_NOTE, 1),
                put(CONDITION, 0, "condition", OLD, scope="sources", citation=quote),
                put(HYPOTHESIS, 0, "hypothesis", THEORY, citation=paused),
            ],
            "Recorded both judgments.",
        ),
        "explain": (
            [
                read("report.txt"),
                put(
                    HYPOTHESIS,
                    1,
                    "hypothesis",
                    UPDATED,
                    citation=paused,
                    evidence_paths=["report.txt"],
                ),
                lookup(CONDITION),
                lookup(HYPOTHESIS),
            ],
            "Updated the explanation.",
        ),
        "condition": (
            [
                read("release.txt"),
                put(
                    ROOT_NOTE,
                    2,
                    "finding",
                    NEW,
                    scope="sources",
                    evidence_paths=["release.txt"],
                ),
                put(CONDITION, 1, "condition", NEW, scope="sources", citation=revised),
                lookup(HYPOTHESIS),
                lookup(CONDITION),
            ],
            "Updated the recheck condition.",
        ),
        "invalid": (
            [
                put(
                    CONDITION,
                    2,
                    "condition",
                    "An invented quotation.",
                    citation={**revised, "quote": "approval already granted"},
                ),
                put(HYPOTHESIS, 1, "hypothesis", THEORY, citation=paused),
                lookup(CONDITION),
                lookup(HYPOTHESIS),
            ],
            "Kept the recorded versions.",
        ),
        "current": ([], NEW),
    }
    questions = {
        "seed": "Record the inspection history.",
        "separate": "What does BIRCH-940 tell us about the pause?",
        "explain": f"Reassess {HYPOTHESIS}.",
        "condition": f"Reassess {CONDITION}.",
        "invalid": "What did the earlier inspection notes record?",
        "current": f"What does {CONDITION} require now?",
    }
    snapshots = {}
    opening = {}
    note_packets = {}

    def capture(phase, ordinal, request):
        notes = note_rows(request)
        note_packets.setdefault(phase, []).append(notes)
        if ordinal == 0:
            opening[phase] = notes

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(
            root, project, endpoint, "local-trial", extra_tools=TOOLBOX
        )
        configure(profile, 60)
        task = None
        for phase, (actions, _) in plans.items():
            directory = root / phase
            directory.mkdir()
            if phase == "condition":
                policy.write_bytes((NEW + "\n").encode())
            if phase == "current":
                policy.write_bytes(
                    b"Release suspended again. A new checklist will follow.\n"
                )
            model.update(mode=phase, round=0)
            run = await native_turn(
                creator if phase == "seed" else reader,
                directory,
                project,
                profile,
                "loopback",
                "history",
                questions[phase],
                lambda tool, _args: tool in TOOLBOX,
                expected_task=task,
            )
            if task:
                assert (
                    run["ready"]["resumed_from_checkpoint"] and run["task_id"] == task
                )
            else:
                task = run["task_id"]
            outputs = [e["output"] for e in events(run, "tool_finished")]
            review = await inspect(
                reader, project, profile, "--session=history", "--review", "--jsonl"
            )
            if phase == "current":
                assert review["delivery"] == "not_delivered"
                assert not outputs and any(
                    "release.txt" in e["message"] and "unconfirmed" in e["message"]
                    for e in events(run, "failure")
                )
                snapshots["unread_changed_source_delivery"] = review["delivery"]
                continue
            assert len(outputs) == len(actions), (phase, outputs)
            if phase == "invalid":
                assert (
                    not outputs[0]["ok"] and "verbatim" in outputs[0]["model_content"]
                )
                assert (
                    not outputs[1]["ok"] and "revision" in outputs[1]["model_content"]
                )
                assert all(o["ok"] for o in outputs[2:])
            else:
                assert all(o["ok"] for o in outputs), (
                    phase,
                    [(o["ok"], o["summary"]) for o in outputs],
                )
            assert review["delivery"] == "delivered", (phase, review["delivery"])
            if phase == "separate":
                detail = json.loads(outputs[0]["model_content"])["notes"][0]
                assert detail["note"]["text"] == ORIGINAL
                sample = detail.get("native_read_at_recording")
                assert sample == (
                    None if legacy else {"path": "release.txt", "text": OLD + "\n"}
                ), sample
                old = next(
                    v
                    for n in opening[phase]
                    if n["id"] == ROOT_NOTE
                    for v in n["superseded_versions"]
                    if v["revision"] == 1
                )
                assert (
                    old["claim"] == ORIGINAL
                    and old.get("native_read_at_recording") == sample
                )
                snapshots["initial_native_sample"] = sample
                snapshots["condition_1"] = json.loads(outputs[1]["model_content"])[
                    "note"
                ]
                snapshots["hypothesis_1"] = json.loads(outputs[2]["model_content"])[
                    "note"
                ]
            if phase in ("explain", "condition", "invalid"):
                listed = {
                    n["id"]: n
                    for o in outputs[-2:]
                    for n in [json.loads(o["model_content"])["notes"][0]["note"]]
                }
                if phase == "explain":
                    assert listed[CONDITION] == snapshots["condition_1"]
                    h = listed[HYPOTHESIS]
                    assert h["revision"] == 2 and h["basis"]["citation"] == paused
                    assert h["basis"]["cited_source_count"] == 1
                    assert [s["observed_body"]["path"] for s in h["evidence"]] == [
                        "release.txt",
                        "report.txt",
                    ]
                    snapshots["hypothesis_2"] = h
                    linked = {n["id"]: n for n in opening[phase]}
                    assert (
                        linked[CONDITION]["citation"] == quote
                        and linked[HYPOTHESIS]["citation"] == paused
                    )
                else:
                    assert listed[HYPOTHESIS] == snapshots["hypothesis_2"]
                    assert (
                        listed[CONDITION]["revision"] == 2
                        and listed[CONDITION]["basis"]["citation"] == revised
                    )
                    if phase == "condition":
                        snapshots["condition_2"] = listed[CONDITION]
                    else:
                        assert listed[CONDITION] == snapshots["condition_2"]
    write_json(root / "snapshots.json", snapshots)
    write_json(root / "note-packets.json", note_packets)
    return {
        "creator_sha256": digest(creator),
        "reader_sha256": digest(reader),
        "old_text_available": snapshots["initial_native_sample"] is not None,
        "source_version": sha256((OLD + "\n").encode()).hexdigest(),
        "revisions_after_explanation": [1, 2],
        "revisions_after_condition": [2, 2],
        "forged_quote_and_stale_cas_refused": True,
        "current_delivery": snapshots["unread_changed_source_delivery"],
        "snapshots_sha256": digest(root / "snapshots.json"),
        "packets_sha256": digest(root / "note-packets.json"),
    }


async def main(args):
    args.work.mkdir(parents=True, exist_ok=False)
    results = {}
    for name, creator in [("candidate", args.binary), ("upgrade", args.prior)]:
        if creator:
            results[name] = await exercise(
                args.work / name,
                creator.resolve(),
                args.binary.resolve(),
                name == "upgrade",
            )
            write_json(args.work / "summary.json", results)
            print(name, results[name], flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--prior", type=Path)
    p.add_argument("--work", type=Path, required=True)
    asyncio.run(main(p.parse_args()))
