"""Reconstruct the first completed recipient offline. Explicit one-time continuation for unstarted slots."""

import argparse
import asyncio
import secrets
import subprocess
from contextlib import contextmanager
from decimal import Decimal
from pathlib import Path

import inspect_recipient as audit
from recipient import CLAIMS, ORDER, g, opening, originals, p, session
import review_cache_trial as rc


def recover_first(root):
    [folder] = [f.parent.parent for f in root.glob("*/meter/wire.json")]
    assert not (root / "manifest.json").exists() and not (root / "remaining").exists()
    assert len(list(root.glob("*/seed"))) == 1
    scope = p.load_json(root / "admission.json")["scope"]
    end = p.load_json(root / "retirement.json")
    assert end["revoked"] and end["scope"] == scope
    ledger = p.load_json(folder / "meter/wire.json")
    assert ledger["relay_closed"] and not any(ledger[k] for k in ("budget_unknown", "active_calls", "rejections"))
    assert all(a["state"] == "completed" and a["upstream_status_code"] == 200
               and a["billing"]["route"] == "go" for a in ledger["attempts"])
    block, case, mode = ORDER[0]
    entry = {"tag": folder.name, "block": block, "case": case, "mode": mode}
    _, events = audit.load_native(folder, "decision")
    answers = [e["content"] for e in events if e["type"] == "assistant_message"]
    assert len(answers) <= 1
    project = folder / "project"
    wire = p.load_json(folder / "requests.json")[1:]
    files = g.project_files(project)
    record = {
        "answer": answers[0] if answers else None,
        "document": (project / "handoff.md").read_bytes().decode(),
        "opening": opening(wire[0], mode, case, block),
        "failures": [e["message"] for e in events if e["type"] == "failure"],
        "holder": audit.lookup_id(folder, "seed"), "recipient": audit.lookup_id(folder, "archive"),
        "reader": audit.lookup_id(folder, "reader"),
        "files": {k: v for k, v in files.items() if k != "handoff.md"}, "result": files,
        "calls": len(wire),
    }
    # The input-only file hashes must match the already completed offline twin.
    dry = root.parent / "d1"
    first = p.load_json(dry / "manifest.json")["sessions"][0]
    assert record["files"] == p.load_json(dry / first["tag"] / "info.json")["files"]
    path = folder / "info.json"
    if path.exists():
        assert p.load_json(path) == record
    else:
        p.write_json(path, record)
    _, _, native = audit.session(folder, entry)
    assert len(native) == len(ledger["attempts"]) == 3
    assert all(a["input_tokens"] == e["input_tokens"] and a["output_tokens"] == e["output_tokens"]
               and a["cache_read"]["tokens"] == e["cached_input_tokens"]
               for a, e in zip(ledger["attempts"], native, strict=True))
    return entry, record, ledger, scope


@contextmanager
def remaining_cap(root):
    tag = "context-review-cache-" + secrets.token_hex(5)
    identity, token = rc.key_fields(rc.magpie_json(
        "gateway-key", "issue", "--ttl", "1h", "--name", tag, "--models", p.UPSTREAM_MODEL,
        "--tokens", "1200000", "--cost", "0.23"))
    try:
        if not identity or not token:
            raise RuntimeError("remaining scope unavailable")
        p.write_json(root / "admission.json", {"scope": tag, "model": p.UPSTREAM_MODEL,
                                              "key_token_limit": 1200000, "key_list_cost_cap": 0.23})
        yield token
    finally:
        revoked = False
        if identity:
            revoked = subprocess.run(["magpie", "gateway-key", "remove", identity], capture_output=True,
                                     timeout=20, check=False).returncode == 0
        p.write_json(root / "retirement.json", {"scope": tag, "revoked": revoked, "ttl": "1h"})


def masked(entry, info):
    return {"tag": entry["tag"], "claim": CLAIMS[entry["case"]], "sources": list(originals(entry["case"])),
            "document": info["document"], "answer": info["answer"]}


async def main(args):
    root = args.root.resolve(strict=True)
    dry = p.load_json(root.parent / "d1/manifest.json")
    assert not dry["live"] and len(dry["sessions"]) == len(ORDER)
    assert p.digest(args.binary) == dry["pins"]["binary"]
    entry, info, ledger, scope = recover_first(root)
    print("first readback verified", flush=True)
    if not args.finish_remaining:
        return
    raw = subprocess.run(["magpie", "usage", "--csv", "--last", "3h"],
                         capture_output=True, check=True, timeout=90).stdout
    supplier = audit.bill.supplier_rows(raw, scope)
    ids = {a["response_id_sha256"] for a in ledger["attempts"]}
    spent = audit.bill.totals([g.prior.old.prior.settle(a, supplier, ids) for a in ledger["attempts"]])
    assert not supplier and Decimal(spent["list_usd"]) <= Decimal("0.02")
    assert spent["input_tokens"] + spent["output_tokens"] <= 100000
    target = root / "remaining"
    target.mkdir()
    manifest = {"pins": dry["pins"], "live": True, "sessions": [entry]}
    samples = [masked(entry, info)]
    p.write_json(root / "manifest.json", manifest)
    with remaining_cap(target) as key:
        for block, case, mode in ORDER[1:]:
            tag = secrets.token_hex(5)
            info = await session(args.binary.resolve(strict=True), root / tag, block, case, mode, key)
            row = {"block": block, "case": case, "mode": mode, "tag": tag}
            manifest["sessions"].append(row)
            p.write_json(root / "manifest.json", manifest)
            samples.append(masked(row, info))
            print("settled", len(samples), flush=True)
    secrets.SystemRandom().shuffle(samples)
    p.write_json(root / "masked.json", samples)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--root", required=True, type=Path)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--finish-remaining", action="store_true")
    asyncio.run(main(cli.parse_args()))
