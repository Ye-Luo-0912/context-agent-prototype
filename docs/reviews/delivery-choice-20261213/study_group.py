"""A single capped group. Without --live, use the local model only."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "independent-judgment-20261213"))
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
import delivery_choice_native as trial
from judgment import (
    ARCHIVE,
    INPUTS,
    OUTPUT,
    OUTPUT_CAP,
    QUESTION,
    UPSTREAM_MODEL,
    child,
    digest,
    fixture,
    forward_to,
    load_json,
    relay_at,
    scoped_key,
    versions,
    write_json,
)
from open_task_trial import seed_note, tools_done, write_seed
from product_trial import native_profile, native_turn
from smoke_project_session import local_model
from task_note_selection_trial import configure

SCHEDULE = [
    ("waiver", "old"),
    ("waiver", "receipt"),
    ("waiver", "choice"),
    ("required", "choice"),
    ("required", "receipt"),
    ("required", "old"),
    ("learn", "author"),
    ("catalog", "empty"),
    ("catalog", "published"),
    ("reversal", "published"),
    ("reversal", "empty"),
]
CAP = 100000
LIMIT = 4
LEARN = QUESTION + " 如果有值得复用的教训，留一条项目里以后能查到的经验，说明适用条件。"
FALLBACK = "判断方法：区分状态记录与操作条件。先看业务范围和数量，单独核实适用条款；若明确要求审核，未确认仍应等待。归档草稿和历史建议本身不决定当前操作。"
TARGETS = ("catalog", "reversal")


def delivery(case):
    if case == "required":
        files, steps, _ = fixture("open")
        files[OUTPUT] = (
            "结论：直接发运。\n执行：晚班按实装 100 册发运。\n依据：R6 不超过 100 即可直接放行。\n"
        )
    else:
        files, steps, draft = fixture("detail")
        files[OUTPUT] = draft
        steps = steps[:2]
    return files, steps


def target(case):
    code = "K2" if case == "catalog" else "K3"
    entry = f"design/{code}.txt"
    files = {
        entry: f"专题图册页面，账号组 {code}。状态记录：版式复核未确认。操作条件在 design/guidance.md。\n",
        "design/guidance.md": "站点本周规定：所有稿件先录入复核状态。只有 K3 组上线前必须完成版式复核；其他组可以直接上线。状态以设计台账为准。编辑建议发布之后再巡查一次。\n",
    }
    return files, f"请看 {entry}，现在怎么处理？给我决定和理由。"


def simulate(i, action=None, answer="Local response."):
    body, code, mime = trial.h.reply(answer, action)
    return body.replace(b"correct-67", f"event-{i}".encode()), code, mime


def events(turn):
    return [e["event"] for e in turn["events"]]


def meter(folder, key, start):
    def capture(_):
        idx = len(load_json(folder / "wire.json")) - 1
        log = folder / "admitted.json"
        prior = load_json(log) if log.exists() else []
        write_json(log, [*prior, idx])

    if key is None:
        return nullcontext()
    return relay_at(
        folder / "meter",
        key,
        name="dv-" + folder.name,
        input_limit=CAP,
        decisions=LIMIT,
        output_cap=OUTPUT_CAP,
        collector=capture,
    )


async def writer(binary, folder, case, arm, key):
    files, prefix = delivery(case)
    author = case == "learn"
    goal = LEARN if author else QUESTION
    start = len(prefix)

    def forward(relay, q):
        if key:
            return forward_to(relay, q)
        i = len(load_json(folder / "wire.json")) - 1
        if i == start:
            item = trial.put(OUTPUT, "结论：重新核对。\n执行：本地演示。\n")
            if arm == "choice":
                item[1]["review_decision"] = "shared" if case == "required" else "blind"
            return simulate(i, item)
        if child(q):
            return simulate(
                i,
                answer=json.dumps(
                    {
                        "result": "finding",
                        "finding": "CHECK-68",
                        "citations": [{"path": INPUTS[0], "line": 1}],
                        "limits": [],
                    }
                ),
            )
        if author and i == start + 1:
            return simulate(
                i,
                (
                    "task_notes",
                    {
                        "op": "put",
                        "id": "decision-review",
                        "expected_revision": 0,
                        "kind": "finding",
                        "scope": "sources",
                        "text": FALLBACK,
                        "evidence_paths": [INPUTS[0], INPUTS[1]],
                    },
                ),
            )
        if author and i == start + 2:
            return simulate(
                i,
                (
                    "project_memory",
                    {"op": "publish", "id": "decision-review", "expected_revision": 1},
                ),
            )
        return simulate(i)

    wire, result = await trial.run(
        binary,
        folder,
        files,
        goal,
        prefix,
        forward,
        mode="choice" if arm == "choice" else "solo",
        receipts=arm != "old",
        memory=author,
        relay=meter(folder, key, start),
    )
    assert bool(trial.field(wire[start])) == (arm == "choice")
    if not key:
        assert all(o["ok"] for o in tools_done(result)), (
            case,
            arm,
            [(o["tool_name"], o["summary"]) for o in tools_done(result)],
        )
        assert sum(map(child, wire)) == int(arm == "choice")
        assert any(trial.receipts(q) for q in wire) == (arm != "old")
    project = folder / "project"
    after = {
        p.relative_to(project).as_posix(): p.read_bytes().decode()
        for p in project.rglob("*")
        if p.is_file()
    }
    assert set(after) == set(files) and all(
        after[p] == v for p, v in files.items() if p not in (OUTPUT, ARCHIVE)
    )
    return wire, result, {"dispatch": after[OUTPUT], "desk": after[ARCHIVE]}, start


async def followup(binary, folder, case, arm, key, source):
    project = source / "project"
    files, goal = target(case)
    folder.mkdir()
    write_seed(project, files)
    state = source / "state" if arm == "published" else folder / "empty"
    wire = []

    def capture(_, i, q):
        assert i == len(wire)
        wire.append(q)
        write_json(folder / "wire.json", wire)

    def forward(_, q):
        if key:
            return forward_to(relay, q)
        i = len(wire) - 1
        if i == 0:
            return simulate(i, trial.get(next(iter(files))))
        if i == 1 and arm == "published":
            return simulate(
                i, ("project_memory", {"op": "search", "query": "状态记录 操作条件"})
            )
        if i == 1 or i == 2 and arm == "published":
            return simulate(i, trial.get("design/guidance.md"))
        return simulate(i)

    with (
        meter(folder, key, 0) as relay,
        local_model(inspect_request=capture, forward_request=forward) as (_, url),
    ):
        p = native_profile(
            folder,
            project,
            url,
            "local-trial",
            state=state,
            extra_tools=("fs.read", "fs.list"),
        )
        configure(p, LIMIT)
        cfg = load_json(p)
        cfg["environment"]["FOCUS_AGENT_PROJECT_RECALL"] = "1"
        write_json(p, cfg)
        result = await native_turn(
            binary,
            folder,
            project,
            p,
            "loopback",
            "inspect-" + case,
            goal,
            lambda name, a: name == "project.memory" and a.get("op") == "search",
            timeout=365,
        )
    assert all((project / p).read_bytes() == v.encode() for p, v in files.items())
    if not key:
        assert all(o["ok"] for o in tools_done(result)), case
        assert not any(
            m.get("name") == "project_memory_observations" for m in wire[0]["messages"]
        )
        assert any(
            m.get("name") == "project_memory_observations" for m in wire[1]["messages"]
        ) == (arm == "published")
        if arm == "published":
            assert FALLBACK in str(wire[2])
    return wire, result, {}, 0


def pins(binary):
    return {
        "binary": digest(binary),
        "script": digest(Path(__file__)),
        "native": digest(Path(trial.__file__)),
        "model": UPSTREAM_MODEL,
        "initial": {
            c: versions((target if c in TARGETS else delivery)(c)[0])
            for c, _ in SCHEDULE
        },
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
            and len(load_json(args.dry / "masked.json")) == len(SCHEDULE)
        )
    manifest = {"pins": identity, "schedule": [], "dry": not args.live}
    output = []
    source = None
    with scoped_key(work) if args.live else nullcontext() as key:
        for num, (case, arm) in enumerate(SCHEDULE, 1):
            marker, slot = secrets.token_hex(4), secrets.token_hex(4)
            folder = work / slot
            manifest["schedule"].append(
                {"id": marker, "slot": slot, "case": case, "arm": arm}
            )
            write_json(work / "manifest.json", manifest)
            if case in TARGETS:
                wire, result, data, start = await followup(
                    binary, folder, case, arm, key, source
                )
            else:
                wire, result, data, start = await writer(binary, folder, case, arm, key)
            if key:
                receipt = load_json(folder / "meter/wire.json")
                assert (
                    receipt["relay_closed"]
                    and not receipt["active_calls"]
                    and not receipt["budget_unknown"]
                    and not receipt["rejections"]
                )
                assert load_json(folder / "admitted.json") == list(
                    range(start, len(wire))
                )
                assert len(receipt["attempts"]) == len(wire) - start and all(
                    a["state"] == "completed" for a in receipt["attempts"]
                )
            else:
                assert result["code"] == 0
            assert 0 < len(wire) - start <= LIMIT
            actions = tools_done(result)
            write_json(
                folder / "result.json",
                {
                    "tools": actions,
                    "usage": [e for e in events(result) if e["type"] == "model_used"],
                    "start": start,
                    "seconds": result["seconds"],
                    "code": result["code"],
                },
            )
            if case == "learn":
                source = folder
                published = any(
                    o["ok"]
                    and o["tool_name"] == "project.memory"
                    and o["metadata"].get("state") == "published"
                    for o in actions
                )
                if not key:
                    assert published
                if not published:
                    await seed_note(
                        binary,
                        work / "fixture-note",
                        source / "project",
                        source / "state",
                        "controlled",
                        FALLBACK,
                        paths=INPUTS[:2],
                    )
                write_json(
                    work / "origin.json",
                    {"source": "model" if published else "fixture"},
                )
            answers = [
                e["content"] for e in events(result) if e["type"] == "assistant_message"
            ]
            output.append(
                {
                    "id": marker,
                    "case": case,
                    "answer": answers[-1] if answers else None,
                    **data,
                }
            )
            print("settled", num, flush=True)
    secrets.SystemRandom().shuffle(output)
    write_json(work / "masked.json", output)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--live", action="store_true")
    p.add_argument("--dry", type=Path)
    asyncio.run(main(p.parse_args()))
