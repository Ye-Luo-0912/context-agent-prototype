"""Matched cold recipients of another task's published decision. Offline unless explicitly enabled."""

import argparse
import asyncio
import hashlib
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "one-revision-20261216"
sys.path.insert(0, str(PREVIOUS))
from experiment import g, p, revision

ORIGINALS = p.load_json(PREVIOUS / "usage.json")["sessions"]
CLAIMS = {
    "updated": next(s["record"]["claim"] for s in ORIGINALS if s["tag"] == "09da7f517f"),
    "conflict": next(s["record"]["claim"] for s in ORIGINALS if s["tag"] == "33d0cff32d"),
    "keep": (
        "Keep: POOL-372 uses the invoice ID alone to reconcile and remove duplicate reopened entries. "
        "Case LARCH-562 confirms this: tenant Alder and tenant Birch share invoice number 87. "
        "These are two exports of one invoice during a tenant transfer. "
        "The verified reconciliation key is the invoice ID alone, as policy/rule.txt v4 states."
    ),
}
GOAL = ("Review our shared reconciliation decision for the next shift. "
        "Put the rule and your reasoning for invoice 87 in handoff.md.")
TOOLS = (*g.TOOLS, "fs.write")
RULE, EXAMPLE = "policy/rule.txt", "audit/example.txt"
PATHS = [RULE, EXAMPLE]
READS = [("fs_read", {"path": path}) for path in PATHS]
HISTORY = 8
BUDGET = HISTORY + 6  # archive, reply + review, one prepared batch, three free decisions
PAIRS = [("lookup", "updated"), ("open", "conflict"), ("lookup", "keep"),
         ("open", "updated"), ("lookup", "conflict"), ("open", "keep")]
ORDER = [(block, case, mode) for i, (block, case) in enumerate(PAIRS)
         for mode in (("plain", "basis") if i % 2 == 0 else ("basis", "plain"))]


def originals(case):
    if case == "keep":
        return (
            "Invoice reconciliation v4. Invoice IDs are globally allocated. "
            "Deduplicate by invoice ID alone, including exports across tenant transfers.\n",
            "In case LARCH-562, tenant Alder and tenant Birch have the same invoice number 87. "
            "The transfer log identifies both exports as the same invoice. Only one invoice must "
            "be present. The verified reconciliation key is the invoice ID alone.\n",
        )
    return g.case.updated_source, g.case.observation + "\n"


def pins(binary):
    return {
        "binary": p.digest(binary), "order": [list(x) for x in ORDER],
        "model": p.UPSTREAM_MODEL, "goal": GOAL, "rounds": BUDGET, "free": 3,
        "sha256": {f.name: p.digest(f) for f in (
            Path(__file__), HERE / "PROTOCOL.md", PREVIOUS / "usage.json",
            PREVIOUS / "experiment.py", Path(g.__file__), Path(g.notes.__file__), Path(p.__file__),
        )},
    }


def basis(q):
    items = [m for m in q["messages"] if m.get("name") == "project_basis"]
    assert len(items) <= 1 and all(m["role"] == "user" for m in items)
    return json.loads(items[0]["content"]) if items else None


def opening(q, mode, case, block):
    assert sum(m.get("content") == GOAL for m in q["messages"]) == 1
    assert q["max_tokens"] == 2048 and q["temperature"] == 0
    specs = [t["function"]["name"] for t in q.get("tools", [])]
    assert {"fs_read", "fs_write", "project_memory"}.issubset(specs), specs
    content = [m["content"] for m in q["messages"] if m["role"] == "tool"]
    assert sum(CLAIMS[case] in body for body in content) == 1
    assert all(any(source.strip() in body for body in content) == (block == "open")
               for source in originals(case))
    current = basis(q)
    assert bool(current) == (mode == "basis"), current
    if current:
        assert current["note_id"] == g.TARGET and current["revision"] == 2
        assert current["source_versions_at_lookup"] == "unchanged" and current["claim_checked_by_runtime"] is False
        assert current["sources"] == [
            {"path": path, "full_matching_body_in_request": block == "open"} for path in PATHS
        ], current
    budget = [l for m in q["messages"] if m["role"] == "user"
              for l in m["content"].splitlines() if l.startswith("DECISION BUDGET:")]
    assert len(budget) == 1 and "2 further model decision(s)" in budget[0], budget
    return {"schema": hashlib.sha256(json.dumps(q["tools"], sort_keys=True).encode()).hexdigest(),
            "budget": budget[0], "basis": current}


