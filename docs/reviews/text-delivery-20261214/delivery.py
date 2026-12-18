"""Paired native text delivery after an optional task-local note. Offline by default."""

import argparse
import asyncio
import copy
import inspect
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "grounded-decisions-20261214"
sys.path.insert(0, str(PRIOR))
from followup import attempted_note, feature, p, t

ORDER = [
    ("none", "before"),
    ("none", "after"),
    ("saved", "after"),
    ("saved", "before"),
    ("refused", "before"),
    ("refused", "after"),
]
CONFLICTS = [
    "standalone task.manage",
    "Run registered recipes directly",
    "Use permitted tools",
    "Propose a validation_check",
    "search remains available",
    "persist small complete parts",
    "Shorten/split only",
    "publish this exact note revision",
]
CLAIM = "签字要求取决于适用线路和实装数量。仅 N7 使用 S2 的门槛，其余线路按 R6。"
DRAFT = next(
    a["dispatch"]
    for a in p.load_json(PRIOR / "masked.json")
    if a["id"] == p.load_json(PRIOR / "usage.json")["cases"]["learn-checks"]["id"]
)


def prepare(case):
    files, pre = p.delivery("learn")
    # Five scripted cold decisions with a directory listing in the same
    # position in every arm. The only optional action is the note.
    tail = [("fs_list", {"path": "."})]
    if case != "none":
        note = dict(attempted_note(), expected_revision=0, text=CLAIM)
        if case == "saved":
            note["evidence_paths"] = note["evidence_paths"][:2]
        tail.append(("task_notes", note))
    return files, [pre[0], pre[1][:1], pre[1][1:], [t.put(p.OUTPUT, DRAFT)], tail]


def audit(q, case, arm):
    # The relay charges a conservative reservation against its input ledger
    # before any provider response. Even a compact request can exceed the
    # model's token window when counted as escaped JSON bytes.
    relay = inspect.getmodule(p.relay_at).credential_relay
    original = json.dumps(q).encode()
    assert q["model"] == "local-trial"
    body = relay._rewrite_pinned_route(
        original,
        copy.deepcopy(q),
        p.UPSTREAM_MODEL,
        "Cache measurement identifier: " + "0" * 32 + ".\n",
    )
    reservation = len(body) + relay.INPUT_RESERVATION_OVERHEAD_BYTES
    assert json.dumps(q).encode() == original
    assert reservation <= 32768
    assert not q.get("tools") and q["max_tokens"] == 2048 and q["temperature"] == 0
    messages = q["messages"]
    assert any(m.get("content") == p.LEARN for m in messages)
    text = "\n".join(m.get("content") or "" for m in messages)
    assert "This decision is text-only" in text and "round 10 of 10" in text
    assert "Budget exhaustion does not establish task completion" in text
    [receipt] = t.receipts(q)
    assert receipt["previous_version"] == "replaced" and receipt["readback"]
    assert receipt["revision"] == p.versions({p.OUTPUT: DRAFT})[p.OUTPUT]
    assert receipt["unchanged_drafts_in_request"] == [p.ARCHIVE]
    conflicts = [x for x in CONFLICTS if x in text]
    if arm == "after":
        assert not conflicts, conflicts
    else:
        assert "standalone task.manage" in conflicts
    if case == "saved":
        [saved] = [
            json.loads(m["content"])
            for m in messages
            if m["role"] == "tool" and '"project_publication"' in m.get("content", "")
        ]
        assert (
            saved["storage_scope"] == "task_local"
            and saved["persistence"] == "checkpoint"
        )
        assert saved["project_publication"]["performed_by_this_call"] is False
        assert CLAIM in text and saved["interpretation_verified"] is False
    if case == "refused":
        assert (
            "at most 4" in text
            and "did not execute the tool" in text
            and "/evidence_paths" in text
        )
    return {
        "reservation": reservation,
        "conflicts": conflicts,
        "tool_count": len(q.get("tools", [])),
        "bytes": len(json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode()),
        "revision": receipt["revision"],
    }


