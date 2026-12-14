"""Reconcile a new local run, or validate the public accounting offline."""

import argparse
import copy
import subprocess
from pathlib import Path

from compare import HERE, MODES, SCHEDULE, base, check_session, events, p, previous

bill = previous.bill


def totals(sessions):
    groups = {}
    for name in [*MODES, "all"]:
        rows = [s for s in sessions if name == "all" or s["mode"] == name]
        costs = [cost for s in rows for cost in s["costs"]]
        puts = [a for s in rows for a in s["actions"] if a.get("op") == "put"]
        groups[name] = {
            **bill.totals(costs),
            "delivered": sum(s["delivered"] for s in rows),
            "passed": sum(s["passed"] for s in rows),
            "put_attempts": len(puts),
            "unchanged_arguments": sum(a["same_arguments"] for a in puts),
            "unchanged_text": sum(a["same_text"] for a in puts),
            "oversized": sum(a["length"] > 400 for a in puts),
            "accepted_puts": sum(a["ok"] for a in puts),
            "full_bodies": sum(q["full"] for q in costs),
            "saved_field_bytes": sum(q["field_bytes_saved"] for q in costs),
        }
    return groups


def reconcile(root):
    manifest = p.load_json(root / "manifest.json")
    assert (
        manifest["live"]
        and manifest["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
    )
    assert [(s["case"], s["mode"]) for s in manifest["sessions"]] == SCHEDULE
    assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
    answers = {s["tag"]: s["answer"] for s in p.load_json(root / "masked.json")}
    adm = p.load_json(root / "admission.json")
    closed = p.load_json(root / "retirement.json")
    assert closed["scope"] == adm["scope"] and closed["revoked"]
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, adm["scope"])
    reserved = {
        a["response_id_sha256"]
        for s in manifest["sessions"]
        for a in p.load_json(root / s["tag"] / "meter/wire.json")["attempts"]
        if a.get("response_id_sha256")
    }
    rows = []
    for s in manifest["sessions"]:
        tag = s["tag"]
        folder = root / tag
        obs = p.load_json(folder / "observations.json")
        assert obs["start"] == 3
        wire = p.load_json(folder / "wire.json")[3:]
        assert check_session(folder, s["case"], s["mode"]) == obs["packets"]
        assert (
            folder / "project/policy/rule.txt"
        ).read_bytes() == base.INVOICE.updated_source.encode()
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("active_calls", "rejections", "budget_unknown")
        )
        assert len(wire) == obs["asks"] and 0 < len(wire) <= 3
        ev = events(folder)
        answer = answers[tag]
        assert [e["content"] for e in ev if e["type"] == "assistant_message"] == (
            [answer] if answer else []
        )
        actions = previous.trace(ev, s["case"])
        proposals = [
            e["call"]["arguments"]
            for e in ev
            if e["type"] == "tool_started"
            and e["call"]["name"] == "task.notes"
            and e["call"]["arguments"].get("op") == "put"
        ][2:]
        puts = [a for a in actions if a.get("op") == "put"]
        stored = {}
        for proposed, put in zip(proposals, puts, strict=True):
            assert isinstance(proposed.get("text"), str)
            if put["ok"]:
                assert put["revision"] == 2 and put["persistence"] == "checkpoint"
                assert sorted(proposed["evidence_paths"]) == [
                    "audit/example.txt",
                    "policy/rule.txt",
                ]
                stored = {
                    "revision": put["revision"],
                    "text": proposed["text"],
                    "sources": proposed["evidence_paths"],
                }
        assert not any(a["tool"] == "project.memory" for a in actions)
        judge = base.notes.judge(answer or "", base.INVOICE)
        native = [e for e in ev if e["type"] == "model_used"]
        assert len(native) == len(wire) + 3
        prev = None
        costs = []
        for q, att, e, fields in zip(
            wire, ledger["attempts"], native[3:], obs["packets"], strict=True
        ):
            prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
            row = previous.old.prior.settle(att, supplier, reserved)
            assert all(row[k] == e[k] for k in ("input_tokens", "output_tokens"))
            assert row["cache_read_tokens"] == e["cached_input_tokens"]
            costs.append(
                {
                    **row,
                    **fields,
                    "text_only": not q.get("tools"),
                    "input_bytes": att["input_bytes"],
                    "common_items": att["wire_prefix"].get("common_items"),
                    "prefix_bytes_lower_bound": att["wire_prefix"].get(
                        "prefix_bytes_lower_bound"
                    ),
                }
            )
        rows.append(
            {
                **s,
                "delivered": obs["delivered"],
                "failures": obs["failures"],
                "actions": actions,
                "saved_note": stored,
                "judge": judge,
                "passed": bool(answer) and all(judge.values()),
                "costs": costs,
            }
        )
    assert not supplier
    return {
        "pins": manifest["pins"],
        "revoked": True,
        "sessions": rows,
        "groups": totals(rows),
    }


def verify(data):
    assert data["revoked"] and data["pins"]["sources"]["compare.py"] == p.digest(
        HERE / "compare.py"
    )
    assert data["groups"] == totals(data["sessions"])
    answers = {s["tag"]: s["answer"] for s in p.load_json(HERE / "masked.json")}
    assert [(s["case"], s["mode"]) for s in data["sessions"]] == SCHEDULE
    assert len(answers) == len(SCHEDULE)
    seen = set()
    for s in data["sessions"]:
        answer = answers[s["tag"]]
        assert s["delivered"] == bool(answer)
        assert s["judge"] == base.notes.judge(answer or "", base.INVOICE)
        assert s["passed"] == (bool(answer) and all(s["judge"].values()))
        for cost in s["costs"]:
            key = cost["response_sha256"] or cost["gateway_response_sha256"]
            assert key and key not in seen
            seen.add(key)
            assert (
                cost["input_tokens"]
                == cost["input_without_cache_read"] + cost["cache_read_tokens"]
            )
            if s["mode"] == "A":
                assert not (cost["refs"] or cost["deltas"])
            if s["mode"] == "B":
                assert not cost["deltas"]


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("root", type=Path, nargs="?")
    root = cli.parse_args().root
    data = reconcile(root) if root else p.load_json(HERE / "usage.json")
    verify(data)
    if root:
        p.write_json(HERE / "usage.json", data)
    print(data["groups"])
