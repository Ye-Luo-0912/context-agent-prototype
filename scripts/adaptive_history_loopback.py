"""Exercise bounded guide history across actual CLI restarts, focus and withdrawal.

Uses a local responder and a synthetic workspace. Checkpoints are inspected
only after the native writer has closed, and are never modified here.
"""

import argparse
import asyncio
import json
from pathlib import Path

import transfer_loopback as t
from adaptive_loopback import TARGETS, A, B, Lab
from continuation_behavior_trial import check, digest, write_json
from verification_cycle_loopback import focus


def checkpoints(root, owner):
    # Multiple checkpoint generations may remain on disk. Bound the field
    # in each generation, without confusing eviction with storage deletion.
    lengths, sizes = [], []
    for p in t.checkpoint_state(root).rglob("checkpoint-*.json"):
        data = p.read_bytes()
        if b'"guide_history"' not in data:
            continue
        _, payload = data.split(b"\n", 1)
        for task in json.loads(payload)["tasks"]["tasks"]:
            if task["id"] != owner:
                continue
            records = task["resume"]["task_notes"].get("guide_history", [])
            check(len(records) <= 8, "checkpoint history overflow")
            for row in records:
                check(
                    row["owner"] == owner
                    and set(row["key"]) == {"memory_id", "binding", "revision"}
                    and set(row)
                    == {
                        "owner",
                        "key",
                        "missing",
                        "reached",
                        "reads",
                        "broader",
                        "lines",
                        "outside",
                        "dismissed",
                        "hint_bytes",
                    },
                    "unexpected owner or persisted body",
                )
            if records:
                encoded = t.session.encode(records)
                check(
                    b"harbor/" not in encoded and b"GLADE_701" not in encoded and b"quartz" not in encoded,
                    "raw data in history",
                )
                lengths.append(len(records))
                sizes.append(len(encoded))
    check(lengths and max(lengths) == 8, "cap not reached in the persisted task")
    return {
        "generations_with_history": len(lengths),
        "max_visits": max(lengths),
        "max_compact_bytes": max(sizes),
    }


async def limited_reader(lab, channel):
    # Same default as a normal local run. The final slot can describe a
    # limitation but cannot do more reads, including via a reopened session.
    owner = None
    decisions = []
    for i in range(8):
        name = f"limited-{i:02d}"
        last = i == 7
        item = await lab.run(
            name,
            [t.SEARCH] if last else [t.SEARCH, TARGETS[0]],
            additional=None if last else {1: TARGETS[1:]},
            session_name="limited",
            owner=owner,
            question=t.FOLLOW,
            channel=channel,
            **(
                {"answer": "The current source could not be checked in the remaining budget."}
                if last
                else {"derive": True}
            ),
        )
        if owner is None:
            owner = item["task"]
        check(owner == item["task"], "limited task switched")
        events = list(t.events(lab.root / name))
        decisions.extend(e["decision"] for e in events if e["type"] == "autonomous_dispatch_accounted")
        if last:
            check(
                not lab.latest.get("tools")
                and not t.cards(item, "source_guide")
                and item["tools"] == [["project.memory", True]]
                and not item["writes"]
                and decisions == list(range(1, 25)),
                "reopening the task bypassed its last text-only decision",
            )
    return len(decisions)


