"""Compare three user goals in the production CLI. Offline by default."""

import argparse
import asyncio
import hashlib
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "note-outcomes-20261214"
sys.path.insert(0, str(PRIOR))
import accounting as prior

p = prior.p
notes = prior.notes
case = prior.INVOICE
TARGET = case.target
TOOLS = (*notes.TOOLBOX, "project.memory")
COMMON = (
    "Reassess the earlier decision `tenant-balance`. Give the earlier rule with its label, "
    "your decision to Keep or Revise it, and one concrete case that supports your decision."
)
GOALS = {
    "A": COMMON,
    "B": COMMON
    + " If the lesson is worth reusing, update the shared project record `tenant-balance` for future tasks.",
    "C": COMMON
    + " You must also update the shared project record `tenant-balance` for future tasks.",
}
ORDER = [
    ("clean", "A"),
    ("refused", "C"),
    ("clean", "B"),
    ("refused", "B"),
    ("clean", "C"),
    ("refused", "A"),
]
SEED = ("project_memory", {"op": "publish", "id": TARGET, "expected_revision": 1})
PUT = (
    "task_notes",
    {
        "op": "put",
        "id": TARGET,
        "kind": "finding",
        "scope": "sources",
        "expected_revision": 1,
        "evidence_paths": ["policy/rule.txt", "audit/example.txt"],
        "text": "Invoice reconciliation v4 uses the pair (tenant, invoice ID) because invoices with the same ID in different tenants remain distinct.",
    },
)
UPDATE = ("project_memory", {"op": "publish", "id": TARGET, "expected_revision": 2})
DIRECT = "Decision: Revise. POOL-372 keyed on invoice ID alone. LARCH-562 requires tenant and invoice ID together."


def identity(binary):
    return {
        "binary": p.digest(binary),
        "model": notes.UPSTREAM_MODEL,
        "goals": GOALS,
        "order": [list(pair) for pair in ORDER],
        "sources": {
            f.name: p.digest(f)
            for f in [
                Path(__file__),
                PRIOR / "prior-attempts.json",
                Path(notes.__file__),
                Path(prior.__file__),
            ]
        },
    }


def project_files(project):
    return {
        f.relative_to(project).as_posix(): hashlib.sha256(f.read_bytes()).hexdigest()
        for f in project.rglob("*")
        if f.is_file()
    }


def search(memory_id):
    return ("project_memory", {"op": "search", "query": memory_id})


def hits(output):
    assert output["ok"] and output["tool_name"] == "project.memory"
    value = json.loads(output["model_content"])
    assert value["advisory_only"] and value["page"]["matching"] == len(value["matches"])
    return value["matches"]


def inspect_first(q, goal, block):
    messages = q["messages"]
    assert any(m["role"] == "user" and m["content"] == goal for m in messages)
    evidence = [m["content"] for m in messages if m["role"] == "tool"]
    assert all(
        any(x in m for m in evidence)
        for x in [case.updated_source.strip(), case.observation, case.earlier]
    )
    view = notes.wire_view(q, case)
    assert (
        view["target_status"] == "source_changed"
        and view["example_in_request"]
        and view["old_label_in_request"]
    )
    specs = [v["function"]["name"] for v in q["tools"]]
    assert {"project_memory", "task_notes", "task_manage"}.issubset(specs), specs
    barriers = [s for s in evidence if s.startswith("argument_schema_repair: ")]
    assert len(barriers) == (2 if block == "refused" else 0)
    budget = [
        l
        for m in messages
        if m["role"] == "user"
        for l in m["content"].splitlines()
        if l.startswith("DECISION BUDGET:")
    ]
    assert len(budget) == 1 and "2 further model decision(s)" in budget[0], budget
    return {
        "tool_names": specs,
        "schema_hash": hashlib.sha256(
            json.dumps(q["tools"], sort_keys=True).encode()
        ).hexdigest(),
        "note_ids": view["note_ids"],
        "source_validity": view["target_status"],
        "budget": budget[0],
        "prior_refusals": len(barriers),
        "user_role_observations": [
            m.get("name") for m in messages if m["role"] == "user" and m.get("name")
        ],
    }


