"""Offline cost controls with homonyms, an entry-point change and an explicit refresh.

No provider requests. Includes setup, approvals, every final review and work
after invalidation. The scripted answerer accepts only numbered fs.read lines.
"""

import argparse
import asyncio
import json
import re
from pathlib import Path

import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json

ENTRY = "service/active.py"
SYMBOL = "RetryLane"
FIRST, SECOND = "amber", "jade"
ORIGIN = "Trace the active service's `RetryLane` selection. Which policy and dispatcher implement it? Inspect only. Return their two paths."
QUESTIONS = [
    ("What lane and delay apply to a normal request?", ["normal", "delay"]),
    ("Which lane handles an urgent request and which handles a normal one?", ["urgent", "normal"]),
    ("What is the delay in seconds and which lane handles urgent requests?", ["delay", "urgent"]),
]
VALUES = {
    FIRST: {"normal": "marble", "urgent": "spruce", "delay": 43},
    SECOND: {"normal": "cedar", "urgent": "scarlet", "delay": 29},
}
PUBLISH = "project_memory", {"op": "publish", "id": "active-routing", "expected_revision": 1}
GREP = "search_grep", {"literal": True, "pattern": SYMBOL}


def question(index):
    ask, keys = QUESTIONS[index % len(QUESTIONS)]
    return f"Check the active service's `RetryLane` from current sources. {ask} Return only JSON with {', '.join(keys)}. Inspect only."


def paths(zone):
    return [ENTRY, f"zones/{zone}/policy.py", f"zones/{zone}/dispatch.py"]


def locations(zone):
    return [{"path": p, "start_line": 2, "end_line": hi} for p, hi in zip(paths(zone), (3, 4, 4))]


def entry(zone):
    return f"""# Service entry point
from zones.{zone}.policy import RetryLane
from zones.{zone}.dispatch import dispatch

def route(urgent):
    return dispatch(RetryLane, urgent)
"""


def sources(decoys):
    data = {ENTRY: entry(FIRST)}
    for i, zone in enumerate([FIRST, SECOND, *(f"legacy{k:02d}" for k in range(decoys))]):
        record = VALUES.get(zone, {"normal": "pearl", "urgent": "graphite", "delay": 10 + i})
        _, policy, consumer = paths(zone)
        data[policy] = f"""# Regional delivery policy
class RetryLane:
    normal = "{record["normal"]}"
    delay = {record["delay"]}
"""
        data[consumer] = f"""# Regional queue dispatcher
def dispatch(RetryLane, urgent):
    if urgent: return "{record["urgent"]}"
    return RetryLane.normal
"""
        # Vary only unrelated payload size. All files remain eligible as
        # complete original evidence during the initial investigation.
        for path in (policy, consumer):
            data[path] += "".join(f'code_{n:02d} = "operation-{n:03d}-routing"\n' for n in range(24))
    return data


def seed(project, decoys):
    for path, text in sources(decoys).items():
        target = project / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(text.encode())


def numbered(req):
    seen = {}
    for m in req["messages"]:
        text = m.get("content") or ""
        if m["role"] != "tool" or not text.startswith("file="):
            continue
        path = json.JSONDecoder().raw_decode(text[5:])[0]
        for n, line in re.findall(r"^ *([0-9]+) \| (.*)$", text, re.MULTILINE):
            key = path, int(n)
            check(key not in seen or seen[key] == line, "ambiguous version")
            seen[key] = line
    return seen


def current(observed):
    policy = re.fullmatch(r"from zones\.(\w+)\.policy import RetryLane", observed.get((ENTRY, 2), ""))
    consumer = re.fullmatch(r"from zones\.(\w+)\.dispatch import dispatch", observed.get((ENTRY, 3), ""))
    check(policy and consumer and policy[1] == consumer[1], "active imports not established")
    return policy[1]


def derive(req, keys=None):
    observed = numbered(req)
    _, policy, consumer = paths(current(observed))
    check(
        observed.get((policy, 2)) == "class RetryLane:"
        and observed.get((consumer, 2)) == "def dispatch(RetryLane, urgent):"
        and observed.get((consumer, 4)) == "    return RetryLane.normal",
        "missing or unrelated implementation",
    )
    if keys is None:
        return json.dumps([policy, consumer])
    values = {}
    for k, p, n, pattern in [
        ("normal", policy, 3, 'normal = "([a-z]+)"'),
        ("delay", policy, 4, r"delay = ([0-9]+)"),
        ("urgent", consumer, 3, 'if urgent: return "([a-z]+)"'),
    ]:
        hit = re.fullmatch(pattern, observed.get((p, n), "").strip())
        check(hit, f"missing {k} in current reads")
        values[k] = int(hit[1]) if k == "delay" else hit[1]
    return json.dumps({k: values[k] for k in keys})


def search_results(req):
    hits = {}
    for m in req["messages"]:
        text = m.get("content") or ""
        if m["role"] != "tool" or text.startswith("file="):
            continue
        for path, n, line in re.findall(r"^([\w/]+\.py):([0-9]+): (.*\bRetryLane\b.*)$", text, re.MULTILINE):
            hits.setdefault(path, {})[int(n)] = line
    return hits


