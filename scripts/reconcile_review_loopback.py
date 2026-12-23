"""Offline replay of fixed blind and investigation replies, including abstentions."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

import premise_review_loopback as investigation
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import encode, read, reply

previous = investigation.previous
BASE = previous.PREVIOUS.parent.parent / "premise-review-20261223" / "LIVE.json"


async def replay(binary, directory, name, quality, mode, delegate=None, override=None):
    case, question, _ = previous.reliability.task(name)
    draft = json.loads(previous.reliability.draft_for(name, quality))
    arm = read(BASE)["trials"]["grouped"]["arms"][f"{name}-{quality}-challenge"]
    parent = 4 + int("challenge_reply" in arm)
    observed = {}

    def forward(driver, n, body):
        if n == 4 and parent == 5:
            check(
                driver.attempts[-1]["request_sha256"] == arm["real"][0]["request_sha256"],
                "investigation drift",
            )
            text = arm["challenge_reply"] if override is None else override
            return reply(text, arm["real"][0]["tokens"])
        if n == parent:
            packet = json.loads(body)
            messages = packet["messages"]
            check(messages[3]["content"] == question, "original question changed")
            end = max(i for i, m in enumerate(messages) if m["role"] == "tool")
            observed.update(
                prefix=sha256(encode(messages[: end + 1])).hexdigest(),
                tools=sha256(encode(packet["tools"])).hexdigest(),
                bytes=len(body),
                digest=driver.attempts[-1]["request_sha256"],
            )
        if delegate:
            return delegate(driver, n, body)
        return reply(case.sample_answer(), (1200, 0, 300))

    run = await investigation.run(binary, directory, name, quality, mode, delegate=forward)
    decision = run["requests"][parent - 1]
    check(run["parent"] == parent and run["delivered"], "missing decision")
    notes = decision["notes"]
    source = notes["source_review"]
    check(
        len(encode(source)) <= 1152 and decision["draft"] == source["draft_in_request"],
        "wrong draft indicator",
    )
    opened = source.get("reopened_differences", [])
    if opened:
        check(
            not decision["draft"] and mode == "reconcile" and len(set(opened)) == len(opened),
            "duplicate draft or field",
        )
        view = json.loads(encode(source["draft_remainder"]))
        report = notes["challenge_review"]
        for number in opened:
            pointer, original, _ = notes["peer_comparison"]["numeric_differences"][number - 1]
            _, array, i, result, field = pointer.split("/")
            row = view[array][int(i)]
            (test,) = [t for t in report["tests"] if t[0] == number]
            rule = report["rules"][test[2] - 1]
            check(
                field == rule[0]
                and row["id"] == test[1]
                and test[-1] == "both"
                and type(test[-2]) is int
                and all(o in ("computed", "input") for _, o in rule[-1])
                and field not in row[result],
                "removed unsupported field",
            )
            row[result][field] = original
        check(view == draft, "non-reversible projection")
    else:
        check(decision["draft"] and "draft_remainder" not in source, "lost full draft")
    observed.update(
        opened=opened,
        blind=run["requests"][2]["digest"],
        common=sha256(encode({k: v for k, v in notes.items() if k != "source_review"})).hexdigest(),
        parent=parent,
    )
    write_json(directory / "decision.json", observed)
    return observed


async def main(args):
    output = args.output.resolve()
    output.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    previous.reliability.validate_fixtures()
    result = {"binary": digest(binary), "fixture": digest(BASE), "groups": {}, "guards": {}}
    for name, quality in previous.groups():
        arms = result["groups"][f"{name}-{quality}"] = {}
        for mode in ("challenge", "reconcile"):
            arms[mode] = await replay(binary, output / f"{name}-{quality}-{mode}", name, quality, mode)
        for k in ("blind", "prefix", "tools", "common", "parent"):
            check(arms["challenge"][k] == arms["reconcile"][k], k + " drift")
        expected = [3, 5, 7] if (name, quality) == ("render", "wrong") else []
        check(arms["reconcile"]["opened"] == expected, "wrong fields reopened")
        print(name, quality, expected, flush=True)
    for key, quality, choice, expected in [
        ("abstain", "wrong", [], []),
        ("keep", "partial", [[1, False]], []),
        ("duplicate", "wrong", [[2, True], [2, False]], []),
        ("partial", "partial", [[2, False]], []),
        ("single-rule", "wrong", [[1, False]], [3, 5, 7]),
        ("peer-supported", "wrong", [[2, True]], []),
    ]:
        row = await replay(
            binary, output / key, "render", quality, "reconcile", override=json.dumps({"tests": choice})
        )
        check(row["opened"] == expected, key + " fallback")
        result["guards"][key] = row
    write_json(output / "CONTROL.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--output"):
        parser.add_argument(flag, required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
