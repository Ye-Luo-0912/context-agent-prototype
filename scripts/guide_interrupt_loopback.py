"""Cancel after the save receipt. Restore a named session without resubmitting its draft."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, t
from product_trial import clean_env
from save_reply_loopback import DRAFT, FIRST, SECOND, action


async def cancel_at_review(binary, folder, project, profile, nonce):
    # Use the operator's public turn identity. The process is free to
    # settle a racing model operation, but may not deliver its result.
    owner = None
    with (folder / "native.jsonl").open("xb") as journal, (folder / "stderr.txt").open("xb") as err:
        client = await asyncio.create_subprocess_exec(
            str(binary.resolve()), f"--settings={profile.resolve()}", "--session=saved",
            "--jsonl", "--interactive-approvals", t.FOLLOW, cwd=project,
            env={**clean_env(), "OPENAI_API_KEY": nonce}, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=err, limit=4 * 1024 * 1024,
        )
        try:
            async with asyncio.timeout(90):
                async for line in client.stdout:
                    journal.write(line)
                    msg = json.loads(line)
                    check(msg["kind"] != "approval_requested", "unexpected approval")
                    if msg["kind"] != "event":
                        continue
                    event = msg["event"]["event"]
                    if event["type"] == "autonomous_execution_reviewed":
                        check(owner is None, "second review")
                        owner = event["task_id"]
                        command = dict(op="cancel", task_id=owner, turn_id=event["turn_id"])
                        client.stdin.write(t.session.encode(dict(id="cancel", command=command)) + b"\n")
                        await client.stdin.drain()
                await client.wait()
        finally:
            if client.returncode is None:
                client.kill()
                await client.wait()
    check(owner, "no review reached")
    return owner


async def main(binary, root):
    root.mkdir(parents=True)
    lab = j.Lab(binary, root)
    folder = root / "interrupt"
    folder.mkdir()
    project, s = lab.project, t.session
    with s.transport(root, dict(s.LIMITS, max_requests=12)) as channel:
        state, plans, callbacks, relay = channel
        state.update(mode="interrupt", round=0)

        def observe(phase, index, req):
            notes = {m["name"]: json.loads(m["content"]) for m in req["messages"]
                     if m.get("name") == "lesson_candidate"}
            choices = [FIRST] if index == 0 else [action(notes)] if index == 1 else []
            plans[phase] = ([None] * index + choices, "Uncommitted alternative")

        callbacks.update(observe=observe, forward=lambda *_: None, additional={0: [SECOND]})
        profile = s.native_profile(folder, project, relay.base_url, s.MODEL, state=root / "state",
                                   extra_tools=("fs.read", "task.notes", "project.memory"))
        s.configure(profile, "solo")
        data = s.read(profile)
        data["environment"].update(FOCUS_AGENT_DECISION_NOTES="deliberate",
                                   FOCUS_AGENT_CONTEXT_BLOCKS="1", FOCUS_AGENT_READ_TOGETHER="1")
        s.write_json(profile, data)
        owner = await cancel_at_review(binary, folder, project, profile, relay.token)
        review = await s.inspect(binary, project, profile, "--session=saved", "--review", "--jsonl")
        kinds = [e["type"] for e in t.events(folder)]
        check(kinds.index("checkpoint_durable", kinds.index("task_note_recorded"))
              < kinds.index("autonomous_execution_reviewed") < kinds.index("turn_cancelled")
              and not set(kinds).intersection({"turn_completed", "assistant_message", "task_completed"})
              and review["delivery"] == "not_delivered" and not review.get("answer")
              and review["latest_turn"]["outcome"] == {"kind": "cancelled", "reason": "requested"},
              "unconfirmed interruption")
        note = t.local_note(folder)
        answer = "Reopened and inspected."
        row = await lab.run("reopen", [("task_notes", dict(op="list"))], channel=channel,
                            session_name="saved", owner=owner, answer=answer)
        check(row["task"] == owner and row["answer"] == answer and not row["writes"]
              and not row["approvals"] and row["tools"] == [["task.notes", True]]
              and not any(text in json.dumps(lab.packets) for text in [DRAFT, "Uncommitted alternative"]),
              "cancelled draft or operation replayed")
        (output,) = [e["output"] for e in t.events(root / "reopen") if e["type"] == "tool_finished"]
        listing = json.loads(output["model_content"])
        (restored,) = listing["notes"]
        check(listing["task_id"] == owner == note["task_id"] and restored["id"] == note["id"]
              and restored["revision"] == note["revision"] == 1 and restored["coverage"]["confirmed"] == 2
              and restored["validity"] == "sources_unchanged", "lost committed guide")
    write_json(root / "CONTROL.json", dict(sha256=digest(binary), cancelled=True, first_delivery=review["delivery"],
                                          restored_revision=restored["revision"], confirmed_sources=2,
                                          repeated_writes=row["writes"], new_answer_delivered=row["delivered"]))
    print("Verified cancellation and cold restore")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(main(args.binary.resolve(), args.output.resolve()))
