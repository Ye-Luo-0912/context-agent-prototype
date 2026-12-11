"""Reconcile the two budgets without merging calls or moving unused capacity."""

import argparse
import secrets
import subprocess
from pathlib import Path

import run
from inspect_run import inspect_arm, masked, totals
from run import HERE, PAIRS, TARGET, load, original


def schedule():
    return [
        (left, case, build)
        for left, cases in PAIRS.items()
        for case, builds in cases
        for build in builds
    ]


def packets(t, rows):
    return masked(t, [{**row, "arm": row["build"]} for row in rows])


def details(t, folder, wire, row):
    events = original.journal(folder / "evening")
    requests = []
    writes = []
    readbacks = []
    warnings = []
    for e in events:
        if e["type"] == "model_started":
            requests.append([])
        if e["type"] == "warning" and "parent_delivery_reserved" in str(e):
            warnings.append(len(requests) + 1)
        if e["type"] != "tool_finished":
            continue
        out = e["output"]
        meta = out.get("metadata") or {}
        actor = "runtime" if out["call_id"].startswith("runtime-") else "model"
        requests[-1].append(
            {
                "name": out["tool_name"],
                "ok": out["ok"],
                "actor": actor,
                "path": meta.get("path"),
            }
        )
        if not out["ok"] or meta.get("path") != TARGET:
            continue
        if out["tool_name"] == "fs.write" and meta.get("revision"):
            writes.append(meta["revision"])
        if (
            out["tool_name"] == "fs.read"
            and writes
            and meta.get("revision") == writes[-1]
            and meta.get("covers_file")
            and not meta.get("truncated")
            and not meta.get("has_undelivered_content")
        ):
            seen = [
                i
                for i, req in enumerate(wire, 1)
                if i > len(requests)
                and any(
                    m.get("tool_call_id") == out["call_id"]
                    and m.get("content") == out["model_content"]
                    for m in req["messages"]
                )
            ]
            readbacks.append({"revision": writes[-1], "on_wire": seen, "actor": actor})
    final = folder / "completed-project" / TARGET
    digest = t.digest(final) if final.is_file() else None
    assert row["handoff_updated"] == (row["initial_files"][TARGET] != digest)
    return {
        "steps": requests,
        "reserved_before_request": warnings,
        "final_revision": digest,
        "readbacks": readbacks,
        "final_readback_seen": any(
            x["revision"] == digest and x["on_wire"] for x in readbacks
        ),
    }


def inspect(args):
    t, driver = load(args.frozen)
    root = args.run
    m = t.load(root / "manifest.json")
    rows = t.load(root / "complete.json")
    pins = t.load(HERE / "admission.json")
    assert (
        m["live"]
        and m["paid_primers"] == 0
        and m["model"] == t.UPSTREAM_MODEL
        and m["question"] == t.EVENING
    )
    assert m["runner_sha256"] == pins["runner_sha256"] == t.digest(Path(run.__file__))
    assert m["binaries"] == pins["windows"]["binaries"]
    assert [(r["remaining"], r["case"], r["build"]) for r in rows] == schedule()
    assert len({e["slot"] for e in m["schedule"]}) == len(rows)
    for k, seed in m["seeds"].items():
        assert seed["state"] == t.content_hash(
            original.tree(t, root / k / "frozen/state")
        )
        assert seed["decisions_left"] == int(k) and seed["input_left"] == 130947
        assert seed["files"] == pins["windows"]["seeds"][k]["files"]
    adm = t.load(root / "admission.json")
    retired = t.load(root / "retirement.json")
    assert (
        retired["revoked"]
        and retired["scope"] == adm["scope"]
        and adm["model"] == m["model"]
    )
    billing = driver.billing
    csv = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=75,
    ).stdout
    gateway = billing.supplier_rows(csv, adm["scope"])
    charges = {k: [] for k in ("baseline", "candidate")}
    traces = {}
    matched = {}
    for slot, row in zip(m["schedule"], rows, strict=True):
        k = str(row["remaining"])
        sub = root / k
        seed = m["seeds"][k]
        folder = sub / row["slot"]
        name = row["case"] + "/" + row["build"]
        wire, trace = inspect_arm(t, sub, {"seed": seed}, slot, row)
        assert all(
            any(msg.get("content") == t.EVENING for msg in w["messages"])
            for w, role in zip(wire, trace["roles"], strict=True)
            if role == "main"
        )
        traces[name] = trace | details(t, folder, wire, row)
        receipt = t.load(folder / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["budget_unknown"]
            and not receipt["active_calls"]
        )
        assert (
            t.load(folder / "admitted.json") == list(range(len(wire)))
            and not receipt["rejections"]
        )
        assert t.meter(folder / "meter/wire.json", len(wire))
        prev = None
        batch = []
        for i, (req, att) in enumerate(zip(wire, receipt["attempts"], strict=True), 1):
            prev = billing.check_capture(att, req, m["model"], prev)
            item = billing.match_attempt(
                att, gateway.pop(att["response_id_sha256"]), m["model"]
            )
            item.update(
                ordinal=i,
                phase="evening",
                role=trace["roles"][i - 1],
                last=i == len(wire),
                relay_elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
            )
            batch.append(item)
        assert (
            len(batch) <= seed["decisions_left"]
            and sum(x["input_tokens"] for x in batch) <= seed["input_left"]
        )
        matched[name] = {"rows": batch, "totals": billing.totals(batch)}
        charges[row["build"]].extend(batch)
    assert not gateway
    summary = {
        "model": m["model"],
        "scope_revoked": True,
        "cases": matched,
        "matched_requests": sum(map(len, charges.values())),
        "arms": {k: totals(billing, v) for k, v in charges.items()},
    }
    return t, rows, traces, summary


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("run", "frozen", "output"):
        p.add_argument("--" + name, required=True, type=Path)
    args = p.parse_args()
    t, rows, traces, bill = inspect(args)
    items = packets(t, rows)
    secrets.SystemRandom().shuffle(items)
    key = {}
    suite = []
    for i, (label, item) in enumerate(items):
        name = chr(65 + i)
        suite.append({"id": name, **item})
        key[name] = {"identity": label, "sha256": t.content_hash(item)}
    args.output.mkdir(parents=True)
    for k, data in [
        ("key", key),
        ("packets", suite),
        ("settlement", bill),
        ("outcomes", rows),
        ("traces", traces),
    ]:
        t.write_json(args.output / (k + ".json"), data)
    print("Reconciled and masked", bill["matched_requests"], "requests")
