"""Offline controls for automatic source links and selective branch challenges."""
import argparse
import asyncio
import json
from pathlib import Path

import derivation_review_loopback as previous
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import encode, events, reply


def choice(name, targets):
    # This selector is a deterministic test double. The real model must
    # choose for itself without the judge, scripts or expected values.
    ids = [p[0] for p in targets["premises"]]
    return {"tests": [[index, True] for index in ids[:3]]}


async def run(binary, folder, name, quality, mode, *, action=None, caps=None, delegate=None):
    case, _, _ = previous.reliability.task(name)
    disputed = previous.fields(name, quality)
    selected = None
    surfaces = []

    def respond(driver, n, body):
        nonlocal selected
        req = json.loads(body)
        notes = {m.get("name"): json.loads(m["content"]) for m in req["messages"]
                 if m.get("name") in {"calculation_targets", "challenge_review", "evidence_links", "peer_comparison"}}
        targets = notes.get("calculation_targets")
        surfaces.append(dict(request=n, tool_bytes=len(encode(req.get("tools", [])))))
        if targets:
            check(mode in {"challenge", "reconcile"} and n == 4 and not req.get("tools"), "unexpected investigator")
            rows = targets["premises"]
            check(len(rows) == len(set(p[0] for p in rows)) and 0 < len(rows) <= 8, "bad challenge menu")
            for number, address, condition, cases in rows:
                check(number >= 1 and cases, "empty group")
                path, pos = address.rsplit(":", 1)
                check(condition in case.files[path].splitlines()[int(pos)-1], "condition not on cited line")
                for index, args, pair in cases:
                    f = disputed[index-1]
                    check(pair == [f["draft"], f["peer"]], "wrong field hypotheses")
                    check(all(src in ("input", "computed", "shared") for src, _ in args.values()), "unknown basis")
                    if len(cases) > 1:
                        check(all(src != "shared" for src, _ in args.values()), "shared guess expanded")
            selected = targets
        if delegate:
            return delegate(driver, n, body)
        if targets:
            packet = {"abstain": {"tests": []}, "duplicate": {"tests": [[1, True], [1, False]]},
                      "fabricated": {"tests": [[1, True]], "implied": 99}}.get(action, choice(name, targets))
            return reply(encode(packet).decode(), (1200, 0, 100))
        return reply(case.sample_answer(), (1200, 0, 300))

    r = await previous.arm(binary, folder, name, quality, mode, delegate=respond, caps=caps)
    parent = r["requests"][r["parent"]-1]
    notes = parent["notes"]
    links = notes.get("evidence_links")
    challenge = notes.get("challenge_review")
    check(not r["recorded"] and r["requests"][2]["child"], "role or memory drift")
    if links:
        head, *rows = links["links"]
        for index, key, route in rows:
            check(key == disputed[index-1]["case"] and route >= 1, "wrong case link")
            refs = head["routes"][route-1]
            check(len(set(refs)) == len(refs), "duplicate source")
            for ref in [head["return"], *refs]:
                path, line = ref.rsplit(":", 1)
                check(1 <= int(line) <= len(case.files[path].splitlines()), "unknown source")
    if challenge:
        check(selected and len(challenge["tests"]) + challenge["untested"] == len(disputed),
              "wrong challenge coverage")
        for idx, case_id, slot, values, prediction, truth, implied, actual in challenge["tests"]:
            field, path, condition, origins = challenge["rules"][slot-1]
            args = {k: [origin, v] for (k, origin), v in zip(origins, values, strict=True)}
            item, = [(p[1], p[2], row[1]) for p in selected["premises"] for row in p[3] if row[0] == idx]
            f = disputed[idx-1]
            check((path, condition, args) == item and case_id == f["case"]
                  and f["pointer"].endswith("/"+field) and type(truth) is bool, "unattributed result")
            if prediction is None:
                check(implied is not None and all(o != "shared" for _, o in origins), "unbound expansion")
            if implied is not None:
                check(type(implied) is int, "predicate confused with number")
                conflict = "peer" if f["draft"] == implied else "draft" if f["peer"] == implied else "both"
                check(actual == conflict, "wrong conflict attribution")
    for note in (links, challenge):
        check(note is None or len(encode(note)) <= 1152, "advisory too large")
    r["surfaces"] = surfaces
    write_json(folder/"premises.json", r)
    return r


async def main(args):
    base, binary = args.baseline.resolve(strict=True), args.binary.resolve(strict=True)
    folder = args.output.resolve()
    folder.mkdir(parents=True, exist_ok=False)
    previous.reliability.validate_fixtures()
    report = dict(binary=digest(binary), baseline=digest(base), local=True, groups={}, guards={})
    for name, q in previous.groups():
        group = report["groups"][name+"-"+q] = {}
        disputed = previous.fields(name, q)
        for mode in ("baseline", "resolve", "linked", "challenge"):
            r = await run(base if mode == "baseline" else binary, folder/"-".join((name, q, mode)),
                          name, q, "resolve" if mode == "baseline" else mode)
            parent = r["requests"][r["parent"]-1]
            notes = parent["notes"]
            check(r["delivered"] and len(r["requests"]) == 4 + (mode == "challenge" and bool(disputed)),
                  "unexpected dispatch count")
            check(("evidence_links" in notes) == bool(disputed and mode in {"linked", "challenge"}),
                  "incorrect link exposure")
            check(("challenge_review" in notes) == bool(disputed and mode == "challenge"),
                  "incorrect challenge exposure")
            group[mode] = dict(bytes=[x["bytes"] for x in r["requests"]], first_blind=r["requests"][2]["digest"],
                               links=notes.get("evidence_links"), review=notes.get("challenge_review"),
                               comparison=notes["peer_comparison"], schema=r["surfaces"][-1]["tool_bytes"])
        check(group["baseline"] == group["resolve"], "resolve drift")
        for mode in ("linked", "challenge"):
            for key in ("schema", "first_blind", "comparison"):
                check(group[mode][key] == group["resolve"][key], key+" drift")
        check(group["challenge"]["links"] == group["linked"]["links"], "different source map")
        if name == "render" and q == "wrong":
            tests = group["challenge"]["review"]["tests"]
            check(sorted(t[6] for t in tests if t[7] == "both") == [54, 77, 113]
                  and len(tests) == 8 and sum(t[4] is not None for t in tests) == 2
                  and all(t[6] == disputed[t[0]-1]["expected"] for t in tests),
                  "missing independent counterexamples")
        print(name, q, group["challenge"]["bytes"], flush=True)
    for action in ("abstain", "duplicate", "fabricated", "last", "input"):
        cap = {"last": dict(max_requests=4), "input": dict(max_input_tokens_total=34000)}.get(action)
        r = await run(binary, folder/action, "render", "partial", "challenge", action=action, caps=cap)
        notes = r["requests"][-1]["notes"]
        check(r["delivered"] and r["parent"] == (4 if cap else 5), "parent lost")
        if cap:
            reason = "parent_decision_reserved" if action == "last" else "parent_input_reserved"
            check("challenge_review" not in notes
                  and any(reason in row["message"] for row in events(folder/action) if row["type"] == "warning"),
                  "unconfirmed reservation")
        else:
            check(not notes["challenge_review"]["tests"], "invented witness")
        report["guards"][action] = dict(parent=r["parent"], delivered=r["delivered"])
    write_json(folder/"CONTROL.json", report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--baseline", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
