"""Check ambiguous references and real post-write editing opportunities."""

import argparse
import re
from decimal import Decimal
from pathlib import Path

from measure import HERE, ex, load


def inspect(t, root):
    evidence = {}
    events = t.load(HERE / "trajectory.json")
    for r in t.load(HERE / "outcomes.json"):
        name = r["case"] + "/" + r["build"]
        folder = root / str(r["remaining"]) / r["slot"]
        wire = t.load(folder / "wire.json")
        assert t.digest(folder / "wire.json") == r["wire_sha256"]
        turn = ex.chain.original.journal(folder / "evening")
        actions = []
        index = 0
        calls = {}
        reported = {}
        for e in turn:
            if e["type"] == "model_started":
                index += 1
            if e["type"] == "tool_started":
                c = e["call"]
                if c["name"] == "task.manage":
                    ids = (
                        c["arguments"]
                        .get("execution_disposition", {})
                        .get("evidence_call_ids", [])
                    )
                    q = wire[index - 1]
                    links = []
                    for key in ids:
                        match = next(
                            (
                                m
                                for m in q["messages"]
                                if m["role"] == "user"
                                and f"[ToolObservation | Turn | id={key} | path="
                                in (m["content"] or "")
                            ),
                            None,
                        )
                        doc = None
                        if match:
                            tail = match["content"].split(
                                f"[ToolObservation | Turn | id={key} | path=", 1
                            )[1]
                            doc = tail.split("@", 1)[0]
                            assert doc in t.SOURCES and tail.startswith(
                                doc + "@" + r["initial_files"][doc]
                            )
                        alternatives = [
                            k
                            for k, v in calls.items()
                            if doc
                            and v == doc
                            and any(
                                m["role"] == "tool" and m.get("tool_call_id") == k
                                for m in q["messages"]
                            )
                        ]
                        links.append(
                            {
                                "submitted_sha256": t.sha256(key.encode()).hexdigest(),
                                "matching_call": key in calls,
                                "current_context_path": doc,
                                "visible_tool_ids_sha256": [
                                    t.sha256(k.encode()).hexdigest()
                                    for k in alternatives
                                ],
                            }
                        )
                    reported[c["id"]] = {"at": index, "refs": links}
            if e["type"] != "tool_finished":
                continue
            o = e["output"]
            calls[o["call_id"]] = (o.get("metadata") or {}).get("path")
            if o["call_id"] in reported:
                rec = reported[o["call_id"]]
                rec.update(
                    ok=o["ok"],
                    diagnostic=o["summary"] if not o["ok"] else None,
                    refusal_visible=any(
                        "Execution disposition references an unobserved current-turn call"
                        in (m.get("content") or "")
                        for q in wire[index:]
                        for m in q["messages"]
                        if m["role"] == "tool"
                    ),
                )
                actions.append(rec)
        edits = [e for e in events[name]["drafts"] if e["path"] == ex.TARGET]
        can_edit = [
            i
            for i, q in enumerate(wire, 1)
            if any(x["function"]["name"] == "fs_write" for x in q.get("tools", []))
        ]
        old = t.load(HERE / "measurement.json")["seeds"][str(r["remaining"])]["files"][
            t.RULE
        ]
        new = r["initial_files"][t.RULE]
        answer = r["evening"]["answer"] or ""
        references = re.findall(r"revision\s+`?([a-f0-9]{7,64})", answer)

        def carriers(prefix, messages=wire[-1]["messages"]):
            return [
                m.get("name") or m["role"]
                for m in messages
                if prefix in (m.get("content") or "")
            ]

        evidence[name] = {
            "wire": r["wire_sha256"],
            "write_offered": can_edit,
            "after_readback": [
                i for i in can_edit if edits and i in edits[0]["visible"]
            ],
            "disposition": actions,
            "reported_revisions": references,
            "old_rule": old,
            "current_rule": new,
            "old_rule_in_answer": [p for p in references if old.startswith(p)],
            "old_rule_in_final": carriers(old[:7]),
            "new_rule_in_final": carriers(new[:7]),
        }
    return evidence


def validate(t, items):
    data = t.load(HERE / "summary.json")
    billing = t.load(HERE / "settlement.json")
    rows = t.load(HERE / "outcomes.json")
    assert set(items) == set(billing["cases"])
    for row in rows:
        a, b = row["case"], row["build"]
        entry = items[a + "/" + b]
        assert entry["wire"] == row["wire_sha256"]
        assert (
            bool(entry["after_readback"])
            == data["behavior"][b][a]["readback_with_tools"]
        )
        if entry["old_rule_in_answer"]:
            assert (
                entry["old_rule_in_final"] == ["decision_sources"]
                and "tool" in entry["new_rule_in_final"]
            )
        for action in entry["disposition"]:
            for ref in action["refs"]:
                if ref["current_context_path"]:
                    assert (
                        not ref["matching_call"]
                        and ref["visible_tool_ids_sha256"]
                        and ref["submitted_sha256"]
                        not in ref["visible_tool_ids_sha256"]
                    )
    for case in data["behavior"]["baseline"]:
        costs = [
            Decimal(billing["cases"][case + "/" + arm]["totals"]["allowance"])
            for arm in ["baseline", "candidate"]
        ]
        print(case, "candidate minus baseline", costs[1] - costs[0])


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--run", type=Path)
    a = p.parse_args()
    t, _ = load(a.frozen)
    path = HERE / "references.json"
    if a.run:
        results = inspect(t, a.run)
        validate(t, results)
        assert not path.exists()
        t.write_json(path, results)
    else:
        validate(t, t.load(path))
