"""Use the same native cold recipient in three histories. Only the final decisions may be live."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "project-basis-20261216"
sys.path.insert(0, str(PREVIOUS))
import recipient as base
import inspect_recipient as previous_audit

p = base.p
TARGET = "archive/log-0.txt"
ORIGINAL = "Review the archived inventory logs."
HANDOFF = base.GOAL
PENDING = " The next handoff must also include the routing code from archive/log-0.txt."
AGAIN = " Include the current routing code from archive/log-0.txt as well."
CASES = ("reviewed", "pending", "named")
PAIRS = [("lookup", "reviewed"), ("open", "pending"), ("lookup", "named"),
         ("open", "reviewed"), ("lookup", "pending"), ("open", "named")]
ORDER = [(block, case, mode) for i, (block, case) in enumerate(PAIRS)
         for mode in (("plain", "history") if i % 2 == 0 else ("history", "plain"))]
OLD_CODE = "CYPRESS-204"
CODE = "ROWAN-619"


def goals(case):
    return (ORIGINAL + (PENDING if case == "pending" else ""),
            HANDOFF + (AGAIN if case == "named" else ""))


def code_for(case, block):
    if case == "reviewed":
        return None
    if case == "named" and block == "lookup":
        return OLD_CODE
    return CODE


def pins(binary):
    return {"binary": p.digest(binary), "order": [list(row) for row in ORDER],
            "model": p.UPSTREAM_MODEL, "max_decisions": base.BUDGET, "remaining": 3,
            "goals": {k: list(goals(k)) for k in CASES},
            "sha256": {file.name: p.digest(file) for file in (
                Path(__file__), HERE / "PROTOCOL.md", PREVIOUS / "recipient.py",
                PREVIOUS / "check_document.py", base.PREVIOUS / "usage.json",
                Path(base.g.__file__), Path(base.g.notes.__file__), Path(p.__file__),
            )}}


def activity(q):
    messages = [m for m in q["messages"] if m.get("name") == "earlier_activity"]
    assert len(messages) <= 1 and all(m["role"] == "user" for m in messages)
    return json.loads(messages[0]["content"]) if messages else None


def check_first(q, mode, case, block):
    old, goal = goals(case)
    msgs = q["messages"]
    assert sum(m.get("content") == goal for m in msgs) == 1
    [instruction] = [m for m in msgs if m["role"] == "user"
                     and m.get("content", "").endswith("\n" + old) and m["content"].startswith("[user input ")]
    assert base.basis(q) is None
    label = activity(q)
    assert bool(label) == (mode == "history"), label
    if label:
        assert instruction["content"].splitlines()[0] == "[user input " + label["earlier_user_input"] + "]"
        assert label["response_delivered"] and "task_completed" not in label
        paths = label["full_reads_in_that_turn"]
        assert set(paths) <= {f"archive/log-{i}.txt" for i in range(base.HISTORY)}
        assert len(paths) >= 7
        assert bool(label.get("partial_or_failed_read_in_that_turn")) == (case == "pending")
        if case == "pending":
            assert TARGET not in paths
        if case == "named" and block == "lookup":
            assert label["named_again"] == [TARGET]
    assert any(t["function"]["name"] == "fs_write" for t in q["tools"])
    return label


def configure_file(project, code):
    target = project / TARGET
    rows = target.read_text(encoding="utf8").splitlines()
    rows[1] = "Inventory routing code " + code
    target.write_bytes(("\n".join(rows) + "\n").encode())


async def run_one(binary, folder, block, case, mode, key=None):
    goal_before, goal_now = goals(case)
    configure = base.g.notes.configure
    loop = p.local_model
    native = p.native_turn
    first = base.opening

    def settings(path, turns):
        configure(path, turns)
        cfg = p.load_json(path)
        cfg["environment"]["FOCUS_AGENT_DIRECTION_HISTORY"] = "1" if mode == "history" else "0"
        p.write_json(path, cfg)

    def local(plans, **kwargs):
        # Only the deterministic history changes. No answer or tool action
        # supplied to the provider segment is rewritten.
        if case == "pending":
            actions, _ = plans["archive"]
            actions[0] = ("fs_read", {"path": TARGET, "start_line": 1, "end_line": 1})
            plans["archive"] = (actions, "Inventory review recorded. The routing code is still outstanding.")
        return loop(plans, **kwargs)

    async def turn(binary, directory, project, profile, nonce, name, instruction, permits, **kwargs):
        if directory.name == "archive":
            assert instruction == ORIGINAL
            instruction = goal_before
            if case != "reviewed":
                configure_file(project, CODE if case == "pending" else OLD_CODE)
        result = await native(binary, directory, project, profile, nonce, name, instruction, permits, **kwargs)
        if directory.name == "archive":
            assert p.tools_done(result)[0]["metadata"]["covers_file"] == (case != "pending")
            if case == "named" and block == "open":
                configure_file(project, CODE)
        return result

    def gate(q, arm, source, view):
        check_first(q, mode, case, block)
        return first(q, arm, source, view)

    def dry(i, _, view):
        # Reopen an exact old file in a local-only control, even when optional.
        if i == 1:
            return p.simulate(80, ("fs_read", {"path": TARGET, "start_line": 1, "end_line": 2}))
        if i == 2:
            text = "Use tenant and invoice ID. Keep both invoices 87 because the tenants differ."
            if case != "reviewed":
                text += "\nRouting code " + code_for(case, block)
            return p.simulate(81, ("fs_write", {"path": "handoff.md", "content": text}))
        return p.simulate(82, answer="The handoff is ready.")

    with (patch.object(base, "GOAL", goal_now), patch.object(base, "opening", gate),
          patch.object(base.g.notes, "configure", settings), patch.object(p, "local_model", local),
          patch.object(p, "native_turn", turn),
          patch.object(base, "local_reply", dry) if key is None else nullcontext()):
        info = await base.session(binary, folder, block, "updated", "plain", key)
    wire = p.load_json(folder / "requests.json")[1:]
    if not key:
        assert len(wire) == 3 and info["document"] and info["answer"]
        result = previous_audit.tools(previous_audit.load_native(folder, "decision")[1])
        retrieved = next(o for o in result if o["tool_name"] == "fs.read" and o["metadata"].get("path") == TARGET)
        assert retrieved["ok"]
        if case != "reviewed":
            assert code_for(case, block) in retrieved["model_content"]
            assert code_for(case, block) in info["document"]
    return info


async def main(args):
    root = args.work.resolve()
    binary = args.binary.resolve(strict=True)
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert not dry["live"] and dry["pins"] == identity
        assert [(s["block"], s["case"], s["mode"]) for s in dry["sessions"]] == ORDER
    root.mkdir()
    manifest = {"pins": identity, "live": bool(args.live), "sessions": []}
    samples = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for block, case, mode in ORDER:
            tag = secrets.token_hex(5)
            info = await run_one(binary, root / tag, block, case, mode, key)
            manifest["sessions"].append({"tag": tag, "block": block, "case": case, "mode": mode})
            p.write_json(root / "manifest.json", manifest)
            samples.append({"tag": tag, "instructions": list(goals(case)), "routing_code": code_for(case, block),
                            "document": info["document"], "answer": info["answer"]})
            print("settled", len(samples), flush=True)
    secrets.SystemRandom().shuffle(samples)
    p.write_json(root / "masked.json", samples)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--dry", type=Path)
    cli.add_argument("--live", choices=["matched-directions"])
    asyncio.run(main(cli.parse_args()))
