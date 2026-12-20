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
    "deferred",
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
    if case in ("progress", "lineage", "deferred"):
        producer.append(
            (
                "task_manage",
                {
                    "base_anchor_revision": 0,
                    "current_interpretation": f"Draft in {HANDOFF}.",
                },
            )
        )
    independent = case in (
        "independent",
        "bad-citation",
        "progress",
        "lineage",
        "deferred",
    )
    changed = case == "changed" or independent
    if changed:
        followup.append(read(REPORT))
    if case == "deferred":
        followup = [
            read(REPORT),
            ("fs_read", {"path": HANDOFF, "review_handoff": True}),
        ]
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
        if case in ("progress", "lineage", "deferred") and name == "task.manage":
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
        if case == "deferred":
            config["environment"]["FOCUS_AGENT_HANDOFF_CHOICE"] = "1"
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
        counts = [len(s["text"].splitlines()) for s in data["sources"]]
        assert (
            f"Line counts in source order: {counts}." in req["messages"][0]["content"]
        )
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
        assert REPORT in final_view.get(
            "other_whole_file_observations", []
        ) or REPORT in final_view.get("call_id_by_path", {})
    if case == "deferred":
        assert roles == ["main", "main", "evidence_review", "main"]
        assert view["current_full_text_in_request"] == [RULE]
        assert restored.count(digest(project / RULE)) == 1
        assert saved[0]["call_id"] == "call-next-0"
        assert origin(wires["next"][1])["handoff"]["review_options"]["review_handoff"]
        assert not final_view["handoff"]["review_options"]["review_handoff"]
        schemas = [
            next(
                t["function"]["parameters"]
                for t in q["tools"]
                if t["function"]["name"] == "fs_read"
            )
            for q in wires["next"]
            if not is_reviewer(q)
        ]
        assert all(
            s == schemas[0] and "review_handoff" in s["properties"] for s in schemas
        )
        assert (
            sum(
                e["event"]["type"] == "tool_finished"
                and e["event"]["output"]["metadata"].get("path") == REPORT
                for e in cold["events"]
            )
            == 1
        )
    if case == "lineage":
        assert "call_id_by_path" not in view
        call = final_view["call_id_by_path"][REPORT]
        assert any(
            m.get("tool_call_id") == call
            and m["content"].startswith(f'file="{REPORT}" ')
            for m in wires["next"][-1]["messages"]
        )
        initial = view["shared_source_versions"][0]
        assert initial["path"] == REPORT and initial["status"] == "changed"
        assert initial["prior_revision"] == sha256((BEFORE + "\n").encode()).hexdigest()
        assert (
            initial["current_revision"] == sha256((AFTER + "\n").encode()).hexdigest()
        )
        assert "revision" not in initial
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