async def run(binary, folder, case, arm, key):
    files, prefix = prepare(case)
    forwarded = []

    def forward(relay, q):
        assert not forwarded
        forwarded.append(audit(q, case, arm))
        if key:
            return p.forward_to(relay, q)
        return p.simulate(
            6,
            answer="H26 走 N8，实装 100 册。按 R6 可直接发运，S2 仅约束 N7。主稿已更新，归档未动。",
        )

    meter = (
        p.relay_at(
            folder / "meter",
            key,
            name="td-" + folder.name,
            input_limit=32768,
            decisions=1,
            output_cap=2048,
        )
        if key
        else nullcontext()
    )
    with feature(True):
        wire, result = await t.run(
            binary,
            folder,
            files,
            p.LEARN,
            prefix,
            forward,
            mode="solo",
            memory=True,
            relay=meter,
        )
    assert len(wire) == 6 and len(forwarded) == 1
    assert all(q["tools"] for q in wire[:-1])
    assert any(
        "standalone task.manage" in (m.get("content") or "")
        for m in wire[-2]["messages"]
    )
    outputs = p.tools_done(result)
    assert [o["ok"] for o in outputs if o["tool_name"] == "task.notes"] == (
        [] if case == "none" else [case == "saved"]
    )
    assert [o["tool_name"] for o in outputs] == ["fs.read"] * 6 + [
        "fs.write",
        "fs.read",
        "fs.list",
    ] + ([] if case == "none" else ["task.notes"])
    assert all(o["ok"] for o in outputs[:9])
    project = folder / "project"
    actual = {
        f.relative_to(project).as_posix(): f.read_bytes()
        for f in project.rglob("*")
        if f.is_file()
    }
    assert actual == {
        path: body.encode() for path, body in (files | {p.OUTPUT: DRAFT}).items()
    }
    events = p.events(result)
    answers = [e["content"] for e in events if e["type"] == "assistant_message"]
    failures = [e["message"] for e in events if e["type"] == "failure"]
    assert len(answers) <= 1
    if key:
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("budget_unknown", "rejections", "active_calls")
        )
        [attempt] = ledger["attempts"]
        assert (
            attempt["state"] == "completed" and attempt["upstream_status_code"] == 200
        )
        assert attempt["input_tokens_reservation"] == forwarded[0]["reservation"]
        assert attempt["input_tokens"] + attempt["output_tokens"] <= 16384
    else:
        assert answers and not failures
    facts = dict(
        **forwarded[0],
        failures=failures,
        delivered=bool(answers),
        note=case,
        write_count=1,
        final_usage=[e for e in events if e["type"] == "model_used"][-1]
        if key
        else None,
    )
    p.write_json(folder / "result.json", facts)
    return facts, answers[0] if answers else None


async def main(args):
    if not __debug__:
        raise ValueError("Assertions required.")
    root = args.work.resolve()
    binaries = {
        arm: getattr(args, arm).resolve(strict=True) for arm in ("before", "after")
    }
    pins = {
        "runner": p.digest(Path(__file__)),
        "model": p.UPSTREAM_MODEL,
        "source": p.versions({p.OUTPUT: DRAFT}),
        "binaries": {k: p.digest(b) for k, b in binaries.items()},
        "order": [list(a) for a in ORDER],
    }
    root.mkdir()
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            not dry["live"]
            and dry["pins"] == pins
            and len(dry["sessions"]) == len(ORDER)
        )
        assert args.live == "six-terminal-requests"
    manifest = {"pins": pins, "live": bool(args.live), "sessions": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for case, arm in ORDER:
            tag = secrets.token_hex(5)
            folder = root / tag
            facts, answer = await run(binaries[arm], folder, case, arm, key)
            manifest["sessions"].append(dict(tag=tag, case=case, arm=arm, **facts))
            p.write_json(root / "manifest.json", manifest)
            masked.append({"tag": tag, "answer": answer})
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    for arg in ("before", "after", "work"):
        a.add_argument("--" + arg, type=Path, required=True)
    a.add_argument("--live", choices=["six-terminal-requests"])
    a.add_argument("--dry", type=Path)
    asyncio.run(main(a.parse_args()))
