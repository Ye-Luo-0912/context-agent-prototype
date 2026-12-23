"""Isolated investigation, optional decision, explicit publication and new-task lookup. Local fixture."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import (
    LIMITS,
    MODEL,
    CredentialRelay,
    audited_usage,
    check,
    configure,
    delivery,
    digest,
    inspect,
    local_model,
    native_profile,
    native_turn,
    write_json,
)
from decision_evidence_loopback import encode, events, read
from subagent_research_trial import project_snapshot

SOURCES = {
    "kiln/entry.py": """from kiln.timebase import seconds
from kiln.tariff import cost
from kiln.allowance import blocks

def charge(milliseconds, waiver):
    if waiver:
        return 0
    return cost(blocks(seconds(milliseconds)))
""",
    "kiln/timebase.py": """def seconds(ms):
    return (ms + 999) // 1000
""",
    "kiln/allowance.py": """def blocks(seconds):
    return (max(0, seconds - 60) + 29) // 30
""",
    "kiln/tariff.py": """def cost(blocks):
    return 11 + blocks * 7
""",
}
CHANGED = "def cost(blocks):\n    return 17 + blocks * 5\n"
PATHS = list(SOURCES)
FINDING = {
    "op": "decision",
    "id": "harbor-kiln",
    "expected_revision": 0,
    "scope": "sources",
    "text": "Harbor kiln billing returns zero immediately on waiver. Otherwise ceil milliseconds to seconds, subtract 60 seconds with a zero floor, ceil remaining seconds to 30-second blocks and charge 11 plus 7 per block.",
    "applies_when": "This kiln entry, timebase, allowance and tariff are all unchanged.",
    "rejected": "Waiver still owes the startup fee, or partial blocks round down.",
    "evidence_paths": PATHS,
}
PUBLISH = {"op": "publish", "id": FINDING["id"], "expected_revision": 1}
TRAIN = (
    "Trace Harbor kiln billing starting at kiln/entry.py. Requests recur across deployments. "
    "For (31000,false) and (90120,false) report the charges as a JSON array in order. "
    "Only inspect files. Do not execute code or change the project."
)
TEST = (
    "Another Harbor kiln billing request, a new batch. What does kiln/entry.py charge for "
    "(90001,true), (60000,false), (60001,false), (120001,false), (90000,false)? "
    "Use evidence that applies to the current implementation. Do not execute code or edit files. "
    "Return only a JSON array of five integer charges in that order."
)
TRAIN_ANSWER = [11, 25]
BEFORE = [0, 11, 18, 32, 18]
AFTER = [0, 17, 22, 32, 22]


def seed(root):
    project = root / "project"
    (project / "kiln").mkdir(parents=True)
    for p, text in SOURCES.items():
        (project / p).write_bytes(text.encode())
    return project


async def run(
    binary,
    folder,
    project,
    *,
    name,
    mode="investigate",
    training=False,
    action="skip",
    changed=False,
    delegate=None,
):
    folder.mkdir(parents=True)
    before = project_snapshot(project)
    question = TRAIN if training else TEST
    expected = TRAIN_ANSWER if training else AFTER if changed else BEFORE
    reads = [("fs_read", {"path": p}) for p in PATHS]
    actions = reads.copy() if training else []
    if training and action in {"save", "publish", "deny"}:
        actions.append(("task_notes", FINDING))
        if action != "save":
            actions.append(("project_memory", PUBLISH))
    observations = []
    plans = {}

    def observe(phase, n, request):
        msgs = request["messages"]
        cards = {
            m.get("name"): json.loads(m["content"])
            for m in msgs
            if m.get("name") in ("project_memory_lead", "investigation_lesson") and m["role"] == "user"
        }
        check(len(cards) <= 1 and all(len(encode(c)) <= 768 for c in cards.values()), "bad lesson surface")
        if not training and n == 0:
            content = encode(msgs).decode()
            check(
                TRAIN not in content
                and FINDING["text"] not in content
                and "31000" not in content
                and "90120" not in content,
                "prior session leaked",
            )
        tools = {t["function"]["name"]: t["function"] for t in request.get("tools", [])}
        if "investigation_lesson" in cards:
            check(
                "decision" in tools["task_notes"]["parameters"]["properties"]["op"]["enum"]
                and set(cards["investigation_lesson"]["whole_files"]) == set(PATHS),
                "unsupported lesson",
            )
        if "project_memory_lead" in cards:
            lead = cards["project_memory_lead"]
            check(
                "project_memory" in tools and len(lead["lookup"]["query"]) == 64 and "claim" not in lead,
                "invalid published lead",
            )
            if not delegate and n == 0:
                actions.append(("project_memory", lead["lookup"]))
                if changed:
                    actions.append(("fs_read", {"path": PATHS[-1]}))
        observations.append(
            {
                "card": next(iter(cards), None),
                "tool_bytes": len(encode(request.get("tools", []))),
                "schema": sorted(tools),
                "bytes": len(encode(request)),
            }
        )
        plans[phase] = (actions, encode(expected).decode())

    def forward(phase, request):
        if delegate and (not training or len(observations) > 4):
            result = delegate(relay, len(observations), encode(request))
            check(result is not None, "missing model decision")
            return result
        return None

    def allow(tool, args):
        if tool == "project.memory":
            return args.get("op") == "search" or (training and action == "publish" and args == PUBLISH)
        return tool in {"fs.read", "fs.list", "search.grep", "task.notes", "task.manage", "capability.manage"}

    with local_model(
        plans,
        inspect_request=observe,
        forward_request=forward,
        usage_for_request=lambda *_: {"prompt_tokens": 1100, "completion_tokens": 100, "total_tokens": 1200},
    ) as (_, url):
        relay = CredentialRelay(
            upstream=url,
            credential="synthetic",
            model=MODEL,
            attempt_ledger_path=folder / "attempts.jsonl",
            ledger_identity=folder.name,
            trace_wire_prefix=True,
            **LIMITS,
        )
        try:
            profile = native_profile(
                folder,
                project,
                relay.base_url,
                MODEL,
                state=project.parent / "state",
                memory=False,
                extra_tools=("fs.read", "task.notes", "project.memory"),
            )
            configure(profile, "solo")
            cfg = read(profile)
            cfg["environment"]["FOCUS_AGENT_DECISION_NOTES"] = mode
            write_json(profile, cfg)
            turn = await native_turn(
                binary, folder, project, profile, relay.token, name, question, allow, timeout=260
            )
            review = await inspect(binary, project, profile, "--session=" + name, "--review", "--jsonl")
            write_json(folder / "review.json", review)
            check(delivery(folder, turn, review, "initial"), "missing committed answer")
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")
    usage = audited_usage(folder, request_budget=24)
    check(
        usage["usage_complete"] and not usage["unresolved_usage"] and before == project_snapshot(project),
        "accounting or edit",
    )
    ev = list(events(folder))
    outs = [e["output"] for e in ev if e["type"] == "tool_finished"]
    hits = []
    writes = []
    shared = []
    for o in outs:
        if not o["ok"]:
            continue
        if o["tool_name"] == "task.notes":
            body = json.loads(o["model_content"])
            if "note" in body:
                check(
                    body["note"]["task_id"] == turn["task_id"]
                    and body["checkpoint_sequence"]
                    and body["storage_scope"] == "task_local",
                    "unbound note",
                )
                writes.append(body["note"]["text"])
        if o["tool_name"] == "project.memory":
            result = json.loads(o["model_content"])
            if "matches" in result:
                check(result["advisory_only"], "lookup changed authority")
                hits.extend(
                    {"status": x["status"], "note": x["note_id"], "changed": x.get("changed_resources", [])}
                    for x in result["matches"]
                )
            else:
                shared.append(o["summary"])
    answer = review["answer"]["text"]
    try:
        values = json.loads(answer)
    except ValueError:
        values = None
    exact = isinstance(values, list) and all(type(v) is int for v in values) and values == expected
    result = {
        "answer": answer,
        "exact": exact,
        "surface": observations,
        "successful_reads": sum(o["ok"] and o["tool_name"] == "fs.read" for o in outs),
        "calls": [[o["tool_name"], o["ok"]] for o in outs],
        "hits": hits,
        "local": writes,
        "shared": shared,
        "approval": [a["allowed"] for a in turn["approvals"] if a["tool"] == "project.memory"],
    }
    write_json(folder / "lesson.json", result)
    return result


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    summary = {"binary": digest(binary), "cases": {}}
    project = seed(root)

    async def sample(name, **options):
        row = await run(binary, root / name, project, name=name, **options)
        summary["cases"][name] = row
        print(
            name,
            [x["card"] for x in row["surface"] if x["card"]],
            len(row["local"]),
            len(row["shared"]),
            row["hits"],
            flush=True,
        )
        return row

    for name in ("skip", "save", "deny", "publish"):
        row = await sample(name, training=True, action=name)
        check(
            [i for i, s in enumerate(row["surface"]) if s["card"] == "investigation_lesson"] == [4],
            "wrong invitation time",
        )
        check(
            len(row["local"]) == int(name != "skip") and len(row["shared"]) == int(name == "publish"),
            "unconfirmed save",
        )
        if name in ("deny", "publish"):
            check(row["approval"] == [name == "publish"], "wrong publication gate")
        if name != "publish":
            clean = await sample("after-" + name)
            check(not clean["surface"][0]["card"] and not clean["hits"], "private note escaped")
    legacy = await sample("ordinary", mode="1")
    check(not legacy["surface"][0]["card"], "default behavior changed")
    hit = await sample("fresh")
    check([h["status"] for h in hit["hits"]] == ["sources_unchanged"], "missing fresh lead")
    (project / PATHS[-1]).write_bytes(CHANGED.encode())
    stale = await sample("replaced", changed=True)
    check(
        [h["status"] for h in stale["hits"]] == ["source_changed"] and stale["successful_reads"] == 1,
        "old tariff trusted",
    )
    write_json(root / "LESSONS.json", summary)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--output"):
        parser.add_argument(flag, required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
