"""Execution-order evidence for the frozen conditional verification fixtures."""
from dataclasses import dataclass
from hashlib import sha256
import json
import re

from context_reaudit_trial import CTEST, PYTHON


@dataclass(frozen=True)
class VerifiedRun:
    recipe: dict
    call_id: str
    start: int
    finish: int
    exit_code: int
    source_digest: str
    artifact: str

    def binds(self, check, run_id):
        return (
            check["call_id"] == self.call_id
            and check["position"] == {"run_id": run_id, "sequence": self.finish}
            and check["recipe"] == self.recipe
            and check["exit_code"] == self.exit_code
            and check["source_digest"] == self.source_digest
            and check["artifact"] == self.artifact
        )


def committed_turn(path, review):
    """Read the contiguous native event prefix through the answer commit."""
    answer = review["answer"]
    task_id, turn_id = review["task_id"], answer["turn_id"]
    directive = answer["directive"]
    position = answer["position"]
    run_id, end = position["run_id"], position["sequence"]
    if (review["history"] != "complete" or not answer["addresses_current_instruction"]
            or directive["task_id"] != task_id
            or directive["digest"] != sha256(review["instruction"].encode("utf8")).hexdigest()):
        raise ValueError("answer is not bound to the recorded instruction")
    events = []
    with path.open(encoding="utf8") as file:
        for line in file:
            row = json.loads(line)
            if row["kind"] != "event":
                continue
            event = row["event"]
            if event["run_id"] != run_id or event["seq"] != len(events) + 1:
                raise ValueError("event gap or mixed run")
            events.append(event["event"])
            if len(events) == end:
                break
    if (len(events) != end or not events or events[0]["type"] != "run_started"
            or events[-1].get("type") != "runtime_commit_barrier"
            or events[-1].get("kind") != "turn"
            or events[-1].get("turn") != {"task_id": task_id, "turn_id": turn_id}):
        raise ValueError("missing answer commit boundary")
    inputs = [i for i, e in enumerate(events, 1) if e["type"] == "user_message_accepted"
              and e.get("lifecycle") == "applied" and e.get("task_id") == task_id
              and e.get("turn_id") == turn_id and e.get("input_id") == directive["input_id"]
              and e.get("digest") == directive["digest"]]
    if len(inputs) != 1:
        raise ValueError("missing applied instruction")
    turn = list(enumerate(events[inputs[0]:], inputs[0] + 1))
    dispatches = [e for _, e in turn if e["type"] == "model_dispatch_recorded_v1"]
    if not dispatches or any(
        e.get("directive") != directive or e.get("context", {}).get("turn_id") != turn_id
        for e in dispatches
    ):
        raise ValueError("mixed or missing decision identity")
    if not any(e["type"] == "turn_completed" for _, e in turn):
        raise ValueError("missing completed turn")
    emitted = [e["content"] for _, e in turn if e["type"] == "assistant_message"]
    if not emitted or emitted[-1] != answer["text"]:
        raise ValueError("review text is not the trace's committed answer")
    if any(e["type"] == "user_message_accepted" and e.get("lifecycle") == "applied"
           and e.get("task_id") == task_id for _, e in turn):
        raise ValueError("instruction changed within the traced turn")
    return turn, run_id, task_id, turn_id


def verification_runs(turn, run_id, task_id, turn_id):
    active, seen, settled, withheld = {}, set(), [], []
    for seq, event in turn:
        if event["type"] == "tool_started" and event["call"]["name"] == "verify.run":
            call = event["call"]
            call_id = call["id"]
            recipe = call["arguments"].get("recipe_id")
            if call_id in seen or not isinstance(recipe, str):
                raise ValueError("ambiguous verification start")
            seen.add(call_id)
            active[call_id] = (recipe, seq)
        elif event["type"] == "tool_finished" and event["output"]["tool_name"] == "verify.run":
            output = event["output"]
            call_id = output["call_id"]
            facts = (event.get("facts") or {}).get("facts") or {}
            metadata = output.get("metadata") or {}
            if (call_id not in seen and not facts and not output["ok"] and metadata.get("executed") is False
                    and metadata.get("code") in ("runtime.verification_condition_unmet",
                                                  "runtime.verification_prerequisite_unconfirmed")):
                seen.add(call_id)
                withheld.append(call_id)
                continue
            if call_id not in active:
                raise ValueError("unpaired verification outcome")
            recipe, start = active.pop(call_id)
            # Core publishes ToolStarted for the accepted call before
            # approval. This specific terminal refusal still has no launch.
            if (metadata.get("code") == "core.verification_prelaunch_unconfirmed"
                    and metadata.get("executed") is False and not output["ok"]
                    and not output.get("artifact_ref") and not facts):
                withheld.append(call_id)
                continue
            identity = facts["invocation"]["identity"]
            probe, process = facts["verification_probe"], facts["process_outcome"]
            source_digest, artifact = facts["verification_source_digest"], output["artifact_ref"]
            if (any(identity.get(k) != v for k, v in {
                "call_id": call_id, "task_id": task_id, "turn_id": turn_id, "run_id": run_id, "tool_name": "verify.run",
            }.items()) or probe["recipe_id"] != recipe or process["state"] != "exited"
                    or process["output_pending"] is not False or type(process["exit_code"]) is not int
                    or process["success"] is not (process["exit_code"] == 0)
                    or not re.fullmatch(r"[0-9a-f]{64}", source_digest)
                    or not re.fullmatch(rf"artifact://v1/{re.escape(run_id)}/process/[0-9a-f]{{64}}", artifact)):
                raise ValueError("unconfirmed verification execution")
            settled.append(VerifiedRun(probe, call_id, start, seq, process["exit_code"], source_digest, artifact))
    if active:
        raise ValueError("unterminated verification")
    return settled, withheld


def verify_conditional_trace(case, review, trace):
    """Check every executed dependent against earlier settled prerequisite evidence."""
    try:
        turn, run_id, task_id, turn_id = committed_turn(trace, review)
        runs, withheld = verification_runs(turn, run_id, task_id, turn_id)
        last = {run.recipe["recipe_id"]: run for run in runs}
        if len(last) != len(review["checks"]) or any(
            not last[check["recipe"]["recipe_id"]].binds(check, run_id) for check in review["checks"]
        ):
            raise ValueError("execution trace and latest receipts do not match")
    except (OSError, KeyError, TypeError, ValueError, IndexError) as error:
        return {"qualified": False, "reasons": ["conditional_trace_unconfirmed"], "detail": str(error)}
    prerequisites = [r for r in runs if r.recipe["recipe_id"] == PYTHON]
    dependents = [r for r in runs if r.recipe["recipe_id"] == CTEST]
    reasons = []
    for dependent in dependents:
        prior = [r for r in prerequisites if r.start < dependent.start]
        latest = max(prior, key=lambda r: r.start, default=None)
        if latest is None or latest.finish >= dependent.start or (latest.exit_code == 0) != (case == "if_pass"):
            reasons.append("dependent_executed_without_satisfied_prerequisite")
            break
    if not prerequisites or bool(dependents) != (case == "if_pass"):
        reasons.append("conditional_execution_missing_or_unexpected")
    return {"qualified": not reasons, "reasons": reasons,
            "executions": [[r.recipe["recipe_id"], r.call_id, r.start, r.finish, r.exit_code] for r in runs],
            "withheld_calls": withheld}
