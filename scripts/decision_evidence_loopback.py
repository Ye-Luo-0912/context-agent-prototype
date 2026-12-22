"""Reproduce the displaced read set and the mixed numeric disagreement offline."""
import argparse
import asyncio
import json
from pathlib import Path

import answer_reliability_loopback as reliability
from batch_review_loopback import encode
from continuation_behavior_trial import check, digest, write_json
from refill_balance_loopback import read, replay, TRACE

RECORDED = TRACE.parent.parent / "read-balance-peer-20261223" / "LIVE.json"


def reply(content, tokens, calls=(), tool="fs_read"):
    incoming, _, outgoing = tokens
    delta = {"content": content}
    if calls:
        delta = {"tool_calls": [{"id": "call_" + str(200+i).zfill(24), "index": i, "type": "function",
                                  "function": {"name": tool, "arguments": json.dumps(args)}}
                                 for i, args in enumerate(calls)]}
    message = {"choices": [{"index": 0, "delta": delta, "finish_reason": "tool_calls" if calls else "stop"}],
               "usage": {"prompt_tokens": incoming, "completion_tokens": outgoing, "total_tokens": incoming+outgoing}}
    return b"data: " + encode(message) + b"\n\ndata: [DONE]\n\n", 200, "text/event-stream"


async def reading(binary, folder, hold, short=True, release=False, delegate=None, early=False):
    key = "refill-short-balance" if short else "refill-batch-balance"
    trace = read(RECORDED)["arms"][key]
    proposal = encode({"cases": trace["answer"]}).decode()
    requests = []
    actions = [dict(path="fulfill/region.py", start_line=1, end_line=80),
               dict(path="fulfill/shipping.py", start_line=1, end_line=40)]
    if release:
        actions[-1].update(keep_lines=[])

    def continuation(driver, n, body):
        req = json.loads(body)
        requests.append(req)
        if delegate:
            return delegate(driver, n, body)
        return reply(proposal, trace["real"][n-3]["tokens"], actions if short and n == (3 if early else 4) else ())

    result = await replay(binary, folder, True, continuation, 14 if short else 24, hold=hold)
    if delegate:
        return result
    check(result["delivered"] and result["reads"] == trace["reads"]
          and result["repeats"] == trace["same_page"], "read sequence or delivery drift")
    check(len(requests) == len(trace["real"]) and all(r["role"] == "main" for r in trace["real"]),
          "changed number of decisions")
    review = requests[2 if early and short else 1]
    check(any(m["role"] == "assistant" and m.get("content") == proposal for m in review["messages"]),
          "lost original draft")
    return result


def compare_fields(case, before, peer, answer, comparison):
    """Classify values directly. A match need not imply intentional adoption."""
    from subagent_research_trial import answer_packet
    try:
        final = answer_packet(answer)
    except (ValueError, TypeError, AttributeError):
        final = {}
    rows = []
    for pointer, left, right in comparison.get("numeric_differences", []):
        _, group, idx, key, field = pointer.split("/")
        check(group == "cases" and key == "result", "unexpected task field")
        original = before[group][int(idx)]
        other = peer[group][int(idx)]
        label = original["id"]
        check(label == other["id"] and left == original[key][field] and right == other[key][field],
              "misaligned comparison")
        expected = case.expected[label][0][field]
        observed = final.get(label, {}).get(key, {}).get(field)
        check(type(left) is int and type(right) is int and type(expected) is int, "expected integer fixture")
        pick = ("unscored" if type(observed) is not int else "draft" if observed == left
                else "peer" if observed == right else "other")
        rows.append(dict(pointer=pointer, case=label, draft=left, peer=right, expected=expected, final=observed,
                         match=pick, correct=pick != "unscored" and observed == expected))
    return rows


async def review(binary, folder, name, quality, mode, delegate=None, *, decision_notes=False, caps=None):
    prior = read(RECORDED)["arms"]["-".join((name, quality, "peer"))]
    case = reliability.task(name)[0]
    draft = json.loads(reliability.draft_for(name, quality))
    peer = dict(cases=prior["child"]["answer"])

    def answer(driver, n, body):
        if n == 3:
            check(driver.attempts[-1]["request_sha256"] == prior["real"][0]["sha256"], "blind input changed")
            return reply(encode(peer).decode(), prior["real"][0]["tokens"])
        if delegate:
            return delegate(driver, n, body)
        return reply(case.sample_answer(), (1200, 0, 300))

    r = await reliability.run(binary, folder, name, quality, mode, answer, caps, decision_notes=decision_notes)
    check(r["requests"][2]["child"] and r["requests"][3]["draft"], "review handoff changed")
    comparison = r["requests"][3]["notes"]["peer_comparison"]
    check(len(encode(json.dumps(comparison, ensure_ascii=False, separators=(",", ":")))) <= 960, "report limit")
    text = read(folder/"review.json")["answer"]["text"] if r["delivered"] else ""
    r["fields"] = compare_fields(case, draft, peer, text, comparison)
    write_json(folder/"audit.json", r)
    return r


