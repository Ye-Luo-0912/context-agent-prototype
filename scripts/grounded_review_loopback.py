"""Local model controls for input, source and intermediate operand references."""
import argparse
import asyncio
import json
from pathlib import Path

import derivation_review_loopback as prior
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import encode, reply, read

HISTORY = prior.PREVIOUS.parent.parent / "derivation-20261223" / "LIVE.json"


def scripted(name, item, table):
    """The test provider supplies the chosen branches. Runtime supplies all operands."""
    label, key = item["case"], item["pointer"].split("/")[-1]

    def k(value, page, line):
        candidates = [slot for slot, entry in table.items() if entry == [value, page, line]]
        check(bool(candidates), "missing source constant")
        return candidates[0]

    if name == "render":
        steps = [f"(A1+{k(11, 2, 2)})//{k(12, 2, 2)}", f"(T1+A2-{k(1, 2, 3)})//A2"]
        if key == "credits":
            discount = 4 if label in {"third", "fourth"} else 0
            steps.append(f"{k(9, 3, 2)}*T1+{k(3, 3, 2)}*T2-{k(discount, 3, 2)}")
            return steps, ["1:5-7", "2:2-3", "3:2"]
        steps.append(f"T2*{k(7 if label in {'second', 'fourth'} else 4, 1, 6)}+(T2//{k(3, 1, 6)})*{k(2, 1, 6)}")
        return steps, ["1:5-7", "2:2-3"]

    island = label == "alder_island"
    price, weight, line = (995, 240, 3) if island else (1250, 650, 2)
    subtotal = f"{k(price, 4, line)}*A2"
    discount = k(240, 3, 3) if island else f"T1//{k(10, 3, 2)}"
    fee = k(0, 5, 4)
    if label != "cedar_free":
        base, rate, rule_line = (500, 125, 6) if island else (300, 75, 4)
        kg = f"(({k(weight, 4, line)}*A2+{k(999, 5, 2)})//{k(1000, 5, 2)})"
        fee = f"{k(base, 5, rule_line)}+{k(rate, 5, rule_line)}*{kg}"
    refs = ["1:16-19", "2:4-7", "3:2-4", "5:2-7"]
    if key == "shipping":
        return [fee], refs
    if key == "discount":
        return ([discount] if island else [subtotal, discount]), refs
    return [subtotal, discount, f"T1-T2+{fee}"], refs


def check_binding(case, request, items, row):
    index, pointer, steps, _, citations, bindings = row
    scenario = items[index-1]["case"]
    check(pointer == items[index-1]["pointer"] and bindings["id"] == scenario, "row mismatch")
    args = case.scenarios[scenario]
    for ref, binding in bindings.items():
        if ref in ("id", "matched_literals"):
            continue
        n = int(ref[1:])
        if ref.startswith("A"):
            check(type(args[n-1]) is int and args[n-1] == binding, "wrong input")
        elif ref.startswith("K"):
            value, slot, line, byte = binding
            check(request["constants"][ref] == [value, slot, line], "wrong source slot")
            page = request["pages"][slot-1]
            source = case.files[page[1]].splitlines()[line-1].encode()
            check(source[byte-1:].startswith(str(value).encode()) and
                  any(p == slot and lo <= line <= hi for p, lo, hi in citations), "uncovered source")
        else:
            check(ref.startswith("T") and 0 < n < len(steps), "forward step")


async def run(binary, folder, name, quality, mode, *, action="normal", delegate=None, caps=None):
    items = prior.fields(name, quality)
    case = prior.reliability.task(name)[0]
    target = None

    def respond(driver, n, body):
        nonlocal target
        req = json.loads(body)
        instruction = next((json.loads(m["content"]) for m in req["messages"]
                            if m.get("name") == "calculation_targets"), None)
        if instruction:
            target = instruction
        if delegate:
            return delegate(driver, n, body)
        if instruction:
            if mode == "grounded":
                table = instruction["constants"]
                # Check all formerly joint errors first, then other disagreements.
                rows = [[i, *scripted(name, item, table)] for i, item in enumerate(items, 1)]
                rows.sort(key=lambda r: items[r[0]-1]["expected"] in
                          (items[r[0]-1]["draft"], items[r[0]-1]["peer"]))
                if action == "invalid":
                    rows = [[1, ["K1*3"], ["1:5"]], [2, ["T1+K1"], ["2:1"]]]
                if action == "branch":
                    rows = [[1, ["(A1+K5)//K6", "T1>=K11"], ["2:2", "3:2"]]]
                if action == "cross":
                    rows = [[1, ["A2*K12"], ["1:16"]]]
            else:
                rows = [[i, *prior.formula(name, item)] for i, item in enumerate(items, 1)]
            return reply(encode(dict(checks=rows)).decode(), (1200, 0, 300))
        return reply(case.sample_answer(), (1200, 0, 300))

    result = await prior.arm(binary, folder, name, quality, mode, delegate=respond, caps=caps)
    if mode == "grounded":
        for row in result["calculations"]:
            check_binding(case, target, items, row)
    return result


async def main(args):
    binary, baseline = (p.resolve(strict=True) for p in (args.binary, args.baseline))
    folder = args.output.resolve()
    folder.mkdir(parents=True, exist_ok=False)
    prior.reliability.validate_fixtures()
    result = {"binary": digest(binary), "baseline": digest(baseline), "groups": {}, "guards": {}}
    exercised = 0
    for name, q in prior.groups():
        pair = result["groups"][name+"-"+q] = {}
        items = prior.fields(name, q)
        for mode in ("baseline", "derive", "grounded"):
            use = baseline if mode == "baseline" else binary
            r = await run(use, folder/"-".join((name, q, mode)), name, q,
                          "derive" if mode == "baseline" else mode)
            check(r["delivered"] and r["reviews"] == 1 and len(r["requests"]) == 4+bool(items),
                  "delivery or decision mismatch")
            reqs = r["requests"]
            pair[mode] = dict(bytes=[v["bytes"] for v in reqs], child=reqs[2]["digest"],
                              comparison=reqs[-1]["notes"]["peer_comparison"], checks=r["calculations"])
            for row in r["calculations"]:
                check(row[3] == items[row[0]-1]["expected"], "value mismatch in local fixture")
        check(pair["baseline"] == pair["derive"], "existing mode drift")
        check(pair["grounded"]["comparison"] == pair["derive"]["comparison"], "dispute drift")
        for i, item in enumerate(items, 1):
            if item["expected"] not in (item["draft"], item["peer"]):
                check(any(v[0] == i for v in pair["grounded"]["checks"]), "missing target")
                exercised += 1
        print(name, q, len(pair["grounded"]["checks"]), flush=True)
    check(exercised == 6, "joint error inventory")
    for action in ("invalid", "cross", "branch", "budget", "last"):
        name, quality = ("checkout", "wrong") if action == "cross" else ("render", "partial")
        caps = {"last": dict(max_requests=4), "budget": dict(max_input_tokens_total=34000)}.get(action)
        r = await run(binary, folder/action, name, quality, "grounded", action=action, caps=caps)
        check(r["delivered"] and not r["recorded"], "guard failure")
        if action == "branch":
            check(len(r["calculations"]) == 1 and r["calculations"][0][3] is False, "false predicate lost")
        else:
            check(not r["calculations"], "unexpected numeric proposal")
        check(r["parent"] == (4 if caps else 5), "parent reservation")
        result["guards"][action] = {"parent": r["parent"], "checks": r["calculations"]}
    write_json(folder/"GROUND.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--baseline", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
