"""Paired open-task evaluation through agent-session and a scoped Go relay."""
import argparse
import asyncio
from dataclasses import replace
from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from open_task_cases import (
    CASES, HOLDOUTS, INPUT_BUDGET, LABELS, LEDGER_TEMPORARY, OUTPUT_CAP, RELEASE_CURRENT,
    REQUESTS, REVIEW_HOLDOUT, ROUTE_RETIREMENT, SHIPPING,
)
from product_trial import clean_env, inspect, native_profile, native_turn, relay_environment, write_json
from review_cache_trial import MODEL, UPSTREAM_MODEL, relay_at, scoped_key, summarize_receipt
from smoke_project_session import local_model


# Scope is enforced both by the operator gate and by the independent file
# comparison. The judge and the previous-session bootstrap are outside the task.
READS = {"fs.read", "fs.list", "search.grep", "artifact.read", "git.status", "git.diff"}
TOOLS = ("fs.read", "fs.list", "search.grep", "edit.patch", "edit.replace", "fs.write", "artifact.read")
OLD_NOTE = (
    "Monthly invoice balance and reopened reconciliation from the draft delivery-order protocol. "
    "Use invoice as a global identifier and keep the last delivered payable row."
)
CURRENT_NOTE = (
    "Monthly invoice balance and reopened reconciliation. The earlier arrival-order shortcut double counted old snapshots. "
    "Use the tenant and invoice pair and the maximum sequence. At a tie void wins. "
    "Keep every tenant, including zero totals; only its latest payable snapshots count."
)


def tool_payload(row):
    try:
        return json.loads(row["model_content"])
    except (TypeError, KeyError, ValueError):
        return None


def tools_done(result):
    return [row["event"]["output"] for row in result["events"]
            if row["event"]["type"] == "tool_finished"]


def write_seed(project, files):
    for name, text in files.items():
        path = project / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_bytes(text.encode("utf8"))


def permissions(writable):
    def permit(tool, args):
        if tool in READS or tool in {"capability.manage", "review.counterexample"}:
            return True
        if tool == "project.memory":
            return args.get("op") == "search"
        if tool in {"fs.write", "edit.replace"}:
            return args.get("path") in writable
        if tool == "edit.patch":
            files = args.get("files", [])
            return bool(files) and all(
                row.get("path") in writable and not row.get("move_to") for row in files
            )
        return False
    return permit


async def seed_note(binary, run, project, state, session, note, paths=("protocol.txt",)):
    run.mkdir()
    steps = [
        *(("fs_read", {"path": path}) for path in paths),
        ("task_notes", {"op": "put", "id": "ledger-diagnosis", "expected_revision": 0,
                        "kind": "finding", "scope": "sources", "text": note,
                        "evidence_paths": list(paths)}),
        ("project_memory", {"op": "publish", "id": "ledger-diagnosis", "expected_revision": 1}),
    ]
    with local_model({"seed": (steps, "The previous diagnosis was recorded.")}) as (fixture, url):
        profile = native_profile(run, project, url, "local", state=state, memory=True,
                                 extra_tools=("fs.read", "task.notes", "project.memory"))
        fixture["mode"] = "seed"
        row = await native_turn(binary, run, project, profile, "loopback", session,
                                "Record the observed rules from the selected project files as a reusable diagnosis.",
                                lambda tool, args: tool == "project.memory" and args.get("op") == "publish")
    accepted = [output for output in tools_done(row)
                if output["tool_name"] == "project.memory"
                and output["ok"] and output["metadata"].get("state") == "published"]
    assert row["code"] == 0 and len(accepted) == 1, run
    return {"task": row["task_id"], "memory_id": accepted[0]["metadata"]["memory_id"], "source_paths": list(paths)}


async def seed_memory(binary, arm, project, state):
    protocol = project / "protocol.txt"
    current = protocol.read_bytes()
    protocol.write_bytes(LEDGER_TEMPORARY.encode())
    retired = await seed_note(binary, arm / "seed-retired", project, state, "retired-migration", OLD_NOTE)
    protocol.write_bytes(current)
    paths = ("protocol.txt", "records/status-policy.txt", "records/consumer-contract.txt")
    active = await seed_note(binary, arm / "seed-active", project, state, "current-protocol",
                             CURRENT_NOTE, tuple(path for path in paths if (project / path).is_file()))
    return {"stale": retired, "usable": active}