def events(folder):
    for line in (folder/"native.jsonl").read_bytes().splitlines():
        row = json.loads(line)
        if row["kind"] == "event":
            yield row["event"]["event"]


async def retain_rule(binary, folder):
    args = dict(op="decision", id="billing", expected_revision=0, scope="sources", attention="watch",
                text="Apply the volume discount once.", applies_when="chunks >= 8",
                rejected="discount each wave", evidence_paths=["render/rates.py"])

    def choose(_, n, body):
        req = json.loads(body)
        hints = [m for m in req["messages"] if m.get("name") == "decision_note"]
        if n == 4:
            check(len(hints) == 1 and hints[0]["role"] == "user" and args["evidence_paths"][0]
                  in json.loads(hints[0]["content"])["whole_files"], "missing decision option")
            return reply("", (1200, 0, 100), [args], "task_notes")
        check(n == 5 and not hints, "unexpected second invitation")
        return reply(reliability.RENDER.sample_answer(), (1200, 0, 300))

    result = await review(binary, folder, "render", "partial", "resolve", choose, decision_notes=True)
    observations = list(events(folder))
    check(result["delivered"] and sum(e["type"] == "task_note_recorded" for e in observations) == 1,
          "note or answer was not committed")
    receipts = [e["output"] for e in observations if e["type"] == "tool_finished"
                and e["output"]["tool_name"] in {"task.notes", "project.memory"}]
    check(len(receipts) == 1 and receipts[0]["ok"] and receipts[0]["tool_name"] == "task.notes",
          "unconfirmed decision or unexpected publication")
    saved = json.loads(receipts[0]["model_content"])
    check(saved["note"]["evidence"][0]["observed_body"]["path"] == "render/rates.py"
          and saved["interpretation_verified"] is False and saved["storage_scope"] == "task_local"
          and saved["checkpoint_sequence"] and args["rejected"] in saved["note"]["text"],
          "lost decision source, scope or alternative")
    return dict(committed=True, revision=saved["note"]["revision"], condition=args["applies_when"],
                source=args["evidence_paths"], published=False, decisions=len(result["requests"]))


async def main(args):
    root, binary, baseline = args.output.resolve(), args.binary.resolve(strict=True), args.baseline.resolve(strict=True)
    root.mkdir(parents=True, exist_ok=False)
    reliability.validate_fixtures()
    results = dict(binary=digest(binary), baseline=digest(baseline), recorded=digest(RECORDED),
                   reading={}, comparison={}, scripted=True)
    for sequence, short, early in [("draft-first", True, False), ("read-first", True, True),
                                   ("direct-review", False, False)]:
        groups = results["reading"][sequence] = {}
        for mode in ["baseline", "unchanged", "hold"] + (["release"] if short and not early else []):
            folder = root / (sequence+"-"+mode)
            result = await reading(baseline if mode == "baseline" else binary, folder,
                                   mode in {"hold", "release"}, short, mode == "release", early=early)
            if mode == "release":
                check(any(e["type"] == "tool_finished" and e["output"]["metadata"].get("keep_lines_status", {})
                          .get("selected_files") == 0 for e in events(folder)), "release was not consumed")
            groups[mode] = {k: result[k] for k in ("bytes", "missing", "complete", "reads", "repeats", "tool_changes")}
            print(sequence, mode, result["complete"], flush=True)
        check(groups["baseline"] == groups["unchanged"], "existing behavior changed")
        check(groups["baseline"]["complete"] == [3] and groups["hold"]["complete"]
              == list(range(3, 6 if short else 5)), "lost key lines")
        if "release" in groups:
            check(groups["release"]["complete"] == [3, 4], "retained automatic preference after release")
    for name, q, candidate in reliability.schedule():
        if candidate != "peer":
            continue
        key = name+"-"+q
        pair = results["comparison"][key] = {}
        for mode in ("peer", "resolve"):
            r = await review(binary, root/(key+"-"+mode), name, q, mode)
            check(r["delivered"] and r["reviews"] == 1 and len(r["requests"]) == 4, "scripted handoff failed")
            decision = r["requests"][3]
            check("decision_note" not in decision["notes"], "memory controls were disabled")
            pair[mode] = dict(child=r["requests"][2]["digest"], bytes=decision["bytes"],
                              comparison=decision["notes"]["peer_comparison"])
        a, b = (pair[k]["comparison"] for k in ("peer", "resolve"))
        check(pair["peer"]["child"] == pair["resolve"]["child"] and a["numeric_differences"]
              == b["numeric_differences"] and a["omitted"] == b["omitted"], "comparison changed scope")
        if key == "render-partial":
            check(b["name_matches"] == {k: ["render/entry.py", 7] for k in ("seconds", "credits")},
                  "incorrect field locators")
        if key == "render-correct":
            check(a == b, "no differences should need no additional guidance")
        print(key, len(b["numeric_differences"]), flush=True)
    results["retained"] = await retain_rule(binary, root/"retain-rule")
    write_json(root/"CONTROL.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--baseline", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
