"""Verify identical checkpoints and reconcile only the new evening calls."""

import argparse
import secrets
import subprocess
from hashlib import sha256
from pathlib import Path

from compare import ARMS, HERE, load_driver, tree


def audit(args):
    t, driver = load_driver(args.frozen)
    root = args.run
    m = t.load(root / "manifest.json")
    rows = t.load(root / "complete.json")
    assert m["live"] and m["model"] == t.UPSTREAM_MODEL and m["paid_primers"] == 0
    assert m["script_sha256"] == t.digest(HERE / "compare.py")
    assert m["binaries"] == t.load(HERE / "admission.json")["windows"]["binaries"]
    seed = m["seed"]
    assert seed["state"] == t.content_hash(tree(t, root / "frozen/state"))
    assert seed["decisions_left"] == 4
    assert len(rows) == len(m["schedule"]) == 8
    assert [(r["case"], r["arm"]) for r in rows] == [
        (case, a)
        for case, order in [("diagnosis", ARMS), ("release", ARMS[::-1])]
        for a in order
    ]
    admission = t.load(root / "admission.json")
    retired = t.load(root / "retirement.json")
    assert (
        retired["revoked"]
        and retired["scope"] == admission["scope"]
        and admission["model"] == m["model"]
    )
    billing = driver.billing
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=75,
    ).stdout
    gateway = billing.supplier_rows(raw, admission["scope"])
    charges = {k: [] for k in ARMS}
    matched = {}
    for row, slot in zip(rows, m["schedule"], strict=True):
        assert all(row[k] == v for k, v in slot.items())
        folder = root / row["slot"]
        assert row == t.load(folder / "result.json") and row["restored_task"]
        assert (
            row["state_sha256"] == seed["state"]
            and row["config_sha256"] == seed["settings"]
        )
        src, body, _ = t.CHANGES[row["case"]]
        assert row["initial_files"] == seed["files"] | {
            src: sha256(body.encode()).hexdigest()
        }
        assert row["wire_sha256"] == t.digest(folder / "wire.json")
        wire = t.load(folder / "wire.json")
        assert len(wire) == len(row["views"])
        assert all(w["messages"] for w in wire)
        receipt = t.load(folder / "meter/wire.json")
        admitted = t.load(folder / "admitted.json")
        assert (
            receipt["relay_closed"]
            and not receipt["budget_unknown"]
            and not receipt["active_calls"]
        )
        assert admitted == list(range(len(wire))) and not receipt["rejections"]
        assert t.meter(folder / "meter/wire.json", len(wire))
        prev = None
        batch = []
        for i, (req, att) in enumerate(zip(wire, receipt["attempts"], strict=True), 1):
            prev = billing.check_capture(att, req, m["model"], prev)
            r = billing.match_attempt(
                att, gateway.pop(att["response_id_sha256"]), m["model"]
            )
            r.update(
                ordinal=i,
                phase="evening",
                relay_elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
            )
            batch.append(r)
        assert (
            len(batch) <= seed["decisions_left"]
            and sum(r["input_tokens"] for r in batch) <= seed["input_left"]
        )
        matched[row["case"] + "/" + row["arm"]] = {
            "rows": batch,
            "totals": billing.totals(batch),
        }
        charges[row["arm"]].extend(batch)
    assert not gateway
    return (
        t,
        rows,
        {
            "model": m["model"],
            "scope_revoked": True,
            "matched_requests": sum(map(len, charges.values())),
            "cases": matched,
            "arms": {
                label: {
                    phase: billing.totals([r for r in group if pred(r)])
                    | {
                        "elapsed_ms": sum(
                            r["relay_elapsed_ms"] for r in group if pred(r)
                        )
                    }
                    for phase, pred in [
                        ("all", lambda r: True),
                        ("first", lambda r: r["ordinal"] == 1),
                        ("following", lambda r: r["ordinal"] > 1),
                    ]
                }
                for label, group in charges.items()
            },
        },
    )


def masked(t, rows):
    from blind import controls

    packets = []
    for row in rows:
        packets.append(
            (
                row["case"] + "/" + row["arm"],
                {
                    "case": row["case"],
                    "observed": bool(row["changed_evidence"]),
                    "delivered": row["evening"]["delivered"],
                    "answer": row["evening"]["answer"],
                    "records": row["evening"]["records"],
                },
            )
        )
    for label, row in controls():
        packets.append(
            (
                label,
                {
                    "case": row["case"],
                    "observed": row["new_evidence_on_wire"],
                    **row["evening"],
                },
            )
        )
    return packets


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--run", required=True, type=Path)
    p.add_argument("--frozen", required=True, type=Path)
    p.add_argument("--output", required=True, type=Path)
    a = p.parse_args()
    t, rows, settlement = audit(a)
    pairs = masked(t, rows)
    secrets.SystemRandom().shuffle(pairs)
    key = {}
    packets = []
    for i, (label, item) in enumerate(pairs):
        name = chr(65 + i)
        packets.append({"id": name, **item})
        key[name] = {"identity": label, "sha256": t.content_hash(item)}
    a.output.mkdir(parents=True)
    for k, data in [
        ("key", key),
        ("packets", packets),
        ("settlement", settlement),
        ("outcomes", rows),
    ]:
        t.write_json(a.output / (k + ".json"), data)
    print("Reconciled and masked", settlement["matched_requests"], "requests")
