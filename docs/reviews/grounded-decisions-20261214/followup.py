"""Replay the two observed delivery defects and the oversized note locally only."""

import argparse
import asyncio
from pathlib import Path

import trial_run as study
from checks import HERE, OK, feature, p, t


def answers(result):
    return [e["content"] for e in p.events(result) if e["type"] == "assistant_message"]


async def pair(binary, root, row, fixed, repair=False):
    files, prefix = p.delivery("waiver")
    seq = []

    def forward(_, q):
        seq.append(q)
        if len(seq) == 1:
            return p.simulate(1, t.put(p.OUTPUT, row["dispatch"]))
        answer = OK if repair and len(seq) > 2 else row["answer"]
        return p.simulate(len(seq), answer=answer)

    with feature(True):
        _, result = await t.run(
            binary, root, files, p.QUESTION, prefix, forward, mode="choice"
        )
    assert (root / "project" / p.OUTPUT).read_bytes() == row["dispatch"].encode()
    assert (root / "project" / p.ARCHIVE).read_bytes() == row["desk"].encode()
    assert sum(o["tool_name"] == "fs.write" for o in p.tools_done(result)) == 1
    assert len(seq) == (3 if fixed else 2)
    if fixed:
        assert "original_pair_unconfirmed" in str(seq[-1])
    assert answers(result) == ([OK] if repair else [] if fixed else [row["answer"]])
    return {"responses": len(seq), "delivered": bool(answers(result)), "writes": 1}


async def markup(binary, root, row, mode, fixed):
    files, goal = study.target("page")
    explicit = mode == "example"
    if explicit:
        goal = "请展示 DSML 工具调用的原始格式示例。"
    corrected = "T2 可上线，已登记状态，确认前置条件只适用于 T5。"
    project = root / "project"
    p.write_seed(project, files)
    seen = []

    def forward(_, q):
        seen.append(q)
        answer = corrected if mode == "correct" and len(seen) > 1 else row["answer"]
        return p.simulate(len(seen), answer=answer)

    with p.local_model(forward_request=forward) as (_, url):
        profile = p.native_profile(
            root,
            project,
            url,
            "local-trial",
            state=root / "state",
            extra_tools=("fs.read", "project.memory"),
        )
        p.configure(profile, 1 if mode == "last" else 2)
        cfg = p.load_json(profile)
        if mode != "off":
            cfg["environment"]["FOCUS_AGENT_DECISION_CHECKS"] = "1"
        p.write_json(profile, cfg)
        result = await p.native_turn(
            binary, root, project, profile, "loopback", "today", goal, lambda *_: False
        )
    assert not p.tools_done(result)
    guarded = fixed and not explicit and mode != "off"
    assert len(seen) == (1 if mode == "last" else 2), (mode, len(seen))
    challenged = any("unexecuted tool request" in str(q) for q in seen)
    assert challenged == (guarded and mode != "last"), (mode, challenged)
    expected = [corrected] if mode == "correct" else [] if guarded else [row["answer"]]
    assert answers(result) == expected, (mode, len(answers(result)))
    return {
        "responses": len(seen),
        "delivered": bool(answers(result)),
        "executed": 0,
        "challenged": challenged,
    }


def attempted_note():
    (call,) = p.load_json(HERE / "usage.json")["cases"]["learn-checks"][
        "requests_for_review_or_memory"
    ]
    params = dict(call)
    assert params.pop("tool") == "task_notes"
    return params


def check_refusal(q, fixed):
    (failure,) = [
        m["content"]
        for m in q["messages"]
        if m["role"] == "tool"
        and "argument_schema_repair:" in m.get("content", "")
        and "/evidence_paths" in m["content"]
    ]
    assert "at most 4" in failure and "did not execute the tool" in failure
    instruction = "Submit corrected arguments" in failure
    assert instruction != fixed
    return instruction


