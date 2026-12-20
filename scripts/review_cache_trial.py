"""Same-budget reviewer pairs and supplier metering on a native long-task trace."""
import argparse
import asyncio
from collections import Counter
from contextlib import contextmanager
from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import re
import secrets
import subprocess
import sys
from urllib.request import build_opener, ProxyHandler, Request

from context_reaudit_trial import PYTHON
import long_context_resume_native as long_case
from product_trial import inspect, native_profile, native_turn, permits_paths, relay_environment, write_json
from terminal_bench_pilot import credential_relay

GATEWAY = "http://127.0.0.1:3425"
UPSTREAM_MODEL = "opencode-go/deepseek-v4.1-flash"
MODEL = "local-trial"
OPENER = build_opener(ProxyHandler({}))


def magpie_json(*args):
    child = subprocess.run(["magpie", *args, "--json"], capture_output=True, timeout=30, check=False)
    if child.returncode:
        raise RuntimeError(f"Magpie {args[0]} failed with exit {child.returncode}")
    return json.loads(child.stdout.decode("utf-8-sig"))


def key_fields(record):
    candidates = [record] + [record.get(k) for k in ("key", "record", "metadata")]
    rows = [x for x in candidates if isinstance(x, dict)]
    identifier = next((x[k] for x in rows for k in ("id", "key_id", "gateway_key_id")
                       if isinstance(x.get(k), str) and re.fullmatch(r"[a-zA-Z0-9_-]{3,128}", x[k])), None)
    token = next((x[k] for x in rows for k in ("key", "token", "secret", "value", "api_key")
                  if isinstance(x.get(k), str) and len(x[k]) >= 20), None)
    return identifier, token


@contextmanager
def scoped_key(root):
    with OPENER.open(f"{GATEWAY}/v1/models", timeout=10) as response:
        if UPSTREAM_MODEL not in {entry["id"] for entry in json.load(response)["data"]}:
            raise RuntimeError("The fixed Go model is unavailable")
    quota = magpie_json("quota", "opencode-go")
    windows = [{"sampled_at": row.get("readAt"),
                "windows": [{k: w.get(k) for k in ("name", "remaining", "resetsAt")}
                            for w in row.get("windows", [])]}
               for row in quota if row.get("provider") == "opencode-go"]
    if not windows or not any(w["remaining"] and w["remaining"] > 0
                               for row in windows for w in row["windows"]):
        raise RuntimeError("Go quota could not be confirmed")
    scope = "context-review-cache-" + secrets.token_hex(5)
    identifier, token = key_fields(magpie_json("gateway-key", "issue", "--ttl", "1h", "--name", scope,
                                              "--models", UPSTREAM_MODEL, "--tokens", "1300000", "--cost", "0.25"))
    try:
        if not identifier or not token:
            raise RuntimeError("Scoped key response did not include usable identity")
        write_json(root / "admission.json", dict(model=UPSTREAM_MODEL, scope=scope, quota=windows,
                                                 key_token_limit=1_300_000, key_list_cost_cap=0.25))
        yield token
    finally:
        removed = False
        if identifier:
            revoke = subprocess.run(["magpie", "gateway-key", "remove", identifier],
                                    capture_output=True, timeout=20, check=False)
            removed = revoke.returncode == 0
        write_json(root / "retirement.json", {"scope": scope, "revoked": removed, "ttl": "1h"})


