"""Native checks for scoped counterexamples and project-memory availability."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path

from open_task_cases import LEDGER
from open_task_trial import seed_memory, tools_done, tool_payload, write_seed
from product_trial import native_profile, native_turn, write_json
from smoke_project_session import local_model


async def delegate(binary, root, mode):
    project = root / "project"
    project.mkdir(parents=True)
    file = project / "incident.txt"
    original = "The cutoff includes exactly 10000 cents.\nExpress delivery never uses this waiver.\n"
    file.write_text(original, encoding="utf8")
    steps = [] if mode == "off" else [
        ("review_counterexample", {"claim": "Express delivery is free at high amounts.",
                                   "paths": ["incident.txt", "unavailable.txt"]})]
    plans = {"task": (steps, "The quoted policy determines whether the claim holds.")}
    wire = []
    altered = False

    def capture(_, ordinal, request):
        nonlocal altered
        messages = request["messages"]
        child = any(m["role"] == "system" and "fresh, read-only counterexample reviewer"
                    in (m.get("content") or "") for m in messages)
        wire.append({"child": child, "request": request})
        if child:
            assert not request.get("tools")
            packet = json.loads(next(m["content"] for m in messages if m["role"] == "user"))
            assert packet["request"]["paths"] == ["incident.txt", "unavailable.txt"]
            assert [r["path"] for r in packet["sources"]] == ["incident.txt"]
            assert "Parent-only ledger label OLIVE-291" not in str(messages)
            quote = ("The source says everything is free." if mode == "bad-quote"
                     else "Express delivery never uses this waiver.")
            report = {"result":"counterexample", "finding":"An express order disconfirms the waiver claim.",
                      "citations":[{"path":"incident.txt","quote":quote}], "limits":["Unseen files were not assessed."]}
            plans["task"] = ([None]*ordinal, json.dumps(report))
            if mode == "changed" and not altered:
                file.write_text("Express delivery has a new pilot waiver.\n", encoding="utf8")
                altered = True
        elif ordinal:
            plans["task"] = ([None]*ordinal, "The case was checked.")

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("fs.read",))
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=2 if mode == "budget" else 12, final_reviews=1)
        config["environment"]["FOCUS_AGENT_COUNTEREXAMPLE"] = str(int(mode != "off"))
        write_json(profile, config)
        model["mode"] = "task"
        result = await native_turn(binary,root,project,profile,"loopback","scope",
                                   "Check the express waiver. Parent-only ledger label OLIVE-291.",
                                   lambda tool,args: tool == "review.counterexample", timeout=90)
    child_count = sum(row["child"] for row in wire)
    assert child_count == int(mode not in {"off","budget"}), (mode,child_count)
    parent = "\n".join(m.get("content") or "" for m in wire[-1]["request"]["messages"])
    assert ("Candidate counterexample:" in parent) == (mode == "good"), mode
    if mode == "good":
        note = next((m.get("content") or "") for m in wire[-1]["request"]["messages"]
                    if (m.get("content") or "").startswith("INDEPENDENT COUNTEREXAMPLE REVIEW"))
        scope = json.loads(note.split("\n", 1)[1])["source_windows"]
        assert len(scope) == 1 and scope[0]["path"] == "incident.txt" and not scope[0]["complete"]
    if mode == "changed":
        assert "Counterexample review withheld" in parent, parent[-1500:]
    if mode == "bad-quote":
        assert "No counterexample with a verified excerpt" in parent
    if mode == "budget":
        assert "parent_decision_reserved" in parent
    emitted = [o for o in tools_done(result) if o["tool_name"] == "fs.read"]
    assert not emitted, mode
    write_json(root / "trace.json", wire)
    return {"child":child_count,"requests":len(wire),"handoff":"Candidate counterexample:" in parent}


async def recall(binary, root, mode):
    project = root / "project"
    project.mkdir(parents=True)
    state = root / "state"
    write_seed(project, LEDGER.files)
    prior = await seed_memory(binary,root,project,state)
    run = root / "current"
    run.mkdir()
    reads = [] if mode != "related" else [
        ("fs_read", {"path":"README.md"}),
        ("project_memory", {"op":"search", "query":"monthly invoice balance reopened"}),
    ]
    plans = {"task": (reads, "The current work is scoped.")}
    frames = []

    def capture(_,__,request):
        frames.append(request)

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(run,project,endpoint,"local",state=state,extra_tools=("fs.read",))
        settings = json.loads(profile.read_bytes())
        settings["environment"]["FOCUS_AGENT_PROJECT_RECALL"] = str(int(mode!="legacy"))
        write_json(profile,settings)
        model["mode"]="task"
        result = await native_turn(binary,run,project,profile,"loopback","consumer",
                                  LEDGER.goal if mode!="unrelated" else "Arrange the sticker colors for the kiosk.",
                                  lambda tool,args: tool == "project.memory" and args.get("op")=="search")
    tools = {t["function"]["name"] for t in frames[0].get("tools", [])}
    assert ("project_memory" in tools) == (mode == "related"), (mode,tools)
    if mode == "related":
        assert any(t["function"]["name"] == "project_memory" for t in frames[1].get("tools", [])), frames[1]["tools"]
        messages = str(frames[0]["messages"])
        assert "Earlier arrival-order" not in messages and prior["usable"]["memory_id"] not in messages
        output = next(o for o in tools_done(result) if o["tool_name"]=="project.memory" and o["ok"])
        statuses = {row["memory_id"]:row["status"] for row in tool_payload(output)["matches"]}
        assert statuses[prior["usable"]["memory_id"]] == "sources_unchanged", statuses
        assert statuses[prior["stale"]["memory_id"]] == "source_changed", statuses
    return {"offered":"project_memory" in tools,"searches":int(mode == "related")}


async def exact_search_recovery(binary, root):
    project = root / "project"
    project.mkdir(parents=True)
    path = project / "shipping.txt"
    path.write_text("Friday export is ready.\n", encoding="utf8")
    search = {"pattern":"Friday", "path":"."}
    plans = {"task": ([("search_grep", search), ("fs_read", {"path":"shipping.txt"})], "The latest file calls for a hold.")}
    wire = []
    hints = []

    def capture(_, ordinal, request):
        wire.append(request)
        text = "\n".join(m.get("content") or "" for m in request["messages"])
        if ordinal == 1:
            assert "Friday export is ready." in text
            path.write_text("Friday export is on hold.\n", encoding="utf8")
        if "Exact earlier search.grep arguments:" in text and not hints:
            assert '"pattern":"Friday"' in text
            hints.append(ordinal)
            plans["task"] = ([None] * ordinal + [("search_grep", search)], "Friday export is on hold.")

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local",
                                 extra_tools=("fs.read", "search.grep"))
        settings = json.loads(profile.read_bytes())
        settings.update(final_reviews=1, max_decisions=9)
        write_json(profile, settings)
        model["mode"] = "task"
        result = await native_turn(binary,root,project,profile,"loopback","release",
                                   "Can we ship the Friday export?", lambda *_: True)
        from product_trial import inspect
        overview = await inspect(binary,project,profile,"--session=release","--review","--jsonl")
    assert hints and overview["delivery"] == "delivered", (hints,overview["delivery"])
    assert sum(o["tool_name"] == "search.grep" and o["ok"] for o in tools_done(result)) == 2
    return {"hint_requests": len(hints), "delivery": overview["delivery"]}


async def main(args):
    binary = args.binary.resolve(strict=True)
    args.work.mkdir()
    summary = {"binary_sha256":sha256(binary.read_bytes()).hexdigest(), "delegation":{}, "recall":{}}
    for mode in ("off","good","bad-quote","changed","budget"):
        summary["delegation"][mode] = await delegate(binary,args.work/("delegate-"+mode),mode)
        write_json(args.work/"summary.json",summary)
        print("delegation",mode,summary["delegation"][mode],flush=True)
    for mode in ("legacy","related","unrelated"):
        root = args.work/("recall-"+mode)
        root.mkdir()
        summary["recall"][mode] = await recall(binary,root,mode)
        write_json(args.work/"summary.json",summary)
        print("recall",mode,summary["recall"][mode],flush=True)
    summary["search_recovery"] = await exact_search_recovery(binary, args.work / "search-recovery")
    write_json(args.work/"summary.json",summary)
    print("search recovery",summary["search_recovery"],flush=True)


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--work",type=Path,required=True)
    asyncio.run(main(parser.parse_args()))