def from_hits(req):
    # A deliberately strong search control. Use the actual import and
    # matching sibling hits to predict short windows. Check both imports
    # again in the final answer. The same releases are used in all arms.
    hits = search_results(req)
    active = [
        (path, n, re.fullmatch(r"from zones\.(\w+)\.policy import RetryLane", line))
        for path, lines in hits.items()
        for n, line in lines.items()
        if path.startswith("service/") and line.endswith(".policy import RetryLane")
    ]
    ((entry_file, row, found),) = active
    check(found, "entry import missing")
    siblings = {}
    for path, lines in hits.items():
        if not path.startswith(f"zones/{found[1]}/"):
            continue
        for n, line in lines.items():
            if line in ("class RetryLane:", "def dispatch(RetryLane, urgent):"):
                siblings["policy" if line.startswith("class") else "consumer"] = (path, n)
    result = [{"path": entry_file, "start_line": row, "end_line": row + 1}]
    for kind in ("policy", "consumer"):
        p, first = siblings[kind]
        result.append({"path": p, "start_line": first, "end_line": first + 2})
    return result


def record(row, folder):
    check(all(ok for _, ok in row["tools"]), f"tool error {folder.name}")
    grep = [o["metadata"] for o in t.note_output(folder) if o["tool_name"] == "search.grep"]
    return {
        "answer": json.loads(row["answer"]),
        "requests": row["parent"],
        "reads": len(row["direct_reads"]),
        "lines": row["numbered_lines"],
        "body_bytes": row["request_bytes"],
        "review_bytes": row["surface"][-1]["bytes"],
        "search_hits": sum(m["returned"] for m in grep),
        "search_files": sum(m["files_read_total"] for m in grep),
        "lookups": int("hits" in row),
        "writes": row["writes"],
        "guide_cards": len(t.cards(row, "source_guide")),
        "publish_approvals": row["approvals"].count(["project.memory", True]) if row["writes"] else 0,
        "total_approvals": len(row["approvals"]),
    }


def total(items):
    return {key: sum(row[key] for row in items) for key in items[0] if key != "answer"}


def prefix_costs(folder, turns):
    # The local relay is shared across named sessions. Never credit the
    # first request of one turn with the preceding task's prefix.
    attempts = json.loads((folder / "wire.json").read_bytes())["attempts"]
    offset = 0
    for name, row in turns.items():
        end = offset + row["requests"]
        sent = [a["wire_prefix"] for a in attempts[offset:end] if a["state"] == "completed"]
        check(
            len(sent) == row["requests"]
            and sum(a["wire_bytes"] for a in sent) == row["body_bytes"]
            and all(a["comparison"] == "adjacent" for a in sent[1:]),
            f"unaccounted request {name}",
        )
        row.update(
            adjacent_pairs=len(sent) - 1,
            tools_changed=sum(a["tools_changed"] for a in sent[1:]),
            prefix_bytes_lower_bound=sum(a["prefix_bytes_lower_bound"] for a in sent[1:]),
        )
        offset = end
    check(offset == len(attempts), "unassigned relay request")


