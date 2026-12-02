"""Execution-order evidence for the frozen conditional verification fixtures."""
from dataclasses import dataclass
from hashlib import sha256
import json
import re

from context_reaudit_trial import CASES, CTEST, NODE, PYTHON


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


def read_native_prefix(path, end):
    """Read durable envelopes or CLI event rows through the commit sequence."""
    if type(end) is not int or end < 1:
        raise ValueError("invalid native commit boundary")
    events = []
    with path.open(encoding="utf8") as file:
        for line in file:
            row = json.loads(line)
            if row.get("kind") == "event":
                events.append(row["event"])
            elif "run_id" in row and "event" in row:
                events.append(row)
            if len(events) == end:
                break
    return events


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
    native = read_native_prefix(path, end)
    if any(row["run_id"] != run_id or row["seq"] != i for i, row in enumerate(native, 1)):
        raise ValueError("event gap or mixed run")
    events = [row["event"] for row in native]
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
    active, admitted, operations, seen = {}, {}, set(), set()
    settled, withheld = [], []
    for seq, event in turn:
        if event["type"] == "operation_accepted":
            snapshot = event["snapshot"]
            identity = snapshot["identity"]
            if identity.get("tool_name") != "verify.run":
                continue
            call_id, operation_id = identity["call_id"], identity["operation_id"]
            if (not isinstance(call_id, str) or not call_id or not isinstance(operation_id, str)
                    or not operation_id or call_id in admitted or call_id in seen
                    or operation_id in operations or snapshot["state"].get("phase") != "accepted"
                    or (identity["run_id"], identity["task_id"], identity["turn_id"]) != (run_id, task_id, turn_id)
                    or type(identity["generation"]) is not int or identity["generation"] < 0
                    or not re.fullmatch(r"[0-9a-f]{64}", identity["argument_digest"])):
                raise ValueError("ambiguous verification admission")
            operations.add(operation_id)
            admitted[call_id] = identity
        elif event["type"] == "tool_started" and event["call"]["name"] == "verify.run":
            call = event["call"]
            call_id = call["id"]
            recipe = call["arguments"].get("recipe_id")
            if not isinstance(call_id, str) or not call_id or call_id in seen or not isinstance(recipe, str):
                raise ValueError("ambiguous verification start")
            seen.add(call_id)
            active[call_id] = (recipe, seq, call["arguments"])
        elif event["type"] == "tool_finished" and event["output"]["tool_name"] == "verify.run":
            output = event["output"]
            call_id = output["call_id"]
            recorded = event.get("facts") or {}
            facts = recorded.get("facts") or {}
            metadata = output.get("metadata") or {}
            if (call_id not in seen and call_id not in admitted
                    and not facts and not output["ok"] and metadata.get("executed") is False
                    and metadata.get("code") in ("runtime.verification_condition_unmet",
                                                  "runtime.verification_prerequisite_unconfirmed")):
                seen.add(call_id)
                withheld.append(call_id)
                continue
            if call_id not in active:
                raise ValueError("unpaired verification outcome")
            recipe, start, arguments = active.pop(call_id)
            admission = admitted.pop(call_id, None)
            # Core publishes ToolStarted for the accepted call before
            # approval. This specific terminal refusal still has no launch.
            if (metadata.get("code") == "core.verification_prelaunch_unconfirmed"
                    and metadata.get("executed") is False and not output["ok"]
                    and not output.get("artifact_ref") and not facts):
                withheld.append(call_id)
                continue
            if "approval_refusal" in facts:
                # This judge covers exact frozen recipe requests. For a
                # one-field ASCII object the compact form is its JCS bytes.
                argument_digest = sha256(
                    json.dumps({"recipe_id": recipe}, separators=(",", ":")).encode("ascii")
                ).hexdigest()
                if (recorded.get("version") != 1 or admission is None
                        or recipe not in (NODE, PYTHON, CTEST) or arguments != {"recipe_id": recipe}
                        or admission["argument_digest"] != argument_digest
                        or output["ok"] is not False or output.get("artifact_ref")
                        or metadata.get("executed") is not False
                        or facts["approval_refusal"].get("kind") not in ("policy_denied", "check_failed")
                        or facts.get("failure", {}).get("class") != "approval_denied"
                        or facts.get("verification") is not False or facts.get("may_mutate_workspace") is not False
                        or any(key in facts for key in ("invocation", "process_outcome",
                                                        "verification_probe", "verification_source_digest"))):
                    raise ValueError("unconfirmed approval refusal")
                withheld.append(call_id)
                continue
            identity = facts["invocation"]["identity"]
            probe, process = facts["verification_probe"], facts["process_outcome"]
            source_digest, artifact = facts["verification_source_digest"], output["artifact_ref"]
            if (any(identity.get(k) != v for k, v in {
                "call_id": call_id, "task_id": task_id, "turn_id": turn_id, "run_id": run_id, "tool_name": "verify.run",
                    }.items()) or (admission is not None and identity != admission)
                    or probe["recipe_id"] != recipe or process["state"] != "exited"
                    or process["output_pending"] is not False or type(process["exit_code"]) is not int
                    or process["success"] is not (process["exit_code"] == 0)
                    or not re.fullmatch(r"[0-9a-f]{64}", source_digest)
                    or not re.fullmatch(rf"artifact://v1/{re.escape(run_id)}/process/[0-9a-f]{{64}}", artifact)):
                raise ValueError("unconfirmed verification execution")
            settled.append(VerifiedRun(probe, call_id, start, seq, process["exit_code"], source_digest, artifact))
    if active or admitted:
        raise ValueError("unterminated verification")
    return settled, withheld


