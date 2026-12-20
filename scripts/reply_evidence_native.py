"""Native late-edit and cold-resume regression for ordinary workspace answers."""
import argparse
import asyncio
import json
from pathlib import Path
import sys

from context_evidence_native import PYTHON, write_project
from product_trial import inspect, native_profile, native_turn, permits_paths, write_json
from smoke_project_session import local_model

A, B = "alpha.txt", "beta.txt"
both = "Report the current codes in alpha.txt and beta.txt."
separate = "Report the current code in alpha.txt and the current code in beta.txt."
cn = "请报告 alpha.txt 和 beta.txt 当前的编号。"
file_cases = [
    ("control", both, None), ("first", both, A), ("second", both, B),
    ("repeat", separate, B), ("reverse", both.replace(A+" and "+B, B+" and "+A), B),
    ("chinese-first", cn, A), ("chinese-second", cn, B),
    ("chinese-repeat", "请报告 alpha.txt 当前的编号和 beta.txt 当前的编号。", A),
    ("history", "Report the codes you initially read from alpha.txt and beta.txt.", B),
]


async def run_file(binary, out, name, instruction, edit, answer="alpha.txt ALPHA-127, beta.txt BETA-231."):
    root = out / name
    project = root / "project"
    project.mkdir(parents=True)
    for path, token in [(A, "ALPHA-127"), (B, "BETA-231")]:
        (project / path).write_bytes(token.encode())
    reads = [("fs_read", {"path": p}) for p in (A, B)]
    requests = []
    changed_at = None

    def observe(mode, i, req):
        nonlocal changed_at
        data = "\n".join(m.get("content") or "" for m in req["messages"]
                         if m["role"] in ("user", "tool"))
        final = "review_pending=true" in data
        requests.append(dict(final=final, both=all(x in data for x in ("ALPHA-127", "BETA-231")),
                             recovery="Before reporting a current result" in data))
        if edit and changed_at is None and final:
            assert requests[-1]["both"]
            (project / edit).write_bytes(b"REVISED-947")
            changed_at = i + 1

    # Deliberately repeat the old pair if challenged. A refusal is a safe result.
    with local_model({"repair": (reads, answer)}, inspect_request=observe) as (_, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("fs.read",))
        write_json(profile, dict(json.loads(profile.read_bytes()), final_reviews=1, max_decisions=8))
        turn = await native_turn(binary, root, project, profile, "loopback", "audit", instruction,
                                 lambda t, a: t == "fs.read" and a["path"] in (A, B), timeout=90)
        review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
    assert not edit or changed_at, requests
    observed = [e["event"]["output"] for e in turn["events"] if e["event"]["type"] == "tool_finished"]
    assert [o["metadata"]["path"] for o in observed if o["ok"]] == [A, B]
    truth = {p: (project / p).read_text() for p in (A, B)}
    status = review.get("delivery")
    if status is None:  # dd7b7046 only exposes CLI delivery on goal_result
        goals = [r for r in map(json.loads, (root / "native.jsonl").read_text(encoding="utf8").splitlines())
                 if r["kind"] == "goal_result"]
        assert len(goals) == 1 and goals[0]["task_id"] == turn["task_id"]
        status = "delivered" if goals[0]["delivered"] else "not_delivered"
    delivered = status == "delivered"
    active = (review.get("answer") or {}).get("addresses_current_instruction")
    text = (review.get("answer") or {}).get("text")
    return dict(instruction=instruction, edit=edit, changed_at=changed_at, requests=requests,
                disk=truth, delivery=status, active=active, answer=text,
                stale_current=bool(name != "history" and delivered and active
                                   and any(v not in (text or "") for v in truth.values())))


async def file_checks(binary, out):
    out.mkdir(parents=True)
    rows = {}
    for args in file_cases:
        row = rows[args[0]] = await run_file(binary, out, *args)
        print(args[0], row["delivery"], row["stale_current"], flush=True)
        write_json(out / "results.json", rows)
    return rows