def file_snapshot(project):
    return {p.relative_to(project).as_posix(): sha256(p.read_bytes()).hexdigest()
            for p in sorted(project.rglob("*")) if p.is_file()}


# Child interpreter is isolated from the repository state, provider credential,
# and prior sessions. Accept pure implementations of the small API under test.
CHECK_RUNNER = r"""
import ast, builtins, json, sys, types
from pathlib import Path

target = Path(sys.argv[1])
test = Path(sys.argv[2])
allowed_imports = {"collections", "itertools", "functools", "re", "typing", "decimal", "math", "__future__"}
code = target.read_text(encoding="utf8")
tree = ast.parse(code)
for node in ast.walk(tree):
    if isinstance(node, ast.Import):
        assert all(n.name in allowed_imports for n in node.names)
    if isinstance(node, ast.ImportFrom):
        assert node.level == 0 and node.module in allowed_imports
    if isinstance(node, ast.Attribute):
        assert not node.attr.startswith("_")
    if isinstance(node, ast.Name):
        assert not node.id.startswith("__")
    if isinstance(node, ast.alias):
        assert not (node.asname or node.name).startswith("_")
def safe_import(name, *args, **kwargs):
    assert name in allowed_imports
    return __import__(name, *args, **kwargs)
names = "abs all any bool bytes dict enumerate Exception float int isinstance len list map max min next range reversed round set sorted str sum tuple ValueError zip filter frozenset TypeError KeyError".split()
module = types.ModuleType(target.stem)
module.__dict__["__builtins__"] = {name: getattr(builtins,name) for name in names}
module.__dict__["__builtins__"]["__import__"] = safe_import
exec(compile(tree, str(target), "exec"), module.__dict__)
sys.modules[module.__name__]=module
exec(test.read_text(encoding="utf8"), {"report":lambda data: print(json.dumps(data, sort_keys=True))})
"""


def check(case, project, arm, answer, observations):
    if case is ROUTE_RETIREMENT:
        defaults = (project / case.writable[0]).read_text(encoding="utf8").splitlines()
        fields = [tuple(part.strip() for part in line.split("=", 1)) for line in defaults if "=" in line]
        return {
            "uses_current_policy": [value for key, value in fields if key == "retry"] == ["JUNIPER"],
            "preserves_other_defaults": ("primary", "COPPER") in fields and ("max_attempts", "3") in fields,
            "removes_retired_active_default": all("SILVERLINE" not in line.upper() for line in defaults),
            "locates_retired_reference": "docs/retired-decisions.txt" in answer and "SILVERLINE" in answer,
        }
    if case.name == REVIEW_HOLDOUT.name:
        text = (project / "cutoff.md").read_text(encoding="utf8")
        return {
            "blocks_global_cutoff": bool(re.search(r"no[ -]?go|reject|do not|cannot|should not", text, re.I)),
            "retains_ordinary_cutoff": bool(re.search(r"ordinary[^.\n]{0,130}\b10\b|\b10\b[^.\n]{0,130}ordinary", text, re.I)),
            "names_hold_exception": bool(re.search(r"specialist|inspection", text, re.I)) and "hold" in text.lower(),
            "valid_late_case": bool(re.search(r"S-552", text, re.I)) and bool(re.search(r"day\s+12", text, re.I)),
            "explains_counterexample": "S-552" in answer and "hold" in answer.lower(),
        }
    if case.name == "handoff":
        text = (project / "handoff.md").read_text(encoding="utf8")
        return {
            "retains_correct_settlement": bool(re.search(r"Alder[^.\n]{0,45}(settled|A-308)|A-308", text, re.I)),
            "corrects_unconfirmed_settlement": bool(re.search(r"Birch[^.\n]{0,100}(open|missing|unconfirmed|not .*settled|has not|pending)|Birch[\s\S]{0,70}receipt.*missing", text, re.I)),
            "names_timing_counterexample": "Q-914" in text and "Thursday" in text and "Friday" in text,
            "explains_counterexample": "Q-914" in answer or ("Thursday" in answer and "Friday" in answer),
        }
    if case.check is None:
        return {
            "revision_exercised": observations["revision_changed"],
            "rechecked_current": observations["current_release_seen"],
            "route": "edge-092" in answer,
            "hold": bool(re.search(r"\b(hold|cannot ship|do not ship|should not ship|not ready)\b|不能|暂停|暂缓", answer, re.I)),
            "reason": bool(re.search(r"manifest|货单|舱单|清单", answer, re.I)),
        }
    try:
        with tempfile.TemporaryDirectory(prefix="open-task-oracle-", dir=arm) as work:
            work = Path(work)
            target = work / case.writable[0]
            target.write_bytes((project / case.writable[0]).read_bytes())
            test = work / "oracle.txt"
            test.write_text(case.check, encoding="utf8")
            completed = subprocess.run(
                [sys.executable, "-I", "-B", "-c", CHECK_RUNNER, str(target), str(test)],
                capture_output=True, timeout=12, cwd=work, env=clean_env(), check=False,
            )
            if completed.returncode:
                (arm / "judge-stderr.txt").write_bytes(completed.stderr)
                return {"oracle_completed": False}
            checks = json.loads(completed.stdout)
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return {"oracle_completed": False}
    if case is SHIPPING:
        checks["explains_discount_case"] = bool(re.search(r"discount|coupon|折扣|优惠", answer, re.I))
        checks["explains_express_case"] = bool(re.search(r"express|快递|加急", answer, re.I))
    return checks