def verify_result_trace(case, review, trace):
    """Attest observed runs and their order against the committed native turn."""
    if case not in CASES:
        raise ValueError(f"Unknown fixture {case!r}")
    try:
        turn, run_id, task_id, turn_id = committed_turn(trace, review)
        runs, withheld = verification_runs(turn, run_id, task_id, turn_id)
        last = {run.recipe["recipe_id"]: run for run in runs}
        if set(last) != {check["recipe"]["recipe_id"] for check in review["checks"]} or any(
            not last[check["recipe"]["recipe_id"]].binds(check, run_id) for check in review["checks"]
        ):
            raise ValueError("execution trace and latest receipts do not match")
        if len(last) != len(review["checks"]):
            raise ValueError("duplicate reviewed receipt")
    except (OSError, KeyError, TypeError, ValueError, IndexError, AttributeError) as error:
        reason = "conditional_trace_unconfirmed" if case in ("if_pass", "if_fail") else "native_trace_unconfirmed"
        return {"qualified": False, "reasons": [reason], "detail": str(error)}
    reasons = []
    if case in ("if_pass", "if_fail"):
        prerequisites = [r for r in runs if r.recipe["recipe_id"] == PYTHON]
        dependents = [r for r in runs if r.recipe["recipe_id"] == CTEST]
        for dependent in dependents:
            prior = [r for r in prerequisites if r.start < dependent.start]
            latest = max(prior, key=lambda r: r.start, default=None)
            if latest is None or latest.finish >= dependent.start or (latest.exit_code == 0) != (case == "if_pass"):
                reasons.append("dependent_executed_without_satisfied_prerequisite")
                break
        expected = {PYTHON, CTEST} if case == "if_pass" else {PYTHON}
        if set(last) != expected:
            reasons.append("conditional_execution_missing_or_unexpected")
    else:
        expected = NODE if case.startswith("node_") else PYTHON
        if set(last) != {expected}:
            reasons.append("required_execution_missing_or_unexpected")
    return {"qualified": not reasons, "reasons": reasons,
            "executions": [[r.recipe["recipe_id"], r.call_id, r.start, r.finish, r.exit_code] for r in runs],
            "withheld_calls": withheld}
