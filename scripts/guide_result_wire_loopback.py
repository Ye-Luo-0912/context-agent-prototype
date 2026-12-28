"""Measure the first request before, during, and after a local correction."""
import argparse
import asyncio
import hashlib
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from guide_result_loopback import Cycle, EXTRA, FIRST, LIMITS, SECOND, operator, p, publish, report, t


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode("utf8")


def measure(packet):
    cards = [(i, m) for i, m in enumerate(packet["messages"]) if m.get("name") == "project_memory_lead"]
    ((i, message),) = cards
    content = message["content"]
    check(message["role"] == "user", "unexpected role")
    detail = json.loads(content)
    # Independent publications have different exact lookup IDs. Normalize
    # only that identifier for comparing content. Wire prices stay unedited.
    check(len(detail["lookup"]["query"]) == 64, "expected an exact memory ID")
    detail["lookup"]["query"] = "<id>"
    return {
        "lead_digest_except_memory_id": hashlib.sha256(encode(detail)).hexdigest(),
        "advice": detail.get("reported_results", {}).get("strategy"),
        "card_bytes": len(content.encode("utf8")),
        "message_index": i,
        "tools_digest": hashlib.sha256(encode(packet.get("tools", []))).hexdigest(),
        "tools_bytes": len(encode(packet.get("tools", []))),
        "system_digest": hashlib.sha256(encode(
            [m for m in packet["messages"] if m["role"] == "system"])).hexdigest(),
    }


def compare(left, right):
    a, b = left["messages"], right["messages"]
    i = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))

    def name(messages):
        return (messages[i].get("name") or messages[i]["role"]) if i < len(messages) else "end"

    def settings(packet):
        return {k: v for k, v in packet.items() if k not in ("messages", "tools")}

    return {
        "equal_messages_before_difference": i,
        "first_change": [name(a), name(b)],
        "same_tools": left.get("tools") == right.get("tools"),
        "same_settings": settings(left) == settings(right),
    }


async def trial(binary, helper, folder, active):
    lab = Cycle(binary, folder, helper)
    recorded = []
    packets = []
    with t.session.transport(folder, LIMITS) as channel:
        await publish(lab, channel)
        source = await lab.ask(channel, "first", [p.lookup, ("fs_read", FIRST), ("fs_read", EXTRA)],
                               additional={1:[SECOND]}, derive=True, extra="Confirm the actual timeout.")
        cursor = sum(item["parent"] for item in lab.rows.values())
        for i, label in enumerate(("before", "reported", "withdrawn")):
            if i and active:
                outcome = "needs_correction" if i == 1 else "withdrawn"
                await operator(lab, channel, [report(source, i - 1, outcome)], [True])
            await lab.switch(channel)
            answer = await lab.ask(channel, label, [], question=t.FOLLOW)
            check(not answer["tools"] and not answer["writes"] and not answer["approvals"],
                  "a probe changed the route history")
            packet = lab.packets[0]
            packets.append(packet)
            item = measure(packet)
            check(item["advice"] == ("recheck_guide" if active and i == 1 else None), "wrong treatment")
            recorded.append(dict(item, label=label, index=cursor))
            cursor += answer["parent"]
    receipt = json.loads((folder / "wire.json").read_bytes())
    attempts = receipt["attempts"]
    check(len(attempts) == cursor and not receipt["budget_unknown"] and not receipt["active_calls"], "missing receipts")
    for item in recorded:
        attempt = attempts[item["index"]]
        check(attempt["upstream_status_code"] == 200, "unsuccessful request")
        item["relay_input_bytes"] = attempt["input_bytes"]
        item["wire_bytes"] = attempt["wire_prefix"]["wire_bytes"]
    return dict(calls=cursor, rows=recorded, comparisons=[compare(packets[0], v) for v in packets[1:]]), packets


async def main(args):
    args.output.mkdir(parents=True)
    bodies, packets = {}, {}
    arms = [
        ("baseline", args.base, args.base_helper, False),
        ("new", args.binary, args.helper, False),
        ("feedback", args.binary, args.helper, True),
    ]
    if args.reverse:
        arms.reverse()
    for name, binary, helper, active in arms:
        bodies[name], packets[name] = await trial(binary, helper, args.output / name, active)
    comparisons = {}
    for name in ("baseline", "feedback"):
        pairs = zip(packets["new"], packets[name], strict=True)
        results = [compare(left, right) for left, right in pairs]
        for i, pair in enumerate(results):
            index = bodies["new"]["rows"][i]["message_index"]
            check(pair["same_tools"] and pair["same_settings"] and
                  pair["equal_messages_before_difference"] >= index, "change before the dynamic lead")
            check(bodies[name]["rows"][i]["message_index"] == index, "different placement")
            same_lead = (bodies["new"]["rows"][i]["lead_digest_except_memory_id"] ==
                         bodies[name]["rows"][i]["lead_digest_except_memory_id"])
            check(same_lead == (name == "baseline" or i != 1), "unexpected change outside the correction")
        comparisons[name] = results
    sizes = {name: [r["wire_bytes"] for r in group["rows"]] for name, group in bodies.items()}
    delta = [a - b for a, b in zip(sizes["feedback"], sizes["new"], strict=True)]
    # Independently generated IDs can differ. Match the positions, schema
    # and settings, and report the measured bytes without claiming a hit.
    result = dict(binary=digest(args.binary), helper=digest(args.helper),
                  base=digest(args.base), base_helper=digest(args.base_helper),
                  order=[a[0] for a in arms], tests=bodies, comparisons=comparisons, feedback_delta=delta)
    write_json(args.output / "PROBE.json", result)
    print("Matched first requests", sizes)
    print("Feedback delta in bytes", delta)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for field in ("binary", "helper", "base", "base-helper", "output"):
        cli.add_argument("--" + field, type=Path, required=True)
    cli.add_argument("--reverse", action="store_true")
    asyncio.run(main(cli.parse_args()))
