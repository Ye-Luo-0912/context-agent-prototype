"""Exercise all eight pinned baselines, withdrawal and slot reuse in one task.

Only native named sessions and a local responder. The synthetic publisher
withdraws each head before a different publication is created. History
management must still work without the old project record.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import p, t
from guide_result_loopback import Cycle
from guide_stewardship_loopback import LIST, marked
from route_trial_loopback import DIRECT, RETRACT


def active_rows(lab):
    snapshots = [json.loads(f.read_bytes().split(b"\n", 1)[1])
                 for f in t.checkpoint_state(lab.root).glob("*/cycle/checkpoints/checkpoint-*.json")]
    current = max(snapshots, key=lambda snapshot: snapshot["snapshot_sequence"])
    (task,) = [row for row in current["tasks"]["tasks"] if row["id"] == lab.owner]
    return task["resume"]["task_notes"]["guide_outcomes"]


def allowed(listing):
    # In a crowded response the action names can be factored out by index.
    data = listing["route_trials"]
    actions = {}
    if "rows_by_action" in data:
        for action, rows in data["rows_by_action"].items():
            for i in rows:
                actions.setdefault(i, set()).add(action)
    else:
        for row in data["options"]:
            index = row["row_index"]
            check(index not in actions, "duplicate current row")
            actions[index] = set(row["actions"])
    return actions


async def main(args):
    args.output.mkdir(parents=True)
    lab = Cycle(args.binary, args.output, None)
    controls, keys = [], []
    limits = dict(t.session.LIMITS, max_requests=185, max_input_tokens_total=800000, max_output_tokens_total=160000)
    with t.session.transport(lab.root, limits) as ch:
        async def ask(name, calls, **opts):
            result = await lab.run(name, calls, owner=lab.owner, steer=bool(lab.owner), session_name="cycle",
                                   channel=ch, local_decision_limit=120, **opts)
            lab.owner = result["task"]
            check(not result["writes"] and not result["approvals"], "unexpected owner effect")
            return result

        async def edit(name, slot, action):
            def choose(notes):
                listing = notes["guide_learning"]
                (index,) = [n for n, row in enumerate(listing["rows"]) if row[0] == keys[slot][:16]]
                options = allowed(listing)
                size = len(t.session.encode(listing))
                previous = sum(RETRACT in choices for choices in options.values())
                controls.append(dict(name=name, rows=len(listing["rows"]), listed=len(options), bytes=size,
                                     withdrawable=previous, accessible=action in options.get(index, set())))
                if not controls[-1]["accessible"]:
                    return None
                check(size <= 3072, "exceeded the listing limit")
                return listing["tool"], dict(op=listing["op"], action=action, candidate=listing["rows"][index][-1])

            row = await ask(name, [LIST, choose], question="Review this task's earlier investigations.")
            check(controls[-1]["accessible"] and row["tools"] == [["task.notes", True], ["task.notes", True]],
                  "inaccessible trial action " + name)
            expected = len(active_rows(lab)) if action == RETRACT else len(active_rows(lab)) - 1
            check(controls[-1]["withdrawable"] == expected, "a previous owner control was lost")
            trace = list(t.events(lab.root / name))
            (event,) = [e for e in trace if e["type"] == "guide_learning_changed"]
            check(event["action"] == action and event.get("trial") and
                  any(e["type"] == "checkpoint_durable" for e in trace), "no durable trial edit")

        for i in range(9):
            name = f"pub{i}"
            pub = await lab.run(name, [marked(0, "3-4"), t.retain("routing"), t.PUBLISH],
                                additional={0: [marked(1, "4-5")]}, publish=True, channel=ch)
            check(pub["approvals"] == [["project.memory", True]], "missing synthetic publication approval")
            row = await ask(f"route{i}", [p.lookup, *t.READS[:2]], question=t.FOLLOW + f" Audit route {i}.",
                            derive=True)
            uid = p.lead(row)["lookup"]["query"]
            check(uid not in keys, "independent publications required")
            keys.append(uid)
            if i < 8:
                await edit(f"keep{i}", i, DIRECT)
                rows = active_rows(lab)
                check(len(rows) == i + 1 and all("proposal" in r for r in rows), "missing baseline")
            else:
                check({r["key"]["memory_id"] for r in active_rows(lab)} == set(keys[:-1]),
                      "overwrote an active baseline")
                await edit("unpin", 0, RETRACT)
                await ask("again", [p.lookup, *t.READS[:2]], question=t.FOLLOW + " Read the latest source.",
                          derive=True)
                await edit("reuse", 8, DIRECT)
                rows = active_rows(lab)
                check(len(rows) == 8 and {r["key"]["memory_id"] for r in rows} == set(keys[1:])
                      and all("proposal" in r for r in rows), "wrong baseline replaced")
            previous = await lab.run("unpublish" + str(i), [("project_memory", dict(t.PUBLISH[1], op="withdraw"))],
                                     channel=ch, session_name=name, owner=pub["task"], steer=True,
                                     question="Withdraw the fixture pointer.", withdraw=True)
            check(previous["approvals"] == [["project.memory", True]], "withdrawal failed")
    requests = sum(r["parent"] for r in lab.rows.values())
    wire = json.loads((lab.root / "wire.json").read_bytes())
    check(len(wire["attempts"]) == requests and not wire["budget_unknown"] and not wire["rejections"],
          "unsettled loopback usage")
    write_json(lab.root / "CONTROL.json", dict(binary=digest(args.binary), calls=requests, turns=len(lab.rows),
                                                controls=controls, provider_calls=0, retained=8))
    print("Verified", len(lab.rows), "local turns and", requests, "requests")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
