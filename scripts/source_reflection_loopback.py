"""Offline controls for evidence in the deciding request and blind draft reviews."""

import argparse
import asyncio
import json
from pathlib import Path

from context_choices_loopback import seed, evidence
from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, p, t
from evidence_choices_loopback import ask, claims, counts, indexed
from independent_comparison_loopback import assert_blind, PRIOR
from selection_transfer_loopback import marked


def note(req, name):
    rows = [m for m in req["messages"] if m.get("name") == name]
    size = 896 if name == "research_draft_check" else 768
    check(len(rows) <= 1 and all(r["role"] == "user" and len(r["content"].encode()) <= size for r in rows),
          "wrong advisory layer, count or size")
    return json.loads(rows[0]["content"]) if rows else {}


def answer_from_request(req):
    # Parse only native parent pages and explicitly identified quotations.
    # Never use the draft, remembered text or hidden judge as a source.
    messages = [m for m in req["messages"] if m["role"] == "tool"]
    for label in ("evidence_pace", "source_recheck"):
        for path, lo, hi, text in note(req, label).get("untrusted_source_lines", []):
            check(1 <= lo <= hi <= lo + 1 and len(text.splitlines()) == hi - lo + 1, "bad quotation")
            numbered = "\n".join(f"{n} | {line}" for n, line in enumerate(text.splitlines(), lo))
            messages.append(dict(role="tool", content=f"file={json.dumps(path)}\n{numbered}"))
    return t.current_answer(dict(messages=messages))


async def fields(exe, root, before):
    lab = j.Lab(exe, root, seed)
    a, b, _, side = t.READS
    pair = {0: [b]}
    page = marked(0, "3-4")
    result = {}
    for key, steps, extras, prompt, cap in [
        ("full", [a], pair, t.FOLLOW, 8),
        ("budget", [a], pair, t.FOLLOW, 4),
        ("derived", [a], pair, t.FOLLOW + ' Also consider "rate_if_hot".', 7),
        ("one-word", [a], pair, 'Explain "timeout" here.', 7),
        ("partial", [page, b], {}, t.FOLLOW, 5),
        ("choose-read", [page, b, ("fs_read", dict(path=t.PATHS[0], start_line=5, end_line=5))], {}, t.FOLLOW, 6),
        ("follow", [page, b, side], {}, t.FOLLOW, 6),
        ("no-quotes", [page, b], {}, "Inspect the delivery here.", 5),
        ("older", [page, b], {}, t.FOLLOW, 5),
        ("long", [page, b], {}, t.FOLLOW, 5),
    ]:
        if key == "long":
            source = lab.project / t.PATHS[0]
            source.write_bytes(source.read_bytes().replace(b"timeout = 47", b"timeout = 47 # " + b"x" * 500))

        def answer():
            if key == "partial" and not before:
                return answer_from_request(lab.latest)
            return "Recorded."

        row = await lab.run(key, steps, cap={"max_requests": cap}, additional=extras, question=prompt,
                            answer=answer, mode="adaptive" if key == "older" else "deliberate")
        acks = [e["ack"]["file_body_windows"] for e in t.events(root / key) if e["type"] == "context_consumed"]
        check(len(acks) == len(lab.packets) == row["parent"] and not row["writes"] and row["delivered"],
              "missing parent receipt")
        maps, excerpts, reviews = [], [], []
        for i, req in enumerate(lab.packets):
            pace = note(req, "evidence_pace")
            if "quoted_names" in pace:
                maps.append((i, pace["quoted_names"]))
            for bucket, card in [(excerpts, pace), (reviews, note(req, "source_recheck"))]:
                if rows := card.get("untrusted_source_lines"):
                    check(rows == [[t.PATHS[0], 5, 5, "    timeout = 47"]], "copied other text")
                    check(not evidence(req)[0] and not any(w["path"] == t.PATHS[0] and w["end_line"] >= 5
                          for w in acks[i]), "quoted line credited as a current parent window")
                    bucket.append(i)
        if key in ("full", "budget", "derived") and not before:
            check(maps == [(1, dict(seen_by_read=[[1, ["lane", "timeout"]], [2, ["alert", "lane"]]],
                                   unmatched=["rate_if_hot"] if key == "derived" else []))], "wrong field inventory")
        else:
            check(not maps, "spurious inventory")
        expected = not before and key in ("partial", "choose-read", "follow")
        check(excerpts == ([2] if expected else []) and reviews == ([3] if expected and key == "partial" else []),
              "excerpt escaped decision or review " + key)
        if key == "partial" and not before:
            check(json.loads(row["answer"]) == t.EXPECTED and row["reviews"] == 1
                  and len(row["direct_reads"]) == 2, "extra read or unsupported final")
        if key == "long":
            check(note(lab.packets[2], "evidence_pace").get("nearby"), "lost cheaper fallback")
        result[key] = dict(counts(row), mapped=len(maps), quoted=len(excerpts), reviewed=len(reviews))
    return result


