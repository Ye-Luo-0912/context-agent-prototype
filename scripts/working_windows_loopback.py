"""Compare actual packed read windows in local named sessions. Model choices are scripted."""
import argparse
import asyncio
import json
import re
from pathlib import Path

import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import Cycle, EXPECTED, p, t

QUESTION = ("Check current harbor implementation and current manifest, read all journal slots "
            "and report the active charges and exceptions.")
RANGES = [dict(path=t.PATHS[0], start_line=4, end_line=6),
          dict(path=t.PATHS[1], start_line=5, end_line=8)]
SIZES = [(30, 7), (22, 6), (25, 5), (40, 4)]
VIEW = "context_manage"


def journal(i):
    return "harbor/journal%d.py" % i


def seed(project, pad, n):
    s.seed(project)
    for i, path in enumerate(t.PATHS[:2] + [journal(j) for j in range(2, n)]):
        with (project / path).open("ab") as stream:
            if i >= 2:
                stream.write(f"slot = {i*704}\n".encode())
            for k in range(pad):
                stream.write((f"# label {i}/{k}/ " + "d"*63 + "\n").encode())


def setup(binary, helper, root, pad, n):
    return Cycle(binary, root, helper, lambda project: seed(project, pad, n))


def records(n):
    return t.READS[:2] + [("fs_read", dict(path=journal(i))) for i in range(2, n)]


def view(paths=None, ranges=RANGES):
    body = dict(op="view", ranges=ranges)
    if paths is not None:
        body["background"] = paths
    return VIEW, body


def original_text(packet):
    parts = []
    for msg in packet["messages"]:
        text = msg.get("content") or ""
        if ((msg["role"] == "tool" and text.startswith("file="))
                or (msg["role"] == "user" and text.startswith("RESTORED TURN BODIES "))):
            parts.append(text)
    return "\n".join(parts)


def observed(packet):
    # Read actual numbered lines from the last request. Neither earlier
    # responses nor a reference in an index supply the answer.
    raw = original_text(packet)
    out = {}
    for n, line in re.findall(r"^ *([0-9]+) \| (.*)$", raw, re.M):
        if line.strip() and not line.lstrip().startswith("#"):
            out[int(n), line.strip()] = True

    def extract(number, pattern):
        return next((m[1] for n, line in out if n == number and (m := re.fullmatch(pattern, line))), None)

    base = extract(4, 'base = "([a-z]+)"')
    week = extract(5, r'return "([a-z]+)" if weekend else BreakwaterCost\.base')
    units = extract(5, r"crates = (\d+)")
    price = extract(6, r"price = (\d+)")
    product = (8, "return BreakwaterCost.crates * BreakwaterCost.price") in out
    return dict(base=base, weekend=week, total=int(units)*int(price) if units and price and product else None)


def windows(events):
    return [v["ack"]["file_body_windows"] for v in events if v["type"] == "context_consumed"]


def covered(shown, row):
    return any(w["complete"] and w["path"] == row["path"] and w.get("revision")
               and w["start_line"] <= row["lines"][0] <= row["lines"][1] <= w["end_line"] for w in shown)


def measure(folder, count):
    wire = json.loads((folder / "wire.json").read_bytes())
    attempts = wire["attempts"]
    check(wire["relay_closed"] and not wire["active_calls"] and not wire["budget_unknown"]
          and not wire["rejections"] and not wire["input_tokens_reserved"] and not wire["output_tokens_reserved"]
          and len(attempts) == count and all(a["usage"] and a["upstream_status_code"] == 200 for a in attempts),
          "incomplete local instrument")
    return dict(requests=count, bytes=sum(a["input_bytes"] for a in attempts),
                closing_bytes=sum(a["input_bytes"] for a in attempts[-2:]),
                tool_changes=sum(bool(a["wire_prefix"].get("tools_changed")) for a in attempts),
                shared_prefix_lower_bounds=[a["wire_prefix"].get("prefix_bytes_lower_bound") for a in attempts])


