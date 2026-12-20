"""Native local replays using the exact four observed tool sequences. No provider."""
import argparse
import asyncio
import json
import re
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "investigation-views-20261217"
sys.path.insert(0, str(PRIOR))
from window_pairs import CASES, allow, fixtures, loopback, p, profile_at, script

CASES_EXTRA = ("unrelated", "new_match", "nested", "source", "replace", "deleted", "late",
               "partial", "absent", "unmentioned", "global", "global_late", "no_read", "two_writes",
               "roll", "roll_source", "roll_repeat", "roll_late", "roll_replace",
               "roll_missing", "roll_narrow_late", "roll_narrow_source")


def data_notes(q):
    notes = []
    for item in q["input"]:
        text = item.get("content")
        if item.get("role") == "user" and isinstance(text, str) and text.startswith("{"):
            parsed = json.loads(text)
            if "search.grep" in parsed or "before_write_search" in parsed:
                notes.append(parsed)
    return notes


async def exercise(binary, root, row, artifact, mode):
    root.mkdir()
    case = row["session"].split("-")[0]
    goal, _, facts, ids, worked = CASES[case]
    project = root / "project"
    paths = list(fixtures(project, case))
    reads = [("fs_read", {"path": f}) for f in paths]
    grep = dict(row["actions"][0]["args"])
    if mode == "narrow" or mode.startswith("roll_narrow"):
        grep["path"] = "records"
    if mode == "absent":
        grep["pattern"] = "missing emergency override"
    if mode == "unmentioned":
        goal = "Reconcile the tickets and prepare a short report."
    if mode in ("global", "global_late"):
        goal = "Which files across this workspace contain the term Cedar? Include the report itself in handoff.md."
        grep = dict(pattern="Cedar", literal=True)
    content = artifact["body"]
    if mode in ("global", "global_late"):
        content = "Cedar occurs in records/allocation.txt and records/shipment.txt, and in this handoff.md.\n"
    verify = [("fs_read", {"path": "handoff.md"})]
    if mode == "partial":
        verify[0][1]["end_line"] = 1
    if mode in ("no_read", "roll_missing"):
        verify = [reads[0]]
    write = ("fs_write", {"path": "handoff.md", "content": content})
    plan = [reads[:2], reads[2:], [("search_grep", grep)], [write], verify, []]
    if mode == "two_writes":
        plan.insert(4, [write])
    if mode.startswith("roll"):
        plan.insert(-1, reads[2:])
        if mode == "roll_repeat":
            plan.insert(-1, [("search_grep", grep)])
    packets = []
    received = []
    answer = " ".join((*ids, worked))
    if mode in ("global", "global_late"):
        answer = content.strip()

    def respond(q):
        i = len(packets)
        packets.append(q)
        received.append(data_notes(q))
        if i == 4:
            if mode == "new_match":
                (project / "correction.txt").write_text("Cedar ticket new: release approved.", encoding="utf8")
            if mode == "unrelated":
                (project / "extra.txt").write_text("Unrelated.", encoding="utf8")
            if mode == "nested":
                (project / "records/change.txt").write_text("Cedar ticket updated.", encoding="utf8")
        if i == len(plan)-1:
            if mode in ("source", "roll_source", "roll_narrow_source"):
                (project / paths[0]).write_bytes(b"Cedar allocation revised.\n")
            if mode in ("replace", "roll_replace"):
                (project / "handoff.md").write_bytes(b"Override order.\n")
            if mode == "deleted":
                (project / "handoff.md").unlink()
            if mode in ("late", "global_late", "roll_late", "roll_narrow_late"):
                (project / "correction.txt").write_bytes(b"Cedar ticket: go ahead.\n")
        if i >= len(plan):
            raise RuntimeError("unexpected extra request")
        reply = script(i, plan[i])
        return reply.replace(b"Review recorded.", answer.encode()) if not plan[i] else reply

    with loopback(respond) as (nonce, url):
        profile = profile_at(root, project, url, row["session"].endswith("-view"), len(plan))
        cfg = p.load_json(profile)
        cfg["environment"]["FOCUS_AGENT_SEARCH_SCOPE"] = "0" if mode == "off" else "1"
        p.write_json(profile, cfg)
        turn = await p.native_turn(binary, root, project, profile, nonce, "investigation", goal, allow)
    events = p.events(turn)
    outputs = p.tools_done(turn)
    success = [e["content"] for e in events if e["type"] == "assistant_message"]
    failures = [e["message"] for e in events if e["type"] == "failure"]
    if mode in ("off", "on", "narrow"):
        assert p.digest(project / "handoff.md") == artifact["sha"]
    if mode in ("on","off","narrow"):
        proof = json.dumps(packets[3]["input"], ensure_ascii=False)
        assert all(f in proof for f in facts)
    report = dict(session=row["session"], mode=mode, code=turn["code"], requests=len(packets),
                  last_tools=[t["name"] for t in packets[-1]["input"] if t.get("type") == "function_call"],
                  scope_packets=[i for i, notes in enumerate(received) if notes and "before_write_search" in notes[0]],
                  delivered=bool(success) and turn["code"] == 0, failures=failures,
                  search_count=sum(o["tool_name"] == "search.grep" for o in outputs),
                  search_args=grep, prior_note=received[2], last_note=received[-1],
                  first_bytes=len(json.dumps(packets[2], ensure_ascii=False).encode()),
                  last_bytes=len(json.dumps(packets[-1], ensure_ascii=False).encode()))
    assert report["search_count"] == (2 if mode == "roll_repeat" else 1) and report["requests"] == len(plan)
    assert all(o["ok"] for o in outputs)
    p.write_json(root/"report.json", report)
    print(row["session"], mode, report["delivered"], bool(received[2]), bool(received[-1]), flush=True)
    expected = mode in ("on", "narrow", "global", "roll", "roll_repeat", "roll_narrow_late")
    assert report["delivered"] == expected
    if expected:
        assert success == [answer] and not failures
    else:
        assert not success and any("search results are unconfirmed" in msg for msg in failures)
    if mode == "off":
        assert not any(received)
    else:
        assert received[2] == [{"search.grep": {"default_path": ".", "visible_file_parents": ["records"],
                                               "directory_scope_tracks_membership": True}}]
    if mode.startswith("roll") and mode != "roll_repeat":
        assert not report["last_tools"] and not report["last_note"]
    evidence = mode in ("on", "global", "global_late", "nested", "source", "replace", "deleted", "late",
                        "roll", "roll_source", "roll_repeat", "roll_late", "roll_replace")
    assert report["scope_packets"] == ([5] if evidence else [])
    if evidence:
        supplement, = received[5]
        assert supplement["directory_change"] == {"directory": ".", "added_file": "handoff.md"}
        assert supplement["before_write_search"] == {"path": ".", "call_id": "call_local_2_0"}
        # Independent oracle for this finite set of ASCII fixture queries.
        if grep.get("path_pattern") and not re.search(grep["path_pattern"], "handoff.md"):
            expected_query = {"path_filter_matched": False}
        else:
            pattern = re.escape(grep["pattern"]) if grep.get("literal") else grep["pattern"]
            flags = re.I if grep.get("ignore_case") else 0
            matches = [i for i,line in enumerate(content.splitlines(), 1) if re.search(pattern, line, flags)]
            expected_query = {"matching_lines": matches}
        assert supplement["same_query_on_readback"] == expected_query
        rendered = [part["output"] for part in packets[5]["input"]
                    if part.get("type") == "function_call_output" and part.get("call_id") == "call_local_4_0"]
        assert len(rendered) == 1 and all(line in rendered[0] for line in content.splitlines() if line)
    return report


async def main(binary, root, pilot, pressure):
    root.mkdir()
    samples = p.load_json(PRIOR/"live.json")["rows"]
    artifacts = {a["id"]: a for a in p.load_json(PRIOR/"masked.json")}
    doc = {"binary": p.digest(binary), "controls": []}
    for i, row in enumerate(samples):
        modes = ["off", "on", "narrow"]
        if i == 0 and not pilot:
            modes.extend(CASES_EXTRA)
        if pressure:
            modes = [m for m in CASES_EXTRA if m.startswith("roll")]
        for mode in modes:
            item = await exercise(binary, root/f"{i}-{mode}", row, artifacts[row["blind_id"]], mode)
            doc["controls"].append(item)
            p.write_json(root/"summary.json", doc)
        if pilot or pressure:
            break


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--pilot", action="store_true")
    cli.add_argument("--pressure", action="store_true")
    args = cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve(), args.pilot, args.pressure))
