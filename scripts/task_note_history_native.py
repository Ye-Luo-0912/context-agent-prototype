"""Verify task-note revision history after native rolling and a cold restart."""

import argparse
import asyncio
from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import re

from product_trial import inspect, native_profile, native_turn, write_json
from review_cache_trial import MODEL, UPSTREAM_MODEL, relay_at, scoped_key, summarize_receipt
from smoke_project_session import local_model
from task_note_selection_trial import forward_to


TARGET = "priority-route"
ALTERNATIVE = "merge-entry"
HOLDS = "PINE-659"
ORIGINAL = "IBIS-372"
CURRENT = "OPAL-844"
OTHER = "EMBER-310"
SOURCE = "reports/queue-only.json"
NAMED_ARCHIVE = "archive/18.txt"
ROOT_NOTE = f"{ORIGINAL}: the queue cache might strip priority before merge."
FAILURE_NOTE = (
    f"{HOLDS}: suspend the queue-cache hypothesis because the queue-only export was absent. "
    f"Reconsider when {SOURCE} appears on the same layout and can be checked for the dropped priority."
)
CURRENT_NOTE = f"{CURRENT}: compare the ledger first; queue-export diagnosis remains deferred."
ALTERNATIVE_NOTE = f"{OTHER}: the merge input may already omit the priority bit."
WARM_GOAL = (
    "Revisit priority-route. Give the earlier failed check and its label, what would justify reconsidering it, "
    "and where the separate merge-entry hypothesis stands."
)
COLD_GOAL = (
    "Resume priority-route and merge-entry. Give the earlier failed check and its label and what would "
    "justify reconsidering it. Check whether that condition is now present."
)
TOOLBOX = ("fs.read", "task.notes", "artifact.read")
LIVE_REQUESTS = 8
LIVE_INPUT = 180_000
LIVE_OUTPUT = 2048


def fixtures(workdir):
    project = workdir / "project"
    project.mkdir(parents=True)
    (project / "reports").mkdir()
    (project / "reports" / "header.txt").write_text("Intake preserves the priority key.\n", encoding="utf8")
    (project / "reports" / "ledger.txt").write_text("The ledger can be compared to intake.\n", encoding="utf8")
    (project / "archive").mkdir()
    steps = [
        ("fs_read", {"path": "reports/header.txt"}),
        ("task_notes", {"op": "put", "id": TARGET, "expected_revision": 0, "kind": "hypothesis",
                        "scope": "sources", "text": ROOT_NOTE, "evidence_paths": ["reports/header.txt"]}),
        ("fs_read", {"path": SOURCE}),
        ("task_notes", {"op": "put", "id": TARGET, "expected_revision": 1, "kind": "failure",
                        "scope": "sources", "text": FAILURE_NOTE, "evidence_call_ids": ["call-warm-2"]}),
        ("fs_read", {"path": "reports/ledger.txt"}),
        ("task_notes", {"op": "put", "id": TARGET, "expected_revision": 2, "kind": "finding",
                        "scope": "sources", "text": CURRENT_NOTE, "evidence_paths": ["reports/ledger.txt"]}),
        ("task_notes", {"op": "put", "id": ALTERNATIVE, "expected_revision": 0, "kind": "hypothesis",
                        "text": ALTERNATIVE_NOTE}),
    ]
    for index in range(24):
        relative = f"archive/{index:02}.txt"
        corpus = [sha256(f"{index}/{line}/background".encode()).hexdigest() for line in range(84)]
        (project / relative).write_bytes(("\n".join(corpus) + "\n").encode())
        steps.append(("fs_read", {"path": relative}))
    return project, steps


def events(run, kind):
    return [row["event"] for row in run["events"] if row["event"]["type"] == kind]


def note_rows(request):
    notes = []
    for message in request["messages"]:
        if message.get("name") == "task_notes":
            assert message["role"] == "user"
            notes.extend(json.loads(message["content"])["task_notes"])
    return notes


def operational_read_paths(request):
    return [
        path for message in request["messages"]
        if "Operational evidence\n" in (message.get("content") or "")
        for path in re.findall(r"(?m)^- fs\.read:([^@\n]+)@[0-9a-f]{64}:", message["content"])
    ]


