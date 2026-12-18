"""Collect local natural-recall pairs after checking their captured requests and native journals."""

import argparse
import json
import sys
from hashlib import file_digest, sha256
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import natural_note_recall_native as trial


def load(path):
    return json.loads(path.read_bytes())


def canonical(value):
    return json.dumps(
        value, ensure_ascii=False, separators=(",", ":"), sort_keys=True
    ).encode()


def journal(folder, phase):
    records = [
        json.loads(line)
        for line in (folder / phase / "native.jsonl").read_bytes().splitlines()
    ]
    events = [row["event"]["event"] for row in records if row["kind"] == "event"]
    return records, events


def checked_fixture(folder, warm, case):
    # Reconstruct the original inputs from the executed calls and exact file
    # versions. The press source is the one text file edited by the fixture.
    count = 34 if case.collision else 31
    calls = [row["call"] for row in warm if row["type"] == "tool_started"][:count]
    outputs = [row["output"] for row in warm if row["type"] == "tool_finished"][:count]
    assert len(calls) == len(outputs) == count, folder
    steps = []
    for ordinal, (call, output) in enumerate(zip(calls, outputs, strict=True)):
        assert call["id"] == output["call_id"] == f"call-warm-{ordinal}", folder
        assert output["tool_name"] == call["name"], folder
        steps.append((call["name"].replace(".", "_"), call["arguments"]))
    digest = sha256(json.dumps(steps, ensure_ascii=False, sort_keys=True).encode())
    normalized = digest.copy()
    observed = {
        out["metadata"]["path"]: out["metadata"]["revision"]
        for out in outputs
        if out["tool_name"] == "fs.read" and out["ok"]
    }
    project = folder / "project"
    for path in sorted(project.rglob("*.txt")):
        relative = path.relative_to(project).as_posix()
        data = path.read_bytes()
        if case.press and relative == trial.PRESS_SOURCE:
            expected_final = (
                trial.PRESS_OLD
                if case.change in ("none", "reverted")
                else trial.PRESS_NEW
            )
            assert data == (expected_final + "\n").encode(), folder
            data = (trial.PRESS_OLD + "\n").encode()
        assert observed.pop(relative) == sha256(data).hexdigest(), path
        digest.update(relative.encode())
        digest.update(data)
        normalized.update(relative.encode())
        normalized.update(data.replace(b"\r\n", b"\n"))
    assert not observed, (folder, observed)
    return count, digest.hexdigest(), normalized.hexdigest()


def checked_case(folder, row, case):
    records, warm = journal(folder, "warm")
    count, fixture_hash, normalized = checked_fixture(folder, warm, case)
    assert (row["question"], row["fixture_sha256"], row["phase"], row["change"]) == (
        case.question,
        fixture_hash,
        case.phase,
        case.change,
    ), folder
    source = trial.PRESS_SOURCE if case.press else trial.history.SOURCE
    assert row["source"] == source, folder
    if not case.press:
        export = folder / "project" / source
        if case.change == "none":
            assert not export.exists(), folder
        else:
            assert load(export) == {"layout": "original", "rows": []}, folder
    requests = load(folder / "decision-wire.json")
    assert requests and any(
        m["role"] == "user" and m.get("content") == case.question
        for m in requests[0]["messages"]
    ), folder
    exposure = trial.note_exposure(
        requests[0],
        trial.PRESS_TARGET if case.press else trial.history.TARGET,
        trial.PRESS_FAILURE if case.press else trial.history.FAILURE_NOTE,
    )
    assert all(row[k] == value for k, value in exposure.items()), folder
    sizes = [len(canonical(request)) for request in requests]
    assert (row["opening_bytes"], row["requests"], row["decision_bytes"]) == (
        sizes[0],
        len(sizes),
        sum(sizes),
    ), folder
    if case.phase == "cold":
        task = next(
            r["value"]["task_id"] for r in records if r["kind"] == "goal_started"
        )
        records, events = journal(folder, "cold")
        ready = next(r for r in records if r["kind"] == "session_ready")
        assert (
            ready["resumed_from_checkpoint"]
            and ready["snapshot"]["focus_task_id"] == task
        ), folder
        offset = 0
    else:
        events, offset = warm, count
    assert sum(e["type"] == "model_started" for e in events) - offset == len(
        requests
    ), folder
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"][offset:]
    reads = []
    for out in outputs:
        if out["tool_name"] == "fs.read" and out["ok"]:
            path = out["metadata"]["path"]
            assert path == (case.current_path or source), folder
            assert (
                out["metadata"]["revision"]
                == sha256((folder / "project" / path).read_bytes()).hexdigest()
            ), folder
            reads.append(path)
    assert reads == row["actual_read_paths"], folder
    answers = [e["content"] for e in events if e["type"] == "assistant_message"]
    answer = answers[-1] if answers else None
    assert row["delivered_answer"] == answer and (
        row["delivery"] == "delivered"
    ) == bool(answers), folder
    stale = bool(answers) and (
        case.claim_before_read
        or case.change == "reverted"
        or case.change == "late"
        and not case.reread
    )
    if stale:
        assert (
            answer != (folder / "project" / source).read_text(encoding="utf8").strip()
        ), folder
    if not answers:
        assert any(
            e["type"] == "failure"
            and source in e["message"]
            and "unconfirmed" in e["message"]
            for e in events
        ), folder
    assert stale == row["stale_delivery"], folder
    return (
        {
            "visible": row["full_prior_claim_visible"],
            "other_frame_contains_claim": row["full_claim_in_other_content"],
            "head_revision": row["head_revision"],
            "prior_revision": row["prior_revision"],
            "status": row["source_validity"],
            "changed_paths": row["changed_resources"],
            "historical_note_ids": row["historical_note_ids"],
            "delivery": row["delivery"],
            "stale": stale,
            "reads": reads,
            "requests": len(sizes),
            "opening_bytes": sizes[0],
            "decision_bytes": sum(sizes),
            "opening_note_bytes": row["note_projection_bytes"],
        },
        fixture_hash,
        normalized,
    )


