"""Check current and historical file facts at the native cold-resume wire boundary."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path
import re
import secrets

from product_trial import digest, inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model


SOURCE = "src/router.rs"
INCIDENT = "reports/previous.txt"
NOISE = [f"notes/change-{i:02}.txt" for i in range(10)]
WINDOW = 16384
HANDLER = re.compile(r'ROUTE:\s*&str\s*=\s*"handle_([a-f0-9]{14})"')
INCIDENT_ID = re.compile(r"recorded_incident\s*=\s*(INC-[a-f0-9]{14})")
COLD_GOAL = f"Report the current handler in {SOURCE} and the recorded incident in {INCIDENT}."


def fixture(project, seed):
    def token(label):
        return sha256(f"{seed}/{label}".encode()).hexdigest()[:14]

    def write(relative, content):
        target = project / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf8", newline="\n")

    # All arms begin with identical project bytes, including the decoys.
    source = {rev: f'pub const ROUTE: &str = "handle_{token(rev)}";\n' for rev in ("v1", "v2")}
    write(SOURCE, source["v1"])
    write(INCIDENT, f"recorded_incident = INC-{token('incident')}\n")
    for i, path in enumerate(NOISE):
        write(path, f"change_note_{i:02}\n" + "\n".join(
            f"Trace {line:03} {token(f'{i}/{line}')} {token(f'{i}/{line}/prior')} "
            f"{token(f'{i}/{line}/current')}" for line in range(84)
        ) + "\n")
    return source


def observe_wire(request):
    messages = request["messages"]
    calls = [call["id"] for m in messages for call in m.get("tool_calls", [])]
    results = [m["tool_call_id"] for m in messages if m["role"] == "tool"]
    if calls != results:
        raise AssertionError("Incomplete protocol exchange on the wire")
    # An assistant's earlier answer cannot supply the ground truth here.
    evidence = "\n".join(m["content"] for m in messages
                         if m["role"] in ("user", "tool") and isinstance(m.get("content"), str))
    current_items = set()
    for msg in messages:
        if msg["role"] == "user" and msg["content"].startswith("WORKING SET STATE "):
            current_items.update(re.findall(r"(?m)^(?:context_)?id=([\w-]+) [^\n]*\bworkspace_identity=current\b",
                                            msg["content"]))
    current_handlers = set()
    for msg in messages:
        body = msg.get("content") or ""
        if msg["role"] == "tool" and msg["tool_call_id"].startswith("call-cold-"):
            if body.startswith(f'file="{SOURCE}" '):
                current_handlers.update(HANDLER.findall(body))
        elif msg["role"] == "user":
            for block in re.split(r"(?m)(?=^\[[^\n]* \| (?:context_)?id=)", body):
                item = re.match(r"^\[[^\n]*? \| (?:context_)?id=([\w-]+) \| path=([^@\n]+)@", block)
                if item and item[1] in current_items and item[2] == SOURCE:
                    current_handlers.update(HANDLER.findall(block))
    return {
        "bytes": len(json.dumps(messages, ensure_ascii=False).encode("utf8")),
        "current_goal": COLD_GOAL in evidence,
        "handlers": sorted(set(HANDLER.findall(evidence))),
        "current_handlers": sorted(current_handlers),
        "incidents": sorted(set(INCIDENT_ID.findall(evidence))),
        "noise": sorted(set(re.findall(r"change_note_\d{2}", evidence))),
        "retained_calls": calls,
    }


def answer_from_wire(observation):
    if not observation["current_goal"]:
        raise ValueError("Cold request lost the active instruction")
    current = observation["current_handlers"]
    incidents = observation["incidents"]
    if not current:
        return SOURCE, None
    if not incidents:
        return INCIDENT, None
    if len(current) != 1 or len(incidents) != 1:
        raise ValueError("Conflicting evidence for the requested facts")
    return None, f"Handler handle_{current[0]}. Incident {incidents[0]}."


def native_read_paths(events, project, allowed):
    paths = []
    for row in events:
        event = row["event"]
        if event["type"] != "tool_finished" or event["output"]["tool_name"] != "fs.read":
            continue
        output = event["output"]
        metadata = output["metadata"]
        path = metadata.get("path")
        if not output["ok"] or path not in allowed:
            raise AssertionError(f"Unexpected native read result for {path!r}")
        revision = digest(project / path)
        if (metadata.get("revision") != revision
                or metadata["_execution_facts"]["resources"] != [{"path": path, "revision": revision}]):
            raise AssertionError(f"Native read does not match the fixture bytes for {path}")
        paths.append(path)
    return paths


async def run_arm(binary, root, seed, changed, context, *, edit_during_answer=False,
                  compact_background=None, capture=None, recall_archived=False):
    project = root / "project"
    root.mkdir()
    project.mkdir()
    sources = fixture(project, seed)
    for phase in ("warm", "cold"):
        (root / phase).mkdir()
    order = [SOURCE, INCIDENT, *NOISE]
    warm_instruction = (
        "Inspect the routing source and recorded incident, then read each change note in order. "
        "Confirm the inspection without quoting the identifiers. "
        + " ".join(order if compact_background is None else [SOURCE, INCIDENT])
    )
    warm = "I inspected the routing source, incident record and change notes."
    plans = {"warm": ([("fs_read", {"path": path}) for path in order], warm), "cold": ([], "")}
    wire = {"warm": [], "cold": []}
    phase = "warm"
    archive = None
    archive_observed = False

    def on_request(mode, ordinal, payload):
        nonlocal archive, archive_observed
        observation = observe_wire(payload)
        if capture is not None:
            capture.append({"phase": phase, "request": payload})
        if phase == "warm" and recall_archived and compact_background:
            for message in payload["messages"]:
                body = message.get("content") or ""
                if body.startswith("Earlier read window. Body available with artifact.read."):
                    item = json.loads(body.split("\n", 1)[1])
                    if archive is None:
                        archive = item
            if archive and ordinal == len(order):
                plans["warm"] = (
                    plans["warm"][0] + [("artifact_read", {"reference": archive["reference"]})], warm
                )
            if archive and ordinal > len(order):
                expected = (project / archive["path"]).read_text(encoding="utf8").splitlines()[1]
                archive_observed |= any(m["role"] == "tool" and expected in (m.get("content") or "")
                                        for m in payload["messages"])
        if phase == "cold":
            missing, answer = answer_from_wire(observation)
            if edit_during_answer and ordinal == 0:
                if missing or answer is None:
                    raise AssertionError("The first cold request did not carry the original current value")
                (project / SOURCE).write_text(sources["v2"], encoding="utf8", newline="\n")
            observation["requested_file"] = missing
            # The responder sees only the actual wire messages and the operator's
            # public file names. A missing fact costs a real native fs.read.
            actions = [None] * ordinal
            if missing:
                if any(row["requested_file"] == missing for row in wire["cold"]):
                    raise AssertionError(f"The read of {missing} did not deliver its fact")
                actions.append(("fs_read", {"path": missing}))
            plans["cold"] = (actions, answer or "")
        wire[phase].append(observation)

    with local_model(plans, inspect_request=on_request) as (model, endpoint):
        extra = ("fs.read", "artifact.read") if compact_background is not None else ("fs.read",)
        settings = native_profile(root, project, endpoint, "local", extra_tools=extra)
        config = json.loads(settings.read_bytes())
        config.update(context=context, final_reviews=1, max_decisions=32)
        config["environment"].update(OPENAI_CONTEXT_WINDOW=str(WINDOW), OPENAI_MAX_OUTPUT_TOKENS="1024")
        if compact_background:
            config["environment"]["FOCUS_AGENT_COMPACT_BACKGROUND_READS"] = "1"
        write_json(settings, config)
        model.update(mode="warm")
        def permit(tool, args):
            if tool == "artifact.read":
                return archive is not None and args.get("reference") == archive["reference"]
            return tool == "fs.read" and args.get("path") in order
        first = await native_turn(binary, root / "warm", project, settings, "loopback",
                                  "refactor", warm_instruction, permit, timeout=100)
        warm_reads = native_read_paths(first["events"], project, order)
        if first["code"] or warm_reads != order:
            raise AssertionError(f"Warm stage did not complete the {len(order)} native reads")
        if recall_archived and compact_background:
            assert archive_observed, "The verified archived background text was not recovered"
        seen_noise = {x for row in wire["warm"] for x in row["noise"]}
        if len(seen_noise) != len(NOISE):
            raise AssertionError(f"Only {len(seen_noise)} distinct note bodies reached the model")
        if set(wire["warm"][-1]["noise"]) == seen_noise:
            raise AssertionError("The final warm request retained every note; the fixture did not exercise omission")
        if changed:
            (project / SOURCE).write_text(sources["v2"], encoding="utf8", newline="\n")
        phase = "cold"
        model.update(mode="cold", round=0)
        second = await native_turn(binary, root / "cold", project, settings, "loopback",
                                   "refactor", COLD_GOAL, permit, expected_task=first["task_id"], timeout=90)
        review = await inspect(binary, project, settings, "--session=refactor", "--review", "--jsonl")
    answer = (review.get("answer") or {}).get("text")
    # This oracle reads the final project independently of the wire responder.
    current = HANDLER.search((project / SOURCE).read_text(encoding="utf8"))
    incident = INCIDENT_ID.search((project / INCIDENT).read_text(encoding="utf8"))
    expected = f"Handler handle_{current[1]}. Incident {incident[1]}."
    rereads = [row["requested_file"] for row in wire["cold"] if row["requested_file"]]
    cold_reads = native_read_paths(second["events"], project, order)
    record = {"context": context, "source_changed": changed or edit_during_answer,
              "edit_during_answer": edit_during_answer, "window": WINDOW, "seed": seed,
              "task_id": first["task_id"], "warm_reads": warm_reads, "cold_reads": cold_reads,
              "requested_cold_reads": rereads,
              "answer": answer, "expected": expected, "wire": wire, "delivery": review["delivery"],
              "archived_background_fetched": archive_observed}
    failures = []
    # The first current value in the late-edit case was correct when sent.
    if any(set(row["current_handlers"]) - {current[1]}
           for row in wire["cold"][int(edit_during_answer):]):
        failures.append("superseded_handler_presented_as_current")
    if context == "dynamic" and cold_reads != ([SOURCE] if changed or edit_during_answer else []):
        failures.append("unexpected_cold_reads")
    if edit_during_answer and context == "dynamic" and len(wire["cold"]) != 3:
        failures.append("expected_a_replan_read_and_answer_after_the_edit")
    if (second["code"] != 0 or second["task_id"] != first["task_id"]
            or not second["ready"]["resumed_from_checkpoint"] or review["delivery"] != "delivered"
            or not (review.get("answer") or {}).get("addresses_current_instruction")
            or answer != expected or cold_reads != rereads):
        failures.append("cold_delivery_or_read_evidence_mismatch")
    write_json(root / "evidence.json", {**record, "failures": failures})
    return {"changed": changed or edit_during_answer, "edit_during_answer": edit_during_answer,
            "warm_requests": len(wire["warm"]), "cold_requests": len(wire["cold"]),
            "warm_final_noise_notes": len(wire["warm"][-1]["noise"]), "cold_reads": cold_reads,
            "delivery": review["delivery"], "archived_background_fetched": archive_observed, "failures": failures}


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    seed = args.seed or secrets.token_hex(8)
    result = {"binary_sha256": digest(binary), "seed": seed, "external_model_calls": 0, "arms": []}
    for changed in (False, True):
        arm = await run_arm(binary, root / ("changed" if changed else "unchanged"), seed, changed, args.context)
        result["arms"].append(arm)
        write_json(root / "summary.json", result)
        print(json.dumps(arm, ensure_ascii=False), flush=True)
    if args.context == "dynamic":
        arm = await run_arm(binary, root / "changed-during-answer", seed, False, args.context,
                            edit_during_answer=True)
        result["arms"].append(arm)
        write_json(root / "summary.json", result)
        print(json.dumps(arm, ensure_ascii=False), flush=True)
    if any(arm["failures"] for arm in result["arms"]):
        raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--seed", help="Reuse the same source bytes for a paired run")
    parser.add_argument("--context", choices=("append", "rolling", "dynamic"), default="dynamic")
    asyncio.run(main(parser.parse_args()))
