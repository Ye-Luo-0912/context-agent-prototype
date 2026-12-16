"""Isolate price, retained claims, natural selection, post-read control and delivery state."""

import argparse
import asyncio
import json
from contextlib import nullcontext
from pathlib import Path
import secrets
import sys
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "context-views-20261216"
sys.path.insert(0, str(PREVIOUS))
import views as previous
import check_views as verify_old

base, old, p = previous.base, previous.old, previous.p
FLAGS = {
    "original": (),
    "price": ("DENSE_INPUT",),
    "blocks": ("CONTEXT_BLOCKS",),
    "natural": ("CONTEXT_BLOCKS", "NATURAL_FOCUS"),
    "view": ("CONTEXT_BLOCKS", "READ_VIEW"),
    "delivery": ("CONTEXT_BLOCKS", "DELIVERY_STATE"),
}
GROUPS = [("open", "reviewed", "history"), ("lookup", "pending", "plain")]
ORDER = [(*GROUPS[i], arm) for i in range(2)
         for arm in (list(FLAGS) if i == 0 else reversed(FLAGS))]


def configure(arm):
    modes = FLAGS[arm] if isinstance(arm, str) else arm
    original = base.g.notes.configure

    def settings(profile, turns):
        original(profile, turns)
        cfg = p.load_json(profile)
        for key in {*sum(FLAGS.values(), ()), "CONTEXT_CHOICES"}:
            cfg["environment"]["FOCUS_AGENT_" + key] = "1" if key in modes else "0"
        p.write_json(profile, cfg)
    return patch.object(base.g.notes, "configure", settings)


def pins(binary):
    return {"prior": previous.pins(binary), "order": [list(k) for k in ORDER],
            "modes": {name: list(v) for name, v in FLAGS.items()},
            "files": {f.name: p.digest(f) for f in (
                Path(__file__), HERE / "PROTOCOL.md",
                PREVIOUS / "check_views.py", PREVIOUS / "live.json")}}


def view_offered(q):
    return any(t["function"]["name"] == "context_manage" and
               "view" in t["function"]["parameters"]["properties"]["op"]["enum"]
               for t in q.get("tools", []))


def file_receipt(q):
    rows = [m for m in q["messages"] if m.get("name") == "file_delivery_state"]
    assert all(m["role"] == "user" for m in rows) and len(rows) <= 1
    return json.loads(rows[0]["content"]) if rows else None


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert not dry["live"] and dry["pins"] == identity
        assert [previous.entry_tuple(s) for s in dry["sessions"]] == ORDER
    root.mkdir()
    manifest = {"pins": identity, "live": bool(args.live), "sessions": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for block, case, mode, arm in ORDER:
            tag = secrets.token_hex(5)
            folder = root / tag
            with configure(arm):
                info = await old.run_one(binary, folder, block, case, mode, key)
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
    a = argparse.ArgumentParser()
    a.add_argument("--binary", type=Path, required=True)
    a.add_argument("--work", type=Path, required=True)
    a.add_argument("--dry", type=Path)
    a.add_argument("--live", choices=["after-read"])
    asyncio.run(main(a.parse_args()))
