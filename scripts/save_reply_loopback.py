"""Task-local guide and ordinary answer on one decision, with real checkpoint restores."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, p, t
from selection_transfer_loopback import marked

DRAFT = "Unreviewed-mistake-7619"
FIRST = marked(0, "3-5")
SECOND = marked(1, "4-5")


def action(notes):
    return "task_notes", dict(t.retain("routing")(notes)[1], reply=DRAFT)


def offers(req):
    return any(x["function"]["name"] == "task_notes"
               and "reply" in x["function"]["parameters"]["properties"] for x in req["tools"])


def check_save(root, name, row, packets, *, combined):
    ev = list(t.events(root / name))
    note = t.local_note(root / name)
    check(note["basis"]["plan"]["ranges"] == t.RANGES and DRAFT not in json.dumps(note),
          "wrong locations or draft stored")
    check(all(e["tool"] == "fs.read" and e["observed_body"]["revision"]
              == digest(root / "project" / e["observed_body"]["path"]) for e in note["evidence"]),
          "unbound guide")
    ix = [e["type"] for e in ev]
    recorded = ix.index("task_note_recorded")
    saved = ix.index("checkpoint_durable", recorded)
    result = ix.index("tool_finished", recorded)
    reviewed = ix.index("autonomous_execution_reviewed")
    check(recorded < saved < result < reviewed < ix.index("assistant_message")
          and ev[saved]["sequence"] == json.loads(ev[result]["output"]["model_content"])["checkpoint_sequence"],
          "wrong commit, review or answer order")
    check(not any(e.get("model_report") for e in ev) and "task_completed" not in ix, "report fabricated")
    check(row["reviews"] == 1 and row["writes"] == 1 and not row["approvals"]
          and row["parent"] == (3 if combined else 4), "wrong number of decisions")
    check(ev[reviewed]["decisions_used"] == (2 if combined else 3), "extra review dispatch")
    check(json.loads(row["answer"]) == t.EXPECTED, "wrong reviewed answer")
    if combined:
        msg = [m for m in packets[-1]["messages"] if DRAFT in json.dumps(m)]
        check(len(msg) == 1 and msg[0]["role"] == "assistant" and msg[0]["content"] == DRAFT
              and not msg[0].get("tool_calls"), "review must see one ordinary draft")
        check(all(offers(q) for q in packets) and len({s["core_schemas"] for s in row["surface"]}) == 1,
              "note schema changed during review")
        check(all("When ready to answer, use one standalone task.manage" not in json.dumps(q)
                  for q in packets), "contradictory stopping advice")


def counts(row):
    return dict(parent=row["parent"], tools=row["tools"], reviews=row["reviews"],
                local_writes=row["writes"], approvals=row["approvals"], direct_reads=len(row["direct_reads"]),
                delivered=row["delivered"], bytes=row["request_bytes"],
                tool_bytes=sum(step["tool_bytes"] for step in row["surface"]))


async def exercise(binary, root, base):
    lab = j.Lab(binary, root)

    def current():
        return t.current_answer(lab.latest)

    async def run(name, choose=None, **options):
        more = [choose] if choose else []
        group = {0: [SECOND], **options.pop("additional", {})}
        return await lab.run(name, [FIRST, *more], additional=group, answer=current, **options)

    separate = await run("separate", t.retain("routing"))
    check_save(root, "separate", separate, lab.packets, combined=False)
    if base:
        check(not any(offers(q) for q in lab.packets), "baseline offers combined decision")
    skip = await run("skip")
    check(skip["parent"] == 3 and not skip["writes"] and not skip["approvals"]
          and json.loads(skip["answer"]) == t.EXPECTED, "save became mandatory")

    if not base:
        for key, options in [
            ("siblings", {"additional": {1: [t.READS[3]]}}),
            ("blank", {}),
            ("bad-candidate", {}),
            ("out-of-range", {}),
            ("legacy", {"mode": "adaptive"}),
            ("late", {}),
            ("list", {}),
        ]:
            previous = []

            def choose(notes):
                if key == "late" and not previous:
                    previous.append(action(notes))
                    return t.READS[3]
                if key == "late":
                    return previous[0]
                if key == "list":
                    return "task_notes", {"op": "list", "reply": DRAFT}
                name, args = action(notes)
                if key == "blank":
                    args["reply"] = "   "
                elif key == "out-of-range":
                    args["plan"] = dict(kind="guide", ranges=[dict(t.RANGES[0], end_line=770), t.RANGES[1]])
                elif key == "bad-candidate":
                    args["candidate"] = t.retain("routing", wrong=True)(notes)[1]["candidate"]
                return name, args

            if key == "late":
                row = await lab.run(key, [FIRST, choose, choose], additional={0: [SECOND]}, answer=current)
            else:
                row = await run(key, choose, **options)
            check(["task.notes", False] in row["tools"] and not row["writes"] and row["reviews"] == 1
                  and not row["approvals"] and json.loads(row["answer"]) == t.EXPECTED, "refusal: " + key)
            check(row["parent"] == (5 if key == "late" else 4), "refused draft submitted: " + key)
            if key == "legacy":
                check(not any(offers(q) for q in lab.packets), "guide reply offered outside deliberate mode")
            elif key != "list":
                check(DRAFT not in json.dumps(lab.packets), "replayed refused draft: " + key)
        with t.session.transport(root, dict(t.session.LIMITS, max_requests=60,
                                           max_input_tokens_total=500000, max_output_tokens_total=60000)) as ch:
            saved = await run("combined", action, channel=ch)
            check_save(root, "combined", saved, lab.packets, combined=True)
            check(saved["request_bytes"] < separate["request_bytes"], "no request reduction")
            private = await lab.run("private", [p.find], channel=ch)
            check(not p.lead(private) and not t.cards(private, "guide_choice"), "cross-task note leak")
            share = await lab.run("publish", [t.PUBLISH], session_name="combined", owner=saved["task"],
                                  channel=ch, publish=True)
            check(share["approvals"] == [["project.memory", True]]
                  and share["tools"] == [["project.memory", True]], "independent approval required")
            batch = []

            def consult(notes):
                g = notes["source_guide"]
                check(g["not_in_request"] == t.RANGES, "published wrong references")
                batch.append((g["read_tool"], t.RANGES[1]))
                return g["read_tool"], t.RANGES[0]

            peer = await lab.run("consume", [p.lookup, consult], channel=ch, additional={1: batch}, answer=current)
            check(DRAFT not in json.dumps(lab.packets) and len(peer["direct_reads"]) == 2
                  and peer["task"] != saved["task"] and json.loads(peer["answer"]) == t.EXPECTED
                  and peer["numbered_lines"] == 5, "wrong consumer evidence")
            used = p.checkpoint_rows(root, peer["task"])
            check(len(used) == 1 and used[0]["route"] == "guide", "search credited as reuse")

            policy = lab.project / t.PATHS[0]
            policy.write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "copper").encode())
            revised = await lab.run("revise", [t.SEARCH, FIRST, action], additional={1: [SECOND]},
                                    channel=ch, answer=current)
            check(revised["renewals"] == ["renewed_guide"] and revised["writes"] == 1
                  and revised["parent"] == 4 and revised["reviews"] == 1 and not revised["approvals"]
                  and json.loads(revised["answer"]) == dict(t.EXPECTED, lane="copper"),
                  "old or unreviewed renewal")
            note = t.local_note(root / "revise")
            check(note["evidence"][0]["observed_body"]["revision"] == digest(policy)
                  and not any(key in json.dumps(note) for key in [DRAFT, "quartz", "copper"]),
                  "stale or invented guide contents")
    return dict(sha256=digest(binary), cases={k: counts(v) for k, v in lab.rows.items()})


async def change_during_reply(binary, folder, moment, recover):
    # A local writer races only this generated project. Never enable this
    # fixture with a delegated or external transport.
    s = t.session
    project = folder / "project"
    t.seed(project)
    path = project / t.PATHS[0]
    original = digest(path)
    updated = path.read_bytes().replace(b"quartz", b"copper")
    packets = []
    with s.transport(folder, dict(s.LIMITS, max_requests=7 if recover else 5)) as (state, plans, callbacks, relay):
        state.update(mode="file-edit", round=0)

        def observe(phase, index, req):
            packets.append(req)
            if index == moment:
                path.write_bytes(updated)
            notes = {m["name"]: json.loads(m["content"]) for m in req["messages"]
                     if m.get("name") == "lesson_candidate"}
            choices = [FIRST] if index == 0 else [action(notes)] if index == 1 else []
            if recover and index == moment + 1:
                choices = [t.READS[0]]
            answer = t.current_answer(req) if recover and not choices and index > moment + 1 else "An answer based on quartz."
            plans[phase] = ([None] * index + choices, answer)

        callbacks.update(observe=observe, forward=lambda *_: None, additional={0: [SECOND]})
        profile = s.native_profile(folder, project, relay.base_url, s.MODEL, state=folder / "state",
                                   extra_tools=("fs.read", "task.notes", "project.memory"))
        s.configure(profile, "solo")
        data = s.read(profile)
        data["environment"].update(FOCUS_AGENT_DECISION_NOTES="deliberate",
                                   FOCUS_AGENT_CONTEXT_BLOCKS="1", FOCUS_AGENT_READ_TOGETHER="1")
        s.write_json(profile, data)
        await s.native_turn(binary, folder, project, profile, relay.token, "editing", t.FOLLOW,
                            lambda name, _: name in {"fs.read", "task.notes"}, timeout=150)
        state = await s.inspect(binary, project, profile, "--session=editing", "--review", "--jsonl")
        trace = list(t.events(folder))
    kinds = [event["type"] for event in trace]
    writes = kinds.count("task_note_recorded")
    check(digest(path) != original and writes == moment - 1 and "task_completed" not in kinds, "bad save state")
    if writes:
        note = t.local_note(folder)
        check(note["evidence"][0]["observed_body"]["revision"] == original, "note rewritten to new file")
    if recover:
        check(state["delivery"] == "delivered" and "turn_completed" in kinds
              and json.loads(state["answer"]["text"]) == dict(t.EXPECTED, lane="copper"),
              "fresh read did not restore a correct delivery")
        check(kinds.count("autonomous_execution_reviewed") == 1, "unexpected extra review")
    else:
        check(state["delivery"] == "not_delivered" and "assistant_message" not in kinds
              and "turn_failed" in kinds and not state.get("answer"), "stale draft escaped")
    return dict(requests=len(packets), writes=writes, delivery=state["delivery"],
                reviews=kinds.count("autonomous_execution_reviewed"), reread=recover)


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    if args.base:
        result["base"] = await exercise(args.base, args.output / "base", True)
    result["binary"] = await exercise(args.binary, args.output / "binary", False)
    for moment in [1, 2]:
        for recover in [False, True]:
            name = ("before-save" if moment == 1 else "before-delivery") + ("-recover" if recover else "-refuse")
            result["binary"]["cases"][name] = await change_during_reply(args.binary, args.output / name,
                                                                        moment, recover)
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: len(v["cases"]) for k, v in result.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