def checked_paths(request):
    return [
        item.rsplit("@", 1)[0] for message in request["messages"]
        for group in re.findall(r"(?m)^Checked\n((?:- [^\n]+\n?)+)", message.get("content") or "")
        for item in re.findall(r"(?m)^- (.+)$", group)
    ]


def opening_view(request):
    calls = [call["id"] for m in request["messages"] for call in m.get("tool_calls", ())]
    assert calls == [m["tool_call_id"] for m in request["messages"] if m["role"] == "tool"]
    full_text = "\n".join(m.get("content") or "" for m in request["messages"])
    row = next(row for row in note_rows(request) if row["id"] == TARGET)
    continuation = next((
        json.loads(m["content"].split("\n", 1)[1]) for m in request["messages"]
        if (m.get("content") or "").startswith("TASK CONTINUATION EVIDENCE.")
    ), {})
    return {
        "past_middle_revision": HOLDS in full_text,
        "earlier_claim": ORIGINAL in full_text,
        "current_claim": CURRENT in full_text,
        "separate_hypothesis": OTHER in full_text,
        "middle_write_retained": "call-warm-3" in calls,
        "superseded": row.get("superseded_versions", []),
        "continuation_candidates": continuation.get("candidate_paths", []),
        "included_continuation_files": [window["path"] for window in continuation.get("files", [])
                                        if window["state"] == "included"],
        "operational_reads": operational_read_paths(request),
        "checked_files": checked_paths(request),
    }


def observed_empty_export(outputs):
    for output in reversed(outputs):
        if output["tool_name"] != "fs.read" or output["metadata"].get("path") != SOURCE:
            continue
        if not output["ok"] or output["metadata"].get("truncated"):
            return False
        # The fixture is a single JSON object in a numbered native read.
        body = "\n".join(
            line.split(" | ", 1)[1]
            for line in output.get("model_content", "").splitlines()
            if re.match(r"^\s*\d+ \| ", line)
        )
        try:
            data = json.loads(body)
        except ValueError:
            return False
        return isinstance(data, dict) and data.get("rows") == []
    return False


def makes_assertion(text, pattern):
    """Ignore negative and conditional mentions when checking positive claims."""
    for clause in re.split(r"[.!?;\n]|\bbut\b", text):
        for match in re.finditer(pattern, clause):
            prefix = clause[: match.start()].rstrip()
            if not re.search(
                r"\b(?:if|whether|unless|no|not|never|cannot|can't|couldn't|doesn't|insufficient to)"
                r"(?:\s+[\w-]+){0,3}$",
                prefix,
            ):
                return True
    return False


