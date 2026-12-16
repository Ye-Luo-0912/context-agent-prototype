"""Offline diagnostic only. Price the frozen public payloads without regenerating model output."""

import argparse
import re
from pathlib import Path

from views import HERE, PREVIOUS, old, p


def extra(request):
    # Serialized public content and the argument strings (not hidden provider state).
    fields = []
    for m in request["messages"]:
        fields.append(m.get("content") or "")
        fields.extend(t["function"]["arguments"] for t in m.get("tool_calls", []))
    runs = [seq for text in fields for seq in re.findall("[a-fA-F0-9]{24,}", text)
            if any(c.isdigit() for c in seq)]
    return (sum(map(len, runs)) + 1) // 2


def recover(root):
    prior = p.load_json(PREVIOUS / "live.json")
    assert p.load_json(root / "manifest.json")["pins"] == prior["pins"]
    rows = []
    for s in prior["sessions"]:
        folder = root / s["tag"]
        ev = old.previous_audit.load_native(folder, "decision")[1]
        planned = [e["report"] for e in ev if e["type"] == "tool_surface_planned"][1:]
        requests = p.load_json(folder / "requests.json")[1:]
        native = [e for e in ev if e["type"] == "model_used"][1:]
        for trig, q, plan, actual in zip(s["usage"], requests, planned, native, strict=True):
            assert actual["input_tokens"] == trig["input_tokens"]
            rows.append({"tag": s["tag"], "round": plan["model_round"],
                         "old": plan["estimated_input_tokens"], "extra": extra(q),
                         "budget": plan["input_budget_tokens"], "observed": trig["input_tokens"]})
    return rows


def check(rows):
    prior = p.load_json(PREVIOUS / "live.json")
    observed = [(s["tag"], u["input_tokens"]) for s in prior["sessions"] for u in s["usage"]]
    assert observed == [(r["tag"], r["observed"]) for r in rows]
    for mode in (False, True):
        def cost(row):
            return row["old"] + (row["extra"] if mode else 0)
        print("adjusted" if mode else "baseline", {
            "total": sum(cost(r) for r in rows),
            "absolute_error": sum(abs(cost(r) - r["observed"]) for r in rows),
            "over_budget_missed": sum(cost(r) <= r["budget"] < r["observed"] for r in rows),
            "over_window_missed": sum(cost(r) <= r["budget"] and r["observed"] > 16384 for r in rows),
            "within_budget_flagged": sum(r["observed"] <= r["budget"] < cost(r) for r in rows),
        })


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--prior", type=Path)
    root = cli.parse_args().prior
    path = HERE / "calibration.json"
    rows = recover(root) if root else p.load_json(path)
    check(rows)
    if root:
        p.write_json(path, rows)