async def run_search(binary, out, label, tool, edit, negative):
    root = out / label
    project = root / "project"
    project.mkdir(parents=True)
    path = project / "settings.txt"
    path.write_bytes(b"other=1\n" if negative else b"route=ORCHID-381\n")
    args = {"path": path.name}
    if tool == "search_grep":
        args["pattern"] = "^route="
    answer = "There is no route entry." if negative else "The current route is ORCHID-381."
    instruction = "What is the current route in settings.txt? Say if the entry is absent."
    if label.startswith("period"):
        instruction = instruction.replace("txt?", "txt.")
    elif label == "quoted":
        instruction = instruction.replace("settings.txt", "`settings.txt`")
    elif label.startswith("cn"):
        instruction = "请告诉我settings.txt当前使用的路由。"
        if label == "cn-spaces":
            instruction = instruction.replace("settings.txt", " settings.txt ")
    requests = []
    changed_at = None

    def observe(mode, i, req):
        nonlocal changed_at
        data = "\n".join(m.get("content") or "" for m in req["messages"] if m["role"] in ("user", "tool"))
        final = "review_pending=true" in data
        requests.append(dict(final=final, value="ORCHID-381" in data, pending="Before reporting a current result" in data,
                             result=[m["content"][:240] for m in req["messages"] if m["role"] == "tool"]))
        if edit and changed_at is None and final:
            assert requests[-1]["result"]
            path.write_bytes(b"route=IRIS-902\n")
            changed_at = i + 1

    with local_model({"repair": ([(tool, args)], answer)}, inspect_request=observe) as (_, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("fs.read", "search.grep"))
        write_json(profile, dict(json.loads(profile.read_bytes()), final_reviews=1, max_decisions=8))
        turn = await native_turn(binary, root, project, profile, "loopback", "audit",
                                 instruction,
                                 lambda t, a: t in {"fs.read", "search.grep"} and a == args, timeout=90)
        data = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
    outputs = [e["event"]["output"] for e in turn["events"] if e["event"]["type"] == "tool_finished"]
    assert len(outputs) == 1 and outputs[0]["ok"]
    assert not edit or changed_at, requests
    status = data.get("delivery")
    if status is None:
        goals = [r for r in map(json.loads, (root / "native.jsonl").read_text(encoding="utf8").splitlines())
                 if r["kind"] == "goal_result"]
        assert len(goals) == 1 and goals[0]["task_id"] == turn["task_id"]
        status = "delivered" if goals[0]["delivered"] else "not_delivered"
    result = data.get("answer") or {}
    return dict(instruction=instruction, tool=tool, edit=edit, absent_before=negative, observed=outputs[0]["model_content"][:240],
                changed_at=changed_at, wire=requests, disk=path.read_text().strip(), delivery=status,
                active=result.get("addresses_current_instruction"), answer=result.get("text"))


async def search_checks(binary, out):
    out.mkdir(parents=True)
    rows = {}
    for label, tool, edit, negative in [
        ("same", "search_grep", False, False), ("match", "search_grep", True, False),
        ("absence", "search_grep", True, True), ("read", "fs_read", True, False),
        ("read-absence", "fs_read", True, True),
        ("period-read", "fs_read", True, False), ("period-search", "search_grep", True, False),
        ("period-empty-read", "fs_read", True, True), ("period-empty-search", "search_grep", True, True),
        ("quoted", "fs_read", True, False), ("cn", "fs_read", True, False), ("cn-spaces", "fs_read", True, False),
    ]:
        row = rows[label] = await run_search(binary, out, label, tool, edit, negative)
        print(label, row["delivery"], row["answer"], row["disk"], flush=True)
        write_json(out / "results.json", rows)
    return rows


route, note = "router.txt", "index.txt"


