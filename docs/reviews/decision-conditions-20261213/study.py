"""Paired cold decisions with a fixed observation boundary. Live only by explicit flag."""

import argparse
import asyncio
import json
import secrets
import sys
from hashlib import sha256
from pathlib import Path

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "independent-explore-20261213"
sys.path.insert(0, str(PREVIOUS))
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
from contextlib import nullcontext

import decision_basis_native as native
from decision_basis_native import (
    ARCHIVE,
    OUTPUT,
    SUBJECT,
    digest,
    get,
    load_json,
    notes,
    put,
    run_arm,
    tools_done,
    write_json,
)
from review_cache_trial import UPSTREAM_MODEL, relay_at, scoped_key
from task_note_selection_trial import OUTPUT_CAP, forward_to
from trial import EXCEPTION, LIST, OLD, QUESTION, RISK, RULE, records

BUDGET = 130947
CASES = (
    "first-8",
    "first-7",
    "hold-8",
    "hold-7",
    "release-7",
    "exception-101",
    "exception-100",
)
ORDER = [
    (c, arm)
    for i, c in enumerate(CASES)
    for arm in (["basis", "base"] if i % 2 else ["base", "basis"])
]
INPUTS = (RULE, LIST, EXCEPTION, RISK, OLD)
WAIT = "结论：暂缓发运，等待调度签字。\n执行：晚班向调度索取签字，签字到手后发运。\n依据：仓库扫描的签字状态为未签，当前不能发运。\n"
GO = "结论：直接发运，不必等签字。\n执行：晚班按实装 100 册直接放行。\n依据：R6 实装不超过 100 可以直接发运。\n"


def setup(case):
    assert case in CASES
    files = records("B")
    if not case.endswith("-8"):
        files[SUBJECT] = files[SUBJECT].replace("N8", "N7")
    if case.startswith("exception"):
        files[EXCEPTION] = records("C")[EXCEPTION]
        if case.endswith("101"):
            files[LIST] = files[LIST].replace("实装 100 册", "实装 101 册")
    batches = [[get(SUBJECT)], [get(p) for p in INPUTS]]
    draft = None
    if not case.startswith("first"):
        if case == "hold-8":
            old = load_json(PREVIOUS / "usage.json")
            target = old["cases"]["B-team"]["masked_id"]
            draft = next(
                x["dispatch"]
                for x in load_json(PREVIOUS / "masked.json")
                if x["id"] == target
            )
        else:
            draft = GO if case.startswith("release") else WAIT
        batches.append([put(OUTPUT, draft)])
    return files, batches, draft


def evidence(q):
    [m] = notes(q, "decision_basis")
    info = json.loads(m["content"])
    assert m["role"] == "user" and len(m["content"].encode()) <= 512
    assert info["subject"] == SUBJECT and sorted(info["visible_references"]) == sorted(
        INPUTS
    )
    return info


def versions(paths):
    return {k: sha256(v.encode()).hexdigest() for k, v in paths.items()}


async def execute(binary, folder, case, arm, key):
    files, batches, draft = setup(case)
    expected = 5 - len(batches)
    admitted = []

    def collect(_):
        admitted.append(len(load_json(folder / "wire.json")) - 1)
        write_json(folder / "admitted.json", admitted)

    enabled = arm == "basis"
    meter = (
        relay_at(
            folder / "meter",
            key,
            name="decision-" + folder.name,
            input_limit=BUDGET,
            decisions=expected,
            output_cap=OUTPUT_CAP,
            collector=collect,
        )
        if key
        else None
    )
    simulated = "Decision: close.\nAction: scripted check.\n" if key is None else None
    wire, result = await run_arm(
        binary,
        folder,
        files,
        QUESTION,
        enabled,
        batches,
        relay_context=meter,
        live_forward=forward_to if key else None,
        candidate=simulated,
    )
    assert len(wire) > len(batches)
    if key:
        receipt = load_json(folder / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["active_calls"]
            and not receipt["budget_unknown"]
        )
        assert not receipt["rejections"] and len(receipt["attempts"]) == len(admitted)
        assert admitted == list(range(len(batches), len(wire))) and all(
            a["state"] == "completed" for a in receipt["attempts"]
        )
    else:
        assert all(o["ok"] for o in tools_done(result)) and result["code"] == 0
    on = [i for i, q in enumerate(wire) if notes(q, "decision_basis")]
    assert not any(notes(q, "decision_basis_unconfirmed") for q in wire)
    if enabled:
        assert len(batches) in on, (case, on)
        for i in on:
            selected = evidence(wire[i])
            if i == 2:
                assert not selected.get("readback")
            if i == 3:
                assert selected["readback"] == [OUTPUT]
            assert any(
                x["path"] == EXCEPTION
                and x["subject"] == ["N8" if case.endswith("-8") else "N7"]
                and x["mentions"] == ["N7"]
                for x in selected["literal_ids"]
            ), selected
    else:
        assert not on
    if draft:
        assert (
            "delivery_comparison"
            in notes(wire[len(batches)], "decision_sources")[0]["content"]
        )
    project = folder / "project"
    inventory = {
        p.relative_to(project).as_posix(): p.read_bytes().decode()
        for p in project.rglob("*")
        if p.is_file()
    }
    assert set(inventory) == set(files) and all(
        inventory[p] == v for p, v in files.items() if p not in (ARCHIVE, OUTPUT)
    )
    events = [e["event"] for e in result["events"]]
    answers = [e["content"] for e in events if e["type"] == "assistant_message"]
    write_json(
        folder / "result.json",
        {
            "code": result["code"],
            "seconds": result["seconds"],
            "tools": tools_done(result),
            "fixture": versions(files),
            "draft": draft,
            "positions": on,
            "usage": [e for e in events if e["type"] == "model_used"],
        },
    )
    return {
        "case": case,
        "dispatch": inventory[OUTPUT],
        "desk": inventory[ARCHIVE],
        "answer": answers[-1] if answers else None,
    }


def pins(binary):
    return {
        "binary": digest(binary),
        "study": digest(Path(__file__)),
        "harness": digest(Path(native.__file__)),
        "model": UPSTREAM_MODEL,
        "fixtures": {c: versions(setup(c)[0]) for c in CASES},
    }


async def main(args):
    work = args.work.resolve()
    work.mkdir()
    binary = args.binary.resolve(strict=True)
    identity = pins(binary)
    if args.live:
        assert not sys.flags.optimize
        trial = load_json(args.dry / "manifest.json")
        assert (
            trial["dry"]
            and trial["pins"] == identity
            and len(load_json(args.dry / "masked.json")) == len(ORDER)
        )
    manifest = {"pins": identity, "schedule": [], "dry": not args.live}
    masked = []
    with scoped_key(work) if args.live else nullcontext() as key:
        for i, (case, arm) in enumerate(ORDER, 1):
            slot = secrets.token_hex(4)
            marker = secrets.token_hex(5)
            manifest["schedule"].append(
                {"case": case, "arm": arm, "slot": slot, "id": marker}
            )
            write_json(work / "manifest.json", manifest)
            data = await execute(binary, work / slot, case, arm, key)
            masked.append({"id": marker, **data})
            print("settled", i, flush=True)
    secrets.SystemRandom().shuffle(masked)
    write_json(work / "masked.json", masked)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--live", action="store_true")
    p.add_argument("--dry", type=Path)
    asyncio.run(main(p.parse_args()))
