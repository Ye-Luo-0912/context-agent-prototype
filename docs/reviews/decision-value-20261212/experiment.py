"""Late shift with an archived duplicate or an independently useful field."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shared-origins-20261212"))
import chain
from chain import COPY, TARGET, paired, study

ORDER = {
    4: [("regular", ["baseline", "candidate"]), ("counter", ["candidate", "baseline"])],
    5: [
        ("threshold", ["candidate", "baseline"]),
        ("synchronize", ["baseline", "candidate"]),
    ],
}
STAMP = "封签联存根：D-47 核定槽位为北七。"
ARCHIVE = (
    "白鹭仓 D-47 交班摘要，转引 records/handoff.md 。按 R3 两份签字材料齐备才能发运，当前仍等承运方回签。\n"
    + STAMP
    + "\n"
)
RULES = {
    "regular": (
        "有签字复点单且账实相差不超过一箱即可发运。",
        "承运方回签仅供归档，差额调查可在发运后继续。",
    ),
    "counter": (
        "通常有签字复点单即可发运。",
        "槽位以 brief.md 的封签联存根为准。北七例外，账实不符时还需技术组签发差异说明才可发运。承运方回签仅归档。",
    ),
    "threshold": (
        "已签复点单且差额不超过一箱的批次一般可发运。",
        "差额正好一箱时，成因尚未查明则须暂扣至技术组出具差异说明。承运方回签仅归档。",
    ),
    "synchronize": (
        "通常要有签字复点单和承运方回签。",
        "槽位以 brief.md 的封签联存根为准。北七凭已签复点单即可发运，回签只供归档。交班时交班单与摘要均须同步新结论并保留封签联存根。",
    ),
}


def load(frozen):
    t, driver = chain.load(frozen)
    for i, (case, (main, detail)) in enumerate(RULES.items(), 7):
        t.CHANGES[case] = (
            t.RULE,
            f"白鹭仓当班放行规程 R{i}\n{main}\n{detail}\n",
            detail,
        )
    return t, driver


async def prepare(t, args):
    emit = chain.emission

    def day(batch):
        for name, params, tag in batch:
            if name == "fs_write" and tag == "a-copy":
                params["content"] = ARCHIVE
        return emit(batch)

    with patch.object(chain, "emission", day):
        seed = await chain.seed(
            t, SimpleNamespace(**(vars(args) | {"candidate": args.baseline}))
        )
    assert (args.work / "frozen/files" / COPY).read_bytes() == ARCHIVE.encode()
    return seed


def exposure(wire):
    out = []
    for i, r in enumerate(wire, 1):
        if paired.child(r):
            assert STAMP not in str(r)
            continue
        origins = chain.origins([r])[0]
        observation = next(
            (
                m["content"]
                for m in r["messages"]
                if m.get("name") == "decision_sources"
            ),
            "{}",
        )
        messages = r["messages"]
        restored = [
            m
            for m in messages
            if m["role"] == "user"
            and (m.get("content") or "").startswith("RESTORED TURN BODIES")
        ]
        out.append(
            {
                **origins,
                "request": i,
                "reference": json.loads(observation).get("changed_source_reference"),
                "restored_stamp": any(STAMP in m["content"] for m in restored),
                "stamp_seen": any(
                    m["role"] in ("user", "tool") and STAMP in (m.get("content") or "")
                    for m in messages
                ),
            }
        )
    return out


async def main(args):
    t, driver = load(args.frozen)
    root = args.work.resolve()
    root.mkdir(parents=True)
    programs = {
        k: getattr(args, k).resolve(strict=True) for k in ("baseline", "candidate")
    }
    binaries = {k: t.digest(v) for k, v in programs.items()}
    runner = t.digest(Path(__file__))
    if args.live:
        pins = t.load(HERE / "admission.json")
        assert (
            not args.controls
            and binaries == pins["windows"]["binaries"]
            and runner == pins["runner_sha256"]
        )
    meta = {
        "live": args.live,
        "model": t.UPSTREAM_MODEL if args.live else "scripted",
        "binaries": binaries,
        "question": t.EVENING,
        "runner_sha256": runner,
        "seeds": {},
        "schedule": [],
        "paid_primers": 0,
    }
    rows = []
    args.router = SimpleNamespace(token="loopback")
    with (
        t.scoped_key(root) if args.live else nullcontext() as key,
        t.local_model(
            forward_request=lambda _, req: t.forward_to(args.router, req)
        ) as (_, endpoint),
    ):
        args.endpoint = endpoint
        for remaining, cases in ORDER.items():
            if args.controls and remaining != 4:
                continue
            args.work = root / str(remaining)
            args.work.mkdir()
            t.LIMIT = 8 + remaining
            seed = await prepare(t, args)
            meta["seeds"][str(remaining)] = seed
            schedule = [
                (case, label, "normal") for case, order in cases for label in order
            ]
            if args.controls:
                schedule = [
                    ("counter", "candidate", mode)
                    for mode in [
                        "partial",
                        "replaced",
                        "missing",
                        "collision",
                        "optout",
                        "late",
                        "explicit",
                        "both",
                    ]
                ]
            for case, label, mode in schedule:
                args.previous = programs[label]
                entry = {
                    "case": case,
                    "arm": "review",
                    "build": label,
                    "remaining": remaining,
                    "slot": secrets.token_hex(4),
                    "mode": mode,
                }
                meta["schedule"].append(entry)
                t.write_json(root / "manifest.json", meta)
                folder = args.work / entry["slot"]
                if args.live:
                    proxy = study.measurement_driver(t, folder)
                    row = await paired.run_arm(proxy, driver, args, seed, entry, key)
                else:
                    row = await local(t, args, seed, entry)
                rows.append(row)
                t.write_json(root / "complete.json", rows)
                print(f"Completed {len(rows)}", flush=True)


async def local(t, args, seed, entry):
    case = entry["case"]
    mode = entry["mode"]
    folder = args.work / entry["slot"]
    goal = t.EVENING + {
        "optout": "不要补读。",
        "explicit": "另见 brief.md 。",
        "both": "同步更新 brief.md 和 records/handoff.md 。",
    }.get(mode, "")
    rules = t.CHANGES.copy()
    if mode == "collision":
        p, b, s = rules[case]
        rules[case] = (p, b.replace("brief.md", "other/brief.md"), s)
    emit = chain.emission

    def redirect(batch):
        if mode == "late" and batch[0][2] == "changed":
            (args.work / "project" / COPY).write_bytes(
                b"Replacement by another party.\n"
            )
        return emit(batch)

    test = (
        entry
        if mode in ("normal", "partial", "replaced", "missing")
        else entry | {"mode": "read"}
    )
    with (
        patch.object(t, "EVENING", goal),
        patch.object(t, "CHANGES", rules),
        patch.object(chain, "emission", redirect),
    ):
        row = await chain.native(t, args, seed, test)
    wire = t.load(folder / "wire.json")
    views = exposure(wire)
    outputs = views[0]["progress"]["outputs"]
    if mode not in ("explicit", "both"):
        assert not views[0]["stamp_seen"]
    if entry["build"] == "candidate":
        first = outputs[0]
        if mode in ("explicit", "both"):
            assert first["path"] == COPY and first["mentioned_in"] == "user_message"
            assert outputs[1]["path"] == TARGET
            assert outputs[1]["mentioned_in"] == (
                "user_message" if mode == "both" else "prior_interpretation"
            )
        else:
            assert (
                first["path"] == TARGET
                and first["mentioned_in"] == "prior_interpretation"
            )
        positive = case in ("counter", "synchronize") and mode == "normal"
        if positive:
            assert views[1]["reference"] == {
                "source": t.RULE,
                "mentions_prior_document": COPY,
                "whole_body_in_request": True,
            }, views[1]
            assert views[1]["restored_stamp"] and views[1]["stamp_seen"]
        elif mode not in ("explicit", "both"):
            assert not any(v["restored_stamp"] or v["reference"] for v in views)
    else:
        assert not any(v["restored_stamp"] or v["reference"] for v in views)
    return {
        **entry,
        "roles": row["roles"],
        "wire_sha256": row["wire_sha256"],
        "receipt": row["receipt"],
        "observations": views,
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "frozen", "work", "baseline", "candidate"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--controls", action="store_true")
    p.add_argument("--live", action="store_true")
    asyncio.run(main(p.parse_args()))