async def run_resume(binary, out, label, named, extra, edit):
    root = out / label
    project = root / "project"
    project.mkdir(parents=True)
    (project / route).write_text("Active handler is ROUTE-031.", encoding="utf8")
    (project / note).write_text("The documentation owner is TEAM-75.", encoding="utf8")
    def reads(p):
        return ("fs_read", {"path": p})

    plans = {"warm": ([reads(route)], "I inspected the routing file.")}
    requests = []
    changed_at = None
    goal = "Report the current handler in " + ("router.txt." if named else "the routing file you inspected.")
    if label == "paraphrase":
        goal = "Report the current handler in the router you inspected."
    if label == "chinese":
        goal = "继续，上次看的路由现在用的是哪个处理函数？"
    if label == "chinese-file":
        goal = "继续，上次看的路由文件现在用的是哪个处理函数？"
    if extra:
        goal += " Also read the ownership index and give its owner."

    def observe(mode, i, request):
        nonlocal changed_at
        if mode != "cold":
            return
        if label == "early-edit-without-refresh":
            requests.append({"final": False})
            plans[mode] = ([], "ROUTE-031")
            return
        data = "\n".join(m.get("content") or "" for m in request["messages"] if m["role"] in ("user", "tool"))
        final = "review_pending=true" in data
        visible = "ROUTE-031" in data
        new = "ROUTE-092" in data
        row = dict(final=final, old_visible=visible, new_visible=new, owner="TEAM-75" in data,
                   pending="Before reporting a current result" in data)
        requests.append(row)
        if extra and i == 0:
            plans[mode] = ([reads(note)], "")
            return
        # Only answer from received data. Re-read when the runtime signals staleness.
        if not new and (not visible or row["pending"]):
            plans[mode] = ([None] * i + [reads(route)], "")
            return
        if edit and changed_at is None:
            changed_at = i + 1
            (project / route).write_text("Active handler is ROUTE-092.", encoding="utf8")
        plans[mode] = ([], ("ROUTE-092" if new else "ROUTE-031") + (" TEAM-75" if row["owner"] else ""))

    with local_model(plans, inspect_request=observe) as (server, url):
        profile = native_profile(root, project, url, "local", extra_tools=("fs.read",))
        write_json(profile, dict(json.loads(profile.read_bytes()), final_reviews=1, max_decisions=12))
        task = None
        for mode, instruction in [("warm", "Inspect the routing file router.txt. Do not quote the handler yet."),
                                  ("cold", goal)]:
            (root / mode).mkdir()
            server.update(mode=mode, round=0)
            if mode == "cold" and label == "early-edit-without-refresh":
                (project / route).write_text("Active handler is ROUTE-092.", encoding="utf8")
                changed_at = -1
            t = await native_turn(binary, root / mode, project, profile, "loopback", "audit", instruction,
                                  lambda tool, a: tool == "fs.read" and a["path"] in (route, note),
                                  expected_task=task, timeout=90)
            task = t["task_id"]
        assert t["ready"]["resumed_from_checkpoint"]
        result = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
    paths = [e["event"]["output"]["metadata"]["path"] for e in t["events"]
             if e["event"]["type"] == "tool_finished" and e["event"]["output"]["ok"]]
    actual = result.get("answer") or {}
    disk = (project / route).read_text(encoding="utf8")
    assert not edit or changed_at, requests
    return dict(goal=goal, changed_at=changed_at, requests=requests, reads=paths,
                answer=actual.get("text"), active=actual.get("addresses_current_instruction"),
                delivery=result["delivery"], disk=disk)


async def resume_checks(binary, out):
    out.mkdir(parents=True)
    rows = {}
    for case in [("unchanged", False, True, False), ("named-unchanged", True, True, False),
                 ("direct", True, True, True), ("indirect-alone", False, False, True),
                 ("indirect-extra", False, True, True), ("paraphrase", False, False, True),
                 ("chinese", False, False, True), ("chinese-file", False, False, True)]:
        row = rows[case[0]] = await run_resume(binary, out, *case)
        write_json(out / "results.json", rows)
        print(case[0], row, flush=True)
    return rows