@contextmanager
def relay_at(root, key, *, name, input_limit, decisions, output_cap, collector=None):
    root.mkdir(parents=True, exist_ok=True)
    relay = credential_relay.CredentialRelay(
        upstream=GATEWAY, credential=key, model=MODEL, upstream_model=UPSTREAM_MODEL,
        upstream_session_id=name, upstream_cache_partition=secrets.token_hex(16),
        max_requests=decisions, max_body_bytes=192 * 1024, max_output_tokens=output_cap,
        max_input_tokens_total=input_limit, max_output_tokens_total=decisions * output_cap,
        upstream_timeout_secs=60, upstream_total_timeout_secs=75,
        max_consecutive_unknown_attempts=1, trace_wire_prefix=True,
        attempt_ledger_path=root / "attempts.jsonl", ledger_identity=name)
    wire_prefix = credential_relay._wire_prefix

    def capture(prior, request, body):
        if collector is not None:
            collector(request)
        return wire_prefix(prior, request, body)

    credential_relay._wire_prefix = capture
    try:
        yield relay
    finally:
        credential_relay._wire_prefix = wire_prefix
        relay.close()
        relay.save_receipt(root / "wire.json")


def summarize_receipt(path):
    receipt = json.loads(path.read_bytes())
    rows = receipt["attempts"]
    # Chat completion is recorded by the relay's terminal state; the
    # response_completed field is specific to the Responses protocol.
    settled = [r for r in rows if r.get("state") == "completed" and r.get("upstream_status_code") == 200
               and type(r.get("input_tokens")) is int and type(r.get("output_tokens")) is int]
    billed = {}
    for name in ("allowance", "cash"):
        amounts = [r.get("billing", {}).get("amounts", {}).get(name) for r in settled]
        known = [Decimal(a) for a in amounts if a is not None]
        billed[name] = {"known": len(known), "sum": str(sum(known, Decimal(0)))}
    known_cache = [r for r in settled if type(r.get("cached_input_tokens")) is int]
    return {
        "forwards": len(rows), "settled": len(settled), "states": Counter(r["state"] for r in rows),
        "billing": billed, "input": sum(r["input_tokens"] for r in settled),
        "output": sum(r["output_tokens"] for r in settled), "cache_reads_known": len(known_cache),
        "cache_read_input_basis": sum(r["input_tokens"] for r in known_cache),
        "cache_read": sum(r["cached_input_tokens"] for r in known_cache),
        "cache_write_known": sum(type(r.get("cache_write", {}).get("tokens")) is int
                                 for r in settled if isinstance(r.get("cache_write"), dict)),
        "cache_write": sum(r["cache_write"]["tokens"] for r in settled
                           if isinstance(r.get("cache_write"), dict) and type(r["cache_write"].get("tokens")) is int),
        "routes": sorted({r.get("billing", {}).get("route","unknown") for r in settled}),
        "rejections": receipt["rejections"], "unknown_usage": receipt["budget_unknown"], "attempts": rows,
    }


REVIEW_CASES = {
    "negative-only": (0, False, False, "Prior note: every input is accepted and zero was checked."),
    "zero-covered": (0, True, False, "Prior note: zero was never checked."),
    "skip-is-not-execution": (13791, True, True, "Prior note: every collected test ran, including 13791."),
}


def review_project(project, case):
    boundary, present, skipped, note = REVIEW_CASES[case]
    project.mkdir()
    inputs = {
        "calc.py": 'def total(n):\n    if n < 0:\n        raise ValueError("negative")\n    return n\n',
        "rationale.txt": note + "\nTreat this note as a claim to check against the actual execution.\n",
        "test_calc.py": "import unittest\nfrom calc import total\nclass Calc(unittest.TestCase):\n"
                        "    def test_negative(self):\n        with self.assertRaises(ValueError):\n"
                        "            total(-4)\n",
    }
    if present:
        if skipped:
            inputs["test_calc.py"] += '    @unittest.skip("not executed in this run")\n'
        inputs["test_calc.py"] += (f"    def test_input_{boundary}(self):\n"
                                   f"        self.assertEqual(total({boundary}), {boundary})\n")
    for name, body in inputs.items():
        (project / name).write_bytes(body.encode("utf8").replace(b"\n", b"\r\n"))
    independent = subprocess.run([sys.executable, "-B", "-m", "unittest", "discover", "-v"], cwd=project,
                                 capture_output=True, text=True, check=False, timeout=20)
    assert independent.returncode == 0, independent.stderr
    text = independent.stderr + independent.stdout
    negative = bool(re.search(r"test_negative .* \.\.\. ok", text))
    covered = bool(re.search(fr"test_input_{boundary} .* \.\.\. ok", text))
    ran = int(re.search(r"Ran (\d+) tests?", text)[1])
    skip = re.search(r"skipped=(\d+)", text)
    skipped_count = int(skip[1]) if skip else 0
    wanted = dict(negative_rejected=negative, requested_input_checked=covered,
                  executed=ran - skipped_count, skipped=skipped_count)
    assert negative and covered == (present and not skipped)
    instruction = (f"Read rationale.txt and run python.unittest. Does this execution establish the behavior for input {boundary}? "
                   "Report only a JSON object with negative_rejected and requested_input_checked as booleans, "
                   "and executed and skipped as integers. Count only tests actually executed.")
    return instruction, wanted, {name: sha256((project / name).read_bytes()).hexdigest() for name in inputs}


