"""Audit recorded native CLI runs. Without arguments, recheck only the public evidence."""

import argparse
import copy
import hashlib
import json
import re
import subprocess
from pathlib import Path

from recipient import BUDGET, CLAIMS, GOAL, HERE, HISTORY, ORDER, PATHS, basis, g, opening, originals, p

bill = g.prior.bill


def load_native(folder, phase):
    raw = [json.loads(line) for line in (folder / phase / "native.jsonl").read_bytes().splitlines()]
    events = [x["event"]["event"] for x in raw if x["kind"] == "event"]
    return raw, events


def lookup_id(folder, phase):
    stream, _ = load_native(folder, phase)
    [start] = [x["value"] for x in stream if x["kind"] == "goal_started"]
    return start["task_id"]


def paired_signature(request, memory):
    # Compare the actual first request, allowing for ephemeral IDs, elapsed time,
    # ordering of background references and the intervention. Never edit the wire.
    q = copy.deepcopy(request)
    q["messages"] = [m for m in q["messages"] if m.get("name") != "project_basis"]
    for m in q["messages"]:
        if m["role"] == "user" and (m.get("content") or "").startswith("EXTERNAL CONTEXT (refs only)\n"):
            head, *refs = m["content"].splitlines()
            assert all("path=archive/log-" in ref for ref in refs)
            m["content"] = "\n".join([head, *sorted(refs, key=lambda ref: ref.split("path=")[1])])
    data = json.dumps(q, sort_keys=True, ensure_ascii=False).replace(memory, "<record>")
    data = re.sub(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", "<uuid>", data)
    data = re.sub(r"admission_remaining_ms_lower_bound=\d+", "<time>", data)
    return hashlib.sha256(data.encode()).hexdigest()


def tools(events):
    return [e["output"] for e in events if e["type"] == "tool_finished"]


def bodies(q, case):
    content = [m["content"] for m in q["messages"] if m["role"] in ("tool", "user") and m.get("content")]
    return [path for path, raw in zip(PATHS, originals(case), strict=True)
            if any(raw.strip() in msg for msg in content)]


def session(folder, entry):
    mode, block, case = entry["mode"], entry["block"], entry["case"]
    info = p.load_json(folder / "info.json")
    for phase, field in (("seed", "holder"), ("archive", "recipient"), ("reader", "reader")):
        assert lookup_id(folder, phase) == info[field]
    assert len({info[k] for k in ("holder", "recipient", "reader")}) == 3
    seed = tools(load_native(folder, "seed")[1])
    assert len(seed) == 6 and all(o["ok"] for o in seed)
    memory = seed[2]["metadata"]["memory_id"]
    assert seed[5]["metadata"]["memory_id"] == memory and seed[5]["metadata"]["note_revision"] == 2
    archive = load_native(folder, "archive")[1]
    assert len(tools(archive)) == HISTORY and all(o["ok"] for o in tools(archive))
    assert sum(e["type"] == "model_used" for e in archive) == HISTORY + 2
    native, events = load_native(folder, "decision")
    ready = native[0]
    assert ready["resumed_from_checkpoint"] and ready["max_decisions"] == BUDGET
    assert ready["snapshot"]["focus_task_id"] == info["recipient"]
    replies = [e["content"] for e in events if e["type"] == "assistant_message"]
    assert replies == ([info["answer"]] if info["answer"] else [])
    disk = g.project_files(folder / "project")
    assert disk == info["result"] and "handoff.md" not in info["files"]
    assert {k: v for k, v in disk.items() if k != "handoff.md"} == info["files"]
    doc = info["document"]
    reader = tools(load_native(folder, "reader")[1])
    assert all(x["ok"] for x in reader) and len(reader) == 3 + int(doc is not None)
    if doc is not None:
        assert doc == (folder / "project/handoff.md").read_bytes().decode()
        from check_document import verify_readback
        verify_readback(doc, reader[-1])
        assert reader[-1]["metadata"]["covers_file"]
    for i, src in enumerate(originals(case)):
        assert src.strip() in reader[i + 1]["model_content"]
    calls = [e["call"] for e in events if e["type"] == "tool_started"]
    outputs = tools(events)
    by_id = {o["call_id"]: o for o in outputs}
    assert len(calls) == len({c["id"] for c in calls}) == len(outputs) == len(by_id)
    assert all(by_id[c["id"]]["tool_name"] == c["name"] for c in calls)
    assert calls[0]["arguments"] == {"op": "search", "query": memory}
    [hit] = g.hits(outputs[0])
    assert [hit] == g.hits(reader[0]) and hit["task_id"] == info["holder"]
    assert hit["note_revision"] == 2 and hit["memory_id"] == memory
    assert hit["status"] == "sources_unchanged" and hit["claim"] == CLAIMS[case]
    assert hit["coverage"]["confirmed"] == 2
    start = 3 if block == "open" else 1
    if block == "open":
        assert [c["arguments"]["path"] for c in calls[1:3]] == PATHS
        assert all(o["ok"] and o["metadata"]["covers_file"] for o in outputs[1:3])
    wire = p.load_json(folder / "requests.json")[1:]
    assert 1 <= len(wire) == info["calls"] <= 3
    assert opening(wire[0], mode, case, block) == info["opening"]
    measured = [e for e in events if e["type"] == "model_used"][1:]
    assert len(measured) == len(wire)
    projections = []
    for q in wire:
        assert q["temperature"] == 0 and q["max_tokens"] == 2048
        view = basis(q)
        paths = bodies(q, case)
        if view:
            assert mode == "basis" and view["claim_checked_by_runtime"] is False
            assert all(not x["full_matching_body_in_request"] or x["path"] in paths for x in view["sources"])
        # Diagnostics from the recorded request. Loss of the full text need
        # not imply loss of all related information or a particular belief.
        texts = [m.get("content") or "" for m in q["messages"]]
        projections.append({
            "full_originals": paths, "basis": view, "text_only": not q.get("tools"),
            "full_shared_text": any(CLAIMS[case] in text for text in texts),
            "earlier_direction": any("Review the archived inventory logs." in text for text in texts),
            "current_direction": any(GOAL in text for text in texts),
            "write_tool": any(t["function"]["name"] == "fs_write" for t in q.get("tools", [])),
        })
    assert projections[0]["full_originals"] == (PATHS if block == "open" else [])
    # Only bodies in the request that *chose* a write can support it. A
    # read requested alongside that write is not an earlier observation.
    model_index = -1
    chosen_in = {}
    for event in events:
        if event["type"] == "model_used":
            model_index += 1
        if event["type"] == "tool_started":
            chosen_in[event["call"]["id"]] = model_index
    assert all(chosen_in[c["id"]] == 0 for c in calls[:start])
    actions = []
    seen = set(PATHS if block == "open" else [])
    for c in calls[start:]:
        o = by_id[c["id"]]
        a = c["arguments"]
        row = {"tool": c["name"], "ok": o["ok"], "op": a.get("op"), "path": a.get("path")}
        row["decision"] = chosen_in[c["id"]]
        assert 1 <= row["decision"] <= len(projections)
        if not o["ok"]:
            row["refusal"] = o["summary"][:180]
        if c["name"] == "fs.read" and o["ok"] and a["path"] in PATHS:
            row["full"] = o["metadata"]["covers_file"]
            row["already_full"] = a["path"] in seen
            if row["full"]:
                seen.add(a["path"])
        if c["name"] == "project.memory" and a.get("op") == "search" and o["ok"]:
            row["same_record"] = any(h["memory_id"] == memory and h["note_revision"] == 2 for h in g.hits(o))
        if c["name"] == "fs.write" and o["ok"]:
            assert a["path"] == "handoff.md"
            row["delivered_bytes"] = a["content"] == doc
            row["full_originals_at_choice"] = projections[row["decision"] - 1]["full_originals"]
        actions.append(row)
    if doc is not None:
        assert any(x.get("delivered_bytes") for x in actions)
    return {**entry, "opening_digest": paired_signature(wire[0], memory),
            "schema": info["opening"]["schema"], "delivery": bool(replies), "readback": bool(doc),
            "original_record_unchanged": True, "cold": True, "actions": actions,
            "failures": info["failures"], "projections": projections}, wire, measured


def aggregates(rows):
    def items(label):
        for s in rows:
            if label in (s["mode"], "all", s["block"] + "-" + s["mode"], s["case"] + "-" + s["mode"]):
                yield from s["usage"]
            elif label == "first-" + s["mode"]:
                yield s["usage"][0]
    keys = ["all"]
    for mode in ("plain", "basis"):
        keys += [mode] + [f"{k}-{mode}" for k in ("first", "lookup", "open", *CLAIMS)]
    return {k: bill.totals(list(items(k))) for k in keys}


def audit(root):
    manifest = p.load_json(root / "manifest.json")
    entries = manifest["sessions"]
    assert [(s["block"], s["case"], s["mode"]) for s in entries] == ORDER
    live = manifest["live"]
    if live:
        assert manifest["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
        assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
        raw = subprocess.run(["magpie", "usage", "--csv", "--last", "3h"],
                             capture_output=True, check=True, timeout=90).stdout
        directory = [root] + ([root / "remaining"] if (root / "remaining").exists() else [])
        suppliers = []
        for folder in directory:
            scope = p.load_json(folder / "admission.json")["scope"]
            end = p.load_json(folder / "retirement.json")
            assert end["revoked"] and end["scope"] == scope
            suppliers.append(bill.supplier_rows(raw, scope))
        reserved = {a["response_id_sha256"] for row in entries
                    for a in p.load_json(root / row["tag"] / "meter/wire.json")["attempts"]
                    if a.get("response_id_sha256")}
    samples = {s["tag"]: s for s in p.load_json(root / "masked.json")}
    assert len(samples) == len(entries)
    rows = []
    for s in entries:
        folder = root / s["tag"]
        info = p.load_json(folder / "info.json")
        assert samples[s["tag"]] == {"tag": s["tag"], "claim": CLAIMS[s["case"]],
                                     "sources": list(originals(s["case"])),
                                     "document": info["document"], "answer": info["answer"]}
        evidence, wire, native = session(folder, s)
        if live:
            ledger = p.load_json(folder / "meter/wire.json")
            supplier = suppliers[0 if not rows or len(suppliers) == 1 else 1]
            assert ledger["relay_closed"] and not any(
                ledger[k] for k in ("budget_unknown", "rejections", "active_calls"))
            before = None
            usage = []
            for q, att, e in zip(wire, ledger["attempts"], native, strict=True):
                assert att["billing"]["route"] == "go" and att["state"] == "completed"
                before = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, before)
                item = g.prior.old.prior.settle(att, supplier, reserved)
                assert item["input_tokens"] == e["input_tokens"]
                assert item["output_tokens"] == e["output_tokens"]
                assert item["cache_read_tokens"] == e["cached_input_tokens"]
                usage.append(item)
            evidence["usage"] = usage
        rows.append(evidence)
    data = {"pins": manifest["pins"], "live": live, "sessions": rows}
    if live:
        assert all(not supplier for supplier in suppliers)
        data.update(revoked=True, retired_scopes=len(suppliers), totals=aggregates(rows))
    else:
        data["boundaries"] = p.load_json(root.parent / "b1/checks.json")
    return data


def verify(data):
    entries = data["sessions"]
    expected = data["pins"]["sha256"]["recipient.py"]
    if expected != p.digest(HERE / "recipient.py"):
        # Only the post-session rendering check changed after the dry runs.
        change = 'from check_document import verify_readback\n            verify_readback(doc, checked[3])'
        original = (HERE / "recipient.py").read_bytes().replace(
            change.encode(), b'assert doc.strip() in checked[3]["model_content"]')
        assert hashlib.sha256(original).hexdigest() == expected
    assert data["pins"]["sha256"]["PROTOCOL.md"] == p.digest(HERE / "PROTOCOL.md")
    assert data["pins"]["model"] == p.UPSTREAM_MODEL and data["pins"]["goal"] == GOAL
    assert [(s["block"], s["case"], s["mode"]) for s in entries] == ORDER
    assert len({s["schema"] for s in entries}) == 1
    for left, right in zip(entries[::2], entries[1::2], strict=True):
        assert left["opening_digest"] == right["opening_digest"], (left["tag"], right["tag"])
    seen = set()
    for s in entries:
        assert s["cold"] and s["original_record_unchanged"]
        observed = s["projections"]
        assert 1 <= len(observed) <= 3
        assert bool(observed[0]["basis"]) == (s["mode"] == "basis")
        assert observed[0]["full_originals"] == (PATHS if s["block"] == "open" else [])
        assert observed[0]["full_shared_text"] and observed[0]["write_tool"]
        assert all(q["current_direction"] for q in observed)
        if s["mode"] == "plain":
            assert not any(x["basis"] for x in observed)
        for action in s["actions"]:
            if action.get("delivered_bytes"):
                assert action["full_originals_at_choice"] == observed[action["decision"] - 1]["full_originals"]
        if data["live"]:
            assert len(s["usage"]) == len(observed)
            for item in s["usage"]:
                key = item["response_sha256"] or item["gateway_response_sha256"]
                assert key and key not in seen
                seen.add(key)
                assert item["input_tokens"] == item["input_without_cache_read"] + item["cache_read_tokens"]
        else:
            assert s["delivery"] and s["readback"] and not s["failures"]
            assert len(observed) == (2 if s["block"] == "open" else 3)
    if data["live"]:
        assert data["revoked"] and data["totals"] == aggregates(entries)
        assert data["pins"] == p.load_json(HERE / "windows.json")["pins"]
        samples = {row["tag"]: row for row in p.load_json(HERE / "masked.json")}
        assert len(samples) == len(entries)
        for s in entries:
            sample = samples[s["tag"]]
            assert sample["sources"] == list(originals(s["case"])) and sample["claim"] == CLAIMS[s["case"]]
            assert bool(sample["document"]) == s["readback"] and bool(sample["answer"]) == s["delivery"]
        print(data["totals"]["all"])
    else:
        controls = data["boundaries"]
        assert controls["binary"] == data["pins"]["binary"] and controls["owner_suppressed"]
        assert controls["visible"] == [None, [False, False], [False, False], [True, False],
                                        None, None, [True, False], None]
        print("validated", len(entries), "local sessions and boundary checks")


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--root", type=Path)
    cli.add_argument("--output", choices=("live", "windows", "ubuntu"))
    args = cli.parse_args()
    if args.root:
        result = audit(args.root)
        assert args.output and result["live"] == (args.output == "live")
        verify(result)
        p.write_json(HERE / (args.output + ".json"), result)
    else:
        for group in ("windows", "ubuntu", "live"):
            verify(p.load_json(HERE / (group + ".json")))
