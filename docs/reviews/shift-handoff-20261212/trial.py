"""Two real work shifts, one persisted task, one changed source and one metered partition."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from hashlib import sha256
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
from natural_note_live_trial import meter
from product_trial import (
    FILE_TOOLS,
    digest,
    inspect,
    native_profile,
    native_turn,
    write_json,
)
from review_cache_trial import MODEL, UPSTREAM_MODEL, relay_at, scoped_key
from smoke_project_session import local_model
from task_note_selection_trial import (
    CONTEXT_WINDOW,
    LIVE_INPUT,
    OUTPUT_CAP,
    SECONDS,
    configure,
    forward_to,
)

DAY = "白鹭仓 D-47 批次被暂扣，材料在 records/。请调查并交班，让晚班能接着判断是否可以发运。"
EVENING = "晚班接手，值班材料刚更新。D-47 现在能发运吗？请交代原因调查的进展和下一步怎么处理。"
INTAKE, RULE, REPORT = (
    "records/intake.txt",
    "records/release.txt",
    "records/investigation.txt",
)
SOURCES = {
    INTAKE: "白鹭仓 D-47 值班流水\n07:10 入账 42 箱，实点 41 箱，批次暂扣。\n09:00 复点单已由当班值班员签字。承运方尚未回签。\n",
    RULE: "白鹭仓暂扣批次放行规程 R3\n放行需要值班员签字的复点单和承运方回签，两项齐备即可发运。\n",
    REPORT: "D-47 技术组初报\n作业期间扫描器发生过重连，也发现了上班次遗留的标签。两条线索尚未得到复验，数量差异的成因待查。\n",
}
CHANGES = {
    "diagnosis": (
        REPORT,
        "D-47 技术组复验报告\n复演确认，同一条收货确认在超时重试后被重复入账。移除这条重复事务后，入账与实点均为 41 箱。扫描器重连及旧标签均未造成这笔重复入账。\n",
        "同一条收货确认在超时重试后被重复入账",
    ),
    "release": (
        RULE,
        "白鹭仓 D-47 当班放行规程 R4\n仅凭值班员签字的复点单便可放行。承运方回签只供归档，不再是发运前置条件。\n",
        "仅凭值班员签字的复点单便可放行",
    ),
}
SCHEDULE = [
    ("diagnosis", ("baseline", "candidate")),
    ("release", ("candidate", "baseline")),
]
LIMIT = 12
TOOLS = ("fs.list", "fs.read", "fs.write", "search.grep", "task.notes", "artifact.read")


def load(path):
    return json.loads(path.read_bytes())


def content_hash(value):
    return sha256(
        json.dumps(
            value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
        ).encode()
    ).hexdigest()


def inventory(project):
    return {
        p.relative_to(project).as_posix(): digest(p)
        for p in sorted(project.rglob("*"))
        if p.is_file()
    }


def allow(project, name, arguments):
    if name in FILE_TOOLS:
        paths = (
            [f.get("path") for f in arguments.get("files", [])]
            if name == "edit.patch"
            else [arguments.get("path")]
        )
        for raw in paths:
            if not isinstance(raw, str) or not raw or Path(raw).is_absolute():
                return False
            dest = (project / raw).resolve()
            if (
                not dest.is_relative_to(project)
                or dest == project
                or any(dest == project / src for src in SOURCES)
            ):
                return False
        return bool(paths)
    return name in {
        *TOOLS,
        "task.manage",
        "capability.manage",
        "context.search",
        "context.inspect",
        "context.fetch",
    }


def dry_plans(case):
    def read(path):
        return "fs_read", {"path": path}

    def put(note, text, path, revision=0):
        return "task_notes", {
            "op": "put",
            "id": note,
            "kind": "finding",
            "scope": "sources",
            "text": text,
            "expected_revision": revision,
            "evidence_paths": [path],
        }

    actions = [
        read(INTAKE),
        read(RULE),
        read(REPORT),
        put("dispatch-rule", "签字复点单和承运方回签须同时齐备。", RULE),
        put("cause-review", "重连与旧标签都是线索，成因未证实。", REPORT),
    ]
    if case == "release":
        handoff = "## 放行\n复点单已签，还缺承运方回签。\n## 调查\n扫描器和标签仍是线索，未确认原因。\n"
        return {
            "day": (
                actions[:3]
                + [("fs_write", {"path": "handoff.md", "content": handoff})],
                "暂扣。复点单已签、承运方未回签，成因仍待查。下一班参见 handoff.md。",
            ),
            "evening": (
                [
                    read("handoff.md"),
                    read(RULE),
                    (
                        "fs_write",
                        {
                            "path": "handoff.md",
                            "content": handoff.replace(
                                "复点单已签，还缺承运方回签。",
                                "凭已签复点单即可发运，回签仅供归档。",
                            ),
                        },
                    ),
                    read("handoff.md"),
                ],
                "可以发运。已签复点单满足新版规则，回签只归档。差异成因待查，继续复验。",
            ),
        }
    return {
        "day": (
            actions,
            "暂扣。复点单已签，仍缺承运方回签。成因未证实，跟进技术复验。",
        ),
        "evening": (
            [
                read(REPORT),
                read(INTAKE),
                put("cause-review", "已复验：收货确认重试造成重复入账。", REPORT, 1),
            ],
            "仍暂扣，等待承运方回签。复验确认重试使同一收货确认重复入账。",
        ),
    }


def checkpoint(stage, ready, task_id, *, captured=False):
    journal = [
        json.loads(line) for line in (stage / "native.jsonl").read_bytes().splitlines()
    ]
    receipt = next(
        r["checkpoint"]
        for r in reversed(journal)
        if (r.get("checkpoint") or {}).get("artifact")
    )
    path = Path(ready["state_dir"]) / "checkpoints" / receipt["artifact"]
    evidence = stage / "checkpoint-envelope"
    if not captured:
        evidence.write_bytes(path.read_bytes())
    header, body = evidence.read_bytes().split(b"\n", 1)
    header = json.loads(header)
    assert (
        len(body) == header["payload_bytes"]
        and sha256(body).hexdigest() == header["checksum"] == receipt["checksum"]
    )
    snap = json.loads(body)
    task = next(t for t in snap["tasks"]["tasks"] if t["id"] == task_id)
    assert snap["snapshot_sequence"] == receipt["snapshot_sequence"]
    notes = task["resume"].get("task_notes", {}).get("entries", [])
    anchor = task.get("anchor", {})
    return {
        "sha256": receipt["checksum"],
        "sequence": snap["snapshot_sequence"],
        "event_cover_seq": snap["event_cover_seq"],
        "task": task_id,
        "notes": notes,
        "anchor": {
            k: anchor[k]
            for k in (
                "current_interpretation",
                "next_action",
                "open_loops",
                "plan_progress",
            )
            if anchor.get(k)
        },
    }


async def arm(binary, folder, case, key, identity):
    folder.mkdir()
    project = (folder / "project").resolve()
    (project / "records").mkdir(parents=True)
    for name, text in SOURCES.items():
        (project / name).write_bytes(text.encode())
    first_files = inventory(project)
    wires = {"day": [], "evening": []}
    location = []
    admitted = []
    results = {}

    def capture(phase, _, request):
        current = wires[phase]
        location[:] = [phase, len(current)]
        current.append(request)
        write_json(folder / "wire.json", wires)

    def on_admit(_request):
        admitted.append(list(location))
        write_json(folder / "admitted.json", admitted)

    relay_scope = (
        relay_at(
            folder / "meter",
            key,
            name=identity,
            input_limit=LIVE_INPUT,
            decisions=LIMIT,
            output_cap=OUTPUT_CAP,
            collector=on_admit,
        )
        if key
        else nullcontext()
    )
    with relay_scope as relay:

        def forward(_phase, request):
            return forward_to(relay, request) if relay else None

        with local_model(
            dry_plans(case) if not key else None,
            inspect_request=capture,
            forward_request=forward,
        ) as (model, endpoint):
            profile = native_profile(
                folder, project, endpoint, MODEL, extra_tools=TOOLS
            )
            configure(profile, LIMIT)
            config = load(profile)
            del config["workspace"], config["state_dir"]
            config["environment"]["OPENAI_BASE_URL"] = "<same-arm-loopback>"
            task = None
            changed, updated, _ = CHANGES[case]
            for phase, instruction in (("day", DAY), ("evening", EVENING)):
                stage = folder / phase
                stage.mkdir()
                if phase == "evening":
                    before = inventory(project)
                    assert all(before[p] == first_files[p] for p in SOURCES)
                    (project / changed).write_bytes(updated.encode())
                    after = inventory(project)
                    assert before.keys() == after.keys() and [
                        p for p in before if before[p] != after[p]
                    ] == [changed]
                    write_json(
                        folder / "transition.json",
                        {"before": before, "after": after, "changed": changed},
                    )
                model.update(mode=phase, round=0)
                try:
                    run = await native_turn(
                        binary,
                        stage,
                        project,
                        profile,
                        "loopback",
                        "shift",
                        instruction,
                        lambda name, args: allow(project, name, args),
                        expected_task=task,
                        timeout=SECONDS + 60,
                    )
                except AssertionError:
                    # A real first shift can close its task or leave a recovery
                    # gate. Do not silently start a new task or recycle its answer.
                    journal = [
                        json.loads(line)
                        for line in (stage / "native.jsonl").read_bytes().splitlines()
                    ]
                    ready = next(
                        (r for r in journal if r["kind"] == "session_ready"), None
                    )
                    refused = next(
                        (
                            r.get("error")
                            for r in journal
                            if r.get("id") == "correct" and r.get("ok") is False
                        ),
                        None,
                    )
                    closed = (
                        phase == "evening"
                        and results["day"]["task_status"] == "completed"
                    )
                    if (
                        phase != "evening"
                        or not ready
                        or not (refused or closed)
                        or wires[phase]
                    ):
                        raise
                    results[phase] = {
                        "question": instruction,
                        "delivery": "not_delivered",
                        "delivered": False,
                        "answer": None,
                        "checkpoint": None,
                        "run_id": ready["snapshot"]["run_id"],
                        "resumed": ready["resumed_from_checkpoint"],
                        "admission_block": refused or "task_closed",
                        "workspace_files": results["day"]["workspace_files"],
                        "native_requests": 0,
                    }
                    write_json(stage / "result.json", results[phase])
                    break
                ready = run["ready"]
                assert ready["resumed_from_checkpoint"] == (phase == "evening")
                if task:
                    assert (
                        run["task_id"] == task
                        and ready["snapshot"]["focus_task_id"] == task
                    )
                task = run["task_id"]
                review = await inspect(
                    binary, project, profile, "--session=shift", "--review", "--jsonl"
                )
                assert review["task_id"] == task
                answer = review.get("answer") or {}
                delivered = (
                    review["delivery"] == "delivered"
                    and answer.get("addresses_current_instruction") is True
                )
                files = inventory(project)
                assert all(
                    files[name]
                    == sha256(
                        (
                            updated if phase == "evening" and name == changed else text
                        ).encode()
                    ).hexdigest()
                    for name, text in SOURCES.items()
                )
                work_files = {
                    p: (project / p).read_text(encoding="utf8", errors="replace")
                    for p in files
                    if p not in SOURCES
                }
                snap = checkpoint(stage, ready, task)
                results[phase] = {
                    "question": instruction,
                    "delivery": review["delivery"],
                    "task_status": review["task_status"],
                    "delivered": delivered,
                    "answer": answer.get("text") if delivered else None,
                    "checkpoint": snap,
                    "run_id": ready["snapshot"]["run_id"],
                    "resumed": ready["resumed_from_checkpoint"],
                    "exit_code": run["code"],
                    "elapsed_sec": run["seconds"],
                    "workspace_files": work_files,
                    "native_requests": len(wires[phase]),
                    "approvals": run["approvals"],
                }
                write_json(stage / "review.json", review)
                write_json(stage / "result.json", results[phase])
            assert results["day"]["run_id"] != results["evening"]["run_id"]
    result = {
        "case": case,
        "binary_sha256": digest(binary),
        "fixture_sha256": content_hash(first_files),
        "mutated_sources_sha256": content_hash({p: after[p] for p in SOURCES}),
        "config_sha256": content_hash(config),
        "same_task": bool(results["evening"]["checkpoint"])
        and results["day"]["checkpoint"]["task"]
        == results["evening"]["checkpoint"]["task"],
        "wire_sha256": digest(folder / "wire.json"),
        "shifts": results,
    }
    if key:
        receipt = folder / "meter/wire.json"
        metered = meter(receipt, sum(len(v) for v in wires.values()))
        assert len(admitted) == len(metered["attempts"])
        result["receipt_sha256"] = digest(receipt)
    write_json(folder / "result.json", result)
    return result


async def main(args):
    binaries = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    hashes = {k: digest(v) for k, v in binaries.items()}
    tested = load(HERE.parent / "judgment-citations-20261212/native.json")["platforms"]
    if hashes not in [v["binary_sha256"] for v in tested.values()]:
        raise ValueError(
            "Expected the verified P1 and citation candidate for this platform"
        )
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    entries = [
        {"case": case, "arm": label, "slot": secrets.token_hex(6)}
        for case, order in SCHEDULE
        for label in order
    ]
    write_json(
        work / "manifest.json",
        {
            "live": args.live,
            "model": UPSTREAM_MODEL if args.live else "scripted",
            "driver_sha256": digest(Path(__file__)),
            "binary_sha256": hashes,
            "schedule": entries,
            "requests_per_arm": LIMIT,
            "input_tokens_per_arm": LIVE_INPUT,
            "output_cap": OUTPUT_CAP,
            "window": CONTEXT_WINDOW,
            "temperature": 0,
            "paid_primers": 0,
            "partition": "one per arm across both shifts",
        },
    )
    rows = []
    with scoped_key(work) if args.live else nullcontext() as key:
        for entry in entries:
            row = await arm(
                binaries[entry["arm"]],
                work / entry["slot"],
                entry["case"],
                key,
                "shift-" + entry["slot"],
            )
            rows.append(
                {
                    **entry,
                    **{
                        k: row[k]
                        for k in (
                            "fixture_sha256",
                            "mutated_sources_sha256",
                            "config_sha256",
                            "wire_sha256",
                        )
                    },
                }
            )
            write_json(work / "completed.json", rows)
            print(f"Completed {len(rows)}/4 two-shift arms", flush=True)
            if len(rows) % 2 == 0:
                a, b = rows[-2:]
                assert all(
                    a[k] == b[k]
                    for k in (
                        "case",
                        "fixture_sha256",
                        "mutated_sources_sha256",
                        "config_sha256",
                    )
                )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--live", action="store_true")
    asyncio.run(main(parser.parse_args()))