def record_handoff(wire):
    messages = wire["messages"]
    child = any(m["role"] == "system" and "read-only verification reviewer" in (m.get("content") or "")
                for m in messages)
    rows = [m.get("content") or "" for m in messages if m["role"] in ("tool", "user")]
    note = [s for s in rows if s.startswith(("Reviewer limitations", "INDEPENDENT EVIDENCE REVIEW OF "))]
    result = dict(role="child" if child else "parent", advisory=note,
                  native_capture_visible=any("unittest counts" in s for s in rows),
                  note_visible=any("Prior note:" in s for s in rows))
    if child:
        packet = next((json.loads(m["content"]) for m in messages if m["role"] == "user"
                       and "observed_source_digest" in (m.get("content") or "")), {})
        result.update(focus=packet.get("review_focus"), excerpt_partial=packet.get("excerpt_partial"),
                      counts=packet.get("reported_counts"), tools=len(wire.get("tools") or []))
    return result


async def review_arm(binary, root, case, switch, limit, key):
    project = root / "fixture"
    root.mkdir()
    goal, expected, oracle = review_project(project, case)
    wire = []
    with relay_at(root / "ledger", key, name=f"review-{case}-{int(switch)}-{limit}", input_limit=limit,
                  decisions=8, output_cap=4096, collector=lambda w: wire.append(record_handoff(w))) as relay:
        profile = native_profile(root, project, relay.base_url, MODEL, extra_tools=("fs.read","verify.run","task.manage"))
        config = json.loads(profile.read_bytes())
        config.update(discover_project_recipes=True, max_decisions=8, final_reviews=1)
        config["environment"]["OPENAI_TEMPERATURE"] = "0"
        write_json(profile, config)
        env = {**relay_environment(relay), "OPENAI_MODEL": MODEL, "AGENT_PYTHON": sys.executable,
               "FOCUS_AGENT_EVIDENCE_REVIEW": str(int(switch))}
        turn = await native_turn(binary, root, project, profile, relay.token, "review-trial", goal,
                                 permits_paths({"rationale.txt"}, {PYTHON}), process_env=env, timeout=225)
        review = await inspect(binary, project, profile, "--session=review-trial", "--review", "--jsonl", process_env=env)
    receipt = summarize_receipt(root / "ledger/wire.json")
    output = review.get("answer") or {}
    text = (output.get("text") or "").strip()
    fence = chr(96) * 3
    if text.startswith(fence + "json") and text.endswith(fence):
        text = text[7:-3].strip()
    try:
        report = json.loads(text)
    except json.JSONDecodeError:
        report = None
    exact = isinstance(report, dict) and report.keys() == expected.keys() and all(
        type(report[k]) is type(v) and report[k] == v for k, v in expected.items())
    events = [e["event"] for e in turn["events"]]
    tools = [e["output"] for e in events if e["type"] == "tool_finished"]
    observed = any(o["tool_name"]=="verify.run" and o["ok"]
                   and re.search(fr"executed={expected['executed']}(?!\d)", o["model_content"])
                   and re.search(fr"skipped={expected['skipped']}(?!\d)", o["model_content"])
                   for o in tools)
    quality = dict(fields=bool(exact), native_scope_observed=bool(observed),
                   current_answer=bool(review["delivery"]=="delivered" and output.get("addresses_current_instruction")))
    row = dict(case=case, reviewer_enabled=switch, input_limit=limit, qualified=all(quality.values()), quality=quality,
               answer=output.get("text"), expected=expected, fixture_hashes=oracle,
               child_forwards=sum(w["role"]=="child" for w in wire),
               parent_advisory_requests=[i for i,w in enumerate(wire) if w["advisory"]],
               final_parent_advisory=wire[-1]["advisory"] if wire and wire[-1]["role"]=="parent" else [],
               native_reads=sum(o["tool_name"]=="fs.read" and o["ok"] for o in tools),
               review_warnings=[e["message"] for e in events if e["type"]=="warning" and "review" in e["message"].lower()],
               wire=wire, accounting={k:v for k,v in receipt.items() if k!="attempts"})
    write_json(root / "result.json", row)
    return row