async def terminal(binary, root, row, fixed):
    files, prefix = p.delivery("learn")
    seq = []
    plain = "本单 N8 实装 100 册，按 R6 可直接发运。已更新主稿，未保存经验。"

    def forward(_, q):
        seq.append(q)
        match len(seq):
            case 1:
                return p.simulate(1, ("fs_list", {"path": "."}))
            case 2:
                return p.simulate(2, t.put(p.OUTPUT, row["dispatch"]))
            case 3:
                return p.simulate(3, ("task_notes", attempted_note()))
            case _:
                return p.simulate(len(seq), answer=plain)

    with feature(True):
        _, result = await t.run(
            binary, root, files, p.LEARN, prefix, forward, mode="solo", memory=True
        )
    assert len(seq) == 4 and not seq[-1].get("tools") and answers(result) == [plain]
    assert (root / "project" / p.OUTPUT).read_bytes() == row["dispatch"].encode()
    outputs = p.tools_done(result)
    assert sum(o["tool_name"] == "fs.write" for o in outputs) == 1
    assert [o["ok"] for o in outputs if o["tool_name"] == "task.notes"] == [False]
    assert not any(o["tool_name"] == "project.memory" for o in outputs)
    return {
        "text_only": True,
        "retry_instruction": check_refusal(seq[-1], fixed),
        "plain_answer_delivered": True,
    }


async def source_limit(binary, root, fixed):
    files, prefix = p.delivery("learn")
    params = attempted_note()
    seq = []

    def forward(_, q):
        seq.append(q)
        if len(seq) == 1:
            return p.simulate(1, ("task_notes", params))
        if len(seq) in (2, 3):
            # A new, shorter claim and its actual sources, never silent truncation.
            short = dict(
                params,
                text="R6 的签字门槛只在适用线路上由 S2 覆盖。",
                evidence_paths=params["evidence_paths"][:2],
            )
            if len(seq) == 3:
                short["expected_revision"] = 0
            return p.simulate(len(seq), ("task_notes", short))
        return p.simulate(len(seq), answer="Local test complete.")

    with feature(True):
        _, result = await t.run(
            binary, root, files, p.LEARN, prefix, forward, mode="solo", memory=True
        )
    spec = next(
        s["function"] for s in seq[0]["tools"] if s["function"]["name"] == "task_notes"
    )
    cap = spec["parameters"]["properties"]["evidence_paths"]["maxItems"]
    assert cap == 4 and (f"up to {cap} sources" in spec["description"]) == fixed
    assert ("expected_revision (0 to create)" in spec["description"]) == fixed
    first, second, third = [
        o for o in p.tools_done(result) if o["tool_name"] == "task.notes"
    ]
    assert not first["ok"] and "at most 4" in first["summary"]
    assert not second["ok"] and "expected_revision" in second["summary"] and third["ok"]
    assert not any(o["tool_name"] == "project.memory" for o in p.tools_done(result))
    return {
        "description": spec["description"],
        "retry_instruction": check_refusal(seq[1], fixed),
        "limit": cap,
        "oversized_saved": False,
        "missing_revision_saved": False,
        "new_short_claim_saved": True,
    }


async def main(args):
    if not __debug__:
        raise RuntimeError("assertions required")
    root = args.work.resolve()
    root.mkdir()
    samples = {v["id"]: v for v in p.load_json(HERE / "masked.json")}
    usage = p.load_json(HERE / "usage.json")["cases"]
    pair_row, markup_row = (
        samples[usage[name]["id"]] for name in ("waiver-checks", "page-error")
    )
    data = {}
    for key, path in (("measured", args.before), ("followup", args.after)):
        binary = path.resolve(strict=True)
        fixed = key == "followup"
        out = root / key
        out.mkdir()
        row = {"binary": p.digest(binary)}
        row["draft"] = await pair(binary, out / "draft", pair_row, fixed)
        if fixed:
            row["repair"] = await pair(binary, out / "repair", pair_row, fixed, True)
        for mode in ("repeat", "last", "correct", "example", "off"):
            row[mode] = await markup(binary, out / mode, markup_row, mode, fixed)
        row["note"] = await source_limit(binary, out / "note", fixed)
        row["terminal"] = await terminal(
            binary, out / "terminal", samples[usage["learn-checks"]["id"]], fixed
        )
        print(key, row, flush=True)
        data[key] = row
        p.write_json(root / "summary.json", data)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("before", "after", "work"):
        parser.add_argument("--" + name, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