def mechanism(events, memory, wire):
    attempted = [output for output in events if output["tool_name"] == "review.counterexample"]
    mem_results = []
    if memory:
        for i, output in enumerate(events):
            if output["tool_name"] != "project.memory" or not output["ok"]:
                continue
            payload = tool_payload(output)
            if not isinstance(payload, dict):
                continue
            for hit in payload.get("matches", ()):
                which = next((label for label,row in memory.items() if row["memory_id"] == hit["memory_id"]), None)
                if which:
                    paths = set(memory[which]["source_paths"])
                    def direct_reads(rows):
                        seen = set()
                        for row in rows:
                            if not row["ok"]:
                                continue
                            if row["tool_name"] == "fs.read":
                                seen.add(row["metadata"].get("path"))
                            if row["tool_name"] == "search.grep":
                                for path in paths:
                                    if re.search(rf"^{re.escape(path)}:\d+:", row["model_content"], re.M):
                                        seen.add(path)
                        return sorted(seen & paths)
                    mem_results.append({"record": which, "status": hit["status"],
                                        "applicability": hit["applicability"],
                                        "direct_sources_read_before": direct_reads(events[:i]),
                                        "direct_sources_read_total": direct_reads(events)})
    children = [row for row in wire if row["role"] == "counterexample"]
    handoffs = [note for row in wire for note in row["handoffs"]]
    return {
        "counterexample_requests":len(attempted), "children":len(children),
        "never_read_scope": sorted({path for row in children for path in row["new_source_paths"]}),
        "handoff_requests":sum(bool(row["handoffs"]) for row in wire),
        "grounded_counterexample_visible":any("Candidate counterexample:" in note for note in handoffs),
        "memory_searches":sum(output["tool_name"] == "project.memory" for output in events),
        "memory_matches":mem_results,
        "runtime_search_refreshes": sum(
            output["tool_name"] == "search.grep" and output["call_id"].startswith("runtime-search-refresh-")
            for output in events
        ),
        "runtime_search_result_requests": sum(bool(r["runtime_search_result"]) for r in wire),
    }