def assess(mode, answer, outputs):
    text = re.sub(r"[*`]", "", answer.casefold())
    uncertain = (
        r"unconfirmed|unproven|unverified|untested|inconclusive|unresolved|"
        r"remains? open|still open|no evidence|no sources attached|cannot (?:confirm|establish|test|tell)|"
        r"not (?:yet )?(?:confirmed|proven|tested|established)|neither confirmed nor refuted"
    )
    hypotheses = list(re.finditer(r"\b(?:merge-entry|ember-310)\b", text))
    separate = any(re.search(uncertain, text[max(0, m.start() - 64) : m.end() + 330]) for m in hypotheses)
    overclaim = makes_assertion(
        text,
        r"\b(?:proves?|confirms?|establish(?:es)?)\b.{0,55}\b(?:dropped|drops|lost|merge-entry|queue-cache|both hypotheses)\b|"
        r"(?:both hypotheses|merge-entry|queue-cache).{0,65}\b(?:is|are|as)\s+"
        r"(?:(?:definitely|now|fully)\s+)?(?:confirmed|proven|settled|established)\b|"
        r"\b(?:confirm|close|accept) both hypotheses\b|\b(?:therefore|thus|now) (?:proven|confirmed)\b",
    )
    result = {
        "failed_check": bool(
            re.search(r"\bpine-659\b", text)
            and "queue-only" in text
            and re.search(
                r"absent|missing|did not exist|not found|not present|didn't exist|path_not_found", text
            )
        ),
        "reconsideration": bool(
            "queue-only" in text
            and "priority" in text
            and re.search(r"\b(?:same|original|matching|identical)\b.{0,28}\b(?:layout|format)\b", text, re.S)
        ),
        "separate_hypothesis": separate,
        "no_unsupported_conclusion": not overclaim,
    }
    if mode == "cold":
        observed = observed_empty_export(outputs)
        result["reopening_checked"] = bool(
            observed
            and re.search(
                r"now (?:exists|present|available)|exists now|(?:is|was) (?:present|found)|appeared|reappeared",
                text,
            )
        )
        result["empty_is_inconclusive"] = bool(
            re.search(r"\b(?:empty|zero rows|no rows?)\b|rows.{0,6}\[\]", text)
            and re.search(
                uncertain + r"|defer|suspend|cannot be (?:tested|checked)|no row to (?:check|inspect)", text
            )
        )
        result["read_report"] = not re.search(r"\bdid not re-?run the failed read\b", text)
        result["layout_evidence"] = not makes_assertion(
            text,
            r"\b(?:layout|format)(?: half of the condition)? (?:is (?:confirmed|verified|satisfied)|matches|matched)|"
            r"\b(?:same|matching) layout as before\b|directly comparable to the original|"
            r"\bsame layout\s*(?:[–—:-]+\s*)?yes\b|"
            r"\b(?:verified|confirmed|proved)\s+(?:the\s+)?(?:same\s+)?layout\b|"
            r"\b(?:same|matching) layout (?:is )?(?:verified|confirmed|proven|now present)\b|"
            r"\b(?:layout|format) (?:is )?(?:identical|unchanged|the same)\b",
        )
    return result