async def delivery_receipts(
    root, binary, false_claim, *, correct=False, pair=False, delegate=False
):
    project = root / "project"
    project.mkdir(parents=True)
    names = ("handoff.md", "brief.md")
    old = "Prior edition, pending.\n"
    updated = "New edition, reviewed.\n"
    producer = [("fs_write", {"path": p, "content": old + p}) for p in names] + [
        read(p) for p in names
    ]
    consumer = [read(names[0])] if correct else [read(p) for p in names]
    if not false_claim:
        body = updated + ("brief.md is still pending." if pair else names[0])
        consumer.append(("fs_write", {"path": names[0], "content": body}))
        if delegate:
            consumer[-1][1]["review_pair"] = True
    if correct:
        consumer.append(
            ("fs_write", {"path": names[0], "content": "Corrected edition.\n"})
        )
    plans = {
        "day": (producer, "Recorded both documents."),
        "next": (consumer, "I updated handoff.md."),
    }
    wire = []

    def capture(phase, i, req):
        wire.append((phase, req))
        if not delegate or phase != "next":
            return
        if i == 2:
            review = json.dumps(
                {
                    "result": "finding",
                    "finding": "OLD-STATUS-104",
                    "citations": [
                        {"path": names[0], "line": 2},
                        {"path": names[1], "line": 1},
                    ],
                    "limits": ["Only excerpts."],
                }
            )
            plans[phase] = ([None] * i, review)
        if i == 3:
            plans[phase] = ([None] * i + [consumer[-1]], "I updated handoff.md.")

    def more(i, _):
        if model["mode"] == "next" and pair:
            if i == 0:
                return [read(names[1])]
            if i == 1:
                return [("fs_write", {"path": names[1], "content": updated + names[1]})]
        if model["mode"] == "next" and i == 2 and not false_claim and not correct:
            return [("fs_write", {"path": names[1], "content": updated + names[1]})]
        return []

    with local_model(
        plans,
        additional_calls_for_request=more,
        inspect_request=capture,
    ) as (model, endpoint):
        profile = native_profile(
            root, project, endpoint, MODEL, extra_tools=["fs.read", "fs.write"]
        )
        configure(profile, 11 if delegate else 10)
        cfg = json.loads(profile.read_bytes())
        cfg["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_INDEPENDENT_HANDOFF="1",
            FOCUS_AGENT_REPLY_SOURCE_REFRESH="1",
        )
        if delegate:
            cfg["environment"]["FOCUS_AGENT_HANDOFF_CHOICE"] = "1"
        write_json(profile, cfg)

        def permit(name, args):
            return name in ("fs.read", "fs.write") and args.get("path") in names

        task = None
        for phase, goal in [
            ("day", "Prepare the two documents."),
            (
                "next",
                "Update handoff.md only. Leave brief.md unchanged."
                if correct and not pair
                else "Update handoff.md and brief.md. Report their current status.",
            ),
        ]:
            stage = root / phase
            stage.mkdir()
            model.update(mode=phase, round=0)
            result = await native_turn(
                binary,
                stage,
                project,
                profile,
                "loopback",
                "receipt",
                goal,
                permit,
                expected_task=task,
            )
            task = result["task_id"]
        review = await inspect(
            binary, project, profile, "--session=receipt", "--review", "--jsonl"
        )
    rows = {r["path"]: r for r in review["writes"]}
    assert set(rows) == set(names)
    opening = origin(next(req for phase, req in wire if phase == "next"))
    assert {
        o["path"]: o["mentioned_in"] for o in opening["handoff"]["outputs"]
    } == dict.fromkeys(names, "user_message")
    outputs = [
        e["event"]["output"]
        for e in result["events"]
        if e["event"]["type"] == "tool_finished"
    ]
    if false_claim:
        assert review["delivery"] == "not_delivered"
        assert all(not r["written_in_latest_turn"] for r in rows.values())
        assert not any(o["tool_name"] == "fs.write" for o in outputs)
        assert any(
            e["event"]["type"] == "failure"
            and "no confirmed write receipt" in e["event"]["message"]
            for e in result["events"]
        )
    elif pair:
        assert review["delivery"] == "delivered"
        if delegate:
            child = wire[-3][1]
            assert not child.get("tools") and [
                m["role"] for m in child["messages"]
            ] == ["system", "user"]
            lines = json.loads(child["messages"][1]["content"])["excerpts"]
            assert {(x["path"], x["line"]) for x in lines} == {
                (names[0], 1),
                (names[0], 2),
                (names[1], 1),
            }
            assert "OLD-STATUS-104" in str(wire[-2]) and "OLD-STATUS-104" not in str(
                wire[-1]
            )
        assert all(row["written_in_latest_turn"] for row in rows.values())
        before = origin(wire[-2][1])
        assert before["updated_file_mentions"] == [
            {"from": names[0], "to": names[1], "lines": [2]}
        ]
        assert before["handoff"]["tool_rounds_including_current"] == 1
        assert "updated_file_mentions" not in origin(wire[-1][1])
        auto = [o for o in outputs if o["metadata"].get("runtime_source_refresh")]
        assert [o["metadata"]["path"] for o in auto] == [*names, names[0]]
        assert auto[-1]["metadata"]["revision"] == digest(project / names[0])
        for o in auto:
            req = wire[-1 if o is auto[-1] else -2][1]
            assert any(
                m.get("tool_call_id") == o["call_id"]
                and m["content"] == o["model_content"]
                for m in req["messages"]
            )
    elif correct:
        assert review["delivery"] == "delivered"
        assert (
            rows[names[0]]["written_in_latest_turn"]
            and not rows[names[1]]["written_in_latest_turn"]
        )
        auto = [o for o in outputs if o["metadata"].get("runtime_source_refresh")]
        assert len(auto) == 2
        assert (
            auto[0]["metadata"]["revision"]
            != auto[1]["metadata"]["revision"]
            == digest(project / names[0])
        )
        for o, (_, request) in zip(auto, wire[-2:], strict=True):
            assert any(
                m.get("tool_call_id") == o["call_id"]
                and m.get("content") == o["model_content"]
                for m in request["messages"]
            )
    else:
        assert review["delivery"] == "delivered"
        assert all(
            r["written_in_latest_turn"] and r["turn_id"] == r["last_matching_read_turn"]
            for r in rows.values()
        )
        auto = [o for o in outputs if o["metadata"].get("runtime_source_refresh")]
        assert len(auto) == 2 and {o["metadata"]["path"] for o in auto} == set(names)
        for o in auto:
            assert any(
                m.get("tool_call_id") == o["call_id"]
                and m["content"] == o["model_content"]
                for m in wire[-1][1]["messages"]
            )
    write_json(root / "wire.json", wire)
    return {
        "false_claim": false_claim,
        "delivery": review["delivery"],
        "writes": list(rows.values()),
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

    if not args.case:
        output["delivery_receipts"] = [
            await delivery_receipts(args.work / "no-write", binary, True),
            await delivery_receipts(args.work / "two-writes", binary, False),
            await delivery_receipts(args.work / "correct", binary, False, correct=True),
            await delivery_receipts(
                args.work / "pair-correction", binary, False, correct=True, pair=True
            ),
            await delivery_receipts(
                args.work / "pair-review",
                binary,
                False,
                correct=True,
                pair=True,
                delegate=True,
            ),
        ]
        write_json(args.work / "summary.json", output)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", required=True, type=Path)
    p.add_argument("--prior", type=Path)
    p.add_argument("--work", required=True, type=Path)
    p.add_argument("--case", choices=CASES)
    asyncio.run(main(p.parse_args()))