async def changed(exe, root):
    lab = j.Lab(exe, root, seed)
    source = lab.project / t.PATHS[0]
    original = source.read_bytes()

    def edit_before_reply():
        if len(lab.packets) == 3:
            check(note(lab.latest, "evidence_pace").get("untrusted_source_lines"), "no original offer")
            source.write_bytes(original.replace(b"timeout = 47", b"timeout = 59"))
        return "Draft using the earlier file."

    try:
        await lab.run("changed", [marked(0, "3-4"), t.READS[1]], question=t.FOLLOW,
                      answer=edit_before_reply, cap={"max_requests": 5})
    except RuntimeError as err:
        check(str(err) == "missing delivery changed", "unexpected stale outcome")
    else:
        raise RuntimeError("stale reply delivered")
    finally:
        source.write_bytes(original)
    trace = list(t.events(root / "changed"))
    check(len(lab.packets) > 3 and all(not note(r, "source_recheck") for r in lab.packets[3:])
          and any(e["type"] == "turn_failed" and e["class"] == "runtime" for e in trace)
          and not any(e["type"] == "assistant_message" for e in trace), "old quote survived an external edit")
    return dict(stale_refused=True)


async def blind(exe, root, before):
    lab = j.Lab(exe, root)
    results = {}
    for key in ("numbered", "single-line", "paths", "keep-parent", "same", "unresolved", "not-reported",
                "wrong-index", "wrong-line", "extra-file", "ambiguous", "change-draft", "private"):
        report = claims() if key == "paths" else indexed()
        if key in ("single-line", "wrong-line", "extra-file"):
            report["claims"][1].pop(1)
        if key == "wrong-line":
            report["claims"][1][1] = 90
        if key == "extra-file":
            report["claims"][1][0] = 99
        if key == "unresolved":
            report["open"] = ["Check the dispatcher manually."]
        if key == "not-reported":
            report.pop("open")
        if key == "wrong-index":
            report["answers"]["alert"][1] = [3]
        if key == "keep-parent":
            report["answers"]["alert"][0] = PRIOR["alert"]
        first = t.EXPECTED if key in ("keep-parent", "same") else PRIOR
        draft = json.dumps(first)
        if key == "ambiguous":
            draft = '{"alert":"quartz","alert":"cobalt"}'
        if key == "change-draft":
            draft = json.dumps(dict(t.EXPECTED, timeout="47"))
        use_prior = key == "private"

        def review():
            if len(lab.packets) == 4:
                return draft
            return p.verified_excerpt_answer(lab) if key not in ("wrong-line", "extra-file") and (
                key != "single-line" or not before) else "No complete report."

        row = await lab.run(key, [ask(PRIOR if use_prior else None, max_decisions=2)],
                            child=True, child_reads=t.CHILD[:1], additional={1: t.CHILD[1:]},
                            child_reply=json.dumps(report), answer=review, cap={"max_requests": 5})
        assert_blind(lab.packets)
        check(row["delivered"] and not row["direct_reads"] and row["child"] == 2 and row["parent"] == 3
              and row["reviews"] == 1 and not row["writes"] and not row["approvals"], "extra parent work")
        check(all(not note(req, "research_draft_check") for req in lab.packets[:-1]), "premature comparison")
        final = lab.packets[-1]
        card = note(final, "research_draft_check")
        reviewed = note(final, "research_check")
        active = key in ("numbered", "single-line", "paths", "keep-parent", "change-draft") and not before
        check(bool(card) == active, "unexpected blind review " + key)
        if active:
            expected = ["alert", first["alert"], report["answers"]["alert"][0], [2]]
            if key == "change-draft":
                expected = ["timeout", "47", 47, [1]]
            check(card["disagreements"] == [expected] and reviewed["report_complete"]
                  and reviewed["all_excerpts"] and reviewed["all_targets_cited"]
                  and "if_needed" not in card and json.loads(row["answer"]) == t.EXPECTED,
                  "incorrect comparison, authority or answer")
            if key == "single-line":
                check(reviewed["targets"][1][:3] == [t.PATHS[1], 5, 5], "line claim widened")
        if key in ("wrong-line", "extra-file", "unresolved", "not-reported"):
            check(not reviewed["report_complete"], "credited incomplete selection")
        check(bool(t.cards(row, "research_reconsider")) == use_prior, "changed explicit comparison")
        results[key] = dict(counts(row), draft_checked=active, complete=reviewed["report_complete"],
                            checked=len(reviewed["targets"]))
    return results


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    for name, exe in (("base", args.base), ("binary", args.binary)):
        if not exe:
            continue
        result[name] = dict(sha256=digest(exe), fields=await fields(exe, args.output / name / "fields", name == "base"),
                            blind=await blind(exe, args.output / name / "blind", name == "base"))
    result["binary"]["changed"] = await changed(args.binary, args.output / "source-change")
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: len(v["fields"]) + len(v["blind"]) + int("changed" in v) for k, v in result.items()})


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--base", type=Path)
    cli.add_argument("--output", type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
