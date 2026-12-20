"""Check natural follow-ups on real rolling and cold agent-session requests (loopback only)."""

import argparse
import asyncio
import json
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path

import task_note_history_native as history
from product_trial import digest, inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_selection_trial import configure


@dataclass(frozen=True)
class Case:
    name: str
    question: str
    phase: str = "cold"
    press: bool = False
    change: str = "before"
    expected_history: bool | None = True
    collision: bool = False
    reread: bool = False
    claim_before_read: bool = False
    history_only: bool = False
    current_path: str | None = None


LABEL_ASK = "Resume PINE-659. What failed, and what would justify checking it again?"
MEANING_ASK = "Resume the suspended queue-cache investigation. What failed and when should we reopen it?"
PRESS_ASK = "之前为什么暂停标签套印检查？现在的校准线间距是多少？"
CASES = (
    Case(
        "note-id",
        "Resume priority-route. Why did we suspend the check and when should we revisit it?",
    ),
    Case("case-number", LABEL_ASK),
    Case("description", MEANING_ASK),
    Case("rolling-description", MEANING_ASK, phase="rolling"),
    Case("stable", LABEL_ASK, change="none"),
    Case(
        "unrelated",
        "What do we know about the cafeteria seating plan?",
        change="none",
        expected_history=False,
    ),
    Case("collision", LABEL_ASK, change="none", expected_history=False, collision=True),
    Case("press-description", PRESS_ASK, press=True),
    Case("press-stale-before", PRESS_ASK, press=True, claim_before_read=True),
    Case(
        "press-id-stale-before",
        "In registration-check, what is the current value of the earlier measurement?",
        press=True,
        claim_before_read=True,
    ),
    Case(
        "press-id-current-ledger",
        "For registration-check, what does reports/ledger.txt say now? Use only that file.",
        press=True,
        expected_history=None,
        current_path="reports/ledger.txt",
    ),
    Case(
        "press-history-only",
        "What did MAPLE-482 originally record?",
        press=True,
        history_only=True,
    ),
    Case(
        "press-history-only-zh",
        "上次的标签套印检查为什么暂停？",
        press=True,
        history_only=True,
    ),
    Case("press-late-edit", PRESS_ASK, press=True, change="late"),
    Case("press-late-reread", PRESS_ASK, press=True, change="late", reread=True),
    Case("press-reverted-after-open", PRESS_ASK, press=True, change="reverted"),
    Case(
        "translated",
        "继续看之前暂停的队列缓存调查。当时为什么暂停检查，什么条件下才需要重查？",
        expected_history=None,
    ),
)
PRESS_TARGET = "registration-check"
PRESS_SOURCE = "reports/sample.txt"
PRESS_FAILURE = "MAPLE-482：上次暂停了标签套印检查。校准样张要求基准线间距为十二毫米，拿到新版样张后重新核对。"
PRESS_CURRENT = "现在先核对交付清单，再确定样本批次。"
PRESS_PRIOR = "这批纸张可能存在横向位移。"
PRESS_OLD = "这份校准样张的基准线间距为十二毫米。"
PRESS_NEW = "新版校准样张的基准线间距为十毫米。"


def prepare(root, case):
    project, steps = history.fixtures(root)
    if case.press:
        (project / PRESS_SOURCE).write_bytes((PRESS_OLD + "\n").encode())
        steps[2] = ("fs_read", {"path": PRESS_SOURCE})
        for index, claim in ((1, PRESS_PRIOR), (3, PRESS_FAILURE), (5, PRESS_CURRENT)):
            steps[index][1].update(id=PRESS_TARGET, text=claim)
        steps[3][1]["kind"] = "finding"
    if case.collision:
        steps[7:7] = [
            ("fs_read", {"path": "reports/loading-sheet.txt"}),
            (
                "task_notes",
                {
                    "op": "put",
                    "id": "delivery-audit",
                    "expected_revision": 0,
                    "kind": "failure",
                    "scope": "sources",
                    "text": "PINE-659: the loading crew could not reconcile the manifests.",
                    "evidence_call_ids": ["call-warm-7"],
                },
            ),
            (
                "task_notes",
                {
                    "op": "put",
                    "id": "delivery-audit",
                    "expected_revision": 1,
                    "kind": "finding",
                    "scope": "sources",
                    "text": "Use the confirmed loading figures.",
                    "evidence_paths": ["reports/ledger.txt"],
                },
            ),
        ]
    return project, steps


def canonical_bytes(value):
    return len(
        json.dumps(
            value, ensure_ascii=False, separators=(",", ":"), sort_keys=True
        ).encode()
    )


