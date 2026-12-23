"""Accept a proposed rule, restart twice and revise after a real source edit. No supplier."""
import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import (
    CredentialRelay, LIMITS, MODEL, audited_usage, check, configure, delivery, inspect, local_model,
    native_profile, native_turn, write_json,
)
from derivation_review_loopback import RULE, RECORDED, events, formula, fields, read, reliability


async def run(binary, folder):
    folder.mkdir(parents=True, exist_ok=False)
    project = folder/"project"
    project.mkdir()
    case = reliability.RENDER
    case.seed(project)
    pages = list(reliability.PATHS)
    description = read(RECORDED)["arms"]["render-partial-peer"]
    checks = [[n, *formula("render", f)] for n, f in enumerate(fields("render", "partial"), 1)]
    plans, phases, received = {}, {}, []
    actions = []
    original = case.sample_answer()
    update = json.loads(original)
    for row in update["cases"]:
        if row["result"]["chunks"] >= 8:
            row["result"]["credits"] += 2

    def respond(phase, i, req):
        named = {m["name"]: m["content"] for m in req["messages"] if m.get("name")}
        received.append(named)
        answer = original if phase != "changed" else json.dumps(update)
        selected = actions[i] if i < len(actions) else []
        if phase == "initial":
            if i == 1:
                answer = reliability.draft_for("render", "partial")
            elif "source_page" in named:
                answer = json.dumps(dict(cases=description["child"]["answer"]))
            elif "calculation_targets" in named:
                answer = json.dumps(dict(checks=checks, rule=RULE))
            elif "decision_candidate" in named:
                token = json.loads(named["decision_candidate"])["unverified_candidate"]
                selected = [("task_notes", dict(op="retain", id="volume", attention="watch", candidate=token))]
        plans[phase] = ([None]*i + selected[:1], answer)

    def more(i, _):
        return actions[i][1:] if i < len(actions) else []

    config = None
    owner = None
    reads = [("fs_read", {"path": path}) for path in pages]
    lookup = [("task_notes", dict(op="list", id="volume"))]
    revision = [("task_notes", dict(op="decision", id="volume", expected_revision=1, attention="watch",
                                    text="Deduct two credits once.", applies_when=RULE["applies_when"],
                                    rejected=RULE["rejected"], evidence_paths=pages))]
    with local_model(plans, inspect_request=respond, additional_calls_for_request=more,
                     usage_for_request=lambda *_: dict(prompt_tokens=1100, completion_tokens=250,
                                                        total_tokens=1350)) as (state, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="fixture", model=MODEL,
                                ledger_identity="candidate-reopen", attempt_ledger_path=folder/"attempts.jsonl",
                                **LIMITS)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            config = read(profile)
            config["environment"].update(FOCUS_AGENT_CONTEXT_BLOCKS="1", FOCUS_AGENT_ANSWER_REVIEW="derive",
                                         FOCUS_AGENT_DECISION_NOTES="candidate")
            write_json(profile, config)
            for phase, actions in [("initial", [reads]), ("reopen", [lookup]),
                                   ("changed", [lookup, reads, revision])]:
                d = folder/phase
                d.mkdir()
                if phase == "changed":
                    source = project/"render/rates.py"
                    source.write_text(case.files["render/rates.py"].replace("(4 if", "(2 if"),
                                      encoding="utf8", newline="\n")
                received.clear()
                state.update(mode=phase, round=0)
                result = await native_turn(binary, d, project, profile, relay.token, "audit", case.instruction,
                                           lambda name, _: name in ("fs.read", "task.notes"),
                                           expected_task=owner, continued=owner is not None, timeout=120)
                owner = result["task_id"]
                review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
                data = list(events(d))
                check(delivery(d, result, review, phase), "answer not committed in "+phase)
                outputs = [e["output"] for e in data if e["type"] == "tool_finished"]
                check(all(o["ok"] and o["tool_name"] in {"fs.read", "task.notes"} for o in outputs),
                      "unexpected operation")
                notes = [json.loads(o["model_content"]) for o in outputs if o["tool_name"] == "task.notes"]
                writes = [n for n in notes if "note" in n]
                check(len(writes) == int(phase != "reopen") ==
                      sum(e["type"] == "task_note_recorded" for e in data), "write count")
                if writes:
                    item = writes[0]
                    check(item["note"]["revision"] == (1 if phase == "initial" else 2)
                          and item["checkpoint_sequence"] and item["storage_scope"] == "task_local"
                          and not item["interpretation_verified"] and item["attention"] == "watch",
                          "invalid storage receipt")
                if phase != "initial":
                    check(not any("decision_candidate" in n for n in received), "transient proposal resurrected")
                    view, = notes[0]["notes"]
                    check(view["note"]["revision"] == 1 and RULE["text"] in view["note"]["text"]
                          and len(view["note"]["evidence"]) == 3 and notes[0]["note_text_is_model_claim"],
                          "lost evidence or claim")
                    check(view["coverage"]["changed"] == int(phase == "changed"), "wrong change count")
                phases[phase] = dict(delivered=True, requests=len(received),
                                     revision=writes[0]["note"]["revision"] if writes else None,
                                     validity=view["validity"] if phase != "initial" else None,
                                     coverage=view["coverage"] if phase != "initial" else None,
                                     changed=view["changed_resources"] if phase != "initial" else [],
                                     candidates=sum("decision_candidate" in n for n in received))
                print(phase, phases[phase], flush=True)
        finally:
            relay.close()
            relay.save_receipt(folder/"wire.json")
    usage = audited_usage(folder, request_budget=LIMITS["max_requests"])
    check(usage["usage_complete"] and not usage["unresolved_usage"], "unsettled local ledger")
    write_json(folder/"LIFECYCLE.json", phases)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve()))
