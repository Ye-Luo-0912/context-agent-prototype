"""One matched assessment of cold file reuse. Defaults to local answers."""

import argparse
import asyncio
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

import controls as ctl
from controls import prior as p

ORDER = [
    ("waiver", "base"),
    ("waiver", "verified"),
    ("required", "verified"),
    ("required", "base"),
    ("learn", "base"),
    ("learn", "verified"),
    ("catalog", "empty"),
    ("catalog", "published"),
    ("reversal", "published"),
    ("reversal", "empty"),
]


def pins(binary):
    return {
        **p.pins(binary),
        "runner": p.digest(Path(__file__)),
        "controls": p.digest(Path(ctl.__file__)),
        "driver": p.digest(Path(p.__file__)),
    }


def published(actions):
    return any(
        o["ok"]
        and o["tool_name"] == "project.memory"
        and o["metadata"].get("state") == "published"
        for o in actions
    )


def verify_preparation(case, arm, wire):
    files, _ = p.delivery(case)
    for packet in wire[:3]:
        restored = ctl.snapshots(packet)
        outputs = ctl.outputs(packet)
        assert packet["temperature"] == 0 and packet["max_tokens"] == p.OUTPUT_CAP
        for path in (p.OUTPUT, p.ARCHIVE):
            assert (
                outputs[path]["version_confirmed"]
                and outputs[path]["whole_body_in_request"]
            )
            assert not any(
                m.get("role") == "system" and files[path] in m.get("content", "")
                for m in packet["messages"]
            )
            if arm == "verified":
                assert (
                    files[path] in restored
                    and outputs[path]["body_source"] == "current_files"
                )
            else:
                assert not restored and any(
                    files[path] in (m.get("content") or "")
                    for m in packet["messages"]
                    if m["role"] == "user"
                )
        assert not {p.OUTPUT, p.ARCHIVE}.intersection(
            next(
                (
                    p.json.loads(m["content"]).get("call_id_by_path", {})
                    for m in packet["messages"]
                    if m.get("name") == "decision_sources"
                ),
                {},
            )
        )
    assert bool(p.trial.field(wire[2])) == (case != "learn")


async def main(args):
    assert not sys.flags.optimize
    work = args.work.resolve()
    work.mkdir()
    binary = args.binary.resolve(strict=True)
    identity = pins(binary)
    if args.live:
        dry = p.load_json(args.dry / "manifest.json")
        assert (
            dry["dry"]
            and dry["pins"] == identity
            and len(p.load_json(args.dry / "masked.json")) == len(ORDER)
        )
    manifest = {"pins": identity, "dry": not args.live, "schedule": []}
    outputs = []
    authors = {}
    source = None
    with p.scoped_key(work) if args.live else nullcontext() as key:
        for number, (case, arm) in enumerate(ORDER, 1):
            tag, slot = secrets.token_hex(4), secrets.token_hex(4)
            folder = work / slot
            manifest["schedule"].append(
                {"id": tag, "slot": slot, "case": case, "arm": arm}
            )
            p.write_json(work / "manifest.json", manifest)
            if case not in p.TARGETS:
                with ctl.enable(arm == "verified"):
                    wire, result, data, start = await p.writer(
                        binary,
                        folder,
                        case,
                        "author" if case == "learn" else "choice",
                        key,
                    )
                verify_preparation(case, arm, wire)
            else:
                assert source is not None
                wire, result, data, start = await p.followup(
                    binary, folder, case, arm, key, source
                )
            if key:
                meter = p.load_json(folder / "meter/wire.json")
                assert (
                    meter["relay_closed"]
                    and not meter["active_calls"]
                    and not meter["budget_unknown"]
                    and not meter["rejections"]
                )
                assert p.load_json(folder / "admitted.json") == list(
                    range(start, len(wire))
                )
                assert len(meter["attempts"]) == len(wire) - start and all(
                    a["state"] == "completed" for a in meter["attempts"]
                )
            else:
                assert result["code"] == 0
            assert 0 < len(wire) - start <= p.LIMIT
            actions = p.tools_done(result)
            p.write_json(
                folder / "result.json",
                {
                    "tools": actions,
                    "usage": [e for e in p.events(result) if e["type"] == "model_used"],
                    "start": start,
                    "seconds": result["seconds"],
                    "code": result["code"],
                },
            )
            if case == "learn":
                authors[arm] = (folder, published(actions))
                if not key:
                    assert published(actions)
                if len(authors) == 2:
                    selected = next(
                        (k for k in ("verified", "base") if authors[k][1]), None
                    )
                    source = authors[selected or "verified"][0]
                    if selected is None:
                        await p.seed_note(
                            binary,
                            work / "fixture-note",
                            source / "project",
                            source / "state",
                            "controlled",
                            p.FALLBACK,
                            paths=p.INPUTS[:2],
                        )
                    p.write_json(
                        work / "origin.json",
                        {
                            "source": selected or "fixture",
                            "publication": {k: v for k, (_, v) in authors.items()},
                        },
                    )
            answers = [
                e["content"]
                for e in p.events(result)
                if e["type"] == "assistant_message"
            ]
            outputs.append(
                {
                    "id": tag,
                    "case": case,
                    "answer": answers[-1] if answers else None,
                    **data,
                }
            )
            print("settled", number, flush=True)
    secrets.SystemRandom().shuffle(outputs)
    p.write_json(work / "masked.json", outputs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--dry", type=Path)
    asyncio.run(main(parser.parse_args()))
