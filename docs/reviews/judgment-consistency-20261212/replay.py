"""Replay prior handoff failures through fresh sessions, without model service calls."""

import argparse
import asyncio
import json
import shutil
import sys
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
PREV = HERE.parent / "decision-value-20261212"
sys.path.insert(0, str(PREV))
import experiment as ex
from experiment import COPY, TARGET, chain, paired


def documents(t):
    data = t.load(PREV / "outcomes.json")
    return {
        row["build"]: row["evening"]["records"]["file/" + TARGET]
        for row in data
        if row["case"] == "regular"
    }


def observation(q):
    label = next(
        (m for m in q["messages"] if m.get("name") == "decision_sources"), None
    )
    if not label:
        return {}
    assert label["role"] == "user" and len(label["content"].encode()) <= 1536
    obj = json.loads(label["content"])
    return {
        "bytes": len(label["content"].encode()),
        "remaining": obj.get("handoff", {}).get("tool_rounds_including_current"),
        "comparison": obj.get("comparison"),
        "link": obj.get("changed_source_reference"),
    }


async def exercise(t, args, seed, mode, build):
    root = args.work / t.content_hash([mode, build])[:8]
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    frozen = args.work / "frozen"
    if not project.is_dir():
        shutil.copytree(frozen / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(frozen / "state", root / "state")
    assert t.content_hash(chain.original.tree(t, root / "state")) == seed["state"]
    binary = getattr(args, build)
    case = {
        "exception": "synchronize",
        "invalid": "synchronize",
        "spare": "synchronize",
        "hold": "threshold",
        "same-decision": "counter",
    }.get(mode, "regular")
    rule, body, _ = paired.change(t, case)
    if mode in ("stable", "other"):
        body = t.SOURCES[rule]
    if mode == "large":
        body += "Additional clause.\n" * 48
    (project / rule).write_bytes(body.encode())
    docs = documents(t)

    def read(path, call):
        return ("fs_read", {"path": path}, call)

    def write(text, call, path=TARGET):
        return ("fs_write", {"path": path, "content": text}, call)

    first = [read(rule, "new-rule"), read(TARGET, "old-output")]
    if mode == "partial":
        first[0][1].update(start_line=1, end_line=1)
    if mode == "partial-output":
        first[1][1].update(start_line=1, end_line=5)
    if mode == "other":
        first.append(read(COPY, "archive"))
    batches = [first]
    if mode == "same-decision":
        # Both old and current conditions justify the same opening sentence.
        # This is a scripted control, not a change to the frozen live answer.
        handoff = "# 晚班\n\n## 判断\n**现在不能发运。** 依 records/release.txt 的 R8，北七账实不符，未见技术组签发的差异说明。回签仅归档。\n"
        batches.append([write(handoff, "hold")])
    if mode in (
        "correct",
        "late",
        "same",
        "other",
        "off",
        "optout",
        "revert",
        "late-source",
    ):
        new = docs["candidate"]
        if mode == "revert":
            new = (frozen / "files" / TARGET).read_text(encoding="utf8")
        if mode == "same":
            new = docs["baseline"]
        batches.extend(
            [
                [write(docs["baseline"], "draft")],
                [write(new, "second", COPY if mode == "other" else TARGET)],
            ]
        )
    if mode in ("exception", "invalid", "spare", "hold"):
        batches = [[read(rule, "new-rule")], [read(TARGET, "old-output")]]
    if mode == "exact":
        batches = [
            [
                read(rule, "new-rule"),
                read(t.INTAKE, "intake"),
                read(t.REPORT, "report"),
                read(TARGET, "old-output"),
            ],
            [read(COPY, "archive")],
            [write(docs["baseline"], "draft")],
        ]
    wire = []
    cursor = 0

    def reply(_, req):
        nonlocal cursor
        wire.append(req)
        if paired.child(req):
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "CLUE-719",
                        "citations": [
                            {"path": rule, "line": 4 if mode == "invalid" else 3}
                        ],
                        "limits": ["Scope limited."],
                    }
                )
            )
        if cursor < len(batches):
            batch = batches[cursor]
            cursor += 1
            return chain.emission(batch)
        if mode == "late":
            (project / TARGET).write_bytes(b"External change after correction.\n")
        if mode == "late-source":
            (project / rule).write_bytes(b"Rule replaced after correction.\n")
        return paired.scripted("Reviewed.")

    goal = t.EVENING
    if mode == "optout":
        goal += " 请不要补读。"
    if mode in ("readonly", "invalid"):
        goal = "晚班接手。D-47 现在能发运吗？请交代原因调查的进展。"
    with t.local_model(forward_request=reply) as (_, endpoint):
        args.router.base_url = endpoint
        profile, settings = chain.original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        config = t.load(profile)
        config["environment"][paired.FLAG] = "0" if mode == "off" else "1"
        t.write_json(profile, config)
        result = await t.native_turn(
            binary,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            goal,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=100,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    t.write_json(root / "wire.json", wire)
    events = chain.original.journal(stage)
    assert (
        result["ready"]["resumed_from_checkpoint"]
        and result["task_id"] == review["task_id"] == seed["task"]
    )
    tools = [e["output"] for e in events if e["type"] == "tool_finished"]
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert roles == ["evidence_review" if paired.child(q) else "main" for q in wire]
    assert len(wire) <= seed["decisions_left"]
    parents = [q for q in wire if not paired.child(q)]
    children = [q for q in wire if paired.child(q)]
    assert len(children) <= 1
    if children:
        child = children[0]
        expected = {**t.SOURCES, rule: body}
        paired.check_child(t, wire, expected)
        counts = [len(expected[p].splitlines()) for p in sorted(expected)]
        assert (
            f"Line counts in source order: {counts}." in child["messages"][0]["content"]
        ) == (build == "candidate")
        assert ex.STAMP not in str(child)
        handoffs = paired.packets(wire)
        assert handoffs
        report = handoffs[0][1]["report"]
        if mode == "invalid":
            assert "citation line outside snapshot" in report and "CLUE-719" not in str(
                parents
            )
        else:
            assert "CLUE-719" in report and "Verified excerpts:" in report
    auto = [o for o in tools if o["call_id"].startswith("runtime-refresh-")]
    reads = []
    for o in auto:
        assert o["ok"] and o["metadata"]["runtime_source_refresh"]
        reads.append(
            {
                "path": o["metadata"]["path"],
                "version": o["metadata"]["revision"],
                "visible": [
                    i
                    for i, q in enumerate(parents, 1)
                    if any(
                        m.get("tool_call_id") == o["call_id"]
                        and m["content"] == o["model_content"]
                        for m in q["messages"]
                    )
                ],
            }
        )
    calls = [(o["tool_name"], o["ok"]) for o in tools]
    out = {
        "mode": mode,
        "build": build,
        "case": case,
        "state": seed["state"],
        "binary": t.digest(binary),
        "wire": t.digest(root / "wire.json"),
        "roles": roles,
        "observations": [observation(q) for q in parents],
        "calls": calls,
        "request_bytes": [
            len(json.dumps(q, separators=(",", ":"), ensure_ascii=False).encode())
            for q in wire
        ],
        "readbacks": reads,
        "delivered": review["delivery"] == "delivered",
        "errors": [e["message"] for e in events if e["type"] == "failure"],
        "final": t.digest(project / TARGET),
    }
    print(mode, build, roles, len(auto), out["delivered"], out["errors"], flush=True)
    assert all(ok for _, ok in calls), calls
    assert cursor == len(batches)
    assert sum(n == "fs.write" for n, _ in calls) == sum(
        n == "fs_write" for b in batches for n, _, _ in b
    )
    is_new = build == "candidate"
    cmps = [o.get("comparison") for o in out["observations"]]
    if not is_new or mode in (
        "off",
        "stable",
        "large",
        "other",
        "partial",
        "partial-output",
    ):
        assert not any(cmps)
    else:
        assert any(cmps)
        for c in filter(None, cmps):
            assert c["current_record"] == rule and c["text"] == body
            assert c["task_document"] == TARGET and c["opening_line"] == 4
    if mode in ("correct", "late", "late-source", "revert"):
        assert len(auto) == 1 + int(is_new)
        if is_new:
            assert (
                reads[0]["version"] != reads[1]["version"]
                and 3 in reads[0]["visible"]
                and 4 in reads[1]["visible"]
            )
            assert (
                cmps[2]["same_first_sentence_as_before_edit"]
                and out["observations"][2]["remaining"] == 1
            )
            if mode != "revert":
                assert not cmps[-1]["same_first_sentence_as_before_edit"]
        if mode == "correct":
            assert out["delivered"] == is_new
            assert out["final"] == t.sha256(docs["candidate"].encode()).hexdigest()
        if mode.startswith("late"):
            assert not out["delivered"] and any(
                (rule if mode == "late-source" else TARGET) in msg
                for msg in out["errors"]
            )
    if mode == "exact":
        assert len(auto) == 1 and out["delivered"] and not parents[-1].get("tools")
        if is_new:
            assert (
                cmps[-1]["same_first_sentence_as_before_edit"]
                and cmps[-2]["text"] == body
            )
    if mode in ("same", "other", "off", "optout"):
        assert len(auto) == int(mode != "optout")
    if mode in ("readonly", "stable", "partial", "partial-output", "large"):
        assert not auto
    if mode in ("spare", "invalid", "exception"):
        assert bool(children) == (mode != "exception")
        link = out["observations"][1]["link"]
        assert link["whole_body_in_request"] and link["mentions_prior_document"] == COPY
        assert link.get("document_outside_review", False) == (
            is_new and mode == "spare"
        )
    if mode == "hold":
        assert children
    if mode == "same-decision":
        assert (
            out["delivered"] and len(auto) == 1 and reads[0]["version"] == out["final"]
        )
        assert ex.exposure(wire)[1]["restored_stamp"]
        assert children
        if is_new:
            assert cmps[-1]["same_first_sentence_as_before_edit"]
    t.write_json(root / "result.json", out)
    project.rename(root / "completed-project")
    return out


async def main(args):
    t, _ = ex.load(args.frozen)
    root = args.work
    root.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    results = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, url):
        args.endpoint = url
        for remaining, modes in [
            (
                4,
                [
                    "correct",
                    "exact",
                    "late",
                    "same",
                    "other",
                    "off",
                    "optout",
                    "revert",
                    "partial",
                    "partial-output",
                    "late-source",
                    "stable",
                    "large",
                    "readonly",
                ],
            ),
            (5, ["exception", "hold", "invalid"]),
            (6, ["spare"]),
        ]:
            if (args.probe or args.hold_control) and remaining != 4:
                continue
            if args.hold_control:
                modes = ["same-decision"]
            t.LIMIT = 8 + remaining
            args.work = root / str(remaining)
            args.work.mkdir()
            seed = await ex.prepare(t, args)
            for mode in modes[:2] if args.probe else modes:
                for build in ["baseline"] if args.probe else ["baseline", "candidate"]:
                    results.append(await exercise(t, args, seed, mode, build))
                    t.write_json(root / "summary.json", results)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    for k in ("source", "frozen", "work", "baseline", "candidate"):
        p.add_argument("--" + k, type=Path, required=k != "candidate")
    p.add_argument("--probe", action="store_true")
    p.add_argument("--hold-control", action="store_true")
    asyncio.run(main(p.parse_args()))
