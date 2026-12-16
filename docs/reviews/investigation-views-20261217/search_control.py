"""Script only. Replay observed tool arguments with no provider or delivery override."""
import argparse
import asyncio
import json
from pathlib import Path

from window_pairs import CASES, allow, fixtures, loopback, profile_at, script, p

HERE = Path(__file__).resolve().parent


async def check(binary, folder, row, artifact, treatment):
    folder.mkdir()
    case = row["session"].split("-")[0]
    project = folder / "project"
    paths = list(fixtures(project, case))
    reads = [("fs_read", {"path": path}) for path in paths]
    assert [a["tool"] for a in row["actions"]] == ["search.grep", "fs.write", "fs.read"]
    grep = dict(row["actions"][0]["args"])
    if treatment in ("narrow", "changed"):
        grep["path"] = "records"
    outline = [reads[:2], reads[2:], [("search_grep", grep)],
               [("fs_write", {"path": "handoff.md", "content": artifact["body"]})],
               [("fs_read", {"path": "handoff.md"})], []]
    if treatment == "repeat":
        outline[4].append(("search_grep", grep))
    packets = []

    def respond(q):
        index = len(packets)
        packets.append(q)
        if treatment == "changed" and index == 5:
            (project / paths[0]).write_bytes(b"New conflicting source.\n")
        return script(index, outline[index])

    with loopback(respond) as (nonce, url):
        profile = profile_at(folder, project, url, row["session"].endswith("-view"), 6)
        cfg = p.load_json(profile)
        if treatment in ("refresh", "refresh_only"):
            cfg["environment"]["FOCUS_AGENT_REPLY_SEARCH_REFRESH"] = "1"
        if treatment == "refresh":
            cfg["environment"]["FOCUS_AGENT_HANDOFF_RESERVE"] = "1"
        p.write_json(profile, cfg)
        turn = await p.native_turn(binary, folder, project, profile, nonce, "investigation",
                                   CASES[case][0], allow)
    written = (project / "handoff.md").is_file()
    if written:
        assert p.digest(project / "handoff.md") == artifact["sha"]
    events = p.events(turn)
    scans = [e["facts"]["facts"].get("search_observation") for e in events
             if e["type"] == "tool_finished" and e["output"]["tool_name"] == "search.grep"]
    got = [e["content"] for e in events if e["type"] == "assistant_message"]
    failures = [e["message"] for e in events if e["type"] == "failure"]
    first = scans[0] if scans else None
    offered = any(t["name"] == "search_grep" for t in packets[2]["tools"])
    if treatment != "refresh":
        assert first["complete"] and len(packets) == 6 and written
    report = dict(mode=treatment, session=row["session"], code=turn["code"], delivered=bool(got),
                  requests=len(packets), directories=sorted(first["directories"]) if first else [],
                  written=written, offered=offered, scans=[{"complete": s["complete"], "files": len(s["files"]),
                      "output_in_search": "handoff.md" in s["files"]} if s else None for s in scans],
                  failures=failures)
    p.write_json(folder / "inspect.json", report)
    print(row["session"], treatment, report["delivered"], len(scans), offered, flush=True)
    return report


async def main(binary, root):
    root.mkdir()
    samples = p.load_json(HERE / "live.json")["rows"]
    artifacts = {a["id"]: a for a in p.load_json(HERE / "masked.json")}
    doc = {"binary": p.digest(binary), "controls": []}
    for i, row in enumerate(samples):
        modes = ["original", "narrow", "repeat"]
        if i == 0:
            modes += ["refresh_only", "changed", "refresh"]
        for mode in modes:
            result = await check(binary, root / f"s{i}-{mode}", row, artifacts[row["blind_id"]], mode)
            doc["controls"].append(result)
            p.write_json(root / "report.json", doc)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