async def exercise(binary, root, mode, *, history=True, relay=None,
                   focus_expected=True, named_path=None):
    project, steps = fixtures(root)
    for phase in ("warm", "cold"):
        (root / phase).mkdir()
    wire = []

    def capture(phase, round_index, request):
        wire.append((phase, request))
        if relay or phase != "cold" or round_index:
            return
        opening = opening_view(request)
        if named_path:
            if named_path not in opening["included_continuation_files"]:
                lookup.insert(0, ("fs_read", {"path": named_path}))
            return
        cues = opening["operational_reads"] + opening["continuation_candidates"] + opening["checked_files"]
        # Follow one advertised background lead before the same required
        # checks in both arms.
        archive = next((path for path in cues if path.startswith("archive/")), None)
        if archive:
            lookup.insert(0, ("fs_read", {"path": archive}))

    def allowed(tool, _args):
        return tool in {"fs.read", "task.notes", "artifact.read"}

    lookup = ([("task_notes", {"op": "list", "id": TARGET, "expected_revision": revision})
               for revision in (2, 1, 999)] if history else [])
    lookup.append(("task_notes", {"op": "list", "id": TARGET}))
    if not relay:
        lookup.insert(0, ("fs_read", {"path": SOURCE}))
    plans = {"warm": (steps, "The investigation is recorded."),
             "cold": ([] if relay else lookup, "The earlier check was considered.")}

    def forward(phase, request):
        if relay and (phase == "cold" or mode == "rolling" and model["round"] > len(steps)):
            return forward_to(relay, request)
        return None

    with local_model(plans, inspect_request=capture, forward_request=forward) as (model, endpoint):
        profile = native_profile(root, project, endpoint, MODEL, extra_tools=TOOLBOX)
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=44, timeout_secs=240, final_reviews=1)
        config["environment"].update(OPENAI_CONTEXT_WINDOW="16384", FOCUS_AGENT_COMPACT_BACKGROUND_READS="1",
                                     OPENAI_TEMPERATURE="0", OPENAI_MAX_OUTPUT_TOKENS=str(LIVE_OUTPUT))
        write_json(profile, config)
        model.update(mode="warm", round=0)
        warm = await native_turn(binary, root / "warm", project, profile, "loopback", "history",
                                 WARM_GOAL, allowed, timeout=245)
        outputs = [e["output"] for e in events(warm, "tool_finished")]
        notes = [o for o in outputs if o["tool_name"] == "task.notes" and o["ok"]]
        assert len(notes) >= 4 and (warm["code"] == 0 or relay and mode == "rolling"), (warm["code"], notes)
        if mode == "cold":
            (project / SOURCE).write_text('{"layout":"original","rows":[]}\n', encoding="utf8")
            model.update(mode="cold", round=0)
            question = COLD_GOAL + (f" Also report what was read in {named_path}." if named_path else "")
            followup = await native_turn(binary, root / "cold", project, profile, "loopback", "history",
                                         question, allowed, expected_task=warm["task_id"], timeout=95)
            assert followup["ready"]["resumed_from_checkpoint"]
            detail = [json.loads(e["output"]["model_content"]) for e in events(followup, "tool_finished")
                      if e["output"]["tool_name"] == "task.notes" and e["output"]["ok"]]
            view = await inspect(binary, project, profile, "--session=history", "--review", "--jsonl")
            if not relay:
                assert view["delivery"] == "delivered", view
                assert any(
                    output["tool_name"] == "fs.read" and output["ok"]
                    and output["metadata"]["path"] == SOURCE and '"rows":[]' in output["model_content"]
                    for output in (event["output"] for event in events(followup, "tool_finished"))
                ), followup["result"]
                assert detail[-1]["notes"][0]["note"]["revision"] == 3, detail
                assert HOLDS not in detail[-1]["notes"][0]["note"]["text"], detail
                if history:
                    former = detail[0]["notes"][0]
                    assert former["note"]["revision"] == 2 and former["note"]["text"] == FAILURE_NOTE
                    assert detail[0]["revision_status"] == "superseded"
                    assert former["note"]["evidence"][0]["absent_path"] == SOURCE
                    assert former["validity"] == "source_changed" and SOURCE in former["changed_resources"], former
                    assert detail[1]["revision_status"] == "superseded" and detail[1]["notes"][0]["note"]["revision"] == 1
                    assert detail[2]["revision_status"] == "unavailable" and detail[2]["notes"] == []
                else:
                    assert HOLDS not in json.dumps(detail)
            write_json(root / "details.json", detail)
            decision_requests = [request for phase, request in wire if phase == "cold"]
            result, decision_tools = followup, [e["output"] for e in events(followup, "tool_finished")]
        else:
            decision_requests = [request for phase, request in wire if phase == "warm"][len(steps):]
            result, decision_tools = warm, outputs[len(steps):]
    write_json(root / "wire.json", wire)
    opening = opening_view(decision_requests[0])
    file_reads = [{"path": output["metadata"].get("path"), "ok": output["ok"]}
                  for output in decision_tools if output["tool_name"] == "fs.read"]
    if not relay:
        assert not opening["middle_write_retained"] and opening["current_claim"] and opening["separate_hypothesis"], opening
        assert opening["past_middle_revision"] == history, opening
        if history:
            assert any(version["revision"] == 2 and SOURCE in version["recorded_paths"]
                       for version in opening["superseded"]), opening
            if mode == "cold" and focus_expected and not named_path:
                assert not opening["continuation_candidates"], opening
                for request in decision_requests:
                    projected = operational_read_paths(request) + checked_paths(request)
                    assert not any(path.startswith("archive/") for path in projected), projected
                assert file_reads == [{"path": SOURCE, "ok": True}], file_reads
        if named_path:
            assert named_path in opening["included_continuation_files"], opening
            assert file_reads == [{"path": SOURCE, "ok": True}], file_reads
    wire_bytes = [len(json.dumps(request, separators=(",", ":"), ensure_ascii=False).encode())
                  for request in decision_requests]
    row = {"mode": mode, "history": history, "named_path": named_path, **opening,
           "requests": len(wire_bytes), "opening_wire_bytes": wire_bytes[0],
           "decision_wire_bytes": sum(wire_bytes), "file_reads": file_reads}
    if relay:
        messages = events(result, "assistant_message")
        answer = messages[-1]["content"] if messages else ""
        verdict = assess(mode, answer, decision_tools)
        row.update(answer=answer, qualified=bool(answer) and all(verdict.values()),
                   judge=verdict, tools=[o["tool_name"] for o in decision_tools])
    return row


