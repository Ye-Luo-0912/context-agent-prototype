"""Check named-session pagination and source loss through both shipped Linux commands."""
import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path
from uuid import UUID


class Project:
    def __init__(self, root, binaries):
        self.binaries = binaries
        self.workspace = root / "workspace"
        self.workspace.mkdir(parents=True)
        self.state = root / "state"
        self.config = root / "settings.json"
        self.config.write_text(json.dumps({
            "schema": "agent.session.v1", "workspace": str(self.workspace),
            "state_dir": str(self.state), "max_decisions": 4, "timeout_secs": 30,
            "environment": {
                "OPENAI_BASE_URL": "http://127.0.0.1:1/v1", "OPENAI_MODEL": "offline-fixture",
                "OPENAI_API_PROTOCOL": "chat", "MAINTENANCE_MAX_CALLS_PER_MAINTAIN": "0",
            },
        }), encoding="utf-8")

    def invoke(self, program, arguments, stdin=None):
        environment = {key: os.environ[key] for key in ("PATH", "HOME", "LANG", "USER") if key in os.environ}
        environment["OPENAI_API_KEY"] = "unused-offline-fixture"
        result = subprocess.run([self.binaries / program, *arguments], input=stdin, text=True,
                                capture_output=True, env=environment, timeout=45)
        if result.returncode:
            raise RuntimeError(f"{program} exited {result.returncode}: {result.stderr[-600:]}")
        return result.stdout

    def create(self, name):
        output = self.invoke("agent-session", [f"--settings={self.config}", f"--session={name}"],
                             '{"id":"end","command":{"op":"shutdown"}}\n')
        rows = [json.loads(line) for line in output.splitlines()]
        ready = next(row for row in rows if row["kind"] == "session_ready")
        end = next(row for row in rows if row["kind"] == "session_end")
        if not (end["checkpoint_ok"] and end["shutdown_ok"]):
            raise RuntimeError("fixture session did not save and close")
        if any(row.get("event", {}).get("event", {}).get("type") == "model_started" for row in rows):
            raise RuntimeError("fixture unexpectedly started a model round")
        return Path(ready["state_dir"]) / "traces", ready["snapshot"]["run_id"]

    def search(self, term, cursor=None, *, host=False):
        if host:
            command = "agent-host"
            args = ["--workdir", self.workspace, "--sessions-root", self.state, "--search-sessions", term]
            if cursor is not None:
                args.extend(["--sessions-after", cursor])
        else:
            command = "agent-session"
            args = [f"--settings={self.config}", f"--search-sessions={term}"]
            if cursor is not None:
                args.append(f"--sessions-after={cursor}")
        return json.loads(self.invoke(command, args))["search"]


def session_pages(project, host_first):
    names = []
    cursors = set()
    cursor = None
    host = host_first
    while True:
        page = project.search("slot-", cursor, host=host)
        names.extend(match["session"] for match in page["matches"])
        cursor = page.get("next_after")
        if not cursor:
            return names, page["complete"]
        if cursor in cursors or len(cursors) >= 32:
            raise RuntimeError("session page traversal did not converge")
        cursors.add(cursor)
        host = not host


def session_counts(project):
    results = []
    expected = []
    for count in range(1, 19):
        name = f"slot-{count:02}"
        project.create(name)
        expected.append(name)
        if count not in (7, 8, 9, 10, 16, 17, 18):
            continue
        control = project.search(name, expected[-2], host=True)
        if [match["session"] for match in control["matches"]] != [name]:
            raise RuntimeError(f"could not observe the last session in the control for {count}")
        for host_first in (False, True):
            actual, complete = session_pages(project, host_first)
            results.append({"count": count, "first": "host" if host_first else "session",
                            "found": len(actual), "complete": complete,
                            "ok": actual == expected and complete})
    return results


def add_messages(path, run, count, text):
    seq = 0
    if path.exists():
        with path.open(encoding="utf-8") as existing:
            seq = max((json.loads(line)["seq"] for line in existing if line.strip()), default=0)
    with path.open("a", encoding="utf-8") as out:
        for offset in range(1, count + 1):
            event = {"type": "user_message_accepted", "source": "user", "lifecycle": "applied", "preview": text}
            print(json.dumps({"run_id": run, "seq": seq + offset, "timestamp_ms": 1, "event": event}), file=out)


def hits(page):
    return [(item["run_id"], item["sequence"]) for row in page["matches"] for item in row["messages"]]


def cursor_source(project, mode):
    traces, checkpoint = project.create("history")
    source = checkpoint if mode == "missing-checkpoint" else str(UUID(int=7900))
    successor = str(UUID(int=UUID(source).int + 1))
    path = traces / f"{source}.jsonl"
    term = "cursor-probe-dialogue"
    add_messages(path, source, 66, term)
    add_messages(traces / f"{successor}.jsonl", successor, 1, term)
    first = project.search(term)
    cursor = first.get("next_after")
    first_hits = hits(first)
    if not cursor or len(first_hits) != 64 or any(run != source for run, _ in first_hits):
        raise RuntimeError("fixture did not reach its 64-match boundary inside the selected journal")
    intact = hits(project.search(term, cursor, host=True))
    if len(intact) != 3 or len(set(first_hits + intact)) != 67:
        raise RuntimeError("unchanged-cursor positive control failed")

    if mode == "missing-directory":
        traces.rename(traces.with_name("withdrawn-traces"))
    else:
        path.rename(path.with_suffix(".withdrawn"))
        if mode == "shortened-cursor":
            add_messages(path, source, 1, "shorter replacement")

    resumed = project.search(term, cursor, host=True)
    surviving = hits(resumed)
    gaps = [g for coverage in resumed.get("coverage", []) for g in coverage.get("gaps", [])]
    found_gap = any(g["run_id"] == source and g["kind"] != "page_budget" for g in gaps)
    found_successor = (not surviving if mode == "missing-directory"
                       else len(surviving) == 1 and surviving[0][0] == successor)
    return {"case": mode, "intact_control": True, "survivors_exact": found_successor,
            "complete": resumed["complete"], "gap_kinds": [g["kind"] for g in gaps],
            "ok": found_successor and found_gap and not resumed["complete"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binaries", required=True, type=Path, help="directory containing agent-session and agent-host")
    args = parser.parse_args()
    bins = args.binaries.resolve()
    report = {}
    try:
        with tempfile.TemporaryDirectory(prefix="history-coverage-") as work:
            root = Path(work)
            report["pagination"] = session_counts(Project(root / "count", bins))
            modes = ("missing-checkpoint", "missing-cursor", "missing-directory", "shortened-cursor")
            report["sources"] = [cursor_source(Project(root / mode, bins), mode) for mode in modes]
        passed = all(row["ok"] for rows in report.values() for row in rows)
        report["status"] = "passed" if passed else "failed"
        code = 0 if passed else 2
    except (OSError, ValueError, KeyError, StopIteration, RuntimeError, subprocess.SubprocessError) as exc:
        report.update(status="unobserved", detail=str(exc))
        code = 1
    print(json.dumps(report, indent=2))
    return code


if __name__ == "__main__":
    raise SystemExit(main())
