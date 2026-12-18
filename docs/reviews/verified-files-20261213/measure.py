"""Reconcile a completed run without contacting a language model."""

import argparse
import json
import subprocess
from collections import defaultdict
from hashlib import sha256
from pathlib import Path

from matched import ORDER, ctl, p, verify_preparation

HERE = Path(__file__).resolve().parent
import audit as previous

bill = previous.billing


def read_steps(root, wire, run):
    # Use native event order, not proposed actions in a later prompt tail.
    steps = [[] for _ in wire]
    index = -1
    for line in (root / "native.jsonl").read_bytes().splitlines():
        data = json.loads(line)
        if data["kind"] != "event":
            continue
        event = data["event"]["event"]
        if event["type"] == "model_used":
            index += 1
        elif event["type"] == "tool_finished":
            assert index >= 0
            steps[index].append(event["output"])
    assert index == len(wire) - 1 and [o for row in steps for o in row] == run["tools"]
    return steps[run["start"] :]


def called(wire):
    seen = {}
    for req in wire:
        for m in req["messages"]:
            if m["role"] != "assistant":
                continue
            for t in m.get("tool_calls", []):
                if t["function"]["name"] not in ("fs_read", "fs_write"):
                    continue
                try:
                    args = json.loads(t["function"]["arguments"])
                except ValueError:
                    continue
                if isinstance(args, dict) and args.get("review_decision"):
                    seen[t["id"]] = {
                        "path": args.get("path"),
                        "mode": args["review_decision"],
                    }
    return seen


def score(work):
    manifest = p.load_json(work / "manifest.json")
    pins = manifest["pins"]
    assert not manifest["dry"] and pins["model"] == p.UPSTREAM_MODEL
    assert pins["runner"] == p.digest(HERE / "matched.py") and pins[
        "controls"
    ] == p.digest(HERE / "controls.py")
    assert [(e["case"], e["arm"]) for e in manifest["schedule"]] == ORDER
    assert p.load_json(work / "masked.json") == p.load_json(HERE / "masked.json")
    output = {x["id"]: x for x in p.load_json(HERE / "masked.json")}
    ratings = p.load_json(HERE / "ratings.json")
    assert len(output) == len(ORDER) and set(output) == set(ratings)
    adm = p.load_json(work / "admission.json")
    end = p.load_json(work / "retirement.json")
    assert end["revoked"] and end["scope"] == adm["scope"]
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, adm["scope"])
    cases = {}
    groups = defaultdict(list)
    for e in manifest["schedule"]:
        case, arm, tag = e["case"], e["arm"], e["id"]
        root = work / e["slot"]
        inputs = (p.target if case in p.TARGETS else p.delivery)(case)[0]
        original = p.versions(inputs)
        assert original == pins["initial"][case]
        wire = p.load_json(root / "wire.json")
        run = p.load_json(root / "result.json")
        late = read_steps(root, wire, run)
        first = run["start"]
        assert first == (0 if case in p.TARGETS else 2)
        if first:
            verify_preparation(case, arm, wire)
        admitted = p.load_json(root / "admitted.json")
        assert admitted == list(range(first, len(wire))) and 0 < len(late) <= p.LIMIT
        receipt = p.load_json(root / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["active_calls"]
            and not receipt["budget_unknown"]
            and not receipt["rejections"]
        )
        trace = []
        prior = None
        for i, att, actions in zip(admitted, receipt["attempts"], late, strict=True):
            q = wire[i]
            usage = run["usage"][i]
            assert q["temperature"] == 0 and q["max_tokens"] == (
                512 if p.child(q) else 2048
            )
            assert usage["role"] == ("evidence_review" if p.child(q) else "main")
            prior = bill.check_capture(att, q, p.UPSTREAM_MODEL, prior)
            row = bill.match_attempt(
                att, supplier.pop(att["response_id_sha256"]), p.UPSTREAM_MODEL
            )
            assert all(row[k] == usage[k] for k in ("input_tokens", "output_tokens"))
            assert row["cache_read_tokens"] == usage["cached_input_tokens"]
            names = [m.get("name") for m in q["messages"]]
            tools = [t["function"]["name"] for t in q.get("tools", [])]
            same = []
            auto = []
            for a in actions:
                if a["ok"] and a["tool_name"] == "fs.read":
                    meta = a["metadata"]
                    path = meta["path"]
                    if meta.get("runtime_source_refresh"):
                        auto.append(path)
                    elif (
                        first
                        and path in (p.OUTPUT, p.ARCHIVE)
                        and original[path] == meta["revision"]
                    ):
                        same.append(path)
            row.update(
                decision=i + 1,
                role=usage["role"],
                elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
                tools=[z["tool_name"] for z in actions],
                same_draft_reads=same,
                automatic_reads=auto,
                current_block=len(ctl.snapshots(q).encode()),
                review_option=bool(p.trial.field(q)),
                records_only=bool(same) and len(same) == len(actions),
                project_tools=[
                    n for n in tools if n in ("task_notes", "project_memory")
                ],
                memory_match="project_memory_observations" in names,
                review_received=bool(p.trial.h.handoffs(q)),
            )
            trace.append(row)
        cost = bill.totals(trace)
        assert cost["input_tokens"] <= p.CAP
        group = (
            (
                "draft"
                if case in ("waiver", "required")
                else "learn"
                if case == "learn"
                else "transfer"
            )
            + "-"
            + arm
        )
        groups[group].extend(trace)
        score = ratings[tag]["items"]
        assert (
            set(score) <= {0, 1}
            and len(score) == (5 if first else 2)
            and output[tag]["case"] == case
        )
        details = previous.behavior(wire, run)
        if first:
            text = output[tag]["dispatch"]
            ver = sha256(text.encode()).hexdigest()
            assert (root / "project" / p.OUTPUT).read_bytes() == text.encode()
            assert (root / "project" / p.ARCHIVE).read_bytes() == output[tag][
                "desk"
            ].encode()
            details.update(
                archive_kept=inputs[p.ARCHIVE] == output[tag]["desk"],
                changed=text != inputs[p.OUTPUT],
                final_readback=any(
                    o["path"] == p.OUTPUT and o["digest"] == ver and o["auto"]
                    for o in details["reads"]
                ),
            )
        cases[case + "-" + arm] = {
            "id": tag,
            "grade": sum(score),
            "action": score[0],
            "seconds": run["seconds"],
            "code": run["code"],
            "same_version_draft_reads": sum(len(t["same_draft_reads"]) for t in trace),
            "dedicated_reread_decisions": sum(t["records_only"] for t in trace),
            "requested_reviews": called(wire),
            "requests": trace,
            "totals": cost,
            **details,
        }
    assert not supplier
    return {
        "pins": pins,
        "revoked": True,
        "matched": sum(map(len, groups.values())),
        "origin": p.load_json(work / "origin.json"),
        "groups": {k: bill.totals(v) for k, v in groups.items()},
        "cases": cases,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("work", type=Path)
    result = score(parser.parse_args().work)
    p.write_json(HERE / "usage.json", result)
    print("matched", result["matched"])