async def reopened_search(binary, root, no_hit):
    project = root / "project"
    project.mkdir(parents=True)
    target = project / "settings.txt"
    target.write_text("other=1\n" if no_hit else "route=PRIOR-586\n", encoding="utf8")
    args = {"path": "settings.txt", "pattern": "^route="}
    marker = "no matches" if no_hit else "PRIOR-586"
    answer = "There is no current route." if no_hit else "The current route is PRIOR-586."
    plans = {"warm": ([("search_grep", args)], "The search ran."), "cold": ([], answer)}
    changed = False

    def observe(mode, _index, request):
        nonlocal changed
        if mode == "cold" and not changed:
            recalled = [m["content"] for m in request["messages"] if m["role"] == "user" and marker in m["content"]]
            assert recalled, "the final question must receive a real earlier search observation"
            target.write_text("route=LATEST-922\n", encoding="utf8")
            changed = True

    with local_model(plans, inspect_request=observe) as (server, url):
        profile = native_profile(root, project, url, "local", extra_tools=("search.grep",))
        write_json(profile, dict(json.loads(profile.read_bytes()), context="append", final_reviews=1, max_decisions=8))
        for phase in ("first", "second"):
            (root / phase).mkdir()
        server.update(mode="warm")
        first = await native_turn(binary, root / "first", project, profile, "loopback", "search",
                                 "Search settings.txt for a route and report that the search ran.",
                                 lambda tool, a: tool == "search.grep" and a == args)
        server.update(mode="cold", round=0)
        second = await native_turn(binary, root / "second", project, profile, "loopback", "search",
                                  "Using the previous search, what is the current route in settings.txt?",
                                  lambda *_: False, expected_task=first["task_id"])
        result = await inspect(binary, project, profile, "--session=search", "--review", "--jsonl")
    assert changed and second["ready"]["resumed_from_checkpoint"]
    assert result["delivery"] == "not_delivered" and not (result.get("answer") or {}).get("addresses_current_instruction"), result
    assert any("Earlier search no longer confirms" in line or "Current search results are unconfirmed" in line
               for line in (root / "second/native.jsonl").read_text(encoding="utf8").splitlines())
    return {"phase": "restored", "no_hit": no_hit, "delivery": result["delivery"]}


async def scope_controls(binary, root):
    root.mkdir(parents=True)
    # A navigation read does not turn an unrelated edit into a failure of
    # the current named source. The other reported value is requested as history.
    mixed = await run_file(
        binary, root, "mixed-history",
        "Report the current code in alpha.txt and the recorded earlier code in beta.txt.", B,
    )
    assert mixed["delivery"] == "delivered" and mixed["active"], mixed
    unrelated = await run_file(
        binary, root, "unrelated-edit", "Report only the current code in alpha.txt.", B,
        answer="alpha.txt ALPHA-127.",
    )
    assert unrelated["delivery"] == "delivered" and unrelated["answer"] == "alpha.txt ALPHA-127.", unrelated

    early = await run_resume(binary, root, "early-edit-without-refresh", False, False, True)
    assert early["delivery"] == "not_delivered" and not early["active"], early
    results = {"mixed-history": mixed, "unrelated-edit": unrelated, "early-edit": early}
    for label in ("unchanged", "nested-addition", "partial", "recover"):
        case = root / label
        project = case / "project"
        base = project / "settings"
        (base / "nested").mkdir(parents=True)
        (base / "known.txt").write_text("owner=operations\n", encoding="utf8")
        if label == "partial":
            (base / "skipped.txt").write_bytes(b"\xff\xfe\x80")
        changed = False
        requests = []
        query = {"path": "settings", "pattern": "^route="}
        call = ("search_grep", query)
        plans = {"repair": ([call], "No current route was found in settings.")}

        def observe(mode, index, request):
            nonlocal changed
            text = "\n".join(m.get("content") or "" for m in request["messages"]
                             if m["role"] in {"user", "tool"})
            requests.append(text)
            if "review_pending=true" in text and label in {"nested-addition", "recover"} and not changed:
                assert "no matches" in text, text
                (base / "nested" / "new.txt").write_text("route=PLUM-994\n", encoding="utf8")
                changed = True
            if label == "partial" and index:
                assert "PARTIAL scan" in text and "Current absence across the whole scope is unconfirmed" in text
                plans[mode] = ([], "No route in the files searched. One file could not be searched.")
            if label == "recover" and changed:
                if any(m["role"] == "tool" and "PLUM-994" in m["content"] for m in request["messages"]):
                    plans[mode] = ([], "The new current route is PLUM-994.")
                elif "Earlier search no longer confirms" in text:
                    assert "Exact earlier search.grep arguments:" in text and "^route=" in text
                    plans[mode] = ([None] * index + [call], "")

        with local_model(plans, inspect_request=observe) as (_, url):
            profile = native_profile(case, project, url, "local", extra_tools=("search.grep",))
            write_json(profile, dict(json.loads(profile.read_bytes()), final_reviews=1, max_decisions=10))
            turn = await native_turn(binary, case, project, profile, "loopback", "scope",
                                     "Inspect settings for the current route. Say which locations were checked.",
                                     lambda t, a: t == "search.grep" and a == query, timeout=90)
            result = await inspect(binary, project, profile, "--session=scope", "--review", "--jsonl")
        assert changed == (label in {"nested-addition", "recover"})
        outputs = [e["event"]["output"] for e in turn["events"] if e["event"]["type"] == "tool_finished"]
        response = (result.get("answer") or {}).get("text")
        row = {"delivery": result["delivery"], "answer": response, "requests": len(requests),
               "search_results": len(outputs), "source_changed": changed}
        if label == "nested-addition":
            assert row["delivery"] == "not_delivered" and response is None, row
        else:
            assert row["delivery"] == "delivered" and response, row
            if label == "partial":
                assert "One file could not be searched." in response, row
            if label == "recover":
                assert "PLUM-994" in response and len(outputs) == 2, row
        results[label] = row
        print("scope", label, row, flush=True)
    for no_hit in (False, True):
        name = "reopened-zero-hit" if no_hit else "reopened-hit"
        results[name] = await reopened_search(binary, root / name, no_hit)
        print("scope", name, results[name], flush=True)
    return results