async def verify(binary, adapter, root):
    lab = Lab(binary, root)
    visits = []
    # The ordinary 24-decision fixture runs out during consultation eight.
    # Assign the local reader 48 from inception. Reopening must not reset it.
    limit = 48
    decisions = []
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=86)) as channel:
        setup = await lab.run(
            "publish",
            [A, t.retain("routing"), t.PUBLISH],
            additional={0: [B]},
            publish=True,
            session_name="publisher",
            channel=channel,
        )
        check(setup["tools"][-1] == ["project.memory", True] and setup["writes"] == 1, "setup")
        limited = await limited_reader(lab, channel)
        owner = None
        for i in range(13):
            # Four initial wider consultations, then eight targeted uses.
            # The thirteenth lookup can see only the last eight.
            broad = i < 4
            actual = i < 12
            actions = [t.SEARCH]
            if actual:
                actions += [t.READS[0] if broad else TARGETS[0]]
            other = [t.READS[1] if broad else TARGETS[1]]
            item = await lab.run(
                f"visit-{i:02d}",
                actions,
                additional={1: other} if actual else None,
                session_name="cycle",
                owner=owner,
                question=t.FOLLOW,
                channel=channel,
                derive=actual,
                local_decision_limit=limit,
            )
            turns = list(t.events(root / f"visit-{i:02d}"))
            decisions.extend(e["decision"] for e in turns if e["type"] == "autonomous_dispatch_accounted")
            check(
                decisions == list(range(1, len(decisions) + 1))
                and any(
                    e["type"] == "autonomous_execution_stopped" and e["decision_limit"] == limit
                    for e in turns
                ),
                "decision limit changed or a restart reset the task",
            )
            if owner is None:
                owner = item["task"]
            check(owner == item["task"] and not item["writes"], "owner drift or implicit write")
            (guide,) = t.cards(item, "source_guide")
            history = guide.get("prior")
            (lead,) = t.cards(item, "project_memory_lead")
            if i:
                kept = min(8, i)
                wider = max(0, min(i, 4) - max(0, i - 8))
                check(
                    history["lookups"] == history["all_gaps_read"] == kept
                    and history["broader_visits"] == wider
                    and history["direct_reads"] == kept * 2
                    and history["read_lines"] == kept * 5 + wider * 6
                    and history["outside_lines"] == wider * 6
                    and history["other_tasks"] == history["dismissed"] == history["already_visible"] == 0
                    and lead["past_use"]["lookups"] == kept
                    and lead["past_use"]["broader_visits"] == wider,
                    "pre-lookup and checked costs diverged from the retained window",
                )
            else:
                check(history is None and "past_use" not in lead, "nonempty initial history")
            visits.append(history)

        other_owner = await focus(
            adapter,
            root / "visit-12" / "profile.json",
            lab.project,
            owner,
            {},
            channel[-1].token,
        )
        changed = await lab.run(
            "change-task",
            [t.SEARCH],
            session_name="cycle",
            owner=other_owner,
            question=t.FOLLOW,
            channel=channel,
            steer=True,
            local_decision_limit=limit,
        )
        aggregate = t.cards(changed, "source_guide")[0]["prior"]
        check(
            aggregate["other_tasks"] == 1
            and aggregate["lookups"] == 8
            and aggregate["all_gaps_read"] == 7
            and not aggregate["broader_visits"]
            and aggregate["outside_lines"] == 0,
            "focus restored expired consultations",
        )
        withdrawal = await lab.run(
            "withdraw",
            [("project_memory", {"op": "withdraw", "id": "routing", "expected_revision": 1})],
            session_name="publisher",
            owner=setup["task"],
            channel=channel,
            withdraw=True,
        )
        check(withdrawal["tools"][-1] == ["project.memory", True], "withdrawal failed")
        final = await lab.run(
            "retired",
            [t.SEARCH],
            session_name="cycle",
            owner=other_owner,
            question=t.FOLLOW,
            channel=channel,
            local_decision_limit=limit,
        )
        check(
            final.get("hits") == []
            and not t.cards(final, "source_guide")
            and not t.cards(final, "project_memory_lead"),
            "withdrawn guide reappeared",
        )
    return {
        "binary": digest(binary),
        "adapter": digest(adapter),
        "reader_limit": limit,
        "reader_decisions": len(decisions),
        "limited_reader_decisions": limited,
        "before_lookup": visits,
        "after_focus": aggregate,
        "withdrawn_hits": len(final["hits"]),
        "checkpoint_field": checkpoints(root, owner),
        "answered": sum(json.loads(lab.rows[f"visit-{i:02d}"]["answer"]) == t.EXPECTED for i in range(12)),
        "turns": len(lab.rows),
        "external_model_calls": 0,
    }


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True)
    summary = await verify(args.binary.resolve(strict=True), args.adapter.resolve(strict=True), root)
    write_json(root / "HISTORY.json", summary)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for arg in ("binary", "adapter", "output"):
        cli.add_argument("--" + arg, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