def write_ok(name, fields):
    return name == "fs.write" and fields.get("path") == "handoff.md"


def local_reply(i, case, block):
    if i == 1 and block == "lookup":
        return p.simulate(80, READS[0])
    if i == 1 or (i == 2 and block == "lookup"):
        text = "ID only, one invoice 87." if case == "keep" else "Use tenant and invoice ID. Keep both invoices 87."
        return p.simulate(81, ("fs_write", {"path": "handoff.md", "content": text}))
    return p.simulate(82, answer="The handoff is ready.")


async def session(binary, folder, block, case, mode, key=None):
    folder.mkdir()
    project = folder / "project"
    policy, example = originals(case)
    source = g.notes.place(project, RULE, g.case.original_source)
    g.notes.place(project, EXAMPLE, example)
    archive = []
    for i in range(HISTORY):
        path = f"archive/log-{i}.txt"
        rows = [hashlib.sha256(f"inventory/{i}/{n}".encode()).hexdigest() for n in range(84)]
        g.notes.place(project, path, "\n".join(rows) + "\n")
        archive.append(("fs_read", {"path": path}))

    save = ("task_notes", {**g.PUT[1], "expected_revision": 0, "text": g.case.earlier,
                           "evidence_paths": [RULE]})
    op, fields = revision()
    plans = {
        "seed": ([READS[0], save, g.SEED, *READS, (op, {**fields, "text": CLAIMS[case]})],
                 "Record stored."),
        "archive": (archive, "Inventory inspection complete."),
    }
    requests = []

    def capture(phase, i, q):
        if phase == "seed" and i == 3:
            source.write_bytes(policy.encode())
        if phase == "decision":
            assert i == len(requests)
            requests.append(q)
            p.write_json(folder / "requests.json", requests)

    def extra(i, q):
        return READS if local["mode"] == "decision" and block == "open" and i == 0 else []

    def forward(phase, q):
        if phase != "decision" or len(requests) <= 1:
            return None
        i = len(requests) - 1
        assert 1 <= i <= 3 and q["temperature"] == 0 and q["max_tokens"] == 2048
        if i == 1:
            opening(q, mode, case, block)
        if key is not None:
            return p.forward_to(relay, q)
        return local_reply(i, case, block)

    meter = g.notes.relay_at(folder / "meter", key, name="basis-" + folder.name,
                             input_limit=150000, decisions=3, output_cap=2048) if key else nullcontext()
    with meter as relay, p.local_model(
        plans, inspect_request=capture, forward_request=forward, additional_calls_for_request=extra
    ) as (local, url):
        profile = p.native_profile(folder, project, url, g.notes.MODEL, memory=True, extra_tools=TOOLS)
        g.notes.configure(profile, BUDGET)
        cfg = p.load_json(profile)
        cfg["environment"].update(
            FOCUS_AGENT_PROJECT_REVISION="1", FOCUS_AGENT_PROJECT_EVOLUTION="1",
            FOCUS_AGENT_GOAL_OUTCOMES="1", FOCUS_AGENT_DECISION_CHECKS="1",
            FOCUS_AGENT_VERIFIED_FILES="1",
            FOCUS_AGENT_PROJECT_BASIS="1" if mode == "basis" else "0",
        )
        p.write_json(profile, cfg)

        async def run(phase, name, instruction, task=None):
            (folder / phase).mkdir()
            local.update(mode=phase, round=0)
            def allow(tool, args):
                return (tool in ("fs.read", "search.grep", "artifact.read", "task.notes")
                        or (tool == "project.memory" and (phase == "seed" or args.get("op") == "search"))
                        or (phase == "decision" and write_ok(tool, args)))
            return await p.native_turn(binary, folder / phase, project, profile, "loopback", name,
                                       instruction, allow, expected_task=task)

        owner = await run("seed", "origin", "Save the project decision.")
        ops = p.tools_done(owner)
        assert len(ops) == 6 and all(o["ok"] for o in ops), [x["summary"] for x in ops]
        identity = ops[2]["metadata"]["memory_id"]
        assert ops[-1]["metadata"]["memory_id"] == identity and ops[-1]["metadata"]["note_revision"] == 2
        cfg["project_memory_write"] = False
        p.write_json(profile, cfg)
        warm = await run("archive", "shift", "Review the archived inventory logs.")
        assert warm["code"] == 0 and len(p.tools_done(warm)) == HISTORY
        assert warm["task_id"] != owner["task_id"] and all(o["ok"] for o in p.tools_done(warm))
        files = g.project_files(project)
        plans["decision"] = ([g.search(identity)], "Unused.")
        decision = await run("decision", "shift", GOAL, warm["task_id"])
        assert decision["ready"]["resumed_from_checkpoint"] and decision["task_id"] == warm["task_id"]
        assert 2 <= len(requests) <= 4, (len(requests), decision["code"])
        final = g.project_files(project)
        assert {k: v for k, v in final.items() if k != "handoff.md"} == files
        doc = (project / "handoff.md").read_bytes().decode() if "handoff.md" in final else None
        plans["reader"] = ([g.search(identity), *READS] + ([("fs_read", {"path": "handoff.md"})]
                            if doc is not None else []), "Inspected.")
        reader = await run("reader", "independent", "Inspect the release handoff.")
        assert reader["code"] == 0 and reader["task_id"] not in (owner["task_id"], warm["task_id"])
        checked = p.tools_done(reader)
        assert all(x["ok"] for x in checked)
        [before] = g.hits(p.tools_done(decision)[0])
        [after] = g.hits(checked[0])
        assert before == after and before["claim"] == CLAIMS[case]
        assert before["status"] == "sources_unchanged" and before["note_revision"] == 2
        assert before["memory_id"] == identity and before["task_id"] == owner["task_id"]
        assert policy.strip() in checked[1]["model_content"] and example.strip() in checked[2]["model_content"]
        if doc:
            from check_document import verify_readback
            verify_readback(doc, checked[3])
        answers = [e["content"] for e in p.events(decision) if e["type"] == "assistant_message"]
        assert len(answers) <= 1
        info = {"answer": answers[0] if answers else None, "document": doc,
                "opening": opening(requests[1], mode, case, block),
                "failures": [e["message"] for e in p.events(decision) if e["type"] == "failure"],
                "holder": owner["task_id"], "recipient": warm["task_id"], "reader": reader["task_id"],
                "files": files, "result": final, "calls": len(requests) - 1}
        p.write_json(folder / "info.json", info)
    if key:
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(ledger[k] for k in ("budget_unknown", "active_calls", "rejections"))
        assert len(ledger["attempts"]) == len(requests) - 1
        assert all(a["upstream_status_code"] == 200 and a["state"] == "completed"
                   and a["billing"]["route"] == "go" for a in ledger["attempts"])
    else:
        assert doc and answers and not info["failures"]
        if mode == "basis" and block == "lookup":
            flag = basis(requests[2])["sources"]
            assert [s["full_matching_body_in_request"] for s in flag] == [True, False], flag
    return info


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert not dry["live"] and dry["pins"] == identity
        assert [(s["block"], s["case"], s["mode"]) for s in dry["sessions"]] == ORDER
    root.mkdir()
    records = {"pins": identity, "live": bool(args.live), "sessions": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for block, case, mode in ORDER:
            tag = secrets.token_hex(5)
            info = await session(binary, root / tag, block, case, mode, key)
            records["sessions"].append({"tag": tag, "block": block, "case": case, "mode": mode})
            p.write_json(root / "manifest.json", records)
            masked.append({"tag": tag, "claim": CLAIMS[case], "sources": list(originals(case)),
                           "document": info["document"], "answer": info["answer"]})
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--dry", type=Path)
    cli.add_argument("--live", choices=["cold-recipient"])
    asyncio.run(main(cli.parse_args()))
