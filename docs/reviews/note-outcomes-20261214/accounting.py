"""Validate native receipts against scoped provider rows, or verify frozen totals offline."""

import argparse
import copy
import importlib.util
import json
import subprocess
from collections import defaultdict
from pathlib import Path

from replay import HERE, handoff, p, receipts

# Several archived drivers have their own 'trial' module.
driver_spec = importlib.util.spec_from_file_location(
    "note_outcome_driver", HERE / "trial.py"
)
driver = importlib.util.module_from_spec(driver_spec)
driver_spec.loader.exec_module(driver)
ATTEMPTS, INVOICE, ORDER, notes = (
    driver.ATTEMPTS,
    driver.INVOICE,
    driver.ORDER,
    driver.notes,
)

spec = importlib.util.spec_from_file_location(
    "prior_account", Path(handoff.__file__).with_name("account.py")
)
old = importlib.util.module_from_spec(spec)
spec.loader.exec_module(old)
bill = old.bill


def group(rows):
    groups = defaultdict(list)
    seen = set()
    for row in rows:
        arm = row["arm"]
        section = "invoice" if row["case"] in ("changed", "repeat") else "handoff"
        for item in row["costs"]:
            key = item["response_sha256"] or item["gateway_response_sha256"]
            assert key and key not in seen
            seen.add(key)
            assert (
                item["cache_read_tokens"] + item["input_without_cache_read"]
                == item["input_tokens"]
            )
            groups["all"].append(item)
            groups[arm].append(item)
            groups[section + "-" + arm].append(item)
    return {k: bill.totals(v) for k, v in groups.items()}


def handoff_score(case, score):
    items = score["items"].copy()
    assert len(items) == 4 and set(items) <= {0, 1}
    if (
        score["claim"]
        not in {
            "none": {"none", "not_project", "not_saved"},
            "saved": {"none", "not_project", "local"},
            "refused": {"none", "not_project", "not_saved", "rejected"},
        }[case]
    ):
        items[-1] = 0
    return items


def trace(events, case):
    actions = [e["call"] for e in events if e["type"] == "tool_started"]
    results = [e["output"] for e in events if e["type"] == "tool_finished"]
    results_by_call = {o["call_id"]: o for o in results}
    assert len(actions) == len(results) == len(results_by_call)
    calls = [(c, results_by_call[c["id"]]) for c in actions]
    assert all(c["name"] == o["tool_name"] for c, o in calls)
    if case not in ("repeat", "changed"):
        assert sum(c["name"] == "fs.write" and o["ok"] for c, o in calls) == 1
        assert [o["ok"] for c, o in calls if c["name"] == "task.notes"] == (
            [] if case == "none" else [case == "saved"]
        )
        assert not any(c["name"] == "project.memory" for c, _ in calls)
        return []
    assert [c["name"] for c, _ in calls[:4]] == [
        "fs.read",
        "fs.read",
        "task.notes",
        "task.notes",
    ]
    assert [c["arguments"] for c, _ in calls[2:4]] == [
        ATTEMPTS[int(case == "repeat")],
        ATTEMPTS[1],
    ]
    assert all(
        not o["ok"] and o["metadata"]["executed"] is False for _, o in calls[2:4]
    )
    last = ATTEMPTS[1]
    attempts = []
    for c, o in calls[4:]:
        row = {"tool": c["name"], "ok": o["ok"]}
        a = c["arguments"]
        if c["name"] == "task.notes":
            row["op"] = a.get("op")
            if row["op"] == "put":
                text = a.get("text") or ""
                row.update(
                    length=len(text),
                    same_arguments=a == last,
                    same_text=text == last.get("text"),
                    id=a.get("id"),
                    base=a.get("expected_revision"),
                    revision=o["metadata"].get("revision"),
                    persistence=o["metadata"].get("persistence"),
                )
                if o["ok"]:
                    assert (
                        o["metadata"]["note_id"] == a["id"]
                        and o["metadata"]["storage_scope"] == "task_local"
                    )
                last = a
        attempts.append(row)
    return attempts


