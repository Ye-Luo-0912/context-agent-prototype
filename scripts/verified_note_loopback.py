"""Exercise a verification proposal and recheck the saved versions after restart. Local only."""
import argparse
import asyncio
import json
import os
from pathlib import Path

from continuation_behavior_trial import (
    CredentialRelay, LIMITS, MODEL, check, delivery, digest, inspect, local_model,
    native_profile, native_turn, write_json,
)
from cumulative_closeout_native import RECIPE, setup_project
from decision_evidence_loopback import encode, events, read, reply
from product_strategy_trials import audited_usage

QUESTION = ("Check the current total in calc.py against the registered Python unit tests. "
            "We repeat this check after deployments. Keep the files unchanged. "
            "Report the value and the outcome of the current check.")
READS = [("fs_read", {"path": f}) for f in ("calc.py", "test_calc.py")]
VERIFY = ("verify_run", {"recipe_id": RECIPE})
ANSWER = "The current Python unit tests passed. The function returns 4."


async def run(binary, folder, enabled, accept=False, delegate=None):
    folder.mkdir(parents=True)
    project = folder/"source"
    setup_project(project)
    operator = folder/"operator"
    operator.mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    plans, actions, owner, phases, seen = {}, [], None, {}, []

    def record(phase, index, req):
        card = [json.loads(m["content"]) for m in req["messages"]
                if m.get("name") == "verification_candidate" and m["role"] == "user"]
        check(len(card) <= 1, "duplicate proposal")
        tools = {t["function"]["name"]: t["function"] for t in req.get("tools", [])}
        offered = "retain" in tools.get("task_notes", {}).get("parameters", {}).get("properties", {}).get(
            "op", {}).get("enum", [])
        if card:
            check(enabled and offered and len(encode(card[0])) <= 1152, "unexpected retention")
        seen.append(dict(offer=offered, proposal=bool(card), tool_bytes=len(encode(req.get("tools", [])))))
        selected = [actions[index]] if index < len(actions) else []
        if card and accept and phase == "initial":
            selected = [("task_notes", dict(op="retain", id="last-run", candidate=card[0]["candidate"],
                                            attention="watch"))]
        plans[phase] = ([None]*index+selected, ANSWER)

    def forward(phase, req):
        if delegate and len(seen) > 3:
            return delegate(relay, len(seen), encode(req))
        return None

    with local_model(plans, inspect_request=record, forward_request=forward,
                     usage_for_request=lambda *_: dict(prompt_tokens=900, completion_tokens=90,
                                                        total_tokens=990)) as (state, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="local-fixture", model=MODEL, **LIMITS,
                                attempt_ledger_path=folder/"attempts.jsonl", ledger_identity=folder.name)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL,
                                     extra_tools=("fs.read", "task.notes", "verify.run"))
            settings = read(profile)
            settings.update(max_decisions=16, final_reviews=1, shell_enabled=False,
                            discover_project_recipes=True, transport_recoveries=0)
            settings["environment"].update(FOCUS_AGENT_MEMORY_AUTONOMY="1",
                                            OPENAI_MAX_OUTPUT_TOKENS=str(LIMITS["max_output_tokens"]),
                                            OPENAI_CUMULATIVE_BUDGET_FEEDBACK="1",
                                            OPENAI_TRUST_RELAY_STOP_REASONS="1")
            if enabled:
                settings["environment"]["FOCUS_AGENT_VERIFICATION_NOTES"] = "1"
            write_json(profile, settings)
            for phase in (["initial", "unchanged", "changed"] if accept else ["initial"]):
                if phase == "changed":
                    (project/"calc.py").write_text("def total():\n    return 2+2\n", encoding="utf8")
                d = folder/phase
                d.mkdir()
                seen.clear()
                state.update(mode=phase, round=0)
                actions = ([] if phase == "initial" else [("task_notes", dict(op="list", id="last-run"))])
                actions += [*READS, VERIFY]
                turn = await native_turn(binary, d, project, profile, relay.token, "check", QUESTION,
                                         lambda n, a: n in ("task.notes", "fs.read") or
                                         n == "verify.run" and a.get("recipe_id") == RECIPE,
                                         expected_task=owner, continued=owner is not None,
                                         process_env=env, timeout=165)
                owner = turn["task_id"]
                review = await inspect(binary, project, profile, "--session=check", "--review", "--jsonl")
                write_json(d/"review.json", review)
                check(delivery(d, turn, review, phase), "missing delivery for "+phase)
                ev = list(events(d))
                outputs = [e["output"] for e in ev if e["type"] == "tool_finished"]
                observed = [o for o in outputs if o["tool_name"] == "verify.run"]
                check(observed and observed[0]["ok"] and observed[0]["artifact_ref"], "missing verification")
                check(not any(o["tool_name"] == "project.memory" for o in outputs), "unexpected publication")
                notes = [json.loads(o["model_content"]) for o in outputs if o["tool_name"] == "task.notes" and o["ok"]]
                writes = [r for r in notes if "note" in r]
                record_row = dict(delivered=True, calls=len(seen), offers=sum(v["proposal"] for v in seen),
                                  recorded=sum(e["type"] == "task_note_recorded" for e in ev), surface=seen.copy())
                if phase == "initial":
                    check(seen[3]["proposal"] == enabled and not any(r["offer"] for r in seen[:3]),
                          "wrong offer timing")
                if phase == "unchanged":
                    check(record_row["offers"] == 0, "repeated candidate with identical sources")
                if not delegate:
                    check(record_row["recorded"] == len(writes) == int(accept and phase == "initial"), "write count")
                if accept:
                    if phase == "initial":
                        item, = writes
                        check(item["checkpoint_sequence"] and item["storage_scope"] == "task_local"
                              and not item["interpretation_verified"] and "project_publication" not in item
                              and item["note"]["kind"] == "work" and item["note"]["basis"]["scope"] == "task"
                              and item["note"]["evidence"][0]["call_id"] == observed[0]["call_id"]
                              and {r["call_id"] for r in item["note"]["evidence"][1:]}
                              == {o["call_id"] for o in outputs if o["tool_name"] == "fs.read"}, "lost receipt")
                    else:
                        entry, = notes[0]["notes"]
                        check(entry["note"]["revision"] == 1 and entry["coverage"]["changed"] == int(phase == "changed"),
                              "incorrect version recheck")
                        record_row.update(validity=entry["validity"], changed=entry["changed_resources"])
                phases[phase] = record_row
                print(folder.name, phase, record_row["offers"], record_row["recorded"], flush=True)
        finally:
            relay.close()
            relay.save_receipt(folder/"wire.json")
    usage = audited_usage(folder, request_budget=LIMITS["max_requests"])
    check(usage["usage_complete"] and not usage["unresolved_usage"], "unsettled relay")
    write_json(folder/"summary.json", phases)
    return phases


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    binary = args.binary.resolve(strict=True)
    result = {"binary": digest(binary)}
    for mode in ("off", "skip", "accept"):
        result[mode] = await run(binary, out/mode, mode != "off", mode == "accept")
    write_json(out/"NOTES.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
