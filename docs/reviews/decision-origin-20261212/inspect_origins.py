"""Verify decision origins and rechecks against native events, checkpoints and sent requests."""

import argparse
import json
from collections import Counter
from hashlib import sha256
from pathlib import Path

from run import load_driver


def key(item):
    return item["path"], item["revision"]


def snapshot(folder, result):
    receipt = result["checkpoint"]
    if not receipt:
        return None
    _, body = (folder / "checkpoint-envelope").read_bytes().split(b"\n", 1)
    assert sha256(body).hexdigest() == receipt["sha256"]
    task = next(
        t for t in json.loads(body)["tasks"]["tasks"] if t["id"] == receipt["task"]
    )
    return [key(k) for k in task["resume"].get("task_written_versions", [])]


def projection(request, current, writes, candidate):
    rows = [m for m in request["messages"] if m.get("name") == "decision_sources"]
    assert len(rows) <= int(candidate)
    bodies = "\n".join(
        m["content"]
        for m in request["messages"]
        if m["role"] == "user"
        and (m.get("content") or "").startswith("RESTORED TURN BODIES")
    )
    restored = [p for p, digest in current.items() if f"{p}@{digest} " in bodies]
    origin = {}
    if rows:
        msg = rows[0]
        assert msg["role"] == "user" and len(msg["content"].encode()) <= 1536
        origin = json.loads(msg["content"])
    labels = [key(k) for k in origin.get("written_in_this_task", [])]
    observed = origin.get("other_whole_file_observations", [])
    assert all(k in writes and current.get(k[0]) == k[1] for k in labels)
    assert all((p, current.get(p)) not in writes for p in observed)
    return {
        "offered_tools": len(request.get("tools", [])),
        "label_bytes": len(rows[0]["content"].encode()) if rows else 0,
        "written": [path for path, _ in labels],
        "observed": observed,
        "model_claims": origin.get("model_claims", []),
        "restored": restored,
        "restored_bytes": len(bodies.encode()),
        "restored_sha256": sha256(bodies.encode()).hexdigest() if bodies else None,
    }


def inspect(trial, root, row):
    folder = root / row["slot"]
    transition = trial.load(folder / "transition.json")
    wire = trial.load(folder / "wire.json")
    assert trial.digest(folder / "wire.json") == row["decision_wire_sha256"]
    current = {p: transition["before"][p] for p in trial.SOURCES}
    candidate = row["arm"] == "candidate"
    writes = []
    result = {}
    for phase in ("day", "evening"):
        if phase == "evening":
            assert current == transition["before"]
            current.update(transition["after"])
        stage = folder / phase
        requests = wire[phase]
        seen = []
        actions = {"model": Counter(), "runtime": Counter()}
        rechecks = []
        read_by = []
        for line in (stage / "native.jsonl").read_bytes().splitlines():
            rec = json.loads(line)
            if rec["kind"] != "event":
                continue
            event = rec["event"]["event"]
            if event["type"] == "model_started" and len(seen) < len(requests):
                req = requests[len(seen)]
                seen.append(projection(req, current, writes, candidate))
            if event["type"] != "tool_finished":
                continue
            out = event["output"]
            call_id = out["call_id"]
            tool = out["tool_name"]
            meta = out.get("metadata") or {}
            auto = call_id.startswith("runtime-")
            actor = "runtime" if auto else "model"
            actions[actor][tool] += 1
            if auto:
                assert meta.get("runtime_search_refresh") or meta.get(
                    "runtime_source_refresh"
                )
                rechecks.append(
                    {
                        "after_request": len(seen),
                        "tool": tool,
                        "ok": out["ok"],
                        "on_wire": any(
                            m.get("tool_call_id") == call_id
                            and bool(m.get("content"))
                            and m["content"] == out["model_content"]
                            for req in requests[len(seen) :]
                            for m in req["messages"]
                        ),
                    }
                )
            if out["ok"] and tool == "fs.write":
                path, digest = key(meta)
                current[path] = digest
                writes.append((path, digest))
            if out["ok"] and tool == "fs.read":
                read_by.append(actor)
        assert len(seen) == len(requests)
        assert actions["model"] + actions["runtime"] == Counter(row[phase]["tools"])
        saved = snapshot(stage, trial.load(stage / "result.json"))
        if saved is not None:
            assert set(saved) == (set(writes) if candidate else set())
        reads = [
            {
                "actor": by,
                "path": item["path"],
                "same_as_day": item["repeat_of_day"],
                "same_in_shift": item["repeat_within_shift"],
                "physical_read": item["content_read_performed"],
            }
            for item, by in zip(row[phase]["reads"], read_by, strict=True)
        ]
        result[phase] = {
            "tools": actions,
            "rechecks": rechecks,
            "reads": reads,
            "saved_versions": saved,
            "wire": seen,
        }
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("frozen", "run", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    trial, audit = load_driver(args.frozen)
    data = audit.audit(args.run)
    out = {
        r["case"] + "/" + r["arm"]: inspect(trial, args.run, r) for r in data["cases"]
    }
    with args.output.open("x", encoding="utf8", newline="\n") as stream:
        json.dump(out, stream, ensure_ascii=False, indent=2)
        stream.write("\n")
