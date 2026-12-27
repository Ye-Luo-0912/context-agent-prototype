"""Fixed offline responders choosing a read from the actual request.

No supplier forwards. The first five scripted calls are identical within a
pair. Beyond that point the responder can use only visible pages, the
possibly carried excerpt, the current question and offered read arguments.
"""

import argparse
import asyncio
import json
import re
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import session, events, encode, names
from decision_adoption_cases import grade
from source_reflection_loopback import note
from pace_loopback import script_response
from stewardship_cases import Charge


def observed(req):
    raw = {}
    for m in req["messages"]:
        text = m.get("content") or ""
        if m["role"] != "tool" or not text.startswith("file="):
            continue
        path = json.JSONDecoder().raw_decode(text[5:])[0]
        for line, body in re.findall(r"^ *([0-9]+) \| (.*)$", text, re.M):
            key = path, int(line)
            check(raw.setdefault(key, body) == body, "conflicting visible reads")
    return raw


def answer(req, count, previous):
    raw = observed(req)
    for name in ("evidence_pace", "source_recheck"):
        for path, lo, hi, text in note(req, name).get("untrusted_source_lines", []):
            check(len(text.splitlines()) == hi - lo + 1 <= 2, "invalid quotation length")
            for line, body in enumerate(text.splitlines(), lo):
                key = path, line
                check(previous.get(key) == body and key not in raw, "invented or redundant evidence")
                raw[key] = body
    seen = "\n".join(raw.values())
    numbers = re.search(r"^    base, rebate = (\d+), (\d+)$", seen, re.M)
    region = re.search(r'^    region = "([a-z]+)"$', seen, re.M)
    factor = re.search(r"gross = (\w+)\.base \+ count \* (\d+)$", seen, re.M)
    branch = re.search(r"cut = (\w+)\.rebate if not late and count >= (\d+) else 0$", seen, re.M)
    check(numbers and factor and branch and factor[1] == branch[1] and "return gross - cut" in seen,
          "insufficient arithmetic evidence")
    if not region:
        return None
    gross = int(numbers[1]) + count * int(factor[2])
    return dict(regular=gross - (int(numbers[2]) if count >= int(branch[2]) else 0), delayed=gross, region=region[1])


async def run(exe, folder, q):
    project = folder.parent / (folder.name + "-source") / "project"
    for name, value in q.files().items():
        f = project / name
        f.parent.mkdir(exist_ok=True, parents=True)
        f.write_bytes(value.encode())
    a, b = q.paths
    initial = [dict(path=a, keep_lines=["3-4"]), dict(path=b), dict(path=a),
               dict(path=a, start_line=3, end_line=5), dict(path="meter/display.py")]
    history, questions, decisions = {}, [], []

    def respond(_, n, body):
        packet = json.loads(body)
        questions.append(packet)
        if n <= len(initial):
            history.update(observed(packet))
            return script_response([("fs_read", initial[n-1])], n)
        value = answer(packet, q.index, history)
        if value:
            decisions.append("answer")
            return script_response([], n, json.dumps(value))
        pace = note(packet, "evidence_pace")
        check(pace["tool"] in names(packet) and n == 6 and len(pace["nearby"]) == 1,
              "no available evidence choice")
        decisions.append("read")
        return script_response([(pace["tool"], pace["nearby"][0])], n)

    receipt = await session.run(
        exe, folder, project, folder.name, [], delegate=respond, mode="deliberate", early_ranges=True,
        cap={"max_requests": 7}, question=q.question(q.index) +
        ' Inspect only. Report "regular", "delayed" and "region" as JSON.',
    )
    trace = list(events(folder))
    confirmed = [e["ack"] for e in trace if e["type"] == "context_consumed"]
    check(len(confirmed) == len(questions) == 7 and receipt["delivered"] and not receipt["writes"]
          and not receipt["approvals"] and not any(e["type"] == "task_completed" for e in trace),
          "unexpected authority, delivery or request count")
    score = grade(receipt["answer"], q.expected(q.index))
    check(score["score"] == 3, "incorrect result from visible lines")
    reads = [e["output"] for e in trace if e["type"] == "tool_finished" and e["output"]["tool_name"] == "fs.read"]
    check(all(r["ok"] for r in reads) and len(reads) == len(initial) + decisions.count("read"), "lost read")
    sizes = [len(encode(req)) for req in questions]
    return dict(post_setup=decisions, extra_reads=decisions.count("read"), score=score["score"],
                actual_windows=[sum(1 for w in r["file_body_windows"] if w["complete"]) for r in confirmed[-2:]],
                opening_bytes=sizes[5], final_bytes=sizes[6], setup_bytes=sum(sizes[:5]),
                reviews=sum(e["type"] == "autonomous_execution_reviewed" for e in trace))


async def main(args):
    args.output.mkdir(parents=True)
    rows = {}
    for label, page, q, first in [
        ("larch", "above", Charge("LakeBand", 37, 8, "root", 6, page="above"), "new"),
        ("cherry", "enough", Charge("SkyBand", 54, 9, "pear", 8, page="enough"), "base"),
        ("maple", "below", Charge("TreeBand", 31, 5, "moss", 7, page="below"), "base"),
        ("willow", "enough", Charge("CoveBand", 17, 3, "cloud", 4, page="enough"), "new"),
    ]:
        for version in [first, "new" if first == "base" else "base"]:
            key = label + "-" + version
            row = await run(args.binary if version == "new" else args.base, args.output / key, q)
            expected = int(page != "enough" and version == "base")
            check(row["extra_reads"] == expected and row["reviews"] == 1 - expected, "wrong action " + key)
            rows[key] = dict(row, page=page)
    write_json(args.output / "CONTROL.json", dict(base=digest(args.base), binary=digest(args.binary), rows=rows))
    print("Verified", len(rows), "offline reading choices")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--base", type=Path, required=True)
    cli.add_argument("--output", type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
