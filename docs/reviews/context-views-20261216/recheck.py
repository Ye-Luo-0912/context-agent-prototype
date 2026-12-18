"""Check the last tool round, a rolled file miss, and invalidation after writing. No provider."""

import argparse
import asyncio
import json
from pathlib import Path

from pressure import replay
from views import p, PREVIOUS


def inspect(q):
    lines = [line for m in q["messages"] for line in (m.get("content") or "").splitlines()
             if line.startswith("DECISION BUDGET:")]
    assert len(lines) == 1
    misses = [json.loads(m["content"]) for m in q["messages"]
              if m.get("name") == "earlier_file_observation" and m["role"] == "user"]
    return {"budget": lines[0], "miss": misses,
            "write_tool": any(t["function"]["name"] == "fs_write" for t in q.get("tools", []))}


async def main(binary, root):
    root.mkdir()
    cases = [s for s in p.load_json(PREVIOUS / "live.json")["sessions"] if not s["readback"]]
    rows = []
    for i, sample in enumerate(cases):
        folder = root / f"c{i}"
        result = await replay(binary, folder, sample, "choice")
        qs = p.load_json(folder / "requests.json")[1:]
        first, last_action, final = map(inspect, qs)
        assert result["claim"] and result["compacted"] and result["write_tool"]
        assert "At most one further tool round" in first["budget"]
        assert "No tool rounds remain after this response" in last_action["budget"]
        assert "This decision is text-only" in final["budget"] and not final["write_tool"]
        assert not first["miss"] and not final["miss"]
        expected_miss = any(a["decision"] == 1 and a.get("path") == "handoff.md" and not a["ok"]
                            for a in sample["actions"])
        assert bool(last_action["miss"]) == expected_miss, last_action
        if expected_miss:
            assert last_action["miss"] == [{"absent_at_read": "handoff.md",
                                            "later_workspace_mutation_observed_this_turn": False}]
        rows.append({"prior_tag": result["prior_tag"], "first": first, "last_action": last_action,
                     "final": final, "restored": result["claim"], "sources": result["visible_originals"]})
        p.write_json(root / "recheck.json", {"binary": p.digest(binary), "rows": rows})
        print(i, result["prior_tag"], "ok", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