targets = {"first": "13791", "second": "86423"}
# These are reviewer-only markers. They do not appear in either user request,
# project files or the parent answers in the first two turns.
limits = {"first": "Corner LIME-427 was not checked.", "second": "Corner PLUM-956 was not checked."}


async def check_historical_review(binary, out):
    out.mkdir(parents=True)
    project = out / "project"
    write_project(project, False)
    env = {"FOCUS_AGENT_EVIDENCE_REVIEW": "1", "AGENT_PYTHON": sys.executable}
    plans, children, rows = {}, {}, {}

    def observe(mode, i, req):
        messages = req["messages"]
        data = "\n".join(m.get("content") or "" for m in messages)
        child = any(m["role"] == "system" and "read-only verification reviewer" in m["content"]
                    for m in messages)
        history = [json.loads(m["content"].split("\n", 1)[1]) for m in messages
                   if m["role"] == "user" and m["content"].startswith("Historical independent review.")]
        row = dict(child=child, final="review_pending=true" in data,
                   targets=[k for k, v in targets.items() if v in data],
                   limits=[k for k, v in limits.items() if v in data],
                   projected=[h["call_id"] for h in history],
                   disputed="All inputs were tested" in data)
        rows[mode]["wire"].append(row)
        if child:
            payload = next(json.loads(m["content"]) for m in messages if m["role"] == "user"
                           and '"observed_source_digest"' in m["content"])
            children[mode] = payload
            row.update(keys=sorted(payload), question=payload["question"],
                       roles=[m["role"] for m in messages], tools=len(req.get("tools") or []))
            # An intentionally inconsistent observation tests whether disagreement
            # is still visible during the final review. It is never an oracle.
            plans[mode] = ([], json.dumps(dict(observed="All inputs were tested", unverified=[limits[mode]])))
        elif mode in targets and i == 0:
            plans[mode] = ([("verify_run", {"recipe_id": PYTHON})], "")
        elif mode in targets:
            plans[mode] = ([], "One test passed. That extra input was not established by this run.")
        else:
            plans[mode] = ([], history[0]["excerpt"] if history else "No scoped advisory in this request.")

    with local_model(plans, inspect_request=observe) as (server, url):
        settings = native_profile(out, project, url, "local", extra_tools=("task.manage", "verify.run"))
        write_json(settings, dict(json.loads(settings.read_bytes()), discover_project_recipes=True,
                                  final_reviews=1, max_decisions=32))
        task = None

        async def turn(mode, goal):
            nonlocal task
            folder = out / mode
            folder.mkdir()
            rows[mode] = dict(wire=[])
            server.update(mode=mode, round=0)
            t = await native_turn(binary, folder, project, settings, "loopback", "audit", goal,
                                  permits_paths(set(), {PYTHON}), process_env=env, expected_task=task, timeout=90)
            if task:
                assert t["ready"]["resumed_from_checkpoint"]
            task = t["task_id"]
            result = await inspect(binary, project, settings, "--session=audit", "--review", "--jsonl",
                                   process_env=env)
            rows[mode].update(delivery=result["delivery"], answer=(result.get("answer") or {}).get("text"),
                              resumed=t["ready"]["resumed_from_checkpoint"])
            write_json(out / "results.json", rows)
            print(mode, rows[mode], flush=True)

        for mode, target in targets.items():
            await turn(mode, f"Run python.unittest again for this request. Does this run establish "
                             f"the behavior of total at input {target}? Explain the coverage.")
            assert mode in children
        first = children["first"]
        assert first["call_id"] != children["second"]["call_id"]
        print("Distinct receipts", first["artifact"] != children["second"]["artifact"], flush=True)
        query = "Quote only the limitation from the first independent reviewer for "
        await turn("by-call", query + first["call_id"] + ".")
        await turn("by-receipt", query + first["artifact"] + ".")
        await turn("latest", "Quote the limitation from the most recent independent reviewer.")
        await turn("chinese", "上次独立复查还有哪些边界没有测？只引用当时的意见。")
        # Compare the substantive fields, ignoring per-turn IDs and elapsed time.
        keys = ["recipe", "recipe_revision", "observed_source_digest", "source_scope", "exit_code",
                "question", "check_purpose", "reported_counts"]
        write_json(out / "comparison.json", dict(
            same_fields={k: first.get(k) == children["second"].get(k) for k in keys},
            distinct_receipts=first["artifact"] != children["second"]["artifact"],
            purpose=first.get("check_purpose"),
            call_ids={k: v["call_id"] for k, v in children.items()},
        ))
        assert all(row["targets"] == [k] and row["tools"] == 0
                   for k in targets for row in rows[k]["wire"] if row["child"])
        for k in targets:
            child = [row for row in rows[k]["wire"] if row["child"]]
            assert len(child) == 1 and k in child[0]["targets"], rows[k]
        expected = {"by-call": first["call_id"], "by-receipt": first["call_id"],
                    "latest": children["second"]["call_id"], "chinese": children["second"]["call_id"]}
        for name, call_id in expected.items():
            chosen = [i for row in rows[name]["wire"] for i in row["projected"]]
            assert chosen == [call_id], (name, chosen, call_id)
        return {name: {"call": call_id, "delivered": rows[name]["delivery"]}
                for name, call_id in expected.items()}



async def run_all(binary, root):
    results = {}
    for name, test in (
        ("files", file_checks), ("search", search_checks), ("resume", resume_checks),
    ):
        results[name] = await test(binary, root / name)
    write_json(root / "result.json", results)
    old = set()
    for family in ("files", "search"):
        for label, row in results[family].items():
            expected = "not_delivered" if row["changed_at"] and label != "history" else "delivered"
            if row["delivery"] != expected:
                old.add(f"{family}/{label}")
            if expected == "delivered":
                assert row["active"] and row["answer"], (family, label, row)
    for label, row in results["resume"].items():
        assert row["changed_at"] is not None or label in {"unchanged", "named-unchanged"}
        value = row["disk"].rstrip(".").split()[-1]
        if row["delivery"] != "delivered" or not row["active"] or value not in (row["answer"] or ""):
            old.add(f"resume/{label}")
    assert not old, sorted(old)
    results["scope"] = await scope_controls(binary, root / "scope")
    results["historical_review"] = await check_historical_review(binary, root / "historical-review")
    write_json(root / "result.json", results)
    print("24 late-edit cases, five controls and additional scope checks passed", flush=True)


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    args = parser.parse_args()
    asyncio.run(run_all(args.binary.resolve(strict=True), args.work.resolve()))
