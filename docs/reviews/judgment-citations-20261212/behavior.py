"""Summarize actual note operations and visible historical reads in each decision phase."""

import argparse
import json
from collections import Counter
from pathlib import Path


def load(path):
    return json.loads(path.read_bytes())


def run(root):
    results = []
    for row in load(root / "results.json"):
        folder = root / f"{row['case']}-{row['arm']}"
        phase = "warm" if row["phase"] == "rolling" else "cold"
        offset = len(load(folder / "fixture.json")["steps"]) if phase == "warm" else 0
        journal = [
            json.loads(l)
            for l in (folder / phase / "native.jsonl").read_bytes().splitlines()
        ]
        events = [r["event"]["event"] for r in journal if r["kind"] == "event"]
        calls = [e["call"] for e in events if e["type"] == "tool_started"][offset:]
        outputs = load(folder / "result.json")["decision_outputs"]
        by_id = {o["call_id"]: o for o in outputs}
        assert len(outputs) == len(by_id) and all(c["id"] in by_id for c in calls)
        puts = []
        lookups = []
        for call in calls:
            args = call["arguments"]
            if (
                call["name"] == "task.notes"
                and isinstance(args, dict)
                and args.get("op") == "list"
            ):
                lookups.append(
                    {
                        "id": args.get("id"),
                        "revision": args.get("expected_revision"),
                        "success": by_id[call["id"]]["ok"],
                    }
                )
            if (
                call["name"] != "task.notes"
                or not isinstance(args, dict)
                or args.get("op") != "put"
            ):
                continue
            output = by_id[call["id"]]
            item = {
                "id": args.get("id"),
                "kind": args.get("kind"),
                "citation_requested": bool(args.get("citation")),
                "success": output["ok"],
            }
            if item["success"]:
                saved = json.loads(output["model_content"])
                item.update(
                    revision=saved["note"]["revision"],
                    changed=saved["changed"],
                    persistence=saved["persistence"],
                    text=saved["note"]["text"],
                    citation=(saved["note"].get("basis") or {}).get("citation"),
                )
            puts.append(item)
        wire = load(folder / "decision-wire.json")
        quotes = []
        for req in wire:
            rows = [
                n
                for msg in req["messages"]
                if msg.get("name") == "task_notes"
                for n in json.loads(msg["content"])["task_notes"]
            ]
            versions = [
                v
                for n in rows
                if n["id"] == "registration-check"
                for v in n.get("superseded_versions", [])
                if v["revision"] == 2
            ]
            quotes.append(
                next(
                    (
                        v["native_read_at_recording"]
                        for v in versions
                        if "native_read_at_recording" in v
                    ),
                    None,
                )
            )
        if quotes[0]:
            assert quotes[0] == {
                "path": "reports/sample.txt",
                "text": "这份校准样张的基准线间距为十二毫米。\n",
            }
        offered = [
            any(
                t["function"]["name"] == "task_notes"
                and "citation" in t["function"]["parameters"]["properties"]
                for t in req.get("tools", [])
            )
            for req in wire
        ]
        result = {
            "case": row["case"],
            "arm": row["arm"],
            "citation_offered_by_request": offered,
            "prior_native_file_by_request": quotes,
            "current_source_text_in_first_request": row["current_text"]
            in json.dumps(wire[0], ensure_ascii=False),
            "puts": puts,
            "lookups": lookups,
            "successful_put_kinds": dict(
                Counter(t["kind"] for t in puts if t["success"])
            ),
            "successful_citations": sum(bool(t.get("citation")) for t in puts),
        }
        results.append(result)
    return results


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--run", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    result = run(args.run)
    with args.output.open("x", encoding="utf8", newline="\n") as out:
        json.dump(result, out, ensure_ascii=False, indent=2)
        out.write("\n")
