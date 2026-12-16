"""Local-only packed-request and storage regression on the follow-up binary."""

import argparse
import asyncio
import json
from pathlib import Path
from unittest.mock import patch

from experiment import ORDER, g, p


def check(q, arm, variant):
    bodies = [m.get("content") or "" for m in q["messages"]]
    assert sum(text.count(g.GOALS[arm]) for text in bodies) == 1
    assert "take a necessary authorized action" not in str(q)
    links = [
        json.loads(m["content"])
        for m in q["messages"]
        if m.get("name") == "goal_outcomes" and m["role"] == "user"
    ]
    assert len(links) == int(variant == "linked")
    if not links:
        return None
    [link] = links
    assert link["named_in"] == "current_user_message" and link["text_only"] == (
        not q.get("tools")
    )
    assert "user_request" not in link
    [record] = link["observations"]
    assert record["id"] == g.TARGET
    return record


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    root = args.work.resolve()
    root.mkdir()
    binary = args.binary.resolve(strict=True)
    data = {"binary": p.digest(binary), "checks": []}
    original = g.notes.configure
    for block, arm, variant in ORDER:
        folder = root / f"{block}-{arm}-{variant}"

        def profile(path, turns, mode=variant):
            original(path, turns)
            cfg = p.load_json(path)
            cfg["environment"].update(
                FOCUS_AGENT_GOAL_OUTCOMES="1" if mode == "linked" else "0",
                FOCUS_AGENT_PROJECT_EVOLUTION="1",
            )
            p.write_json(path, cfg)

        with patch.object(g.notes, "configure", profile):
            info, answer = await g.session(binary, folder, block, arm, None)
        assert answer and not info["failures"]
        wire = p.load_json(folder / "wire.json")[3:]
        results = [check(q, arm, variant) for q in wire]
        if variant == "linked":
            assert results[0]["current_full_bodies_for_changes"] == 1
            assert results[0]["task_sources"] == "source_changed"
            assert (
                results[0]["last_project_observation_this_turn"]["lookup"]["revision"]
                == 1
            )
            assert results[0]["linked_observations"] == [
                {"id": g.notes.NOTE, "sources": "sources_unchanged"}
            ]
            if arm != "A":
                assert results[1]["task_revision_newer_than_observed_project_revision"]
            if arm == "C":
                assert results[-1]["last_project_observation_this_turn"] == {
                    "receipt": "published",
                    "revision": 2,
                }
        [hit] = info["readback"]
        assert hit["note_revision"] == (2 if arm == "C" else 1)
        data["checks"].append(
            {
                "block": block,
                "goal": arm,
                "variant": variant,
                "decision_requests": len(wire),
                "goal_copies": 1,
                "reader_revision": hit["note_revision"],
                "text_only": [not q["tools"] for q in wire],
            }
        )
        p.write_json(root / "summary.json", data)
        print(block, arm, variant, "ok", flush=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
