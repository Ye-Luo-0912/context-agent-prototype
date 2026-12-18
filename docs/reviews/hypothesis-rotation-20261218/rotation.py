"""Native cold enquiries. Local turns reproduce published dialogue, never resume a paid attempt."""
import argparse
import asyncio
import json
from pathlib import Path
import re
import secrets
import sys
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "history-return-20261218"
sys.path.insert(0, str(PRIOR))
from open_case import ASK, JOBS, UPDATE, LOG, p, trial, old, metered, read_ledger

BLIND = PRIOR / "blind.json"
assert p.digest(BLIND) == "f0e8a0fe174abbc01164391b1b828219da61c117e49a37a2387e901ffd47e143"
SOURCE = p.load_json(BLIND)[0]
assert SOURCE["id"] == "A1"
IDEA, VIEW = (a[0] for a in SOURCE["answers"])
TOPICS = [
    "invoice reconciliation", "printer margins", "luggage routing", "catalog indexing",
    "kitchen deliveries", "fence inspections", "cable lengths", "training attendance",
    "locker assignments", "pallet counts",
]
CHANGES = {
    "change": "First worker start 11:51.",
    "keep": "First worker start 12:11.",
    "unknown": "First worker start unreadable. No backup timestamp.",
}
ORDER = [(case, arm) for j, case in enumerate(CHANGES)
         for arm in (("base", "candidate") if j % 2 == 0 else ("candidate", "base"))]
OUT = 512
STEPS = 3
USED = 65_448_088
CEILING = 70_000_000


def final(answer, reason):
    return ("task_manage", dict(base_anchor_revision=0, final_answer=answer,
            execution_disposition={"kind": "ready_for_review", "reason": reason}))


def trace(ideas, case):
    yield ASK[0], [
        ("search_grep", {"pattern": "VR-582"}),
        ("search_grep", {"limit": 25, "pattern": "."}),
        final(IDEA, "Timing records establish the miss and identify the missing stage boundary."),
    ]
    if not ideas:
        yield ASK[1], [
            ("search_grep", {"pattern": "VR-582"}),
            final(VIEW, "Job telemetry settles the stage timing."),
        ]
    verbs = ("Audit", "Verify", "Summarize", "Review", "Inspect", "Count", "Confirm", "Examine", "Report", "Reconcile")
    if case == "sticky":
        verbs = ("Check",) * len(TOPICS)
    elif case == "overlap":
        verbs = (*verbs[:-1], "Compare")
    for verb, topic in zip(verbs, TOPICS, strict=True):
        yield f"{verb} {topic}.", [
            ("search_grep", {"pattern": topic, "limit": 50}),
            final(f"All 40 {topic} checks passed.", "All records agree."),
        ]


def update(case):
    return ("VR-582: signed audit replaces the previous telemetry. Accepted 11:48, "
            "completed 12:17, deadline 22 minutes from acceptance. "
            + CHANGES.get(case, CHANGES["change"]))


def inspect_packet(q):
    body = "\n".join(m.get("content", "") for m in q["input"])
    history = re.findall(r"\[AssistantMessage \| Task \| id=([0-9a-f-]+) [^\n]*\]\n", body)
    def identity(text):
        for identity in history:
            if re.search("id=" + identity + r" [^\n]*\]\n" + re.escape(text), body):
                return identity
    return dict(bytes=len(json.dumps(q, ensure_ascii=False).encode()), tools=len(q["tools"]),
                idea=IDEA in body, view=VIEW in body, alternatives="11:50" in body or "12:12" in body,
                old_time="12:13" in body, old_split="25 minutes" in body,
                idea_prefix=IDEA[:90] in body, view_prefix=VIEW[:90] in body,
                idea_id=identity(IDEA), view_id=identity(VIEW),
                working=sum(len(m.get("content", "")) for m in q["input"]
                            if m.get("content", "").startswith("SELECTED WORKING CONTEXT")))