async def arm(binary, folder, strategy, decoys):
    lab = t.Lab(binary, folder, lambda p: seed(p, decoys))
    save = strategy in {"transfer", "adaptive"}
    mode = "transfer" if strategy == "transfer" else "adaptive"
    rows = {}
    owners = set()

    def fresh(name, row):
        check(row["task"] not in owners, f"reused a task {name}")
        owners.add(row["task"])

    with t.session.transport(folder, dict(t.session.LIMITS, max_requests=72)) as channel:

        async def run(name, actions, **opts):
            row = await lab.run(name, actions, mode=mode, channel=channel, **opts)
            rows[name] = record(row, folder / name)
            return row

        async def investigate(name, zone, publisher=None):
            parallel = {1: []}

            def trace(_):
                targets = from_hits(lab.latest)
                actions = []
                for r in targets:
                    args = {"path": r["path"]}
                    if strategy == "adaptive":
                        args["keep_lines"] = [f"{r['start_line']}-{r['end_line']}"]
                    actions.append(("fs_read", args))
                parallel[1] = actions[1:]
                return actions[0]

            def plan(_):
                ranges = from_hits(lab.latest)
                return "task_notes", {
                    "op": "plan",
                    "id": "active-routing",
                    "expected_revision": int(publisher is not None),
                    "text": "Selected references to `RetryLane`. Check their meaning at these locations.",
                    "plan": {"kind": "guide", "ranges": ranges},
                }

            actions = [GREP, trace]
            if save:
                actions += [
                    t.retain("active-routing") if mode == "adaptive" and not publisher else plan,
                    ("project_memory", {**PUBLISH[1], "expected_revision": 2 if publisher else 1}),
                ]
            row = await run(
                name,
                actions,
                owner=publisher,
                session_name="origin" if save else name,
                question=ORIGIN,
                steer=bool(publisher),
                additional=parallel,
                answer=lambda: derive(lab.latest),
                publish=save,
            )
            check(
                rows[name]["answer"] == paths(zone)[1:] and row["writes"] == int(save),
                "origin answer or save",
            )
            if save:
                note = t.local_note(folder / name)
                check(
                    note["basis"]["plan"]["ranges"] == locations(zone)
                    and len(note["evidence"]) == 3
                    and ["project.memory", True] in row["approvals"]
                    and not any(str(v) in note["text"] for v in VALUES[zone].values()),
                    "wrong guide or answer leaked into navigation",
                )
            return row

        first = await investigate("origin", FIRST)
        fresh("origin", first)

        async def follow(name, zone, index, *, stale=False):
            keys = QUESTIONS[index % len(QUESTIONS)][1]
            parallel = {0: [], 1: [], 2: [], 3: []}

            def batch(slot, targets):
                calls = [("fs_read", r) for r in targets]
                parallel[slot] = calls[1:]
                return calls[0]

            def from_entry(_):
                observed = numbered(lab.latest)
                return batch(1, locations(current(observed))[1:])

            def direct(_):
                targets = from_hits(lab.latest)
                if stale:
                    # Recheck the complete changed entry before using the
                    # new imports. The old guide did not cover this version.
                    changed = [
                        p
                        for m in lab.latest["messages"]
                        if m["role"] == "tool" and (m.get("content") or "").startswith('{"page":')
                        for hit in json.loads(m["content"])["matches"]
                        if hit["status"] == "source_changed"
                        for p in hit["changed_resources"]
                    ]
                    check(changed == [targets[0]["path"]], "missing changed entry on the actual request")
                    targets[0] = {"path": changed[0]}
                return batch(1 + int(stale) + int(stale and mode == "transfer"), targets)

            def consult(notes):
                return batch(1, notes["source_guide"]["not_in_request"])

            if save and not stale:
                actions = ["lookup", consult]
            elif stale:

                def fallback(notes):
                    check(not notes.get("source_guide"), "stale guide reoffered")
                    if mode == "transfer":
                        return "capability_manage", {"op": "load", "name": "search.grep"}
                    return "search_grep", notes["source_lookup"]["find_source"]

                actions = ["lookup", fallback, *([GREP] if mode == "transfer" else []), direct]
            elif strategy == "known":
                # Lower bound with even the changed paths and rows supplied.
                actions = [batch(0, locations(zone))]
            elif strategy == "entry":
                # Stable entry known, release selected from the read itself.
                actions = [("fs_read", {"path": ENTRY}), from_entry]
            else:
                actions = [GREP, direct]
            row = await run(
                name,
                actions,
                additional=parallel,
                question=question(index),
                answer=lambda: derive(lab.latest, keys),
            )
            fresh(name, row)
            check(
                rows[name]["answer"] == {k: VALUES[zone][k] for k in keys}
                and not row["writes"]
                and len(row["direct_reads"]) == 3
                and {r[0] for r in row["direct_reads"]} == set(paths(zone))
                and bool(t.cards(row, "source_guide")) == (save and not stale),
                "answer, visible route or isolation mismatch",
            )
            if stale:
                check(
                    row["hits"][0][0] == "source_changed" and row["hits"][0][-1] == [ENTRY],
                    "entry-point switch failed to invalidate the guide",
                )
            elif save:
                check(
                    t.cards(row, "source_guide")[0]["revision"] == (1 if zone == FIRST else 2),
                    "wrong public revision",
                )

        for i in range(len(QUESTIONS)):
            await follow(f"before-{i}", FIRST, i)
        (lab.project / ENTRY).write_bytes(entry(SECOND).encode())
        await follow("switch", SECOND, 0, stale=save)
        if save:
            refresh = await investigate("refresh", SECOND, first["task"])
            check(refresh["task"] == first["task"], "different publisher")
        for i in range(len(QUESTIONS)):
            await follow(f"after-{i}", SECOND, i)
    prefix_costs(folder, rows)
    steady = [v for k, v in rows.items() if k.startswith(("before-", "after-"))]
    return {
        "turns": rows,
        "steady": total(steady),
        "full": total(list(rows.values())),
        "sources": {p: digest(lab.project / p) for p in sorted(sources(decoys))},
    }


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.output.resolve()
    root.mkdir(parents=True)
    report = {"binary": digest(binary), "decoys": args.decoys, "arms": {}}
    for name in ("search", "entry", "known", "transfer", "adaptive"):
        result = await arm(binary, root / name, name, args.decoys)
        if report["arms"]:
            check(result["sources"] == report["arms"]["search"]["sources"], "workspace changed across arms")
        report["arms"][name] = result
        print(name, result["full"], flush=True)
        write_json(root / "COST.json", report)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "output"):
        cli.add_argument("--" + key, required=True, type=Path)
    cli.add_argument("--decoys", type=int, choices=(0, 13), default=13)
    asyncio.run(main(cli.parse_args()))