def inspect_choices(lab, shown):
    choices = []
    for i, packet in enumerate(lab.packets):
        for msg in packet["messages"]:
            if msg.get("name") != "read_window_index":
                continue
            data = json.loads(msg["content"])
            decision = data.get("view_choice")
            if not decision:
                continue
            check(i > 0 and msg["role"] == "user" and len(msg["content"].encode()) <= 960
                  and decision["tool"] == VIEW and VIEW in p.names(packet)
                  and decision["tool_rounds_before_reply_at_most"] >= 2, "invalid window action")
            lost = [data["earlier_reads_outside_protocol"][j-1] for j in decision["just_displaced_1_based"]]
            check(lost and all(covered(shown[i-1], r) and not covered(shown[i], r) for r in lost)
                  and all(covered(shown[i], r) for r in decision["visible_examples"]),
                  "advisory disagrees with consumed windows")
            choices.append(i)
    check(len(choices) <= 1, "repeated a displacement prompt")
    return choices


async def run_case(binary, helper, folder, pad, n, arm):
    lab = setup(binary, helper, folder, pad, n)
    selected = [journal(i) for i in range(2, n)] if arm == "mixed" else None
    if arm == "one":
        selected = [journal(n-1)]
    row = await lab.run("roll", records(n) + [view(selected)], views=True, context_choices=True,
                        question=QUESTION, answer=lambda: json.dumps(observed(lab.latest)),
                        cap=dict(max_requests=16))
    events = list(t.events(folder / "roll"))
    shown = windows(events)
    check(len(shown) == len(lab.packets) == row["parent"] == n+3 and not row["child"]
          and not row["approvals"] and not row["writes"] and row["delivered"]
          and row["tools"] == [["fs.read", True]]*n + [["context.manage", True]], "extra work")
    choices = inspect_choices(lab, shown)
    if arm == "base":
        check(not choices, "baseline unexpectedly has the new behavior")
    coverage = []
    for packet, windows_now in zip(lab.packets[-2:], shown[-2:], strict=True):
        fields = observed(packet)
        actual = [fields["base"] is not None, fields["weekend"] is not None]
        expected = [covered(windows_now, dict(path=r["path"], lines=[r["start_line"], r["end_line"]]))
                    for r in RANGES]
        check(actual == expected, "acknowledged ranges differ from delivered text")
        coverage.append(actual)
        if selected:
            check(fields == EXPECTED and not any(w["path"] in selected for w in windows_now if w["complete"])
                  and all(f"slot = {i*704}" not in original_text(packet)
                          for i in range(2, n) if journal(i) in selected),
                  "mixed view lost a line or claimed an absent file")
    correct = json.loads(row["answer"]) == EXPECTED
    return dict(pad=pad, files=n, correct=correct, coverage=coverage, choices=choices,
                **measure(folder / "roll", row["parent"]))