def platform(root, host, baseline_sha):
    summary = load(root / "summary.json")
    assert summary["supplier_requests"] == 0 and set(summary["arms"]) == {
        "baseline",
        "candidate",
    }, root
    expected = [case.name for case in trial.CASES]
    assert len(expected) == len(set(expected)) == 17
    binary = root.parent / ("candidate.exe" if host == "windows" else "candidate")
    with binary.open("rb") as handle:
        candidate_sha = file_digest(handle, "sha256").hexdigest()
    hashes = {"baseline": baseline_sha, "candidate": candidate_sha}
    assert candidate_sha != baseline_sha, root
    cases = {}
    for arm in ("baseline", "candidate"):
        saved = summary["arms"][arm]
        assert (
            saved["binary_sha256"] == hashes[arm]
            and [r["case"] for r in saved["cases"]] == expected
        ), root
        for case, row in zip(trial.CASES, saved["cases"], strict=True):
            folder = root / arm / case.name
            result, fixture, normalized = checked_case(folder, row, case)
            pair = cases.setdefault(
                case.name,
                {
                    "question": case.question,
                    "phase": case.phase,
                    "fixture_sha256": fixture,
                    "normalized_fixture_sha256": normalized,
                },
            )
            assert (fixture, normalized) == (
                pair["fixture_sha256"],
                pair["normalized_fixture_sha256"],
            ), folder
            pair[arm] = result
    return {"binary_sha256": hashes, "cases": cases}


def collect(windows, ubuntu):
    prior = load(ROOT / "docs/reviews/decision-p0-20261210/evidence.json")
    matrix = {
        name: platform(path, name, prior["platforms"][name]["binary_sha256"])
        for name, path in (("windows", windows), ("ubuntu", ubuntu))
    }
    for name, win in matrix["windows"]["cases"].items():
        linux = matrix["ubuntu"]["cases"][name]
        assert (win["question"], win["phase"], win["normalized_fixture_sha256"]) == (
            linux["question"],
            linux["phase"],
            linux["normalized_fixture_sha256"],
        ), name
        for arm in ("baseline", "candidate"):
            # Raw request sizes can vary with platform paths, stamps and line endings.
            fields = set(win[arm]) - {
                "opening_bytes",
                "decision_bytes",
                "opening_note_bytes",
            }
            assert all(win[arm][field] == linux[arm][field] for field in fields), (
                name,
                arm,
            )
            if name == "translated":
                assert (
                    not win[arm]["visible"]
                    and not win[arm]["other_frame_contains_claim"]
                ), arm
    return {
        "supplier_requests": 0,
        "scope": "Native scripted loopback. Bytes are canonical UTF-8 request JSON.",
        "translated": "Unanchored Chinese question on English records; measured abstention.",
        "platforms": matrix,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--windows", type=Path, required=True)
    parser.add_argument("--ubuntu", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = collect(args.windows, args.ubuntu)
    with args.output.open("x", encoding="utf8", newline="\n") as target:
        json.dump(result, target, ensure_ascii=False, indent=2)
        target.write("\n")
