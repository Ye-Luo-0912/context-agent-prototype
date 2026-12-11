"""Exercise a history question across a real note rewrite, cold reopen and change of subject."""

import argparse
import asyncio
import json
from pathlib import Path

import natural_note_recall_native as recall
from natural_note_live_case import KEEP_TEXT, QUESTION, WARM_GOAL
from product_trial import digest, inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_selection_trial import configure


async def exercise(binary, creator, root, keep, candidate, *, recorded_put=None):
    project, seed = recall.prepare(root, recall.Case("rewrite", QUESTION, press=True))
    source = project / recall.PRESS_SOURCE
    updated = KEEP_TEXT if keep else recall.PRESS_NEW
    current = "十二" if keep else "十"
    head = f"标签套印检查暂停原因：原因无法从目前的材料确认。当前验收基准线间距为{current}毫米。"
    read = ("fs_read", {"path": recall.PRESS_SOURCE})
    put = (
        "task_notes",
        {
            "op": "put",
            "id": recall.PRESS_TARGET,
            "kind": "finding",
            "expected_revision": 3,
            "scope": "sources",
            "text": head,
            "evidence_paths": [recall.PRESS_SOURCE],
        },
    )
    if recorded_put is not None:
        head = recorded_put["text"]
        put = ("task_notes", recorded_put)
    reads = [("fs_read", {"path": path}) for path in put[1]["evidence_paths"]]
    plans = {
        "warm": (seed, "The investigation is recorded."),
        "revise": ([*reads, put], updated),
        "reopen": ([read], updated),
        "historical": ([], "当时记录为十二毫米，等新版样张后再复核。"),
        "unrelated": ([], "The other question is open."),
    }
    wires = {phase: [] for phase in plans if phase != "warm"}

    def capture(phase, ordinal, request):
        if phase in wires:
            wires[phase].append(request)

    def permit(tool, _arguments):
        return tool in recall.history.TOOLBOX

    views = {}
    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(
            root, project, endpoint, "local", extra_tools=recall.history.TOOLBOX
        )
        configure(profile, len(seed) + 10)
        task = None
        for phase, instruction in [
            ("warm", WARM_GOAL),
            ("revise", QUESTION),
            ("reopen", QUESTION),
            ("historical", "上次的标签套印检查为什么暂停？"),
            ("unrelated", "How many seats are in the cafeteria?"),
        ]:
            directory = root / phase
            directory.mkdir()
            model.update(mode=phase, round=0)
            run = await native_turn(
                creator
                if phase == "warm" or (phase == "revise" and recorded_put is not None)
                else binary,
                directory,
                project,
                profile,
                "loopback",
                "history",
                instruction,
                permit,
                expected_task=task,
            )
            if phase == "warm":
                assert run["code"] == 0
                task = run["task_id"]
                source.write_bytes((updated + "\n").encode())
                continue
            assert run["task_id"] == task and run["ready"]["resumed_from_checkpoint"]
            outputs = [e["output"] for e in recall.history.events(run, "tool_finished")]
            if phase in ("revise", "reopen"):
                assert outputs[0]["tool_name"] == "fs.read" and outputs[0]["ok"]
                assert updated in outputs[0]["model_content"]
            if phase == "revise":
                assert all(o["ok"] for o in outputs)
                saved = json.loads(outputs[-1]["model_content"])
                assert saved["changed"] and saved["persistence"] == "checkpoint"
                assert saved["note"]["revision"] == 4 and saved["note"]["text"] == head
            review = await inspect(
                binary, project, profile, "--session=history", "--review", "--jsonl"
            )
            assert (
                review["delivery"] == "delivered"
                and review["answer"]["text"] == plans[phase][1]
            )
            views[phase] = []
            for request in wires[phase]:
                exposed = recall.note_exposure(
                    request, recall.PRESS_TARGET, recall.PRESS_FAILURE
                )
                versions = [
                    v
                    for row in recall.history.note_rows(request)
                    if row["id"] == recall.PRESS_TARGET
                    for v in row.get("superseded_versions", [])
                    if v["revision"] == 2
                ]
                exposed["read_at_recording"] = (
                    versions[0].get("read_at_recording") if versions else None
                )
                views[phase].append(exposed)
            if recorded_put is not None and phase == "reopen":
                break  # This control covers the first reopen of the old writer's checkpoint.
    assert views["revise"][0]["full_prior_claim_visible"]
    if recorded_put is None:
        assert not views["unrelated"][0]["full_prior_claim_visible"]
    if candidate:
        checked = (
            ("revise", "reopen", "historical") if recorded_put is None else ("reopen",)
        )
        for phase in checked:
            for index, row in enumerate(views[phase]):
                assert (
                    row["full_prior_claim_visible"]
                    and row["source_validity"] == "source_changed"
                ), (phase, row)
                assert row["changed_resources"] == [recall.PRESS_SOURCE]
                assert row["read_at_recording"] == {
                    "path": recall.PRESS_SOURCE,
                    "start_line": 1,
                    "end_line": 1,
                    "complete_window": True,
                }
                assert row["head_revision"] == (
                    3 if phase == "revise" and index < 2 else 4
                )
    write_json(root / "wires.json", wires)
    return views


async def main(args):
    args.work.mkdir(parents=True, exist_ok=False)
    arms = {"candidate": args.binary}
    if args.baseline:
        arms = {"baseline": args.baseline, **arms}
    summary = {"supplier_requests": 0, "arms": {}}
    for arm, binary in arms.items():
        summary["arms"][arm] = {
            "binary_sha256": digest(binary),
            "creator_sha256": digest(args.creator or binary),
        }
        for keep in (False, True):
            case = "keep" if keep else "change"
            views = await exercise(
                binary.resolve(),
                (args.creator or binary).resolve(),
                args.work / arm / case,
                keep,
                arm == "candidate",
            )
            summary["arms"][arm][case] = views
            print(
                arm,
                case,
                "after write",
                views["revise"][-1]["full_prior_claim_visible"],
                "on reopen",
                views["reopen"][0]["full_prior_claim_visible"],
                flush=True,
            )
            write_json(args.work / "summary.json", summary)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument(
        "--creator",
        type=Path,
        help="Create both arms' initial checkpoints with this binary.",
    )
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