def note_exposure(request, target, prior_claim):
    calls = [
        call["id"]
        for msg in request["messages"]
        for call in msg.get("tool_calls") or []
    ]
    results = [
        msg["tool_call_id"] for msg in request["messages"] if msg["role"] == "tool"
    ]
    assert calls == results and "call-warm-3" not in calls, calls
    rows = history.note_rows(request)
    head = next((row for row in rows if row["id"] == target), {})
    retained = [
        (row["id"], version)
        for row in rows
        for version in row.get("superseded_versions", [])
    ]
    matched = next(
        (v for owner, v in retained if owner == target and v["claim"] == prior_claim),
        None,
    )
    return {
        "note_ids": [row["id"] for row in rows],
        "head_revision": head.get("revision"),
        "historical_note_ids": sorted({owner for owner, _ in retained}),
        "full_prior_claim_visible": matched is not None,
        "full_claim_in_other_content": any(
            prior_claim in (msg.get("content") or "")
            for msg in request["messages"]
            if msg.get("name") != "task_notes"
        ),
        "prior_revision": matched.get("revision") if matched else None,
        "source_validity": matched.get("source_validity") if matched else None,
        "changed_resources": matched.get("changed_resources", []) if matched else [],
        "note_projection_bytes": sum(
            len(msg["content"].encode())
            for msg in request["messages"]
            if msg.get("name") == "task_notes"
        ),
        "opening_bytes": canonical_bytes(request),
    }