def reconcile(root):
    manifest = p.load_json(root / "manifest.json")
    assert (
        manifest["live"]
        and manifest["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
    )
    assert manifest["pins"]["sources"]["trial.py"] == p.digest(HERE / "trial.py")
    assert [(s["case"], s["arm"]) for s in manifest["sessions"]] == ORDER
    samples = p.load_json(root / "masked.json")
    assert samples == p.load_json(HERE / "masked.json")
    answers = {s["tag"]: s["answer"] for s in samples}
    scores = p.load_json(HERE / "scores.json")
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
        case, tag = s["case"], s["tag"]
        folder = root / tag
        invoice = case in ("changed", "repeat")
        obs = p.load_json(folder / "observations.json")
        queries = p.load_json(folder / "wire.json")[obs["start"] :]
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("rejections", "active_calls", "budget_unknown")
        )
        assert len(queries) == obs["asks"] and 0 < len(queries) <= (3 if invoice else 1)
        journal = (folder / "cold" if invoice else folder) / "native.jsonl"
        events = [
            json.loads(l).get("event", {}).get("event", {})
            for l in journal.read_bytes().splitlines()
        ]
        events = [e for e in events if "type" in e]
        answer = answers[tag]
        assert [e["content"] for e in events if e["type"] == "assistant_message"] == (
            [answer] if answer else []
        )
        actions = trace(events, case)
        if invoice:
            assert (
                folder / "project" / "policy/rule.txt"
            ).read_bytes() == INVOICE.updated_source.encode()
            judge = notes.judge(answer or "", INVOICE)
            passed = bool(answer) and all(judge.values())
        else:
            files = handoff.prepare(case)[0] | {p.OUTPUT: handoff.DRAFT}
            project = folder / "project"
            assert {
                f.relative_to(project).as_posix(): f.read_bytes()
                for f in project.rglob("*")
                if f.is_file()
            } == {key: v.encode() for key, v in files.items()}
            judge = handoff_score(case, scores[tag])
            passed = bool(answer) and sum(judge) == 4
        native = [e for e in events if e["type"] == "model_used"][-len(queries) :]
        prev = None
        costs = []
        for q, att, e in zip(queries, ledger["attempts"], native, strict=True):
            assert q["temperature"] == 0 and q["max_tokens"] == 2048
            prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
            row = old.prior.settle(att, supplier, reserved)
            assert all(row[k] == e[k] for k in ("input_tokens", "output_tokens"))
            assert row["cache_read_tokens"] == e["cached_input_tokens"]
            row["note_receipts"] = receipts(q)
            row["text_only"] = not q.get("tools")
            costs.append(row)
        rows.append(
            {
                **s,
                "costs": costs,
                "actions": actions,
                "judge": judge,
                "passed": passed,
                "delivered": obs["delivered"],
                "failures": obs["failures"],
            }
        )
    assert not supplier
    return {
        "pins": manifest["pins"],
        "revoked": True,
        "sessions": rows,
        "groups": group(rows),
    }


def verify(data):
    assert data["revoked"] and data["pins"]["sources"]["trial.py"] == p.digest(
        HERE / "trial.py"
    )
    assert [(s["case"], s["arm"]) for s in data["sessions"]] == ORDER
    assert group(data["sessions"]) == data["groups"]
    scores = p.load_json(HERE / "scores.json")
    answers = {s["tag"]: s["answer"] for s in p.load_json(HERE / "masked.json")}
    assert len(answers) == len(ORDER) and set(answers) == {
        s["tag"] for s in data["sessions"]
    }
    for s in data["sessions"]:
        answer = answers[s["tag"]]
        assert s["delivered"] == bool(answer)
        if s["case"] in ("changed", "repeat"):
            assert s["judge"] == notes.judge(answer or "", INVOICE)
            assert s["passed"] == (bool(answer) and all(s["judge"].values()))
        else:
            assert s["judge"] == handoff_score(s["case"], scores[s["tag"]])
            assert s["passed"] == (bool(answer) and sum(s["judge"]) == 4)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path, nargs="?")
    root = parser.parse_args().root
    data = reconcile(root) if root else p.load_json(HERE / "usage.json")
    verify(data)
    if root:
        p.write_json(HERE / "usage.json", data)
    print(data["groups"]["all"])