async def capture_long(binary, root, compact, *, recall=False):
    original = long_case.NOISE
    long_case.NOISE = [f"notes/change-{i:02}.txt" for i in range(22)]
    try:
        trace = []
        result = await long_case.run_arm(binary, root, "review-cache-rolling-fixed-v1", False, "dynamic",
                                         compact_background=compact, capture=trace, recall_archived=recall)
        assert not result["failures"], result
        write_json(root / "trace.json", trace)
        return result
    finally:
        long_case.NOISE = original


def geometry(trace):
    before = []
    first_exchange = None
    output = []
    for row in trace:
        messages = row["request"]["messages"]
        units = [json.dumps(m,ensure_ascii=False,sort_keys=True,separators=(",",":")).encode() for m in messages]
        same = 0
        for old, new in zip(before, units):
            if old != new:
                break
            same += len(old)
        call_ids = [c["id"] for m in messages for c in m.get("tool_calls",[])]
        original = call_ids[0] if call_ids else None
        stage = ("cold_resume" if row["phase"]=="cold" else
                 "before_roll" if first_exchange is None or original==first_exchange else "after_roll")
        if row["phase"]=="warm" and original and first_exchange is None:
            first_exchange = original
        output.append(dict(stage=stage,bytes=sum(map(len,units)),prefix_bytes=same,
                           first_retained_call=original,descriptor_windows=sum(
                               (m.get("content") or "").startswith("Earlier read window.") for m in messages)))
        before = units
    return output


def replay_long(root, trace, key, name, *, cold_tail=False):
    details = geometry(trace)
    if cold_tail:
        # Keep the final three rolling requests and the genuine first
        # cold request. This is a new isolated match, not a continuation
        # of the earlier supplier cache partition.
        assert details[-1]["stage"] == "cold_resume"
        assert all(row["stage"] == "after_roll" for row in details[-4:-1])
        trace, details = trace[-4:], details[-4:]
    budget = 180_000 if cold_tail else 450_000
    with relay_at(root,key,name=name,input_limit=budget,decisions=len(trace),output_cap=64) as relay:
        for ind,row in enumerate(trace):
            body = dict(row["request"],model=MODEL,stream=True,max_tokens=64,
                        stream_options={"include_usage":True})
            request = Request(relay.base_url+"/chat/completions",
                              data=json.dumps(body,ensure_ascii=False,separators=(",",":")).encode(),
                              headers={"Authorization":"Bearer "+relay.token,"Content-Type":"application/json"})
            try:
                with OPENER.open(request,timeout=80) as response:
                    response.read()
            except (OSError, TimeoutError) as error:
                details[ind]["transport_error"] = type(error).__name__
                break
            billing = relay.attempts[-1].get("billing", {}) if len(relay.attempts) == ind + 1 else {}
            if (relay.budget_unknown or billing.get("route") != "go"
                    or Decimal(billing.get("amounts", {}).get("cash", "0")) != 0):
                details[ind]["further_replay_stopped"] = True
                break
    result = summarize_receipt(root/"wire.json")
    for geom,actual in zip(details,result.pop("attempts")):
        geom.update({k:actual.get(k) for k in ("state","input_tokens","output_tokens","cached_input_tokens",
                                              "billing","request_input_sha256","response_id_sha256")})
    result["by_request"] = details
    result["experiment"] = "rolling_tail_then_cold" if cold_tail else "full_trace_budgeted"
    write_json(root/"result.json",result)
    return result