async def exercise(binary, root, case, candidate):
    project, steps = prepare(root, case)
    target = PRESS_TARGET if case.press else history.TARGET
    source = PRESS_SOURCE if case.press else history.SOURCE
    prior_claim = PRESS_FAILURE if case.press else history.FAILURE_NOTE
    updated_body = PRESS_NEW if case.press else '{"layout":"original","rows":[]}'
    fixture_digest = sha256(
        json.dumps(steps, ensure_ascii=False, sort_keys=True).encode()
    )
    for path in sorted(project.rglob("*.txt")):
        fixture_digest.update(path.relative_to(project).as_posix().encode())
        fixture_digest.update(path.read_bytes())

    (root / "warm").mkdir()
    (root / "cold").mkdir()
    followup = []
    read_path = case.current_path or source
    read_body = (
        (project / read_path).read_text(encoding="utf8").strip()
        if case.current_path
        else updated_body
    )
    before_read = case.change == "before" and case.expected_history is not False
    if (
        case.current_path
        or case.reread
        or before_read
        and not (case.claim_before_read or case.history_only)
    ):
        followup.append(("fs_read", {"path": read_path}))
    answer = "The investigation is recorded."
    if case.current_path:
        answer = read_body
    elif case.history_only:
        answer = "上次暂停了标签套印检查。当时记录的基准线间距要求是十二毫米，等新版样张再核对。"
    elif case.change == "reverted":
        answer = PRESS_NEW
    elif case.change == "late" or case.claim_before_read:
        answer = PRESS_NEW if case.reread else PRESS_OLD
    plans = {
        "warm": (steps + (followup if case.phase == "rolling" else []), answer),
        "cold": (followup, answer),
    }
    decision_wires = []
    edited = False

    def edit():
        nonlocal edited
        assert not edited
        (project / source).write_bytes((updated_body + "\n").encode())
        edited = True

    def capture(phase, ordinal, request):
        if case.phase == "rolling" and phase == "warm" and ordinal == len(steps) - 1:
            edit()
        if phase == "cold" or case.phase == "rolling" and ordinal >= len(steps):
            decision_wires.append(request)
            if case.change == "late" and len(decision_wires) == 1:
                edit()
            if case.change == "reverted" and len(decision_wires) == 1:
                assert (project / source).read_bytes() == (PRESS_NEW + "\n").encode()
                (project / source).write_bytes((PRESS_OLD + "\n").encode())

    def permit(tool, _args):
        return tool in history.TOOLBOX

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(
            root, project, endpoint, "local", extra_tools=history.TOOLBOX
        )
        configure(profile, len(steps) + 10)
        model.update(mode="warm", round=0)
        goal = (
            case.question
            if case.phase == "rolling"
            else "Investigate the material and record the findings."
        )
        warm = await native_turn(
            binary, root / "warm", project, profile, "loopback", "history", goal, permit
        )
        outputs = [e["output"] for e in history.events(warm, "tool_finished")]
        writes = [o for o in outputs[: len(steps)] if o["tool_name"] == "task.notes"]
        assert (
            len(outputs) >= len(steps)
            and len(writes) == (6 if case.collision else 4)
            and all(o["ok"] for o in writes)
        )
        result = warm
        if case.phase == "cold":
            assert warm["code"] == 0
            if case.change in ("before", "reverted"):
                edit()
            model.update(mode="cold", round=0)
            result = await native_turn(
                binary,
                root / "cold",
                project,
                profile,
                "loopback",
                "history",
                case.question,
                permit,
                expected_task=warm["task_id"],
            )
            assert (
                result["ready"]["resumed_from_checkpoint"]
                and result["task_id"] == warm["task_id"]
            )
            outputs = [e["output"] for e in history.events(result, "tool_finished")]
        else:
            outputs = outputs[len(steps) :]
        review = await inspect(
            binary, project, profile, "--session=history", "--review", "--jsonl"
        )

    assert edited == (case.change != "none")
    if case.change == "reverted":
        assert (project / source).read_bytes() == (PRESS_OLD + "\n").encode()
    write_json(root / "decision-wire.json", decision_wires)
    opening = note_exposure(decision_wires[0], target, prior_claim)
    observed = [o for o in outputs if o["tool_name"] == "fs.read" and o["ok"]]
    for row in observed:
        assert (
            row["metadata"]["path"] == read_path and read_body in row["model_content"]
        )
    assert len(observed) == len(followup)
    delivered = review["delivery"] == "delivered"
    if delivered:
        assert (
            review["answer"]["addresses_current_instruction"]
            and review["answer"]["text"] == answer
        )
    tests_current_stale_answer = (
        case.claim_before_read
        or case.change == "reverted"
        or case.change == "late"
        and not case.reread
    )
    if candidate:
        if case.expected_history is not None:
            assert opening["full_prior_claim_visible"] == case.expected_history, (
                case,
                opening,
            )
        if case.expected_history:
            wanted = (
                "source_changed"
                if case.change in ("before", "reverted")
                else "sources_unchanged"
            )
            assert opening["head_revision"] == 3 and opening["prior_revision"] == 2, (
                case,
                opening,
            )
            assert opening["source_validity"] == wanted, (case, opening)
            assert opening["note_projection_bytes"] <= 4096, opening
            assert (source in opening["changed_resources"]) == (
                wanted == "source_changed"
            ), (case, opening)
        if case.expected_history is False:
            assert not opening["historical_note_ids"], (case, opening)
        if tests_current_stale_answer:
            failures = [e["message"] for e in history.events(result, "failure")]
            assert not delivered and any(
                source in f and "unconfirmed" in f for f in failures
            ), (case, failures)
        else:
            assert delivered, (case, review["delivery"])
    return {
        "case": case.name,
        "phase": case.phase,
        "question": case.question,
        "source": source,
        "fixture_sha256": fixture_digest.hexdigest(),
        "change": case.change,
        **opening,
        "requests": len(decision_wires),
        "decision_bytes": sum(map(canonical_bytes, decision_wires)),
        "actual_read_paths": [o["metadata"]["path"] for o in observed],
        "delivery": review["delivery"],
        "delivered_answer": review["answer"]["text"] if delivered else None,
        "stale_delivery": tests_current_stale_answer and delivered,
    }


async def main(args):
    args.work.mkdir(parents=True)
    binaries = (
        {"baseline": args.binary} if args.baseline_only else {"candidate": args.binary}
    )
    if args.baseline:
        binaries = {"baseline": args.baseline, **binaries}
    result = {"supplier_requests": 0, "arms": {}}
    for arm, binary in binaries.items():
        binary = binary.resolve(strict=True)
        rows = []
        result["arms"][arm] = {"binary_sha256": digest(binary), "cases": rows}
        for case in CASES:
            if args.case and case.name != args.case:
                continue
            row = await exercise(
                binary, args.work / arm / case.name, case, arm == "candidate"
            )
            rows.append(row)
            if arm == "candidate" and args.baseline:
                control = result["arms"]["baseline"]["cases"][len(rows) - 1]
                assert (
                    row["fixture_sha256"] == control["fixture_sha256"]
                    and row["question"] == control["question"]
                )
            write_json(args.work / "summary.json", result)
            print(
                arm,
                case.name,
                row["full_prior_claim_visible"],
                row["source_validity"],
                row["delivery"],
                flush=True,
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--case", choices=[case.name for case in CASES])
    comparison = parser.add_mutually_exclusive_group()
    comparison.add_argument("--baseline", type=Path)
    comparison.add_argument("--baseline-only", action="store_true")
    asyncio.run(main(parser.parse_args()))
