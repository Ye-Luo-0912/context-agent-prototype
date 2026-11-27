"""Render the same measured source and cases through both ordinary cold-resume arms."""

import re

import product_acceptance as frozen
from product_strategy_trials import read_json, read_phase
from product_trial import (
    native_turn,
    ordinary_project,
    provider_environment,
    write_json,
)
from smoke_project_session import local_model


def normalized(body):
    return re.sub(r"artifact://[^\s]+", "<sealed artifact>", body)


def exposed_batches(path):
    analysis = read_json(path / "attempt-analysis.json")
    if not analysis["complete"]:
        return []
    requests = [a for a in analysis["rows"] if a["phase"] == "resumed"]
    calls = {}
    results = {}
    latest = None
    ordinal = -1
    for row in read_phase(path / "resumed"):
        e = row["event"]
        if e["type"] == "model_started":
            ordinal += 1
            if requests[ordinal]["prefix"]["compact_receipts"] == 1 and latest:
                results.setdefault(
                    latest[0],
                    {
                        "args": latest[1],
                        "source": latest[2],
                        "raw": latest[3],
                        "appearances": 0,
                    },
                )["appearances"] += 1
        elif e["type"] == "tool_started":
            calls[e["call"]["id"]] = e["call"]
        elif e["type"] == "tool_finished":
            o = e["output"]
            facts = (e.get("facts") or {}).get("facts") or {}
            call = calls.get(o["call_id"])
            if (
                call
                and call["name"] == "verify.run"
                and call["arguments"].get("recipe_id") == "node.compare"
                and o["ok"]
                and facts.get("verification_source_digest")
            ):
                latest = (
                    o["call_id"],
                    call["arguments"],
                    facts["verification_source_digest"],
                    o["model_content"],
                )
    return list(results.values())


async def render(binary, directory, archive, batch, on):
    directory.mkdir()
    workspace = directory / "source"
    initial = frozen.seed(workspace, frozen.CASES[1])
    if initial != frozen.source_tree(archive / "before"):
        raise ValueError("source baseline differs")
    final = frozen.source_tree(archive / "source")
    changed = {
        k for k in initial.keys() | final.keys() if initial.get(k) != final.get(k)
    }
    if not changed <= frozen.CASES[1].write_paths or any(
        k not in final for k in changed
    ):
        raise ValueError("unrecognized fixture changes")
    edits = [
        (
            "fs_write",
            {
                "path": k,
                "content": (archive / "source" / k).read_bytes().decode("utf8"),
            },
        )
        for k in sorted(changed)
    ]
    plans = {
        "repair": (edits, "The fixture is ready."),
        "resume": ([("verify_run", batch["args"])], "The comparison ran."),
    }
    seen = []

    def capture(mode, turn, payload):
        if mode == "resume":
            seen.extend(
                m["content"]
                for m in payload.get("messages", [])
                if m.get("role") == "tool"
                and m.get("tool_call_id") == "call-resume-0"
                and isinstance(m.get("content"), str)
            )

    env, _ = await ordinary_project(binary, directory, workspace, compact_restored=on)
    first = directory / "first"
    second = directory / "resumed"
    first.mkdir()
    second.mkdir()
    with local_model(plans, inspect_request=capture) as (model, url):
        settings = {**env, **provider_environment(url, "local")}
        allowed = lambda n, a: (
            (n == "verify.run" and a == batch["args"])
            or (n == "fs.write" and ("fs_write", a) in edits)
        )
        one = await native_turn(
            binary,
            first,
            workspace,
            None,
            "local",
            "task",
            "Reconstruct the selected source and verify its output.",
            allowed,
            process_env=settings,
        )
        model.update(mode="resume", round=0)
        two = await native_turn(
            binary,
            second,
            workspace,
            None,
            "local",
            "task",
            "",
            allowed,
            expected_task=one["task_id"],
            continued=True,
            process_env=settings,
        )
    e = next(
        v["event"]
        for v in two["events"]
        if v["event"]["type"] == "tool_finished"
        and v["event"]["output"]["tool_name"] == "verify.run"
    )
    if not (
        seen
        and e["output"]["ok"]
        and e["facts"]["facts"]["verification_source_digest"] == batch["source"]
    ):
        raise ValueError("current renderer did not reproduce the measured source")
    raw = e["output"]["model_content"]
    if normalized(batch["raw"]) != normalized(raw):
        raise ValueError("complete original receipts differ")
    changes = [
        line.rsplit(" current=", 1)[-1]
        for line in raw.splitlines()
        if line.startswith("PASS change ")
    ]
    return {
        "tool_bytes": len(seen[0].encode()),
        "full_bytes": len(raw.encode()),
        "current_values_visible": all(v in seen[0] for v in changes),
        "source": batch["source"],
        "received": normalized(seen[0]),
        "supplier_calls": 0,
    }


async def replay(binary, archive, root):
    root.mkdir()
    pairs = []
    for row in read_json(archive / "runs.json"):
        if not row.get("compact_receipt_requests"):
            continue
        path = (archive / row["path"]).resolve(strict=True)
        if not path.is_relative_to(archive.resolve()):
            raise ValueError("invalid run path")
        for batch in exposed_batches(path):
            i = len(pairs) + 1
            off = await render(binary, root / f"{i}-off", path, batch, False)
            on = await render(binary, root / f"{i}-on", path, batch, True)
            pairs.append(
                {
                    "archive": row["path"],
                    "appearances": batch["appearances"],
                    "off": off,
                    "on": on,
                }
            )
    report = {
        "pairs": pairs,
        "tool_body_bytes_avoided": sum(
            (r["off"]["tool_bytes"] - r["on"]["tool_bytes"]) * r["appearances"]
            for r in pairs
        ),
        "concrete_values_verified": bool(pairs)
        and all(r["on"]["current_values_visible"] for r in pairs),
        "supplier_calls": 0,
    }
    write_json(root / "summary.json", report)
    if not report["concrete_values_verified"]:
        raise ValueError("no comparable retained concrete change outputs")
    return report