async def guardrails(binary, helper, root):
    lab = setup(binary, helper, root, 12, 3)
    active = view([journal(2)])
    clear = view(ranges=[])
    checks = {}

    async def execute(name, actions, *, question=QUESTION, enabled=True, budget=14, answer="Checked."):
        row = await lab.run(name, actions, views=True, context_choices=enabled, question=question,
                            answer=answer, cap={"max_requests": budget})
        shown = windows(t.events(root / name))
        check(row["delivered"] and not row["approvals"] and not row["writes"]
              and len(shown) == row["parent"], "side effect or missing receipt")
        checks[name] = dict(views=[ok for tool, ok in row["tools"] if tool == "context.manage"],
                            choices=inspect_choices(lab, shown), **measure(root / name, len(shown)))
        return shown

    def slot(pages):
        return any(w["complete"] and w["covers_file"] and w["path"] == journal(2) for w in pages)

    for name, bad in [
        ("overlap", view([t.PATHS[0]])),
        ("duplicate", view([journal(2), journal(2)])),
        ("never-read", view(["harbor/absent.py"])),
        ("empty", view([journal(2)], ranges=[])),
    ]:
        shown = await execute(name, records(3) + [active, bad, clear])
        check(checks[name]["views"] == [True, False, True]
              and not slot(shown[4]) and not slot(shown[5]) and slot(shown[6])
              and "slot = 1408" in original_text(lab.packets[6]),
              "failed edit replaced an active view or clear did not undo it")
    shown = await execute("off", records(3) + [active], enabled=False)
    check(checks["off"]["views"] == [False] and slot(shown[4])
          and not checks["off"]["choices"], "new behavior leaked across opt-in")
    shown = await execute("named", records(3) + [active],
                          question=QUESTION + " Preserve the full read of " + journal(2) + ".")
    check(checks["named"]["views"] == [True] and slot(shown[4])
          and "slot = 1408" in original_text(lab.packets[4]), "named body demoted")
    shown = await execute("fresh", records(3) + [active, records(3)[2]])
    check(not slot(shown[4]) and slot(shown[5]), "new read inherited an old demotion")

    # Alter a source on disk after an accepted view, then read its new
    # revision. Restore only the private fixture after inspecting that input.
    path = lab.project / t.PATHS[0]
    old = path.read_bytes()
    def move(_):
        path.write_bytes(old.replace(b"birch", b"cedar"))
        return t.READS[0]

    transitions = []

    def reply():
        body = original_text(lab.latest)
        current = [v for v in ("cedar", "birch") if 'base = "' + v + '"' in body]
        check(len(current) == 1, "ambiguous live source")
        transitions.append(current[0])
        if len(transitions) == 1:
            check(current == ["cedar"] and any(m.get("name") == "read_range_status"
                  and any(r["reason"] == "version_unconfirmed" and r["path"] == t.PATHS[0]
                          for r in json.loads(m["content"])["selected_read_gaps"])
                  for m in lab.latest["messages"]), "missing stale excerpt warning")
            path.write_bytes(old)
        return "The current value is " + current[0] + "."

    for name, selection in [("version", active), ("ranges-version", view())]:
        transitions = []
        try:
            await execute(name, records(3) + [selection, move], answer=reply, enabled=name == "version")
            check(transitions[0] == "cedar" and transitions[-1] == "birch"
                  and lab.rows[name]["answer"] == "The current value is birch.",
                  "review missed the restored file")
            checks[name]["current_values"] = transitions
        finally:
            path.write_bytes(old)
    return checks


async def main(args):
    root = args.output
    root.mkdir(parents=True)
    arms = ["base", "ranges", "one", "mixed"]
    if args.reverse:
        arms.reverse()
    rows = {}
    for arm in arms:
        rows[arm] = []
        for pad, n in SIZES:
            row = await run_case(args.base if arm == "base" else args.binary, args.helper,
                                 root / arm / str(pad), pad, n, arm)
            rows[arm].append(row)
    checks = await guardrails(args.binary, args.helper, root / "guards")
    totals = {}
    for arm, group in rows.items():
        totals[arm] = dict(correct=sum(q["correct"] for q in group),
                           choices=sum(len(q["choices"]) for q in group),
                           shared_lower_bound=sum(sum(k or 0 for k in q["shared_prefix_lower_bounds"]) for q in group),
                           **{k: sum(q[k] for q in group) for k in
                              ("bytes", "closing_bytes", "requests", "tool_changes")})
    check(len({v["requests"] for v in totals.values()}) == 1
          and totals["mixed"]["correct"] == totals["one"]["correct"] == len(SIZES)
          and totals["mixed"]["choices"] > 0,
          "wrong comparison budget or no actual pressure cue")
    data = dict(order=arms, base=digest(args.base), binary=digest(args.binary), rows=rows, totals=totals,
                guards=checks, simulated=True, external_requests=0,
                turns=len(checks)+sum(len(v) for v in rows.values()),
                requests=sum(v["requests"] for v in [*checks.values(), *totals.values()]))
    write_json(root / "WINDOWS.json", data)
    print("Window checks", totals)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "base", "output"):
        cli.add_argument("--" + key, type=Path, required=True)
    cli.add_argument("--reverse", action="store_true")
    asyncio.run(main(cli.parse_args()))
