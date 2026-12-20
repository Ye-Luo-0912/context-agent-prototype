"""One matched late-shift group on the two previously tested executables."""

import argparse
import asyncio
import importlib.util
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "judgment-consistency-20261212"
sys.path.insert(0, str(HERE.parent / "decision-value-20261212"))
import experiment as ex


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    item = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(item)
    return item


local = module("judgment_replay", PREVIOUS / "replay.py")
load = ex.load
chain = ex.chain
exposure = ex.exposure


def dependencies(t):
    files = [
        Path(x.__file__)
        for x in (local, ex, chain, ex.study, ex.paired, chain.original)
    ]
    return {p.relative_to(HERE.parent).as_posix(): t.digest(p) for p in files}


async def run(args):
    t, driver = load(args.frozen)
    root = args.work.resolve()
    programs = {
        name: getattr(args, name).resolve(strict=True)
        for name in ("baseline", "candidate")
    }
    binaries = {name: t.digest(path) for name, path in programs.items()}
    platform = "windows" if sys.platform == "win32" else "ubuntu"
    assert binaries == t.load(PREVIOUS / (platform + ".json"))["binaries"]
    assert (
        t.UPSTREAM_MODEL == "opencode-go/deepseek-v4.1-flash" and t.OUTPUT_CAP == 2048
    )
    meta = {
        "binaries": binaries,
        "question": t.EVENING,
        "live": args.live,
        "model": t.UPSTREAM_MODEL if args.live else "scripted",
        "platform": platform,
        "runner_sha256": t.digest(Path(__file__)),
        "dependencies": dependencies(t),
        "paid_primers": 0,
        "seeds": {},
        "schedule": [],
    }
    if args.live:
        pins = t.load(HERE / "admission.json")
        assert platform == "windows" and pins["runner_sha256"] == meta["runner_sha256"]
        assert pins["windows"]["dependencies"] == meta["dependencies"]
        assert (
            pins["windows"]["binaries"] == binaries
            and pins["windows"]["question"] == t.EVENING
        )
        assert pins["windows"]["checks"] == pins["ubuntu"]["checks"] == 8
        assert t.digest(HERE / "PROTOCOL.md") == pins["protocol_sha256"]
        assert not (HERE / "measurement.json").exists()
    root.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    rows = []
    with (
        t.scoped_key(root) if args.live else nullcontext() as key,
        t.local_model(
            forward_request=lambda _, req: t.forward_to(args.router, req)
        ) as (_, endpoint),
    ):
        args.endpoint = endpoint
        for left, group in ex.ORDER.items():
            args.work = root / str(left)
            args.work.mkdir()
            t.LIMIT = 8 + left
            seed = await ex.prepare(t, args)
            assert seed["input_left"] == 130947 and seed["decisions_left"] == left
            assert (
                seed["files"]
                == t.load(ex.HERE / "measurement.json")["seeds"][str(left)]["files"]
            )
            if args.live:
                for field in (
                    "files",
                    "batches",
                    "source",
                    "decisions_left",
                    "input_left",
                ):
                    assert seed[field] == pins["windows"]["seeds"][str(left)][field]
            meta["seeds"][str(left)] = seed
            for case, order in group:
                for build in order:
                    if args.live:
                        args.previous = programs[build]
                        entry = {
                            "case": case,
                            "arm": "review",
                            "build": build,
                            "remaining": left,
                            "slot": secrets.token_hex(4),
                            "mode": "normal",
                        }
                        meta["schedule"].append(entry)
                        t.write_json(root / "manifest.json", meta)
                        proxy = ex.study.measurement_driver(
                            t, args.work / entry["slot"]
                        )
                        row = await ex.paired.run_arm(
                            proxy, driver, args, seed, entry, key
                        )
                    else:
                        mode = {
                            "regular": "correct",
                            "counter": "same-decision",
                            "threshold": "hold",
                            "synchronize": "exception",
                        }[case]
                        row = await local.exercise(t, args, seed, mode, build)
                        assert row["case"] == case and row["state"] == seed["state"]
                        meta["schedule"].append(
                            {
                                "case": case,
                                "build": build,
                                "remaining": left,
                                "mode": mode,
                                "wire": row["wire"],
                                "roles": row["roles"],
                                "delivered": row["delivered"],
                            }
                        )
                        meta["checks"] = len(meta["schedule"])
                        t.write_json(root / "manifest.json", meta)
                    rows.append(row)
                    t.write_json(root / "complete.json", rows)
                    print(f"Completed {len(rows)}", flush=True)
    assert len(rows) == 8


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("work", "source", "frozen", "baseline", "candidate"):
        parser.add_argument("--" + field, required=True, type=Path)
    parser.add_argument("--live", action="store_true")
    asyncio.run(run(parser.parse_args()))