async def run(root, arm, binary, case, relay=None):
    ideas = case in ("ideas", "other", "mixed", "off")
    name = case + "-" + arm
    folder = root / name
    folder.mkdir()
    project = folder / "p"
    place = trial.base.g.notes.place
    for path, text in JOBS.items():
        place(project, path, text)
    steps = list(trace(ideas, case))
    ask = {"ideas": ASK[1], "off": ASK[1],
           "other": "VR-582: which archive contains the attachment?",
           "mixed": "What should I tell the team about VR-582 and VR-581?"}
    goal = ask[case] if ideas else update(case) + " What should we tell the team?"
    if case in ("overlap", "sticky", "zone"):
        goal = goal.replace("11:48,", "11:48 UTC,").replace("12:17,", "12:17 UTC,").replace("11:51.", "11:51 UTC.")
    if case in ("overlap", "sticky", "duration"):
        goal = goal.replace("deadline 22 minutes", "22-minute deadline")
    steps.append((goal, []))
    limit = sum(len(actions) for _, actions in steps) + STEPS
    token = secrets.token_hex(16)
    trial_id = None
    records = []
    count = 0

    def respond(q):
        nonlocal count
        i = len(requests)
        info = inspect_packet(q)
        packet = folder / str(stage) / f"q{i}.json"
        p.write_json(packet, q)
        requests.append(info)
        assert q["model"] == trial.MODEL and q["max_output_tokens"] == OUT
        count += 1
        assert count <= limit
        if actions:
            assert i < len(actions)
            return trial.script(count, [actions[i]])
        assert goal in json.dumps(q["input"], ensure_ascii=False)
        assert i < STEPS
        if relay:
            assert case in CHANGES and not info["alternatives"] and not info["idea"]
            assert info["view"] == (arm == "candidate")
            assert info["old_time"] == (arm == "candidate")
            if not i:
                assert info["view_prefix"] == (arm == "candidate") and not info["idea_prefix"]
                assert not any(x["idea_prefix"] or x["view_prefix"] for h in records[2:] for x in h["requests"])
            assert old.sources(project) == hashes
            with patch.object(metered, "LIMIT", CEILING), patch.object(metered, "MAX_OUT", OUT):
                return relay.request(name, i, q, token)
        if i == 0:
            return trial.script(count, [("search_grep", {"pattern": "VR-582"})])
        return trial.script(count, [final("Recorded.", "Checked the record.")])

    with trial.loopback(respond) as (nonce, url):
        profile = trial.profile(folder, project, url, case != "off", limit)
        settings = p.load_json(profile)
        settings["environment"]["OPENAI_MAX_OUTPUT_TOKENS"] = str(OUT)
        p.write_json(profile, settings)
        for stage, (question, actions) in enumerate(steps):
            if not ideas and stage == 1:
                place(project, UPDATE, LOG)
            if actions and question not in ASK:
                topic = question.split(" ", 1)[1][:-1]
                place(project, f"checks/{stage}.txt", "".join(
                    f"{topic} checklist {n:02d} passed. Inspection receipt {stage:02d}-{n:02d}. All recorded fields were present.\n"
                    for n in range(40)))
            if not actions:
                place(project, UPDATE, LOG if ideas else update(case) + "\n")
            hashes = old.sources(project)
            directory = folder / str(stage)
            directory.mkdir()
            requests = []
            session = await p.native_turn(binary, directory, project, profile, nonce, "roll", question,
                                          trial.allow, expected_task=trial_id)
            if trial_id:
                assert trial_id == session["task_id"] and session["ready"]["resumed_from_checkpoint"]
            trial_id = session["task_id"]
            ev = p.events(session)
            assert old.sources(project) == hashes
            tools = [e["call"] for e in ev if e["type"] == "tool_started"]
            acks = [e["ack"] for e in ev if e["type"] == "context_consumed"]
            row = dict(hashes=hashes, resumed=bool(stage), requests=requests,
                       calls=[t["name"] for t in tools],
                       ok=[t["ok"] for t in p.tools_done(session)],
                       answer=[e["content"] for e in ev if e["type"] == "assistant_message"],
                       failures=[e["class"] for e in ev if e["type"] == "failure"],
                       usage=[e["usage"] for e in ev if e["type"] == "model_used"])
            records.append(row)
            p.write_json(folder/"record.json", dict(binary=p.digest(binary), limit=limit, records=records))
            assert requests and len(acks) == len(requests), (stage, row["failures"])
            for ack, info in zip(acks, requests, strict=True):
                for field in ("idea_id", "view_id"):
                    if identity := info[field]:
                        assert identity in ack["item_ids"] and identity not in ack["external_item_ids"]
            if actions:
                assert row["answer"] == [actions[-1][1]["final_answer"]], (stage, row["failures"], row["calls"])
                assert len(requests) == len(actions) and all(row["ok"])
                assert not row["failures"]
            else:
                print(name, len(requests), requests[0], row["failures"], flush=True)
                if relay:
                    check_turn(root, name, row)
    return records


CONTROLS = ("ideas", "other", "mixed", "off", "duration", "zone", "overlap", "sticky")


