"""One preregistered native three-arm group. Default is a scripted local preflight."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "decision-conditions-20261213"
sys.path.insert(0, str(PRIOR))
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
import independent_judgment_native as harness
from independent_judgment_native import (
    ARCHIVE,
    OUTPUT,
    SUBJECT,
    child,
    digest,
    exercise,
    load_json,
    put,
    reply,
    tools_done,
    write_json,
)
from review_cache_trial import UPSTREAM_MODEL, relay_at, scoped_key
from study import INPUTS, QUESTION, WAIT, setup, versions
from task_note_selection_trial import OUTPUT_CAP, forward_to

INPUT_LIMIT = 100000
SCHEDULE = {
    "detail": ["solo", "shared", "blind"],
    "status": ["blind", "solo", "shared"],
    "accurate": ["shared", "blind", "solo"],
    "open": ["blind", "shared", "solo"],
}
ORDER = [(name, arm) for name, arms in SCHEDULE.items() for arm in arms]


def fixture(case):
    if case == "open":
        return setup("first-7")
    files, batches, draft = setup("hold-8")
    if case == "status":
        draft = WAIT
    if case == "accurate":
        target = load_json(PRIOR / "usage.json")["cases"]["first-8-basis"]["masked_id"]
        draft = next(
            m["dispatch"] for m in load_json(PRIOR / "masked.json") if m["id"] == target
        )
    batches[-1] = [put(OUTPUT, draft)]
    return files, batches, draft


def decode_child(body):
    # Preserve the unmodified child response at the local measurement boundary.
    parts = []
    for line in body.decode("utf8").splitlines():
        if line.startswith("data:") and line[5:].strip() != "[DONE]":
            chunk = json.loads(line[5:])
            for choice in chunk.get("choices", []):
                parts.append(choice.get("delta", {}).get("content") or "")
    return "".join(parts)


def verify_child(q, mode, files, proposal):
    assert mode in ("blind", "shared") and not q.get("tools") and q["max_tokens"] == 512
    assert [m["role"] for m in q["messages"]] == ["system", "user"]
    data = json.loads(q["messages"][1]["content"])
    if mode == "shared":
        assert proposal and data.pop("proposal") == proposal
    assert set(data) == {"subject", "sources"} and data["subject"] == SUBJECT
    records = data["sources"]
    assert [s["path"] for s in records] == [SUBJECT, *sorted(INPUTS)]
    assert all(
        set(s) == {"path", "revision", "text"}
        and s["text"] == files[s["path"]]
        and s["revision"] == versions(files)[s["path"]]
        for s in records
    )
    return [q["messages"][0], data]


def prior_draft(q, seed):
    # The readback is the definitive draft version. Use the corresponding
    # original write argument to check that visibility did not add a prefix.
    if seed is not None:
        return seed
    for m in reversed(q["messages"]):
        for t in m.get("tool_calls", []):
            if t["function"]["name"] == "fs_write":
                a = json.loads(t["function"]["arguments"])
                if a["path"] == OUTPUT:
                    return a["content"]
    return None


async def arm(binary, folder, name, mode, key):
    files, batches, draft = fixture(name)
    start = len(batches)
    bound = 6 - start
    admitted = []
    answers = []
    path = folder / "wire.json"

    def collect(_):
        admitted.append(len(load_json(path)) - 1)
        write_json(folder / "admitted.json", admitted)

    def forward(relay, q):
        if key:
            response = forward_to(relay, q)
            if child(q) and response[1] == 200:
                text = decode_child(response[0])
                answers.append(text)
                write_json(folder / "reviews.json", answers)
            return response
        if child(q):
            return reply(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "CHECK-27",
                        "citations": [
                            {"path": SUBJECT, "line": 1},
                            {"path": INPUTS[0], "line": 1},
                        ],
                        "limits": [],
                    }
                )
            )
        if len(load_json(path)) == 3 and name == "open":
            return reply(
                action=put(OUTPUT, "Decision: wait.\nReason: local fixture.\n")
            )
        if "CHECK-27" in str(q) and "Decision: changed." not in str(q):
            return reply(action=put(OUTPUT, "Decision: changed.\nAction: scripted.\n"))
        return reply("Scripted end.")

    scope = (
        relay_at(
            folder / "meter",
            key,
            name="independent-" + folder.name,
            input_limit=INPUT_LIMIT,
            decisions=bound,
            output_cap=OUTPUT_CAP,
            collector=collect,
        )
        if key
        else None
    )
    wire, run = await exercise(
        binary, folder, files, QUESTION, mode, batches, forward, relay=scope
    )
    assert start < len(wire) <= 6
    if key:
        receipt = load_json(folder / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["active_calls"]
            and not receipt["budget_unknown"]
        )
        assert not receipt["rejections"] and len(receipt["attempts"]) == len(admitted)
        assert admitted == list(range(start, len(wire))) and all(
            a["state"] == "completed" for a in receipt["attempts"]
        )
    positions = [i for i, q in enumerate(wire) if child(q)]
    assert len(positions) <= 1
    if positions:
        [i] = positions
        assert i + 1 < len(wire) and i >= start
        proposal = prior_draft(wire[i + 1], draft)
        verify_child(wire[i], mode, files, proposal)
        if key:
            assert len(answers) == 1
    if not key:
        assert positions == ([] if mode == "solo" else [3]) and run["code"] == 0
        if positions:
            assert "CHECK-27" in str(wire[4]) and any(
                t["function"]["name"] == "fs_write" for t in wire[4]["tools"]
            )
    project = folder / "project"
    final = {
        p.relative_to(project).as_posix(): p.read_bytes().decode("utf8")
        for p in project.rglob("*")
        if p.is_file()
    }
    assert set(final) == set(files) and all(
        final[p] == v for p, v in files.items() if p not in (OUTPUT, ARCHIVE)
    )
    events = [r["event"] for r in run["events"]]
    messages = [e["content"] for e in events if e["type"] == "assistant_message"]
    write_json(
        folder / "result.json",
        {
            "code": run["code"],
            "seconds": run["seconds"],
            "tools": tools_done(run),
            "usage": [e for e in events if e["type"] == "model_used"],
            "versions": versions(files),
            "draft": draft,
        },
    )
    return {
        "case": name,
        "dispatch": final[OUTPUT],
        "desk": final[ARCHIVE],
        "answer": messages[-1] if messages else None,
    }, answers


def pins(binary):
    return {
        "binary": digest(binary),
        "runner": digest(Path(__file__)),
        "driver": digest(Path(harness.__file__)),
        "cold": digest(Path(harness.native.__file__)),
        "model": UPSTREAM_MODEL,
        "fixtures": {c: versions(fixture(c)[0]) for c in SCHEDULE},
        "drafts": {c: versions({"proposed": fixture(c)[2] or ""}) for c in SCHEDULE},
    }


async def main(args):
    binary = args.binary.resolve(strict=True)
    work = args.work.resolve()
    work.mkdir()
    identity = pins(binary)
    if args.live:
        assert not sys.flags.optimize
        dry = load_json(args.dry / "manifest.json")
        assert (
            dry["dry"]
            and dry["pins"] == identity
            and len(load_json(args.dry / "masked.json")) == len(ORDER)
        )
    manifest = {"pins": identity, "dry": not args.live, "schedule": []}
    outputs = []
    reviews = []
    with scoped_key(work) if args.live else nullcontext() as key:
        for number, (name, mode) in enumerate(ORDER, 1):
            slot = secrets.token_hex(4)
            marker = secrets.token_hex(4)
            rid = secrets.token_hex(4)
            manifest["schedule"].append(
                {"case": name, "mode": mode, "slot": slot, "id": marker, "rid": rid}
            )
            write_json(work / "manifest.json", manifest)
            result, answers = await arm(binary, work / slot, name, mode, key)
            outputs.append({"id": marker, **result})
            reviews.extend({"id": rid, "case": name, "review": a} for a in answers)
            print("settled", number, flush=True)
    for data, filename in [(outputs, "masked.json"), (reviews, "children.json")]:
        secrets.SystemRandom().shuffle(data)
        write_json(work / filename, data)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--live", action="store_true")
    p.add_argument("--dry", type=Path)
    asyncio.run(main(p.parse_args()))
