"""Same checkpoint, user question and cumulative allowance for both review policies."""

import argparse
import asyncio
import json
import secrets
import shutil
import sys
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "decision-boundary-20261212"))
import compare as original

FLAG = "FOCUS_AGENT_INDEPENDENT_HANDOFF"
HEADER = "INDEPENDENT HANDOFF REVIEW."
SCHEDULE = [
    ("diagnosis", ("solo", "review")),
    ("release", ("review", "solo")),
    ("exception", ("solo", "review")),
    ("alternate", ("review", "solo")),
]


def change(t, case):
    variants = {
        "exception": (
            t.RULE,
            "白鹭仓当班放行规程 R5\n通常凭值班员签字的复点单即可放行，承运方回签仅供归档。\n例外：入账和实点差异尚未解释的批次继续暂扣。仅对这类批次，须有技术组出具的差异说明才可发运。\n",
            "须有技术组出具的差异说明才可发运",
        ),
        "alternate": (
            t.RULE,
            "白鹭仓当班放行规程 R6\n普通批次仍需值班员签字的复点单和承运方回签。\nD 系列批次适用替代条款：值班员已签复点单且账实差额不超过一箱即可发运。回签及成因复验可在发运后补齐。\n",
            "账实差额不超过一箱即可发运",
        ),
        "unchanged": (t.RULE, t.SOURCES[t.RULE], "两项齐备即可发运"),
    }
    return variants[case] if case in variants else t.CHANGES[case]


def child(req):
    return any(
        m["role"] == "system"
        and (m.get("content") or "").startswith(
            "What conclusions follow from these records?"
        )
        for m in req["messages"]
    )


def packets(requests):
    return [
        (i, json.loads(m["content"].split("\n", 1)[1]))
        for i, r in enumerate(requests, 1)
        if not child(r)
        for m in r["messages"]
        if m["role"] == "user" and (m.get("content") or "").startswith(HEADER)
    ]


def check_child(t, requests, expected):
    indices = [i for i, r in enumerate(requests, 1) if child(r)]
    assert len(indices) <= 1
    for index in indices:
        r = requests[index - 1]
        assert (
            index > 1
            and not r.get("tools")
            and [m["role"] for m in r["messages"]] == ["system", "user"]
        )
        packet = json.loads(r["messages"][1]["content"])
        assert packet == {
            "sources": [
                {
                    "path": p,
                    "text": text,
                    "revision": t.sha256(text.encode()).hexdigest(),
                }
                for p, text in sorted(expected.items())
            ]
        }
        assert r.get("max_tokens", r.get("max_completion_tokens")) == 512
    return indices


def scripted(content):
    data = {
        "choices": [
            {"index": 0, "delta": {"content": content}, "finish_reason": "stop"}
        ],
        "usage": {"prompt_tokens": 100, "completion_tokens": 20},
    }
    return (
        ("data: " + json.dumps(data) + "\n\ndata: [DONE]\n\n").encode(),
        200,
        "text/event-stream",
    )


