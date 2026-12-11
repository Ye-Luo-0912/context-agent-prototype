"""Replay the recorded failed arm with a fixed action plan. No inference."""

import argparse
import asyncio
import json
import shutil
from pathlib import Path
from types import SimpleNamespace

from study import TARGET, load, original, paired, tasks
from write_replay import recorded


def inspect_wire(wire):
    def describe(req):
        messages = req["messages"]
        text = "\n".join(m.get("content") or "" for m in messages)
        context = "\n".join(
            m["content"]
            for m in messages
            if (m.get("content") or "").startswith("SELECTED WORKING CONTEXT")
        )
        return {
            "old_mentions": text.count("R3"),
            "new_mentions": text.count("R5"),
            "old_in_context": context.count("R3"),
            "context_ref": "Earlier assistant reply | context://run/" in context,
            "fetch": any(
                v["function"]["name"] == "context_manage" for v in req.get("tools", [])
            ),
            "bytes": len(
                json.dumps(req, ensure_ascii=False, separators=(",", ":")).encode()
            ),
        }

    return list(map(describe, wire))


async def replay(args):
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    t, _ = load(args.frozen)
    assert (
        t.digest(args.trace / "evening/native.jsonl")
        == "dae34f6ca2c2f55db35e2c98cfa8644ea24901494c1e8495506265e9003c4bdd"
    )
    original_calls = recorded(args.trace, "evening")
    assert len(original_calls) == 3 and all(
        c["name"] in ("fs.read", "fs.list") for b in original_calls for c in b
    )
    args.router = SimpleNamespace(token="loopback")
    outcome = {
        "model_calls_to_supplier": 0,
        "measured": t.digest(args.previous),
        "final": t.digest(args.final),
        "batches_sha256": t.content_hash(original_calls),
        "arms": {},
    }

    def action(call):
        return call["name"].replace(".", "_"), call["arguments"]

    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, endpoint):
        args.endpoint = endpoint
        seed = await original.seed(t, args)
        outcome["state_sha256"] = seed["state"]
        for slot, policy in [
            ("before", args.previous),
            ("after", args.final),
            ("historical", args.final),
            ("partial", args.final),
        ]:
            root = args.work / slot
            stage = root / "evening"
            stage.mkdir(parents=True)
            project = args.work / "project"
            for path, body in tasks.content(t, "exception").items():
                (project / path).write_bytes(body.encode())
            assert t.digest(project / TARGET) == seed["files"][TARGET]
            shutil.copytree(args.work / "frozen/state", root / "state")
            assert t.content_hash(original.tree(t, root / "state")) == seed["state"]
            directive = t.EVENING
            batches = json.loads(json.dumps(original_calls))
            if slot == "historical":
                directive += " 请同时对比上次交班的具体判断。"
            if slot == "partial":
                batches[0][1]["arguments"].update(start_line=1, end_line=1)
            plans = {"evening": ([action(b[0]) for b in batches], "Reviewed.")}
            wire = []
            with t.local_model(
                plans,
                inspect_request=lambda _p, _i, q, wire=wire: wire.append(q),
                additional_calls_for_request=lambda i, _, batches=batches: [
                    action(c) for c in batches[i][1:]
                ],
                tool_call_id=lambda i, j, batches=batches: batches[i][j]["id"],
            ) as (model, inner):
                model.update(mode="evening", round=0)
                args.router.base_url = inner
                profile, settings = original.profile(t, root, project, endpoint)
                assert settings == seed["settings"]
                cfg = t.load(profile)
                cfg["environment"][paired.FLAG] = "1"
                t.write_json(profile, cfg)
                result = await t.native_turn(
                    policy,
                    stage,
                    project,
                    profile,
                    "loopback",
                    "shift",
                    directive,
                    lambda n, a, project=project: t.allow(project, n, a),
                    expected_task=seed["task"],
                    timeout=95,
                )
                review = await t.inspect(
                    policy, project, profile, "--session=shift", "--review", "--jsonl"
                )
            assert result["ready"]["resumed_from_checkpoint"]
            assert [
                e["call"]
                for e in original.journal(stage)
                if e["type"] == "tool_started"
            ] == [c for batch in batches for c in batch]
            assert len(wire) == 4 and not any(paired.child(q) for q in wire)
            t.write_json(root / "wire.json", wire)
            outcome["arms"][slot] = {
                "wire_sha256": t.digest(root / "wire.json"),
                "requests": inspect_wire(wire),
                "delivery": review["delivery"],
            }
            t.write_json(args.work / "summary.json", outcome)
            print(
                slot,
                review["delivery"],
                [
                    (r["old_mentions"], r["new_mentions"], r["context_ref"])
                    for r in inspect_wire(wire)
                ],
                flush=True,
            )
    before, after, historical, partial = [
        v["requests"] for v in outcome["arms"].values()
    ]
    assert (
        after[2]["context_ref"] and after[2]["fetch"] and after[2]["new_mentions"] > 0
    )
    assert (
        after[2]["bytes"] < before[2]["bytes"]
        and after[2]["old_mentions"] < before[2]["old_mentions"]
    )
    assert all(
        not r["context_ref"]
        for r in before + historical + partial + [after[0], after[1], after[3]]
    )
    assert outcome["arms"]["partial"]["delivery"] == "not_delivered"


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("source", "trace", "frozen", "work", "previous", "final"):
        p.add_argument("--" + k, type=Path, required=True)
    asyncio.run(replay(p.parse_args()))