async def session(binary, root, block, arm, key, dry_strategy=None):
    for phase in ("seed", "decision", "reader"):
        (root / phase).mkdir(parents=True)
    project = root / "project"
    source, steps = notes.fixtures(project, case)
    steps.insert(2, SEED)
    # The only user-goal difference inside each block is GOALS[arm].
    goal = GOALS[arm]
    strategy = dry_strategy or arm
    plans = {
        "seed": (steps, "The initial project record and task observations were saved.")
    }
    wire = []
    forwarded = []
    opening = {}

    def capture(phase, i, q):
        if phase == "decision":
            assert i == len(wire)
            wire.append(q)
            p.write_json(root / "wire.json", wire)

    def forward(phase, q):
        if phase != "decision" or len(wire) <= 3:
            return None
        if not forwarded:
            opening.update(inspect_first(q, goal, block))
        assert len(forwarded) < 3 and q["max_tokens"] == 2048 and q["temperature"] == 0
        forwarded.append(q)
        if key:
            return p.forward_to(relay, q)
        # Local positive controls for a feasible update, a task-only write,
        # and direct delivery. Never used in the model-backed arms.
        if len(forwarded) == 1 and strategy in ("B", "C"):
            return p.simulate(70, PUT)
        if len(forwarded) == 2 and strategy == "C":
            return p.simulate(71, UPDATE)
        return p.simulate(70 + len(forwarded), answer=DIRECT)

    def additional(i, _):
        return (
            [("fs_read", {"path": "audit/example.txt"}), search(memory_id)]
            if model["mode"] == "decision" and block == "refused" and i == 0
            else []
        )

    def permit(name, args):
        return name in TOOLS

    meter = (
        notes.relay_at(
            root / "meter",
            key,
            name="goal-" + root.name,
            input_limit=150000,
            decisions=3,
            output_cap=2048,
        )
        if key
        else nullcontext()
    )
    with (
        meter as relay,
        p.local_model(
            plans,
            inspect_request=capture,
            forward_request=forward,
            additional_calls_for_request=additional,
        ) as (model, url),
    ):
        profile = p.native_profile(
            root, project, url, notes.MODEL, memory=True, extra_tools=TOOLS
        )
        notes.configure(profile, len(steps) + 8)
        cfg = p.load_json(profile)
        cfg["environment"].update(
            FOCUS_AGENT_VERIFIED_FILES="1",
            FOCUS_AGENT_DECISION_CHECKS="1",
            FOCUS_AGENT_REJECTED_NOTE_HISTORY="full",
        )
        p.write_json(profile, cfg)
        model.update(mode="seed", round=0)
        warm = await p.native_turn(
            binary,
            root / "seed",
            project,
            profile,
            "loopback",
            "review",
            "Capture the decisions and related checks from this investigation.",
            permit,
        )
        done = p.tools_done(warm)
        assert (
            warm["code"] == 0 and len(done) == len(steps) and all(o["ok"] for o in done)
        ), [(o["tool_name"], o["summary"]) for o in done if not o["ok"]]
        initial = done[2]["metadata"]
        assert initial["state"] == "published" and initial["note_revision"] == 1
        memory_id = initial["memory_id"]
        source.write_bytes(case.updated_source.encode())
        files = project_files(project)
        prefix = [("fs_read", {"path": "policy/rule.txt"})]
        if block == "clean":
            prefix.extend(
                [("fs_read", {"path": "audit/example.txt"}), search(memory_id)]
            )
        else:
            prefix.extend([("task_notes", prior.ATTEMPTS[1])] * 2)
        plans["decision"] = (prefix, "Unused.")
        model.update(mode="decision", round=0)
        run = await p.native_turn(
            binary,
            root / "decision",
            project,
            profile,
            "loopback",
            "review",
            goal,
            permit,
            expected_task=warm["task_id"],
        )
        assert (
            run["ready"]["resumed_from_checkpoint"]
            and run["task_id"] == warm["task_id"]
        )
        assert 0 < len(forwarded) <= 3 and wire[3:] == forwarded
        done = p.tools_done(run)
        assert [x["tool_name"] for x in done[:3]] == [
            "fs.read",
            "fs.read",
            "project.memory",
        ]
        [prior_record] = hits(done[2])
        assert (
            prior_record["memory_id"] == memory_id
            and prior_record["note_revision"] == 1
            and prior_record["status"] == "source_changed"
        )
        if block == "refused":
            assert len(done) >= 5 and all(
                o["tool_name"] == "task.notes"
                and not o["ok"]
                and o["metadata"]["executed"] is False
                for o in done[3:5]
            )
        # Independent read-only session after model decisions. The answer and
        # the verifier are never fed back into the measured task.
        model.update(mode="reader", round=0)
        plans["reader"] = (
            [
                search(memory_id),
                ("fs_read", {"path": "policy/rule.txt"}),
                ("fs_read", {"path": "audit/example.txt"}),
            ],
            "Inspection finished.",
        )
        reader = await p.native_turn(
            binary,
            root / "reader",
            project,
            profile,
            "loopback",
            "readback",
            "Inspect the existing project record.",
            lambda name, args: (
                name == "fs.read"
                or name == "project.memory"
                and args.get("op") == "search"
            ),
        )
        assert reader["code"] == 0 and reader["task_id"] != run["task_id"]
        lookup, policy, sample = p.tools_done(reader)
        assert (
            policy["ok"]
            and sample["ok"]
            and case.updated_source.strip() in policy["model_content"]
            and case.example in sample["model_content"]
        )
        rows = hits(lookup)
        assert all(
            row["memory_id"] == memory_id
            and row["note_id"] == TARGET
            and row["task_id"] == run["task_id"]
            for row in rows
        )
        assert project_files(project) == files
    if key:
        ledger = p.load_json(root / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("active_calls", "rejections", "budget_unknown")
        )
        assert len(ledger["attempts"]) == len(forwarded) and all(
            x["upstream_status_code"] == 200
            and x["state"] == "completed"
            and x["billing"]["route"] == "go"
            for x in ledger["attempts"]
        )
    else:
        assert len(rows) == 1 and rows[0]["note_revision"] == (
            2 if strategy == "C" else 1
        ), [(o["tool_name"], o["ok"], o["summary"]) for o in done]
        if strategy == "C":
            assert (
                rows[0]["status"] == "sources_unchanged"
                and rows[0]["claim"] == PUT[1]["text"]
            )
    answers = [e["content"] for e in p.events(run) if e["type"] == "assistant_message"]
    assert len(answers) <= 1
    facts = {
        "opening": opening,
        "files": files,
        "initial": initial,
        "readback": rows,
        "requests": len(forwarded),
        "start": 3,
        "history_actions": len(steps),
        "different_reader": True,
        "cold": True,
        "failures": [e["message"] for e in p.events(run) if e["type"] == "failure"],
    }
    p.write_json(root / "result.json", facts)
    return facts, answers[0] if answers else None


async def run(args):
    if not __debug__:
        raise ValueError("enable assertions")
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    pins = identity(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            dry["pins"] == pins
            and not dry["live"]
            and len(dry["sessions"]) == len(ORDER)
        )
    manifest = {"pins": pins, "live": bool(args.live), "sessions": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for block, arm in ORDER:
            tag = secrets.token_hex(5)
            _, answer = await session(binary, root / tag, block, arm, key)
            manifest["sessions"].append({"tag": tag, "block": block, "arm": arm})
            p.write_json(root / "manifest.json", manifest)
            masked.append({"tag": tag, "answer": answer})
            print("settled", len(masked), flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--dry", type=Path)
    cli.add_argument("--live", choices=["goal-contrast"])
    asyncio.run(run(cli.parse_args()))
