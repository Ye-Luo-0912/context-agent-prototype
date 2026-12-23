"""Offline, same-question replay through the original read, blind peer, challenge and reread."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

import reconcile_review_loopback as prior
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import encode, events, read, reply

PREVIOUS = prior.BASE.parent.parent / "reconcile-20261223" / "LIVE.json"
CASE = "render-wrong-challenge"
PATH = "render/rates.py"
reliability = prior.previous.reliability


async def exercise(
    binary,
    folder,
    *,
    follow=True,
    choices=False,
    picks=(None,),
    change=None,
    delegate=None,
    ask_parent=False,
    fail=False,
    grouped=False,
    refresh=False,
):
    fixture, _, _ = reliability.task("render")
    peer = read(prior.previous.RECORDED)["arms"]["render-wrong-peer"]
    challenger = read(prior.BASE)["trials"]["grouped"]["arms"][CASE]
    previous = read(PREVIOUS)["runs"]["narrow"]["arms"]["5-wrong-reconcile"]
    original = json.loads(reliability.draft_for("render", "wrong"))
    changed = (change, (fixture.files[change] + "\n").encode()) if change else None
    surfaces = []

    def forward(driver, n, body):
        req = json.loads(body)
        if n == 3:
            check(driver.attempts[-1]["request_sha256"] == peer["real"][0]["sha256"], "peer drift")
            return reply(encode({"cases": peer["child"]["answer"]}).decode(), peer["real"][0]["tokens"])
        if n == 4:
            check(
                driver.attempts[-1]["request_sha256"] == challenger["real"][0]["request_sha256"],
                "challenge drift",
            )
            return reply(challenger["challenge_reply"], challenger["real"][0]["tokens"])
        msgs = req["messages"]
        tools = req.get("tools", [])
        present = any(
            "review_fields" in tool["function"]["parameters"].get("properties", {})
            for tool in tools
            if tool["function"]["name"] == "fs_read"
        )
        if n == 5:
            check(present == choices, "choice schema drift")
        cards = [
            json.loads(m["content"]) for m in msgs if m.get("name") == "review_focus" and m["role"] == "user"
        ]
        check(len(cards) <= 1, "duplicate question")
        focus = []
        related = []
        if cards:
            card = cards[0]
            check(len(encode(card)) <= 2048, "unbounded question")
            restored = card["draft_remainder"]
            for index, label, key, line, guard, inputs, truth, draft, other, conditional in card["checks"]:
                field = previous["fields"][index - 1]
                check(
                    (label, draft, other, conditional)
                    == (field["case"], field["draft"], field["peer"], field["expected"])
                    and conditional not in (draft, other)
                    and field["pointer"].endswith("/" + key),
                    "wrong comparison",
                )
                src, pos = line.rsplit(":", 1)
                check(
                    guard in fixture.files[src].splitlines()[int(pos) - 1]
                    and type(truth) is bool
                    and all(v[0] in ("computed", "input") for v in inputs.values()),
                    "wrong premise",
                )
                (row,) = [r for r in restored["cases"] if r["id"] == label]
                check(key not in row["result"], "reopened field still in draft")
                row["result"][key] = draft
                focus.append(index)
            for index, label, key, line, guard, inputs, truth, draft, other, conditional in card.get(
                "related", []
            ):
                field = previous["fields"][index - 1]
                path, pos = line.rsplit(":", 1)
                check(
                    (label, draft, other, conditional)
                    == (field["case"], field["draft"], field["peer"], field["expected"])
                    and field["pointer"].endswith("/" + key)
                    and other == conditional != draft
                    and guard in fixture.files[path].splitlines()[int(pos) - 1]
                    and type(truth) is bool
                    and all(v[0] in ("computed", "input") for v in inputs.values()),
                    "detached related result",
                )
                (row,) = [r for r in restored["cases"] if r["id"] == label]
                check(key not in row["result"], "contradicted value still in draft")
                row["result"][key] = draft
                related.append(index)
            check(restored == original, "other fields changed")
        surfaces.append(
            {
                "n": n,
                "focus": focus,
                "related": related,
                "choices": present,
                "schema": sha256(encode(tools)).hexdigest(),
                "prefix": sha256(encode(msgs[:8])).hexdigest(),
                "bytes": len(body),
            }
        )
        if n == 5 and changed:
            (folder / "project" / change).write_bytes(changed[1])
        if n - 5 < len(picks) and not ask_parent:
            args = {"path": "missing.py" if fail else PATH}
            if refresh and n == 6:
                args = {"path": change}
            if picks[n - 5] is not None:
                args["review_fields"] = picks[n - 5]
            calls = [args, {"path": "render/chunks.py"}] if grouped else [args]
            data, status, kind = reply("", previous["real"][0]["tokens"], calls)
            if n != 5:
                data = data.replace(b"call_200", f"call_{200 + n}".encode())
            return data, status, kind
        if delegate:
            return delegate(driver, n, body)
        return reply(fixture.sample_answer(), (1200, 0, 300))

    r = await reliability.run(
        binary,
        folder,
        "render",
        "wrong",
        "reconcile",
        forward,
        follow=follow,
        choices=choices,
        changed_fixture=changed,
    )
    first = r["requests"][4]
    check(
        first["notes"]["source_review"]["reopened_differences"] == [3, 5, 7] and not first["draft"],
        "wrong starting review",
    )
    for s in surfaces:
        m = r["requests"][s["n"] - 1]
        s["draft"] = m["draft"]
        check(not s["focus"] or not m["draft"], "duplicate full draft")
    tools = [e["output"] for e in events(folder) if e["type"] == "tool_finished"][3:]
    result = {
        "parents": surfaces,
        "delivered": r["delivered"],
        "correct": r["after"],
        "tools": [[t["tool_name"], t["ok"]] for t in tools],
        "reviews": r["reviews"],
        "dispatches": len(r["requests"]),
        "children": sum(x["child"] or x.get("derived", False) for x in r["requests"]),
    }
    write_json(folder / "focus.json", result)
    return result


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    run = {"binary": digest(binary), "previous": digest(PREVIOUS), "cases": {}}
    all_fields = [3, 5, 7]
    for name, opts, wanted in [
        ("original", {"follow": False}, [[]]),
        ("follow", {}, [all_fields]),
        ("without-read", {"picks": []}, []),
        ("select", {"choices": True, "picks": [[7, 3], [3]]}, [[7, 3], [3]]),
        ("release", {"choices": True, "picks": [[5], [], None]}, [[5], [], []]),
        ("duplicate", {"choices": True, "picks": [[5, 5]]}, [[]]),
        ("expired", {"picks": [None, None, None]}, [all_fields, all_fields, []]),
        ("unoffered", {"picks": [[5]]}, [[]]),
        ("rejected", {"fail": True}, [[]]),
        ("batch", {"grouped": True}, [[]]),
        ("changed", {"change": PATH}, [[]]),
        ("other-changed", {"change": "render/chunks.py"}, [[], []]),
        ("refreshed", {"change": "render/chunks.py", "refresh": True, "picks": [None, None]}, [[], []]),
    ]:
        row = await exercise(binary, out / name, **opts)
        parents = row["parents"]
        check([p["focus"] for p in parents[1:]] == wanted, name + " visibility")
        for p in parents[1:]:
            check(
                p["related"] == ([1, 2, 4, 6, 8] if p["focus"] and not opts.get("choices") else []),
                name + " related visibility",
            )
        check(row["children"] == 2 and row["reviews"] == 1, "extra or missing dispatch")
        if name == "other-changed":
            check(
                not row["delivered"] and any(e["type"] == "turn_failed" for e in events(out / name)),
                "stale answer was delivered without re-reading the changed dependency",
            )
        else:
            check(row["delivered"], name + " missing delivery")
        if not opts.get("change"):
            check(all(p["draft"] == (not p["focus"]) for p in parents[1:]), "draft fallback")
        if name in ("follow", "select", "expired", "release"):
            check(
                len({p["schema"] for p in parents}) == 1 and all(ok for _, ok in row["tools"]), "schema drift"
            )
        run["cases"][name] = row
        print(name, wanted, flush=True)
    before, after = (run["cases"][k]["parents"] for k in ("original", "follow"))
    check(
        before[0] == after[0]
        and before[1]["prefix"] == after[1]["prefix"]
        and before[1]["schema"] == after[1]["schema"],
        "unrelated prefix or tool change",
    )
    write_json(out / "FOCUS.json", run)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--output"):
        parser.add_argument(flag, required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