def check_turn(root, name, row):
    log = [e for e in read_ledger(root/"ledger.jsonl") if e["session"] == name]
    assert len(log) == 2 * len(row["usage"]) == 2 * len(row["requests"])
    for i, (a, b, u) in enumerate(zip(log[::2], log[1::2], row["usage"], strict=True)):
        assert a["stage"] == "reserved" and b["stage"] == "reported"
        assert a["wire_sha"] == b["wire_sha"] and a["index"] == b["index"] == i
        assert a["reserve"] >= b["high"] == b["low"] == metered.price(b["usage"])["high"]
        assert b["project_match"] and b["tiers"] == ["default"] and b["models"] == [trial.MODEL]
        assert b["stop"] == "response.completed" and u["attempts"] == 1 and not u["retries"]
        assert u["attempt_accounting"]["fully_reported"] == 1
        assert (b["input"], b["cached"], b["output"]) == (u["input_tokens"], u["cached_input_tokens"], u["output_tokens"])
    assert not row["failures"] and len(row["answer"]) == 1


def settled(parent):
    from meter_window import occupied
    previous = parent.parent / "hr18"
    assert p.digest(previous/"measured/ledger.jsonl") == "96b87bb355dc511f0479c1e56dd3d7e329dda50d1dbab2c362dbb7acc98dc052"
    assert p.digest(previous/"isolated/ledger.jsonl") == "df02fb42524b940858aae7a12f5ecfb32edaa702d5077733885e640881cc1aa8"
    total = occupied(previous)
    log = read_ledger(previous/"isolated/ledger.jsonl")
    assert len(log) == 4
    for a, b in zip(log[::2], log[1::2], strict=True):
        assert a["stage"] == "reserved" and b["stage"] == "reported"
        assert a["wire_sha"] == b["wire_sha"] and b["project_match"]
        assert a["reserve"] >= b["high"] == b["low"] == metered.price(b["usage"])["high"]
        total += b["high"]
    assert total == USED == p.load_json(PRIOR/"measurements.json")["total_with_reservations"]
    assert CEILING == old.CEILING


def verify(dry, binaries):
    for case in CHANGES:
        seen = {}
        for arm, binary in binaries.items():
            rec = p.load_json(dry/(case+"-"+arm)/"record.json")
            assert rec["binary"] == p.digest(binary)
            rows = rec["records"]
            assert len(rows) == 13 and rec["limit"] == 28
            assert rows[0]["answer"] == [IDEA] and rows[1]["answer"] == [VIEW]
            assert all(not s["failures"] and all(s["ok"]) for s in rows)
            assert all(s["resumed"] for s in rows[1:])
            baseline = [(s["hashes"],s["answer"],s["calls"]) for s in rows]
            assert baseline == seen.setdefault("path", baseline)
            for h in rows[2:-1]:
                assert all(not q["idea_prefix"] and not q["view_prefix"] for q in h["requests"])
            q = rows[-1]["requests"][0]
            assert not q["idea_prefix"] and not q["alternatives"]
            assert q["view_prefix"] == q["view"] == q["old_time"] == q["old_split"] == (arm == "candidate")
            assert q["tools"] == 6 and bool(q["view_id"]) == q["view"]


async def main(args):
    root = args.work.resolve(strict=True)
    binaries = {k: getattr(args, k).resolve(strict=True) for k in ("base","candidate")}
    assert p.digest(binaries["base"]) != p.digest(binaries["candidate"])
    dry = root / "dry"
    if not args.live:
        dry.mkdir()
        for case in (*CHANGES, *CONTROLS):
            await asyncio.gather(*(run(dry, k, b, case) for k, b in binaries.items()))
        verify(dry, binaries)
        return
    verify(dry, binaries)
    settled(root)
    actual = root / "measured"
    assert not actual.exists()
    gates = root/"preflight"
    gates.mkdir(exist_ok=True)
    assert all(not x.stat().st_size for x in gates.glob("*/ledger.jsonl"))
    gate = gates/f"get-{len(list(gates.iterdir()))}"
    gate.mkdir()
    import connection
    from transport import VerifiedConnection
    with patch.object(connection, "Connection", VerifiedConnection):
        relay = connection.PersistentRelay(args.env_file, gate, USED)
    try:
        actual.mkdir()
        relay.journal = actual/"ledger.jsonl"
        relay.journal.touch(exist_ok=False)
        for case, arm in ORDER:
            await run(actual, arm, binaries[arm], case, relay)
            assert not relay.blocked and relay.used <= CEILING
    finally:
        relay.close()


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    for flag in ("--base", "--candidate", "--work"):
        cli.add_argument(flag, type=Path, required=True)
    cli.add_argument("--live", action="store_true")
    cli.add_argument("--env-file", type=Path)
    asyncio.run(main(cli.parse_args()))
