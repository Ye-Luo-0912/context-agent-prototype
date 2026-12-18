"""Cold A/B/C comparison. Local by default. The prior runner and cases are read-only."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
LAST = HERE.parent / "note-outcomes-20261214"
sys.path.insert(0, str(LAST))
import accounting as previous

base = previous.driver
p = base.p
MODES = {"A": "full", "B": "deduplicate", "C": "changes"}
SCHEDULE = [
    ("changed", "A"),
    ("repeat", "B"),
    ("changed", "C"),
    ("repeat", "C"),
    ("changed", "B"),
    ("repeat", "A"),
]
FLAG = "FOCUS_AGENT_REJECTED_NOTE_HISTORY"


def events(path):
    stream = [
        json.loads(line).get("event", {}).get("event", {})
        for line in (path / "cold/native.jsonl").read_bytes().splitlines()
    ]
    return [e for e in stream if "type" in e]


def expand(text, values):
    if "same_rejected_text_as_call" in text:
        source = values[text["same_rejected_text_as_call"]]["text"]
        assert isinstance(source, str)
        return source
    source = values[text["rejected_text_from_call"]]["text"]
    assert isinstance(source, str)
    parts = []
    for span in text["old_parts_literal_or_char_start_count"]:
        if isinstance(span, str):
            parts.append(span)
        else:
            start, count = span
            assert 0 <= start < start + count <= len(source)
            parts.append(source[start : start + count])
    return "".join(parts)


def check_packet(q, ev, mode):
    # Use the original native journal, not the previous projected request.
    calls = {e["call"]["id"]: e["call"] for e in ev if e["type"] == "tool_started"}
    results = {
        e["output"]["call_id"]: e["output"] for e in ev if e["type"] == "tool_finished"
    }
    messages = q["messages"]
    sent = [
        c for m in messages if m["role"] == "assistant" for c in m.get("tool_calls", [])
    ]
    sent_ids = [c["id"] for c in sent]
    assert sent_ids == [m["tool_call_id"] for m in messages if m["role"] == "tool"]
    args = {c["id"]: json.loads(c["function"]["arguments"]) for c in sent}
    assert len(args) == len(sent_ids)
    full = refs = deltas = old_bytes = new_bytes = 0
    for c in sent:
        key = c["id"]
        original = calls[key]
        assert c["function"]["name"].replace("_", ".") == original["name"] or c[
            "function"
        ]["name"] == original["name"].replace(".", "_")
        value = args[key]
        old = original["arguments"]
        if original["name"] != "task.notes" or old.get("op") != "put":
            assert old == value
            continue
        result = results[key]
        metadata = result["metadata"]
        text = value.get("text")
        if old != value:
            assert mode != "A" and isinstance(text, dict)
            assert result["ok"] is False and metadata["executed"] is False
            assert metadata["failure_class"] == "schema_mismatch"
            assert (
                metadata["_execution_facts"]["argument_schema_repair"]["pointer"]
                == "/text"
            )
            assert (value | {"text": expand(text, args)}) == old
            if "same_rejected_text_as_call" in text:
                refs += 1
            else:
                assert mode == "C"
                deltas += 1
        if isinstance(old.get("text"), str) and len(old["text"]) > 400:
            assert not result["ok"] and metadata["executed"] is False
            body = next(m["content"] for m in messages if m.get("tool_call_id") == key)
            assert body == result["model_content"]
            full += int(isinstance(text, str))
            old_bytes += len(json.dumps(old["text"], ensure_ascii=False).encode())
            new_bytes += len(
                json.dumps(text, ensure_ascii=False, separators=(",", ":")).encode()
            )
    assert new_bytes <= old_bytes
    return {
        "full": full,
        "refs": refs,
        "deltas": deltas,
        "field_bytes_saved": old_bytes - new_bytes,
    }


def check_session(folder, case, arm):
    ev = events(folder)
    wire = p.load_json(folder / "wire.json")
    packets = [check_packet(q, ev, arm) for q in wire]
    first = packets[3]
    assert first["full"] == (
        2 if arm == "A" or (arm == "B" and case == "changed") else 1
    )
    assert first["deltas"] == int(arm == "C" and case == "changed")
    assert first["refs"] == int(arm != "A" and case == "repeat")
    for q in wire[3:]:
        assert q["temperature"] == 0 and q["max_tokens"] == 2048
    q = wire[3]
    assert any(
        m.get("content") == base.INVOICE.goal and m["role"] == "user"
        for m in q["messages"]
    )
    for line in [base.INVOICE.updated_source.strip(), base.INVOICE.observation]:
        assert any(
            line in (m.get("content") or "")
            for m in q["messages"]
            if m["role"] == "tool"
        )
    return packets[3:]


def pins(binary):
    paths = [
        Path(__file__),
        Path(base.__file__),
        LAST / "prior-attempts.json",
        LAST / "replay.py",
        Path(base.notes.__file__),
    ]
    return {
        "binary": p.digest(binary),
        "sources": {path.name: p.digest(path) for path in paths},
        "model": base.notes.UPSTREAM_MODEL,
        "schedule": [list(s) for s in SCHEDULE],
    }


async def run(args):
    if not __debug__:
        raise ValueError("enable assertions")
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            dry["pins"] == identity
            and not dry["live"]
            and len(dry["sessions"]) == len(SCHEDULE)
        )
    manifest = {"pins": identity, "live": bool(args.live), "sessions": []}
    configure = base.notes.configure
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for case, mode in SCHEDULE:
            tag = secrets.token_hex(5)
            folder = root / tag

            def configure_mode(path, turns, arm=mode):
                configure(path, turns)
                config = p.load_json(path)
                config["environment"][FLAG] = MODES[arm]
                p.write_json(path, config)

            with patch.object(base.notes, "configure", configure_mode):
                info, answer = await base.pending(binary, folder, case, "after", key)
            info["packets"] = check_session(folder, case, mode)
            p.write_json(folder / "observations.json", info)
            if key:
                ledger = p.load_json(folder / "meter/wire.json")
                assert ledger["relay_closed"] and not any(
                    ledger[k] for k in ("rejections", "active_calls", "budget_unknown")
                )
                assert len(ledger["attempts"]) == info["asks"] and all(
                    a["state"] == "completed"
                    and a["upstream_status_code"] == 200
                    and a["billing"]["route"] == "go"
                    for a in ledger["attempts"]
                )
            manifest["sessions"].append({"tag": tag, "case": case, "mode": mode})
            p.write_json(root / "manifest.json", manifest)
            masked.append({"tag": tag, "answer": answer})
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--live", choices=["three-history-modes"])
    cli.add_argument("--dry", type=Path)
    asyncio.run(run(cli.parse_args()))
