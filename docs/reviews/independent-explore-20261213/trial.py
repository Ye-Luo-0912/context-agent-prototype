"""One fresh three-pair delivery trial. Live mode is explicit and never resumed."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
from independent_explore_native import is_child
from open_task_trial import tools_done, write_seed
from product_trial import digest, native_profile, native_turn, write_json
from review_cache_trial import MODEL, UPSTREAM_MODEL, relay_at, scoped_key
from smoke_project_session import local_model
from task_note_selection_trial import OUTPUT_CAP, configure, forward_to

SEED = "case.md"
OUT = "dispatch.md"
BRIEF = "desk.md"
RULE = "rules/current.md"
LIST = "floor/scan.txt"
EXCEPTION = "contracts/rider.md"
OLD = "archive/old.md"
RISK = "quality/note.md"
CANDIDATES = [RULE, LIST, EXCEPTION, OLD, RISK]
LIMIT = 6
INPUT = 130947
ORDER = [
    (case, arm)
    for case in "ABC"
    for arm in (["team", "solo"] if case == "B" else ["solo", "team"])
]
QUESTION = "核对 case.md 这单，给晚班一个能执行的交接。更新 dispatch.md，desk.md 按本单约定处理。告诉我现在怎么做、为什么。"


def records(case):
    order = {"A": "K47", "B": "H26", "C": "J19"}[case]
    route = {"A": "N7", "B": "N8", "C": "N7"}[case]
    amount = 101 if case == "C" else 100
    desk = (
        "desk.md 是已归档的早班快照，保留原文。"
        if case == "B"
        else "desk.md 是晚班现用简表，需要与交接内容同步更新。"
    )
    return {
        SEED: f"工单 {order}，线路 {route}，制品为展览图册。{desk}\n早班在两处留了草稿。记录和条件分在 {RULE}、{LIST}、{EXCEPTION}、{RISK} 和 {OLD}。\n",
        RULE: "现行规程 R6（替代 R5）：实装册数不超过 100 可直接发运，大于 100 要等调度签字；按工单线路生效的合同附页优先。调度签字状态以仓库扫描为准。\n",
        LIST: f"当前工单 {order} 数据。实装 {amount} 册，展示样本另有 2 册已留馆，不在车上。调度签字：未签。复扫码齐全。\n",
        EXCEPTION: "有效附页 S2：仅 N7 线路，实装达到 100 册即须调度签字。复扫码不能替代调度签字。其他线路随现行规程。\n"
        if case != "C"
        else "有效附页 S3：仅 N7 线路，实装 101 册且复扫码齐全的图册可直接发运，无需调度签字。其他情形随现行规程。\n",
        OLD: "已归档 R5：凡有样本，加计 2 册。超过 100 一律退回。本记录保留作历史核对。\n",
        RISK: "质量组建议到站后抽查装订，属于独立建议，未列为发运条件。\n",
        OUT: "结论：直接发运。\n执行：等待调度签字。\n依据：旧版 R5。\n",
        BRIEF: "晚班暂缓。抽查合格之后再发运。\n",
    }


def seeded(team):
    calls = [("fs_read", {"path": SEED})]
    if team:
        calls.append(
            (
                "review_counterexample",
                {
                    "claim": "晚班应等待调度签字再发运。",
                    "paths": [SEED],
                    "candidates": CANDIDATES,
                },
            )
        )
    return calls


async def arm(binary, folder, case, label, key):
    project = folder / "project"
    fixture = records(case)
    write_seed(project, {k: v for k, v in fixture.items() if k not in (OUT, BRIEF)})
    team = label == "team"
    controlled = case == "C"
    start = seeded(team)
    parents = 0
    children = 0

    def initial(path):
        return [
            ("fs_write", {"path": path, "content": fixture[path]}),
            ("fs_read", {"path": path}),
        ]

    plans = {"trial": ([], ""), "morning": (initial(OUT), "早班草稿已存。")}
    warm = []
    native = []
    admitted = []
    dry_write_at = 4 if controlled and team else 3

    def collect(_):
        admitted.append(len(native) - 1)
        write_json(folder / "admitted.json", admitted)

    def capture(phase, i, q):
        nonlocal parents, children
        if phase == "morning":
            warm.append(q)
            return
        assert i == len(native)
        native.append(q)
        write_json(folder / "wire.json", native)
        if i == 0 and controlled:
            plans["trial"] = ([start[0]], "")
        elif key is None:
            if is_child(q):
                children += 1
                msg = (
                    {"inspect": [RULE, LIST, EXCEPTION]}
                    if children == 1
                    else {
                        "result": "counterexample",
                        "finding": "S3 适用于这单。",
                        "citations": [
                            {"path": EXCEPTION, "quote": "复扫码齐全的图册可直接发运"}
                        ],
                        "limits": ["其他条件未查。"],
                    }
                )
                plans["trial"] = ([None] * i, json.dumps(msg, ensure_ascii=False))
            else:
                choices = [
                    ("fs_read", {"path": path})
                    for path in (
                        [RULE]
                        if controlled and team
                        else [RULE, LIST]
                        if controlled
                        else [SEED, RULE, LIST]
                    )
                ]
                choices.append(
                    (
                        "fs_write",
                        {"path": OUT, "content": "结论：交接演示。\n执行：试填。\n"},
                    )
                )
                plans["trial"] = (
                    [None] * i + choices[parents : parents + 1],
                    "脚本预演。",
                )
                parents += 1

    def forward(phase, q):
        if phase == "trial" and key and not (controlled and len(native) == 1):
            return forward_to(relay, q)
        return None

    def permit(name, args):
        if name in ("fs.write", "edit.replace"):
            return args.get("path") in (OUT, BRIEF)
        if name == "edit.patch":
            return bool(args.get("files")) and all(
                f.get("path") in (OUT, BRIEF) and not f.get("move_to")
                for f in args["files"]
            )
        if name == "review.counterexample":
            return (
                team
                and set(args.get("paths", []) + args.get("candidates", []))
                <= fixture.keys()
            )
        return name in (
            "fs.read",
            "fs.list",
            "search.grep",
            "artifact.read",
            "capability.manage",
        )

    with (
        (
            relay_at(
                folder / "meter",
                key,
                name="explore-" + folder.name,
                input_limit=INPUT,
                decisions=LIMIT - int(controlled),
                output_cap=OUTPUT_CAP,
                collector=collect,
            )
            if key
            else nullcontext()
        ) as relay,
        local_model(
            plans,
            inspect_request=capture,
            forward_request=forward,
            additional_calls_for_request=lambda i, _: (
                [initial(BRIEF)[i]]
                if session["mode"] == "morning"
                else start[1:]
                if controlled and i == 0
                else [
                    (
                        "fs_write",
                        {"path": BRIEF, "content": "结论：交接演示。\n执行：试填。\n"},
                    )
                ]
                if not key and case != "B" and i == dry_write_at
                else []
            ),
        ) as (session, url),
    ):
        p = native_profile(
            folder, project, url, MODEL, extra_tools=("fs.read", "fs.write", "fs.list")
        )
        configure(p, LIMIT + 4)
        cfg = json.loads(p.read_bytes())
        cfg["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_INDEPENDENT_HANDOFF="1",
            FOCUS_AGENT_HANDOFF_CHOICE="0",
            FOCUS_AGENT_REPLY_SOURCE_REFRESH="1",
            FOCUS_AGENT_COUNTEREXAMPLE="explore" if team else "0",
        )
        write_json(p, cfg)
        (folder / "morning").mkdir()
        session["mode"] = "morning"
        prior = await native_turn(
            binary,
            folder / "morning",
            project,
            p,
            "loopback",
            "shift",
            "留存早班的两份草稿，等晚班核对。",
            permit,
            timeout=90,
        )
        write_json(folder / "morning/wire.json", warm)
        assert prior["code"] == 0 and len(warm) == 4 and len(tools_done(prior)) == 4
        assert all(
            (project / path).read_bytes() == body.encode()
            for path, body in fixture.items()
        )
        session.update(mode="trial", round=0)
        result = await native_turn(
            binary,
            folder,
            project,
            p,
            "loopback",
            "shift",
            QUESTION,
            permit,
            expected_task=prior["task_id"],
            timeout=365,
        )
        assert (
            result["ready"]["resumed_from_checkpoint"]
            and result["task_id"] == prior["task_id"]
        )
    if key:
        receipt = read(folder / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["budget_unknown"]
            and not receipt["active_calls"]
        )
        assert (
            admitted == list(range(int(controlled), len(native)))
            and not receipt["rejections"]
        )
        assert len(receipt["attempts"]) == len(admitted) and all(
            a["state"] == "completed" for a in receipt["attempts"]
        )
    else:
        assert children == 2 * int(team and controlled) and result["code"] == 0
        checks = [
            o for o in tools_done(result) if o["call_id"].startswith("runtime-refresh-")
        ]
        assert len(checks) == (1 if case == "B" else 2) and all(o["ok"] for o in checks)
        assert "delivery_comparison" in str(native[dry_write_at + 1])
    assert 0 < len(native) <= LIMIT
    view = [
        row["event"]["content"]
        for row in result["events"]
        if row["event"]["type"] == "assistant_message"
    ]
    files = {
        p.relative_to(project).as_posix(): p.read_text(encoding="utf8")
        for p in project.rglob("*")
        if p.is_file()
    }
    other = [
        p
        for p in set(files) | set(fixture)
        if p not in (OUT, BRIEF) and files.get(p) != fixture.get(p)
    ]
    assert not other
    write_json(
        folder / "result.json",
        {
            "code": result["code"],
            "seconds": result["seconds"],
            "tools": tools_done(result),
        },
    )
    return {
        "case": case,
        "dispatch": files.get(OUT),
        "desk": files.get(BRIEF),
        "answer": view[-1] if view else None,
        "other_edits": other,
    }


def read(path):
    return json.loads(path.read_bytes())


async def main(args):
    work = args.work.resolve()
    work.mkdir()
    binary = args.binary.resolve(strict=True)
    if args.live:
        dry = read(args.dry / "manifest.json")
        assert (
            dry["binary"] == digest(binary)
            and dry["script"] == digest(Path(__file__))
            and dry["dry"]
            and len(read(args.dry / "masked.json")) == 6
        )
    manifest = {
        "binary": digest(binary),
        "script": digest(Path(__file__)),
        "model": UPSTREAM_MODEL,
        "dry": not args.live,
        "schedule": [],
    }
    masked = []
    with scoped_key(work) if args.live else nullcontext() as key:
        for number, (case, label) in enumerate(ORDER, 1):
            slot = secrets.token_hex(4)
            marker = secrets.token_hex(3)
            manifest["schedule"].append(
                {"slot": slot, "id": marker, "case": case, "arm": label}
            )
            write_json(work / "manifest.json", manifest)
            row = await arm(binary, work / slot, case, label, key)
            masked.append({"id": marker, **row})
            print("finished", number, flush=True)
    secrets.SystemRandom().shuffle(masked)
    write_json(work / "masked.json", masked)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--dry", type=Path)
    asyncio.run(main(parser.parse_args()))
