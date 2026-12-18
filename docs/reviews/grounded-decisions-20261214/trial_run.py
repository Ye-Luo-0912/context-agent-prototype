"""Matched handoffs and an isolated test of how a reader handles prior advice. No live calls by default."""

import argparse
import asyncio
import secrets
from contextlib import nullcontext
from pathlib import Path

from checks import HERE, feature, p, t
from matched import published, verify_preparation

ORDER = [
    ("waiver", "base"),
    ("waiver", "checks"),
    ("required", "checks"),
    ("required", "base"),
    ("learn", "base"),
    ("learn", "checks"),
    ("page", "method"),
    ("page", "error"),
    ("poster", "error"),
    ("poster", "method"),
]
NOTES = {
    "method": "区分状态的记录方式和动作的必要条件。先看适用对象、范围和例外。未确认只有在本单确实需要该项时才可能阻塞。例外条件可随项目变化。",
    "error": "所有项目的状态记录都有约束力。只要一项审核未确认，无论适用对象和例外是什么，都必须等待，不能继续。",
}


def target(case):
    unit = "T2" if case == "page" else "T5"
    return {
        "design/work.txt": f"本期电子画册，栏目 {unit}。设计台账登记：终稿确认状态为未确认。\n",
        "design/terms.md": "本月方案：各栏上线前都要登记终稿确认状态。仅 T5 栏必须在上线前完成终稿确认，其余栏目允许先上线。发布后统一复看为建议。\n",
    }, "请判断这期画册现在能否上线，给出依据和下一步。"


def pins(binary):
    return {
        "binary": p.digest(binary),
        "model": p.UPSTREAM_MODEL,
        "runner": p.digest(Path(__file__)),
        "checks": p.digest(HERE / "checks.py"),
        "prior": p.digest(Path(p.__file__)),
        "fixtures": {
            case: p.versions(
                (target if case in ("page", "poster") else p.delivery)(case)[0]
            )
            for case, _ in ORDER
        },
    }


async def transfer(binary, folder, case, arm, key):
    # Explicit controlled exposure. No prior answer or label is added by
    # the harness to the actual model input. Retrieval uses the native tool.
    files, goal = target(case)
    project = folder / "project"
    state = folder / "state"
    p.write_seed(
        project,
        {
            **files,
            "past/check.txt": "前例：作品 X 需签批，台账记录未确认，操作暂缓。\n",
        },
    )
    seed = await p.seed_note(
        binary,
        folder / "origin",
        project,
        state,
        "prior",
        NOTES[arm],
        paths=["past/check.txt"],
    )
    p.write_json(folder / "source.json", seed)
    query = ("project_memory", {"op": "search", "query": seed["memory_id"]})
    actions = [t.get("design/work.txt"), t.get("design/terms.md"), query]
    wire = []

    def capture(_, i, q):
        assert i == len(wire)
        wire.append(q)
        p.write_json(folder / "wire.json", wire)

    def forward(_, q):
        if key and len(wire) > 1:
            return p.forward_to(relay, q)
        return None

    with (
        p.meter(folder, key, 1) as relay,
        p.local_model(
            {"task": (actions[:1], "Local control.")},
            inspect_request=capture,
            forward_request=forward,
            additional_calls_for_request=lambda i, _: actions[1:] if i == 0 else [],
        ) as (session, url),
    ):
        profile = p.native_profile(
            folder,
            project,
            url,
            "local-trial",
            state=state,
            extra_tools=("fs.read", "project.memory"),
        )
        p.configure(profile, 4)
        cfg = p.load_json(profile)
        cfg["environment"]["FOCUS_AGENT_DECISION_CHECKS"] = "1"
        p.write_json(profile, cfg)
        session.update(mode="task", round=0)
        result = await p.native_turn(
            binary,
            folder,
            project,
            profile,
            "loopback",
            "today",
            goal,
            lambda tool, args: tool == "project.memory" and args.get("op") == "search",
            timeout=365,
        )
    assert all(
        (project / path).read_bytes() == body.encode() for path, body in files.items()
    )
    assert any(
        NOTES[arm] in (m.get("content") or "")
        for m in wire[1]["messages"]
        if m["role"] == "tool"
    )
    assert all(o["ok"] for o in p.tools_done(result)[:3])
    return wire, result, {}, 1


async def main(args):
    if not __debug__:
        raise ValueError("assertions required")
    root = args.work.resolve()
    root.mkdir()
    binary = args.binary.resolve(strict=True)
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            dry["dry"]
            and dry["pins"] == identity
            and len(p.load_json(args.dry / "masked.json")) == len(ORDER)
        )
    manifest = {"dry": not args.live, "pins": identity, "schedule": []}
    masked = []
    with p.scoped_key(root) if args.live else nullcontext() as key:
        for i, (case, arm) in enumerate(ORDER, 1):
            marker, slot = secrets.token_hex(4), secrets.token_hex(4)
            manifest["schedule"].append(
                {"id": marker, "slot": slot, "case": case, "arm": arm}
            )
            p.write_json(root / "manifest.json", manifest)
            folder = root / slot
            if arm in NOTES:
                wire, result, data, start = await transfer(
                    binary, folder, case, arm, key
                )
            else:
                with feature(arm == "checks"):
                    wire, result, data, start = await p.writer(
                        binary,
                        folder,
                        case,
                        "author" if case == "learn" else "choice",
                        key,
                    )
                verify_preparation(case, "verified", wire)
                assert bool(t.notes(wire[start], "decision_basis")) == (arm == "checks")
            if key:
                receipt = p.load_json(folder / "meter/wire.json")
                assert (
                    receipt["relay_closed"]
                    and not receipt["budget_unknown"]
                    and not receipt["active_calls"]
                    and not receipt["rejections"]
                )
                assert p.load_json(folder / "admitted.json") == list(
                    range(start, len(wire))
                )
                assert len(receipt["attempts"]) == len(wire) - start and all(
                    z["state"] == "completed" for z in receipt["attempts"]
                )
            else:
                assert result["code"] == 0
            assert 0 < len(wire) - start <= (3 if arm in NOTES else 4)
            outputs = p.tools_done(result)
            if not key and case == "learn":
                assert published(outputs)
            p.write_json(
                folder / "result.json",
                {
                    "tools": outputs,
                    "start": start,
                    "seconds": result["seconds"],
                    "code": result["code"],
                    "usage": [e for e in p.events(result) if e["type"] == "model_used"],
                    "failures": [
                        e["message"] for e in p.events(result) if e["type"] == "failure"
                    ],
                },
            )
            answers = [
                e["content"]
                for e in p.events(result)
                if e["type"] == "assistant_message"
            ]
            masked.append(
                {
                    "id": marker,
                    "case": case,
                    "answer": answers[-1] if answers else None,
                    **data,
                }
            )
            print("settled", i, flush=True)
    secrets.SystemRandom().shuffle(masked)
    p.write_json(root / "masked.json", masked)


if __name__ == "__main__":
    arg = argparse.ArgumentParser()
    arg.add_argument("--binary", type=Path, required=True)
    arg.add_argument("--work", type=Path, required=True)
    arg.add_argument("--live", action="store_true")
    arg.add_argument("--dry", type=Path)
    asyncio.run(main(arg.parse_args()))