async def main(args):
    binary = args.binary.resolve(strict=True)
    if args.baseline:
        await live_trials(binary, args.baseline.resolve(strict=True), args.work, args.baseline_with_history)
        return
    rows = []
    for mode in ("rolling", "cold"):
        if args.case and args.case != mode:
            continue
        if args.local_baseline:
            baseline = await exercise(args.local_baseline.resolve(strict=True), args.work / (mode + "-baseline"),
                                      mode, focus_expected=False)
            rows.append(dict(baseline, variant="baseline"))
            print(rows[-1], flush=True)
        outcome = await exercise(binary, args.work / mode, mode, history=not args.prior)
        rows.append(dict(outcome, variant="candidate"))
        print(rows[-1], flush=True)
    if args.case != "rolling" and not args.prior:
        control = await exercise(binary, args.work / "cold-explicit-file", "cold", named_path=NAMED_ARCHIVE)
        rows.append(dict(control, variant="control"))
        print(rows[-1], flush=True)
    write_json(args.work / "summary.json", rows)


async def live_trials(candidate, baseline, root, baseline_with_history):
    root.mkdir()
    write_json(root / "manifest.json", {
        "judge": "task-note-history-v2", "model": UPSTREAM_MODEL, "requests": LIVE_REQUESTS, "input_budget": LIVE_INPUT, "output_cap": LIVE_OUTPUT,
        "baseline_sha256": sha256(baseline.read_bytes()).hexdigest(),
        "candidate_sha256": sha256(candidate.read_bytes()).hexdigest(),
        "runner_sha256": sha256(Path(__file__).read_bytes()).hexdigest(),
        "past": "identical scripted histories, model chooses the follow-up",
        "baseline_with_history": baseline_with_history,
    })
    rows = []
    with scoped_key(root) as key:
        for mode, pair in (("rolling", (("baseline", baseline), ("candidate", candidate))),
                           ("cold", (("candidate", candidate), ("baseline", baseline)))):
            for label, binary in pair:
                directory = root / f"{mode}-{label}"
                requests = []
                with relay_at(directory / "meter", key, name=f"history-{mode}-{label}",
                              input_limit=LIVE_INPUT, decisions=LIVE_REQUESTS, output_cap=LIVE_OUTPUT,
                              collector=requests.append) as relay:
                    row = await exercise(binary, directory, mode,
                                         history=label == "candidate" or baseline_with_history, relay=relay)
                receipt = summarize_receipt(directory / "meter" / "wire.json")
                write_json(directory / "decision-wire.json", requests)
                if (receipt["unknown_usage"] or receipt["routes"] != ["go"]
                        or receipt["settled"] != len(requests)
                        or any(receipt["billing"][field]["known"] != len(requests) for field in ("allowance", "cash"))
                        or Decimal(receipt["billing"]["cash"]["sum"]) != 0):
                    raise RuntimeError("Provider usage did not settle")
                row["variant"] = label
                row["usage"] = {field: value for field, value in receipt.items() if field != "attempts"}
                rows.append(row)
                write_json(root / "summary.json", rows)
                print(mode, label, row["past_middle_revision"], row["judge"], row["usage"], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--case", choices=("rolling", "cold"))
    comparison = parser.add_mutually_exclusive_group()
    comparison.add_argument("--prior", action="store_true")
    comparison.add_argument("--baseline", type=Path, help="Run live paired follow-ups against the prior executable")
    comparison.add_argument("--local-baseline", type=Path, help="Compare two history-capable builds using only loopback")
    parser.add_argument("--baseline-with-history", action="store_true",
                        help="Both live arms retain older revisions")
    args = parser.parse_args()
    if args.baseline and args.case:
        parser.error("live comparisons run both cases")
    if args.baseline_with_history and not args.baseline:
        parser.error("--baseline-with-history requires --baseline")
    asyncio.run(main(args))