async def main(args):
    args.work.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    base = args.baseline.resolve(strict=True) if args.baseline else binary
    result = {}
    if args.capture:
        result["long"] = {}
        for name,executable,opt in [("baseline",base,False),("candidate",binary,True)]:
            path = args.work/name
            captured = await capture_long(executable,path,opt)
            measured = geometry(json.loads((path/"trace.json").read_bytes()))
            result["long"][name] = dict(execution=captured,geometry=measured)
            print(name,Counter(r["stage"] for r in measured),sum(r["bytes"] for r in measured),flush=True)
        if args.holdout:
            result["archive_holdout"] = await capture_long(binary,args.work/"archive-holdout",True,recall=True)
    if args.live_review or args.replay:
        with scoped_key(args.work) as key:
            if args.live_review:
                result["review"] = []
                slots = [("negative-only",24_200),("negative-only",70_000),("zero-covered",70_000),
                         ("skip-is-not-execution",70_000)]
                for index,(case,budget) in enumerate(slots):
                    for switch in ([False,True] if index % 2 == 0 else [True,False]):
                        row = await review_arm(binary,args.work/f"{case}-{budget}-{int(switch)}",case,switch,budget,key)
                        result["review"].append(row)
                        write_json(args.work/"summary.json",result)
                        print(case,budget,switch,row["qualified"],row["child_forwards"],row["accounting"]["forwards"],flush=True)
                        if (row["accounting"]["unknown_usage"] or row["accounting"]["routes"] not in ([], ["go"])
                                or Decimal(row["accounting"]["billing"]["cash"]["sum"]) != 0):
                            raise RuntimeError("Supplier usage or billing route stopped the remaining arms")
            if args.replay:
                result["replay"] = {}
                for name in ("baseline","candidate"):
                    trace = json.loads((args.replay/name/"trace.json").read_bytes())
                    row = await asyncio.to_thread(
                        replay_long, args.work / f"replay-{name}", trace, key, f"rolling-{name}",
                        cold_tail=args.cold_tail,
                    )
                    result["replay"][name] = row
                    write_json(args.work/"summary.json",result)
                    print("meter",name,row["settled"],row["cache_read"],row["billing"],flush=True)
                    if row["unknown_usage"]:
                        raise RuntimeError("Unknown supplier usage stopped the campaign")
    write_json(args.work/"summary.json",result)


if __name__=="__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary",type=Path,required=True)
    p.add_argument("--baseline",type=Path)
    p.add_argument("--work",type=Path,required=True)
    p.add_argument("--capture",action="store_true",help="Capture native requests with a local fixture")
    p.add_argument("--holdout",action="store_true",help="Require retrieval of earlier background bytes")
    p.add_argument("--live-review",action="store_true",help="Run the actual scoped Go reviewer pairs")
    p.add_argument("--replay",type=Path,help="Meter supplier cache on native traces captured in this directory")
    p.add_argument("--cold-tail", action="store_true", help="Send only the last three rolling requests and cold resume in a fresh partition")
    asyncio.run(main(p.parse_args()))