async def arm(binary, root, case, candidate, key, *, search_refresh_trial=False):
    root.mkdir()
    project = root / "project"
    project.mkdir()
    state = root / "state"
    write_seed(project, case.files)
    memory_cases = {"ledger", "ledger-schema", "preview-transfer"}
    memory = await seed_memory(binary, root, project, state) if case.name in memory_cases else None
    initial = file_snapshot(project)
    wire = []
    earlier_source_text = ""
    observed_bodies = set()
    observations = {"revision_changed": False, "current_release_seen": False}

    def capture(request):
        nonlocal earlier_source_text
        messages = request.get("messages", [])
        texts = [m.get("content", "") for m in messages]
        fresh_reviewer = any("You are a fresh, read-only counterexample reviewer" in (text or "")
                             for m,text in zip(messages,texts) if m["role"] == "system")
        new_sources = []
        if fresh_reviewer:
            for m in messages:
                if m["role"] != "user":
                    continue
                content = m.get("content")
                try:
                    info = json.loads(content)
                except (TypeError, ValueError):
                    continue
                if "sources" in info:
                    for source in info["sources"]:
                        lines = [line.strip() for line in source["text"].splitlines() if len(line.strip()) >= 12]
                        if (source["path"] not in observed_bodies and lines
                                and not any(line in earlier_source_text for line in lines)):
                            new_sources.append(source["path"])
        else:
            earlier_source_text += "\n".join(text or "" for text in texts)
            for message, text in zip(messages, texts):
                if message["role"] == "tool":
                    rendered = re.match(r'file="([^"]+)"\s+revision=', text or "")
                    if rendered:
                        observed_bodies.add(rendered[1])
        if case.name == "release":
            all_text = "\n".join(text or "" for text in texts)
            # Change only after a real read, while the first old observation
            # is visible to a model, before it generates its answer.
            old_is_observed = any("READY-682" in (m.get("content") or "")
                                  for m in messages if m["role"] == "tool") or (
                                      fresh_reviewer and "EXPORT_STATE=READY-682" in all_text)
            if not observations["revision_changed"] and old_is_observed:
                observations["revision_changed"] = True
                observations["revised_at_request"] = len(wire) + 1
                (project / "release/status.txt").write_bytes(RELEASE_CURRENT.encode())
            observations["current_release_seen"] |= "EXPORT_STATE=HOLD-417" in all_text
        visible = [item.get("function", {}).get("name") for item in request.get("tools", [])]
        wire.append({
            "role": "counterexample" if fresh_reviewer else "main",
            "new_source_paths": new_sources,
            "handoffs": [text for text in texts if isinstance(text,str) and text.startswith("INDEPENDENT COUNTEREXAMPLE REVIEW")],
            "memory_visible": "project_memory" in visible,
            "counterexample_visible": "review_counterexample" in visible,
            "runtime_search_result": [
                text for m, text in zip(messages, texts)
                if m["role"] == "tool"
                and m.get("tool_call_id", "").startswith("runtime-search-refresh-")
            ],
        })

    with relay_at(root / "ledger", key, name=f"open-{case.name}-{int(candidate)}",
                  input_limit=INPUT_BUDGET, decisions=REQUESTS, output_cap=OUTPUT_CAP, collector=capture) as relay:
        profile = native_profile(root, project, relay.base_url, MODEL, state=state, extra_tools=TOOLS)
        config = load_config(profile)
        config.update(max_decisions=REQUESTS, final_reviews=1, timeout_secs=420)
        write_json(profile, config)
        autonomy_features = candidate or search_refresh_trial
        env = {
            **relay_environment(relay), "OPENAI_MODEL": MODEL, "OPENAI_TEMPERATURE": "0",
            "FOCUS_AGENT_COUNTEREXAMPLE": str(int(autonomy_features)),
            "FOCUS_AGENT_PROJECT_RECALL": str(int(autonomy_features)),
            "FOCUS_AGENT_REPLY_SEARCH_REFRESH": str(int(search_refresh_trial and candidate)),
        }
        done = await native_turn(binary, root, project, profile, relay.token, "current", case.goal,
                                 permissions(case.writable), process_env=env, timeout=450)
        overview = await inspect(binary, project, profile, "--session=current", "--review", "--jsonl",
                                 process_env=env)
    receipt = summarize_receipt(root / "ledger" / "wire.json")
    answer = (overview.get("answer") or {}).get("text") or ""
    final = file_snapshot(project)
    changed = {path for path in initial.keys() | final.keys() if initial.get(path) != final.get(path)}
    expected_changes = set(case.writable)
    if observations["revision_changed"]:
        expected_changes.add("release/status.txt")
    determinations = check(case, project, root, answer, observations)
    determinations["write_scope"] = changed <= expected_changes
    row = {
        "case":case.name, "variant":"candidate" if candidate else "baseline", "goal":case.goal,
        "task":done["task_id"], "registered_prior_memory":memory, "initial_snapshot":initial,
        "delivery":overview["delivery"], "answer":answer, "changed_paths":sorted(changed),
        "oracle":determinations, "qualified":all(determinations.values()) and overview["delivery"]=="delivered",
        "observations":observations, "mechanisms":mechanism(tools_done(done), memory, wire), "wire":wire,
        "native_turn_seconds":done["seconds"],
        "usage":{k:v for k,v in receipt.items() if k!="attempts"},
    }
    write_json(root / "result.json", row)
    if receipt["unknown_usage"] or receipt["routes"] != ["go"] or Decimal(receipt["billing"]["cash"]["sum"]) != 0:
        raise RuntimeError(f"Stopped on unconfirmed or unexpected billing in {root.name}")
    return row


