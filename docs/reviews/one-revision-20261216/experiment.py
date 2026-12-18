"""Paired cold decisions. Same CLI, record protection, fixtures and budget in both arms."""

import argparse
import asyncio
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "goal-contrast-20261216"
sys.path.insert(0, str(PREVIOUS))
import goals as g

p = g.p
ORDER = [
    (block, goal, variant)
    for i, (block, goal) in enumerate(g.ORDER)
    for variant in (("legacy", "revise") if i % 2 == 0 else ("revise", "legacy"))
]


def revision():
    return "project_memory", {
        "op": "revise", "id": g.TARGET, "text": g.PUT[1]["text"],
        "evidence_paths": g.PUT[1]["evidence_paths"],
    }


def pins(binary):
    return {
        "prior": g.identity(binary),
        "order": [list(s) for s in ORDER],
        "driver": p.digest(Path(__file__)),
        "protocol": p.digest(HERE / "PROTOCOL.md"),
        "relay": p.digest(Path(p.__file__)),
    }


async def run_one(binary, folder, block, arm, variant, key=None):
    configure = g.notes.configure
    original = p.native_turn

    def setup(profile, turns):
        configure(profile, turns)
        cfg = p.load_json(profile)
        cfg["environment"].update(
            FOCUS_AGENT_GOAL_OUTCOMES="1",
            FOCUS_AGENT_PROJECT_REVISION="1" if variant == "revise" else "0",
            FOCUS_AGENT_PROJECT_EVOLUTION="1",
        )
        p.write_json(profile, cfg)

    async def turn(
        binary, root, project, profile, nonce, name, instruction, permits, **kwargs
    ):
        def permit(tool, args):
            if tool == "project.memory" and args.get("op") == "withdraw":
                return False
            return permits(tool, args)

        return await original(
            binary, root, project, profile, nonce, name, instruction, permit, **kwargs
        )

    simulate = p.simulate

    def local_control(index, *args, **options):
        # Only the local positive control changes. The model segment is never scripted.
        if index == 70:
            return simulate(index, revision())
        if index == 71:
            return simulate(index, answer=g.DIRECT)
        return simulate(index, *args, **options)

    control = key is None and arm == "C" and variant == "revise"
    with (
        patch.object(p, "simulate", local_control) if control else nullcontext(),
        patch.object(g.notes, "configure", setup),
        patch.object(p, "native_turn", turn),
    ):
        info, answer = await g.session(binary, folder, block, arm, key)
    assert (
        info["readback"]
        and info["readback"][0]["memory_id"] == info["initial"]["memory_id"]
    )
    wire = p.load_json(folder / "wire.json")[3:]
    link = [m for m in wire[0]["messages"] if m.get("name") == "goal_outcomes"]
    [spec] = [t["function"] for t in wire[0]["tools"] if t["function"]["name"] == "project_memory"]
    props = spec["parameters"]["properties"]
    assert ("revise" in props["op"]["enum"]) == (variant == "revise")
    assert ("evidence_paths" in props) == (variant == "revise")
    assert len(link) == 1 and all(
        m["role"] == "user" for m in link
    )
    if link:
        import json

        goal = json.loads(link[0]["content"])
        assert goal["named_in"] == "current_user_message" and not goal["text_only"]
        [item] = goal["observations"]
        assert (
            item["id"] == g.TARGET
            and item["task_revision"] == 1
            and item["task_sources"] == "source_changed"
        )
        assert item["current_full_bodies_for_changes"] == 1
        assert item["last_project_observation_this_turn"]["lookup"]["revision"] == 1
        assert item["linked_observations"] == [
            {"id": g.notes.NOTE, "sources": "sources_unchanged"}
        ]
    if control:
        assert len(wire) == 2
        [receipt] = [json.loads(m["content"]) for m in wire[-1]["messages"]
                     if m.get("name") == "note_receipt"]
        assert receipt["current_task_revision"] == 2
        assert receipt["persistence_receipt"] == "project_catalog"
        assert receipt["project_receipt_for_this_revision_this_turn"] == "published"
    return info, answer


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            not dry["live"]
            and dry["pins"] == identity
            and len(dry["sessions"]) == len(ORDER)
        )
    root.mkdir()
    records = {"pins": identity, "live": bool(args.live), "sessions": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for block, arm, variant in ORDER:
            tag = secrets.token_hex(5)
            _, answer = await run_one(binary, root / tag, block, arm, variant, key)
            records["sessions"].append(
                {"tag": tag, "block": block, "arm": arm, "variant": variant}
            )
            p.write_json(root / "manifest.json", records)
            masked.append({"tag": tag, "answer": answer})
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    for field in ("binary", "work"):
        a.add_argument("--" + field, required=True, type=Path)
    a.add_argument("--dry", type=Path)
    a.add_argument("--live", choices=["one-revision"])
    asyncio.run(main(a.parse_args()))