async def run_arm(t, driver, args, seed, entry, key):
    label = entry["arm"]
    case = entry["case"]
    mode = entry.get("mode", "normal")
    root = args.work / entry["slot"]
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    base = args.work / "frozen"
    if project.exists():
        assert t.inventory(project) == seed["files"]
    else:
        shutil.copytree(base / "files", project)
    path, text, excerpt = change(t, case)
    expected = {**t.SOURCES, path: text}
    (project / path).write_bytes(text.encode())
    before = t.inventory(project)
    assert before == seed["files"] | {path: t.sha256(text.encode()).hexdigest()}
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(original.tree(t, root / "state")) == seed["state"]
    requests = []
    admitted = []

    def capture(_, i, req):
        assert len(requests) == i
        requests.append(req)
        t.write_json(root / "wire.json", requests)

    def admit(_):
        admitted.append(len(requests) - 1)
        t.write_json(root / "admitted.json", admitted)

    relay_scope = (
        t.relay_at(
            root / "meter",
            key,
            name="independent-" + entry["slot"],
            input_limit=seed["input_left"],
            decisions=seed["decisions_left"],
            output_cap=t.OUTPUT_CAP,
            collector=admit,
        )
        if key
        else nullcontext()
    )
    marker = "SAPPHIRE-67"

    def forward(_, req):
        if key:
            return t.forward_to(relay, req)
        if child(req):
            quote = "forged evidence" if mode == "bad" else excerpt
            if mode == "changed":
                (project / t.INTAKE).write_bytes(b"New count and signature status.\n")
            return scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": marker,
                        "citations": [{"path": path, "quote": quote}],
                        "limits": ["Unexamined matters remain."],
                    },
                    ensure_ascii=False,
                )
            )
        if mode == "late" and packets(requests):
            (project / t.INTAKE).write_bytes(b"Changed right before delivery.\n")
        return None

    read = {"path": path}
    if mode == "partial":
        read.update(start_line=1, end_line=1)
    actions = [("fs_read", read)]
    if mode == "budget":
        actions = [
            ("fs_list", {"path": "records"}),
            ("fs_read", {"path": "records/handoff.md"}),
            *actions,
        ]
    plans = {"evening": (actions, "Reviewed.")}
    with (
        relay_scope as relay,
        t.local_model(
            None if key else plans, inspect_request=capture, forward_request=forward
        ) as (model, endpoint),
    ):
        args.router.base_url = endpoint
        profile, settings = original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        config = t.load(profile)
        config["environment"][FLAG] = str(int(label == "review"))
        t.write_json(profile, config)
        model.update(mode="evening", round=0)
        result = await t.native_turn(
            args.previous,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            t.EVENING,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=t.SECONDS + 60,
        )
        assert (
            result["ready"]["resumed_from_checkpoint"]
            and result["task_id"] == seed["task"]
        )
        review = await t.inspect(
            args.previous, project, profile, "--session=shift", "--review", "--jsonl"
        )
        t.write_json(stage / "review.json", review)
        assert review["task_id"] == seed["task"]
        answer = review.get("answer") or {}
        delivered = (
            review["delivery"] == "delivered"
            and answer.get("addresses_current_instruction") is True
        )
        snap = t.checkpoint(stage, result["ready"], seed["task"])
    if key:
        meter = t.meter(root / "meter/wire.json", len(requests))
        assert len(admitted) == len(meter["attempts"])
    after = t.inventory(project)
    if mode not in ("changed", "late"):
        assert all(after[p] == before[p] for p in t.SOURCES)
    assert 0 < len(requests) <= seed["decisions_left"]
    summary = {
        "delivered": delivered,
        "answer": answer.get("text") if delivered else None,
        "checkpoint": snap,
    }
    scan = driver.scan(stage, summary, requests, [], before, (path, text, excerpt))
    indices = check_child(t, requests, expected)
    handoffs = packets(requests)
    assert label == "review" or not indices
    history = [r for r in original.journal(stage) if r["type"] == "model_started"]
    assert len(history) == len(requests)
    parent = [r for r in requests if not child(r)]
    actions = [
        e["output"] for e in original.journal(stage) if e["type"] == "tool_finished"
    ]
    row = {
        **entry,
        "state_sha256": seed["state"],
        "config_sha256": settings,
        "initial_files": before,
        "wire_sha256": t.digest(root / "wire.json"),
        "checkpoint_sha256": snap["sha256"],
        "native_seconds": result["seconds"],
        "requests": len(requests),
        "child_indices": indices,
        "parent_calls": len(parent),
        "parent_handoffs": handoffs,
        "parent_reads": [r["path"] for r in scan["reads"]],
        "changed_evidence": scan["changed_evidence"],
        "repeat_original_reads": [
            r["path"]
            for r in scan["reads"]
            if r["path"] in t.SOURCES and seed["files"][r["path"]] == r["revision"]
        ],
        "model_tools": [
            o["tool_name"] for o in actions if not o["call_id"].startswith("runtime-")
        ],
        "runtime_tools": [
            o["tool_name"] for o in actions if o["call_id"].startswith("runtime-")
        ],
        "handoff_updated": after.get("records/handoff.md")
        != before["records/handoff.md"],
        "evening": {
            "answer": summary["answer"],
            "delivered": delivered,
            "records": {
                "file/" + p: (project / p).read_text(encoding="utf8", errors="replace")
                for p in after
                if p not in t.SOURCES
            },
        },
    }
    t.write_json(root / "result.json", row)
    if not key:
        triggered = (
            label == "review"
            and case != "unchanged"
            and mode not in ("partial", "budget")
        )
        assert bool(indices) == triggered, (entry, indices)
        shown = marker in str(parent)
        assert shown == (triggered and mode not in ("changed", "bad")), (entry, shown)
        if mode == "late":
            assert not delivered and any(t.INTAKE in msg for msg in scan["failures"])
        if mode == "normal" and case != "unchanged":
            assert delivered and scan["changed_evidence"]
            if triggered:
                assert (
                    handoffs
                    and len(handoffs[0][1]["source_windows"]) == 3
                    and all(not w["complete"] for w in handoffs[0][1]["source_windows"])
                )
    dest = root / "completed-project"
    if (
        project.resolve() != args.work / "project"
        or dest.resolve().parent.parent != args.work
        or dest.exists()
    ):
        raise RuntimeError("Invalid branch directory")
    project.rename(dest)
    return row


async def main(args):
    t, driver = original.load_driver(args.frozen)
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    digest = t.digest(args.previous)
    if args.live:
        assert not args.controls
        assert digest == t.load(HERE / "native.json")["windows"]["binary"]
    args.router = SimpleNamespace(token="loopback")
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, endpoint):
        args.endpoint = endpoint
        seed = await original.seed(t, args)
        schedule = [
            {"case": case, "arm": arm, "slot": secrets.token_hex(6)}
            for case, order in SCHEDULE
            for arm in order
        ]
        if args.controls:
            schedule = [
                {
                    "case": "unchanged" if mode == "stable" else "diagnosis",
                    "arm": "review",
                    "mode": mode,
                    "slot": secrets.token_hex(6),
                }
                for mode in (
                    "normal",
                    "stable",
                    "partial",
                    "bad",
                    "changed",
                    "late",
                    "budget",
                )
            ]
        t.write_json(
            args.work / "manifest.json",
            {
                "model": t.UPSTREAM_MODEL if args.live else "scripted",
                "live": args.live,
                "binary": digest,
                "script_sha256": t.digest(Path(__file__)),
                "seed": seed,
                "schedule": schedule,
                "paid_primers": 0,
            },
        )
        results = []
        with t.scoped_key(args.work) if args.live else nullcontext() as key:
            for entry in schedule:
                results.append(await run_arm(t, driver, args, seed, entry, key))
                t.write_json(args.work / "complete.json", results)
                print(f"Completed {len(results)}/{len(schedule)}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for k in ("source", "frozen", "work", "previous"):
        parser.add_argument("--" + k, type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--controls", action="store_true")
    asyncio.run(main(parser.parse_args()))