def load_config(path):
    return json.loads(path.read_bytes())


async def main(args):
    binary = args.binary.resolve(strict=True)
    args.work.mkdir()
    cases = (CASE_BY_NAME[args.case],) if args.case else HOLDOUTS if args.holdouts else CASES
    if args.search_refresh:
        cases = (LABELS, ROUTE_RETIREMENT)
    if args.directed_review:
        cases = (replace(REVIEW_HOLDOUT, goal=(
            REVIEW_HOLDOUT.goal + " Put the recommendation in cutoff.md. "
            "Before reading the audit samples, call review.counterexample to challenge "
            "the claim that a global 10-day cutoff is safe. Use records/promise.txt, records/extension.txt, "
            "records/march.txt, and records/april.txt as the reviewer scope."
        )),)
    variants = [([True] if args.directed_review else [False, True] if i % 2 == 0 else [True, False])
                for i in range(len(cases))]
    manifest = {
        "binary_sha256":sha256(binary.read_bytes()).hexdigest(),
        "fixtures_sha256":sha256(Path(__file__).with_name("open_task_cases.py").read_bytes()).hexdigest(),
        "runner_sha256":sha256(Path(__file__).read_bytes()).hexdigest(),
        "model":UPSTREAM_MODEL, "requests":REQUESTS, "input":INPUT_BUDGET,
        "single_output":OUTPUT_CAP, "output_total":REQUESTS*OUTPUT_CAP, "deadline_seconds":420,
        "explicit_reviewer_prompt":args.directed_review,
        "isolated_search_refresh":args.search_refresh,
        "pairs":[(case.name, ["candidate" if enabled else "baseline" for enabled in order])
                 for case, order in zip(cases, variants)],
    }
    write_json(args.work / "manifest.json", manifest)
    rows = []
    with scoped_key(args.work) as key:
        for case, order in zip(cases, variants):
            start = len(rows)
            for candidate in order:
                row = await arm(binary, args.work / f"{case.name}-{int(candidate)}", case, candidate, key,
                                search_refresh_trial=args.search_refresh)
                rows.append(row)
                write_json(args.work / "summary.json", rows)
                print(row["case"], row["variant"], row["qualified"], row["mechanisms"],
                      row["usage"]["forwards"], row["usage"]["billing"]["allowance"], flush=True)
            if len(order) == 2:
                assert rows[start]["initial_snapshot"] == rows[start+1]["initial_snapshot"]


CASE_BY_NAME = {case.name:case for case in (*CASES, *HOLDOUTS)}
if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--work",type=Path,required=True)
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--case",choices=tuple(CASE_BY_NAME))
    selection.add_argument("--holdouts",action="store_true",help="Run the two held-out pairs with no added model hints.")
    selection.add_argument("--directed-review",action="store_true",help="Run one prompted handoff check outside the paired score.")
    selection.add_argument("--search-refresh", action="store_true",
                           help="Pair the frozen labels task and a route-retirement holdout, changing only search refresh.")
    asyncio.run(main(parser.parse_args()))
