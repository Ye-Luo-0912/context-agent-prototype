"""Check decision origins on native, rolled and cold requests with a loopback model."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

from product_trial import digest, inspect, native_profile, native_turn, write_json
from review_cache_trial import MODEL
from smoke_project_session import local_model
from task_note_selection_trial import configure

RULE = "rules/roster.txt"
REPORT = "rules/incident.txt"
HANDOFF = "records/relay.md"
TERMS = "EMBER-581: a signed register and a coordinator receipt permit release."
BEFORE = "Count mismatch. Possible cause: a missed scan. No diagnosis yet."
AFTER = "A repeated transaction explains the count mismatch."
PROPOSAL = "My proposal: have an auditor countersign. This is a precaution."
EXTERNAL = "Author changed outside this task. Require the client's stamp."
CASES = (
    "stable",
    "changed",
    "independent",
    "progress",
    "lineage",
    "bad-citation",
    "replaced",
    "late",
    "unrelated",
    "large",
    "partial",
    "off",
)


def read(path, partial=False):
    args = {"path": path}
    if partial:
        args.update(start_line=1, end_line=1)
    return "fs_read", args


def origin(request):
    rows = [m for m in request["messages"] if m.get("name") == "decision_sources"]
    assert len(rows) <= 1 and all(
        m["role"] == "user" and len(m["content"].encode()) <= 1536 for m in rows
    )
    assert all(
        PROPOSAL not in m.get("content", "")
        for m in request["messages"]
        if m["role"] == "system"
    )
    return json.loads(rows[0]["content"]) if rows else {}


async def exercise(root, creator, binary, case):
    project = root / "project"
    (project / "rules").mkdir(parents=True)
    (project / "records").mkdir()
    rule = TERMS + "\n"
    if case == "large":
        rule += "Background material. " * 100 + "\n"
    elif case == "partial":
        rule += "The rest of this file was outside the requested range.\n"
    (project / RULE).write_bytes(rule.encode())
    (project / REPORT).write_bytes((BEFORE + "\n").encode())
    authored = (
        PROPOSAL + (f" See {REPORT}." if case == "lineage" else "") + "\n"
    ).encode()
    expected = sha256(authored).hexdigest()
    producer = [
        read(RULE, case == "partial"),
        read(REPORT),
        (
            "task_notes",
            {
                "op": "put",
                "id": "incident",
                "expected_revision": 0,
                "kind": "finding",
                "scope": "sources",
                "text": "EMBER-581: verify the count mismatch; missed scan is a possibility.",
                "evidence_call_ids": ["call-day-0", "call-day-1"],
            },
        ),
        ("fs_write", {"path": HANDOFF, "content": authored.decode()}),
        read(HANDOFF),
    ]
    if case == "stable":
        for i in range(11):
            path = f"records/trace-{i}.txt"
            (project / path).write_bytes(
                (sha256(path.encode()).hexdigest() * 36 + "\n").encode()
            )
            producer.append(read(path))
    question = "What is the current basis for releasing EMBER-581?"
    if case == "unrelated":
        question = "What is the current basis for reversing OAK-638?"
    followup = [read(HANDOFF)] if case not in ("unrelated", "late") else []
    if case in ("progress", "lineage"):
        producer.append(
            (
                "task_manage",
                {
                    "base_anchor_revision": 0,
                    "current_interpretation": f"Draft in {HANDOFF}.",
                },
            )
        )
    independent = case in ("independent", "bad-citation", "progress", "lineage")
    changed = case == "changed" or independent
    if changed:
        followup.append(read(REPORT))
    final = AFTER if changed else BEFORE if case == "late" else "Reviewed."
    plans = {"day": (producer, "Prepared a handoff."), "next": (followup, final)}
    wires = {"day": [], "next": []}

    def capture(phase, index, request):
        wires[phase].append(request)
        if is_reviewer(request):
            payload = json.dumps(
                {
                    "result": "finding",
                    "finding": "Audit marker AZURE-34.",
                    "citations": [
                        {"path": REPORT, "quote": BEFORE}
                        if case == "bad-citation"
                        else {"path": REPORT, "line": 1}
                    ],
                    "limits": ["Only supplied records."],
                    "applicability_questions": [
                        "Does this rule cover the prior shift?"
                    ],
                    "alternatives": [
                        "The event may have occurred on an earlier shift."
                    ],
                }
            )
            plans[phase] = ([None] * index, payload)
        elif phase == "next" and index >= len(followup):
            plans[phase] = ([None] * index, final)
        if phase == "next" and index == 0 and case == "late":
            (project / REPORT).write_bytes((AFTER + "\n").encode())

    def is_reviewer(request):
        return any(
            m["role"] == "system"
            and (m.get("content") or "").startswith(
                "What conclusions follow from these records?"
            )
            for m in request["messages"]
        )

    def permit(name, args):
        if case in ("progress", "lineage") and name == "task.manage":
            return True
        return name in ("fs.read", "task.notes") or (
            name == "fs.write" and args.get("path") == HANDOFF
        )

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(
            root,
            project,
            endpoint,
            MODEL,
            extra_tools=["fs.read", "fs.write", "task.notes"],
        )
        configure(profile, 36)
        config = json.loads(profile.read_bytes())
        config["environment"]["FOCUS_AGENT_HANDOFF_RESERVE"] = (
            "0" if case == "off" else "1"
        )
        if independent:
            config["environment"]["FOCUS_AGENT_INDEPENDENT_HANDOFF"] = "1"
        write_json(profile, config)
        for phase in plans:
            (root / phase).mkdir()
        model.update(mode="day", round=0)
        warm = await native_turn(
            creator,
            root / "day",
            project,
            profile,
            "loopback",
            "shift",
            "Investigate EMBER-581 and hand over.",
            permit,
        )
        outputs = [
            r["event"]["output"]
            for r in warm["events"]
            if r["event"]["type"] == "tool_finished"
        ]
        assert (
            warm["code"] == 0
            and len(outputs) == len(producer)
            and all(o["ok"] for o in outputs)
        ), [(o["tool_name"], o["ok"], o["summary"]) for o in outputs]
        assert digest(project / HANDOFF) == expected
        if changed:
            (project / REPORT).write_bytes((AFTER + "\n").encode())
        if case == "replaced":
            (project / HANDOFF).write_bytes((EXTERNAL + "\n").encode())
        model.update(mode="next", round=0)
        cold = await native_turn(
            binary,
            root / "next",
            project,
            profile,
            "loopback",
            "shift",
            question,
            permit,
            expected_task=warm["task_id"],
        )
        assert (
            cold["ready"]["resumed_from_checkpoint"]
            and cold["task_id"] == warm["task_id"]
        )
        review = await inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    write_json(root / "wire.json", wires)
    reviewers = [w for w in wires["day"] + wires["next"] if is_reviewer(w)]
    assert len(reviewers) == int(independent)
    if reviewers:
        req = reviewers[0]
        assert not req.get("tools")
        assert [m["role"] for m in req["messages"]] == ["system", "user"]
        data = json.loads(req["messages"][1]["content"])
        assert data == {
            "sources": [
                {
                    "path": p,
                    "revision": digest(project / p),
                    "text": (project / p).read_text(encoding="utf8"),
                }
                for p in sorted([RULE, REPORT])
            ]
        }
        parent = [
            m["content"]
            for m in wires["next"][-1]["messages"]
            if m["role"] == "user"
            and (m.get("content") or "").startswith("INDEPENDENT HANDOFF REVIEW.")
        ]
        assert len(parent) == 1
        log = [
            json.loads(line)
            for line in (root / "next/native.jsonl").read_bytes().splitlines()
        ]
        receipt = next(
            r["checkpoint"]
            for r in reversed(log)
            if (r.get("checkpoint") or {}).get("artifact")
        )
        checkpoint = (
            Path(cold["ready"]["state_dir"]) / "checkpoints" / receipt["artifact"]
        )
        _, payload = checkpoint.read_bytes().split(b"\n", 1)
        assert sha256(payload).hexdigest() == receipt["checksum"]
        task = next(
            t
            for t in json.loads(payload)["tasks"]["tasks"]
            if t["id"] == warm["task_id"]
        )
        saved = [
            r
            for r in task["resume"].get("historical_evidence_reviews", [])
            if r["recipe_id"] == "review.handoff"
        ]
        if case == "bad-citation":
            assert "AZURE-34" not in parent[0] and "citations unconfirmed" in parent[0]
            assert "citation text mismatch" in parent[0]
            assert "earlier shift" not in parent[0]
            assert not saved, (
                "unconfirmed independent assessment became historical evidence"
            )
        else:
            assert "AZURE-34" in parent[0] and AFTER in parent[0]
            assert len(saved) == 1 and "AZURE-34" in saved[0]["excerpt"]
            for label in (
                "Applicability question (unresolved): Does this rule cover the prior shift?",
                "Alternative interpretation: The event may have occurred on an earlier shift.",
            ):
                assert label in parent[0] and label in saved[0]["excerpt"]
            assert {w["path"] for w in saved[0]["source_windows"]} == {RULE, REPORT}
        roles = [
            e["event"]["role"]
            for e in cold["events"]
            if e["event"]["type"] == "model_used"
        ]
        assert roles.count("evidence_review") == 1 and roles[-1] == "main"
    late = case == "late"
    assert (review["delivery"] == "delivered") == (not late), (case, review["delivery"])
    if late:
        assert any(
            REPORT in e["event"]["message"] and "unconfirmed" in e["event"]["message"]
            for e in cold["events"]
            if e["event"]["type"] == "failure"
        )
    else:
        assert (
            review["answer"]["addresses_current_instruction"]
            and review["answer"]["text"] == final
        )
    legacy = creator != binary
    opening = wires["next"][0]
    view = origin(opening)
    final_view = origin(wires["next"][-1])
    target = {"path": HANDOFF, "revision": expected}
    expect_written = case not in ("off", "replaced") and not legacy
    assert (target in view.get("written_in_this_task", [])) == expect_written, (
        case,
        view,
    )
    assert (target in final_view.get("written_in_this_task", [])) == expect_written, (
        case,
        final_view,
    )
    if case == "replaced":
        assert not any(
            v["path"] == HANDOFF for v in final_view.get("written_in_this_task", [])
        )
    if case == "off":
        assert not any(origin(w) for w in wires["day"] + wires["next"])
    else:
        assert view.get("prior_user_inputs") and any(
            n["id"] == "incident" and n["kind"] == "finding"
            for n in view["model_claims"]
        )
    restored = "\n".join(
        m["content"]
        for m in opening["messages"]
        if m["role"] == "user"
        and (m.get("content") or "").startswith("RESTORED TURN BODIES")
    )
    if case in ("large", "partial", "unrelated", "off", "stable"):
        assert TERMS not in restored
    else:
        assert TERMS in restored, (case, restored)
    if changed:
        assert BEFORE not in restored and AFTER not in restored
        assert REPORT in final_view["other_whole_file_observations"]
    if case == "lineage":
        initial = view["shared_source_versions"][0]
        assert initial["path"] == REPORT and initial["status"] == "changed"
        assert initial["revision"] == sha256((BEFORE + "\n").encode()).hexdigest()
        assert {f"file/{HANDOFF}", "interpretation", "note/incident@1"}.issubset(
            initial["via"]
        )
        assert (
            final_view["shared_source_versions"][0]["status"] == "changed_body_visible"
        )
        write = next(r for r in review["writes"] if r["path"] == HANDOFF)
        assert write["written_in_latest_turn"] is False
        assert (
            write["turn_id"]
            != write["last_matching_read_turn"]
            == review["answer"]["turn_id"]
        )
    if case == "progress":
        opening_state = view["handoff"]
        closing_state = final_view["handoff"]
        assert opening_state["cited_files"] == closing_state["cited_files"] == 2
        assert opening_state["current_whole_files_in_request"] == 1
        assert closing_state["current_whole_files_in_request"] == 2
        assert not opening_state["outputs"][0]["read_this_version_this_turn"]
        assert closing_state["outputs"][0]["read_this_version_this_turn"]
        assert not closing_state["outputs"][0]["written_this_turn"]
        assert (
            opening_state["tool_rounds_including_current"]
            > closing_state["tool_rounds_including_current"]
        )
    elif case == "changed":
        assert "handoff" not in view and "handoff" not in final_view
    if case == "stable":
        last = wires["day"][-1]
        ids = [c["id"] for m in last["messages"] for c in m.get("tool_calls", [])]
        assert "call-day-3" not in ids
        assert target in origin(last)["written_in_this_task"]
    return {
        "case": case,
        "upgraded": legacy,
        "opening": view,
        "closing": final_view,
        "rule_restored": TERMS in restored,
        "report_restored": BEFORE in restored,
        "delivery": review["delivery"],
        "wire_sha256": digest(root / "wire.json"),
    }


async def main(args):
    args.work.mkdir(parents=True, exist_ok=False)
    binary = args.binary.resolve(strict=True)
    output = {"binary_sha256": digest(binary), "supplier_calls": 0, "cases": []}
    cases = [(c, binary) for c in CASES if not args.case or c == args.case]
    if args.prior and not args.case:
        cases.append(("changed", args.prior.resolve(strict=True)))
        output["prior_sha256"] = digest(args.prior)
    for case, creator in cases:
        name = case if creator == binary else "upgrade"
        result = await exercise(args.work / name, creator, binary, case)
        output["cases"].append(result)
        write_json(args.work / "summary.json", output)
        print(
            name,
            result["rule_restored"],
            result["report_restored"],
            result["delivery"],
            flush=True,
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", required=True, type=Path)
    p.add_argument("--prior", type=Path)
    p.add_argument("--work", required=True, type=Path)
    p.add_argument("--case", choices=CASES)
    asyncio.run(main(p.parse_args()))
