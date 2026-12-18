"""Matched cold tasks. The prepared reads are local. Only free decisions can be forwarded."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "direction-history-20261216"
sys.path.insert(0, str(PREVIOUS))
import directions as old
import audit_directions as audit

base, p = old.base, old.p
MODES = ("original", "auto", "choice")
# Prior direction-history and project-basis settings stay fixed inside each triple.
GROUPS = [("lookup", "reviewed", "plain"), ("open", "reviewed", "history"),
          ("lookup", "named", "history"), ("lookup", "pending", "plain")]
ORDER = [(*group, arm) for i, group in enumerate(GROUPS)
         for arm in (MODES[i % 3:] + MODES[:i % 3])]
CHOICES = ["auto", "focus", "background"]


def pins(binary):
    return {"base": old.pins(binary), "order": [list(row) for row in ORDER],
            "files": {path.name: p.digest(path) for path in (
                HERE / "PROTOCOL.md", Path(__file__), PREVIOUS / "live.json",
                PREVIOUS / "audit_directions.py")}}  # include the frozen fixture helpers


def configuration(arm):
    configure = base.g.notes.configure

    def setup(profile, turns):
        configure(profile, turns)
        config = p.load_json(profile)
        config["environment"].update(
            FOCUS_AGENT_CONTEXT_BLOCKS="0" if arm == "original" else "1",
            FOCUS_AGENT_CONTEXT_CHOICES="1" if arm == "choice" else "0",
        )
        p.write_json(profile, config)
    return patch.object(base.g.notes, "configure", setup)


def field(q):
    tools = [t["function"]["parameters"]["properties"] for t in q.get("tools", [])
             if t["function"]["name"] == "fs_read"]
    return tools[0].get("context") if tools else None


def observation(q):
    rows = [m for m in q["messages"] if m.get("name") == "prior_project_observation"]
    assert all(m["role"] == "user" for m in rows) and len(rows) <= 1
    return json.loads(rows[0]["content"]) if rows else None


def entry_tuple(s):
    return s["block"], s["case"], s["mode"], s["arm"]


async def main(args):
    root = args.work.resolve()
    binary = args.binary.resolve(strict=True)
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert not dry["live"] and dry["pins"] == identity
        assert [entry_tuple(s) for s in dry["sessions"]] == ORDER
    root.mkdir()
    manifest = {"pins": identity, "live": bool(args.live), "sessions": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for block, case, mode, arm in ORDER:
            tag = secrets.token_hex(5)
            folder = root / tag
            with configuration(arm):
                info = await old.run_one(binary, folder, block, case, mode, key)
            start = p.load_json(folder / "requests.json")[1]
            assert observation(start) is None
            assert (field(start) or {}).get("enum") == (CHOICES if arm == "choice" else None)
            manifest["sessions"].append(
                {"tag": tag, "block": block, "case": case, "mode": mode, "arm": arm})
            p.write_json(root / "manifest.json", manifest)
            masked.append({"tag": tag, "instructions": list(old.goals(case)),
                           "routing_code": old.code_for(case, block),
                           "document": info["document"], "answer": info["answer"]})
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--dry", type=Path)
    cli.add_argument("--live", choices=["context-choices"])
    asyncio.run(main(cli.parse_args()))
