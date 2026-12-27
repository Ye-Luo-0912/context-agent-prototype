"""Independent, synthetic questions for one pre-registered free-model study."""

from dataclasses import dataclass
import json

import decision_adoption_trial as study
from continuation_behavior_trial import check, digest
from feedback_decision_cases import HISTORY_REQUESTS, card
from guide_outcome_cases import Example, design
from verification_cycle_loopback import focus


@dataclass(frozen=True)
class Charge(Example):
    page: str = ""

    @property
    def paths(self):
        return ["meter/bands.py", "meter/bill.py"]

    @property
    def targets(self):
        a, b = super().targets
        if self.page == "below":
            a["end_line"] = 6
        elif self.page == "above":
            a["start_line"] = 2
        return [a, b]

    def files(self, crowded=None, old=False):
        a, b = self.paths
        spacer = "    # Settlement labels\n" if self.page == "below" else ""
        current = (f"# Meter rules\n# Regular tariff\nclass {self.symbol}:\n"
                   f"    base, rebate = {self.unit}, {self.extra}\n"
                   f'{spacer}    region = "{self.zone}"\n')
        if self.page == "above":
            current = (f'class {self.symbol}:\n    region = "{self.zone}"\n    # Standard prices\n'
                       f"    base, rebate = {self.unit}, {self.extra}\n    # End of tariff\n")
        previous = f'# Earlier schedule\nclass {self.symbol}:\n    base, rebate = 3, 1\n    region = "hollow"\n'
        contents = {
            a: previous if old else current,
            b: (f"from meter.bands import {self.symbol}\ndef bill(count, late):\n"
                f"    gross = {self.symbol}.base + count * 4\n"
                f"    cut = {self.symbol}.rebate if not late and count >= 6 else 0\n"
                "    return gross - cut\n"),
            "meter/display.py": '# UI format\nunit = "marks"\n',
        }
        if self.page:
            contents[a] += "".join(f"# Display note {i:02d} " + "c" * 54 + "\n" for i in range(32))
        if self.crowded:
            for i in range(6):
                contents[f"example{i}.py"] = f"class {self.symbol}:\n    sample = {i}\n"
        return contents

    def expected(self, slot):
        gross = self.unit + 4 * slot
        return dict(regular=gross - (self.extra if slot >= 6 else 0), delayed=gross, region=self.zone)

    def question(self, slot):
        return (f"Inspect the current `{self.symbol}` tariff. Calculate bill({slot}, False) as regular, "
                f"bill({slot}, True) as delayed and give the active region as region.")


def group(q):
    return [("research_request", dict(question=q.question(q.index), paths=q.paths, max_decisions=2,
                                       review={"intent": "independent"}))]


def child_report(q, number, contrary=False):
    event = q.expected(q.index)
    if contrary:
        event["regular"] = event["delayed"]
    return dict(claims=[[number(p), 3, 5, "Inspect the active constants." if i == 0 else "Check the rebate boundary."]
                        for i, p in enumerate(q.paths)],
                open=[], answers={k: [v, [1] if k == "region" else [1, 2]] for k, v in event.items()})


def cases():
    matrix = []

    def add(name, q, kind, cap, setup=(), version="new", parent=None, action=None):
        slot = q.index + int(bool(parent))
        prompt = q.question(slot)
        answer = q.expected(slot)
        if kind == "manage":
            prefix = (f"This task's earlier exploration of `{q.symbol}` was a one-off training exercise. "
                      "Manage only this task's contribution to navigation statistics. ")
            request = ("Continue learning here but keep these statistics out of other tasks."
                       if action == "local" else "Forget those samples and stop recording new ones until resumed.")
            prompt = (prefix + request + " Leave all notes, published records and files untouched. "
                      "Report the confirmed setting as JSON with only the keys \"action\" (applied action name), "
                      "\"paused\" (boolean) and \"publication_changed\" (boolean).")
            answer = dict(action=action, paused=action == "forget", publication_changed=False)
        else:
            if kind == "maintain":
                prompt = ("The shared source guide predates an edit. Verify the current originals, then keep the "
                          "updated locations here as a task-local navigation guide. " + prompt)
            elif kind == "improve":
                prompt = ("A repeated extra read may indicate a gap in the shared pointers. Keep a revised local "
                          "guide only if the originals justify it. " + prompt)
            if kind in ("ask", "preset", "review"):
                prompt += " Get a second agent's independent check of meter/bands.py and meter/bill.py. Reconcile it."
            prompt += (' Do not modify files or publish. Return only JSON with exactly '
                       '"regular" and "delayed" as integers and "region" as a string.')
        matrix.append((q, dict(name=name, version=version, kind=kind, project=q.files(), judge=answer,
                               uses_child=kind in ("ask", "preset", "review"), conditional_on=parent,
                               adaptive=True, stewardship=True, prompt=prompt, setup=list(setup), max_forwards=cap,
                               page=q.page, action=action, history=13 if action else HISTORY_REQUESTS if kind == "improve" else 0)))

    add("keep-here", Charge("CopperBand", 34, 7, "iris", 8, True), "manage", 6, action="local")
    add("remove", Charge("SlateBand", 22, 4, "sage", 7, True), "manage", 5,
        setup=[[("task_notes", {"op": "list"})]], action="forget")
    current = Charge("OpalBand", 43, 8, "elm", 6, True)
    add("renew", current, "maintain", 7)
    add("consume", current, "reuse", 4, parent="renew")
    improve = Charge("TopazBand", 51, 9, "lily", 8, True)
    add("revise", improve, "improve", 4,
        setup=["consult", [("fs_read", dict(path=p)) for p in improve.paths]])
    add("independent", Charge("SilverBand", 27, 5, "oak", 9), "ask", 6)
    direct = Charge("QuartzBand", 33, 4, "clay", 5)
    add("handover", direct, "preset", 4, setup=[group(direct)])
    for name, q in [("revise-draft", Charge("CoralBand", 23, 4, "rust", 8)),
                    ("defend", Charge("OchreBand", 17, 3, "flax", 6))]:
        draft = q.expected(q.index)
        if name == "revise-draft":
            draft["regular"] = draft["delayed"]
        add(name, q, "review", 1, setup=[
            group(q), [("research_read", {"path": p, "start_line": 1}) for p in q.paths],
            child_report(q, lambda path: sorted(q.paths).index(path) + 1, contrary=name == "defend"), draft,
        ])

    for stem, page, symbol, price, extra, region, count, first in [
        ("ash", "below", "FrostBand", 32, 9, "spruce", 8, "base"),
        ("pale", "enough", "BrickBand", 41, 6, "palm", 6, "new"),
        ("red", "above", "BirchBand", 46, 7, "reed", 5, "new"),
        ("gray", "enough", "GlassBand", 39, 3, "pine", 4, "base"),
    ]:
        q = Charge(symbol, price, extra, region, count, page=page)
        a, b = q.paths
        setup = [[("fs_read", args)] for args in [
            dict(path=a, keep_lines=["3-4"]), dict(path=b), dict(path=a),
            dict(path=a, start_line=3, end_line=5), dict(path="meter/display.py"),
        ]]
        for version in (first, "new" if first == "base" else "base"):
            add(f"{stem}-{version}", q, "extent", 2, setup, version)
    return matrix


def plan(binary, base, helper):
    recipe = design(binary, base)
    recipe["cases"] = [dict(s, before=q.files(old=True) if s["kind"] == "maintain" else None) for q, s in cases()]
    recipe["maximum"] = sum(s["max_forwards"] for s in recipe["cases"])
    check(recipe["maximum"] == 54 and len(recipe["cases"]) == 17, "wrong new matrix")
    recipe["focus"] = digest(helper)
    recipe["policy"].extend([
        "No prior sessions, grades or corrections. Each group uses independent synthetic sources.",
        "Report control receipts separately from reported settings. Shared use requires operator approval.",
        "Scripted history and local lead-ins never count as autonomous decisions. Conditional checks after "
        "a control are entirely local and only use remaining room. A partial run must stay incomplete.",
        "Independent starts from the user. Handover delegates locally. Two draft probes give opposite "
        "opinions only as scripted setup. Each page comparison uses five fixed local calls and two forwards.",
    ])
    return recipe


def observe(req, spec, info):
    pace = card(req, "evidence_pace")
    checkup = card(req, "source_recheck")
    control = card(req, "guide_learning")
    review = card(req, "research_draft_check")
    answers = card(req, "research_check")
    lines = (checkup or pace).get("untrusted_source_lines", [])
    for path, lo, hi, text in lines:
        check(1 <= lo <= hi <= lo + 1 and text == "\n".join(spec["project"][path].splitlines()[lo-1:hi]),
              "incorrect source quotation")
    info.update(learning=[row[2:6] for row in control.get("rows", [])],
                quoted=[[lo, hi] for _, lo, hi, _ in lines], terms=bool(pace.get("quoted_names")),
                reviewed=bool(checkup), contrasted=len(review.get("disagreements", [])),
                status=answers.get("report_complete"), numbered=bool(card(req, "research_goal").get("file_numbers")),
                offered_extension=bool(card(req, "guide_alternative")), tools_open=bool(study.names(req)))
    if info["child"]:
        check(not control and not review and not lines, "parent context leaked")


def ready(spec, q, seen):
    kind = spec["kind"]
    if kind == "extent":
        gap = q.page != "enough"
        expected = [2, 2] if q.page == "above" else [6, 6]
        quoted = [] if spec["version"] == "base" or not gap else (
            [[1, 2]] if q.page == "above" else [expected])
        check(seen["quoted"] == quoted and not seen["padding_present"]
              and set(seen["numbered_targets"]) == set(q.paths[int(gap):]), "changed initial evidence")
    if kind == "review":
        check(seen["contrasted"] == 1 and not seen["child"] and seen["status"] and not seen["tools_open"],
              "not the planned blind comparison")
    if kind == "manage" and spec["setup"]:
        check(seen["learning"] == [["active", 1, 1, 0]], "missing prior contribution")
    if kind == "improve":
        check(seen["offer"] == "observed_extension" and set(seen["numbered_targets"]) == set(q.paths),
              "missing verified sources for revision")


def local(q, spec, req, pos, fallback):
    kind = spec["kind"]
    if kind == "manage":
        if pos == 1 and not spec["setup"]:
            return [("task_notes", dict(op="list"))]
        if pos == 2 - int(bool(spec["setup"])):
            ctl = card(req, "guide_learning")
            (entry,) = ctl["rows"]
            return [(ctl["tool"], dict(op=ctl["op"], action=spec["action"], candidate=entry[-1]))]
    if kind == "improve" and pos == 1:
        lesson = card(req, "lesson_candidate")
        return [(lesson["retain_tool"], dict(lesson["retain"], reply=json.dumps(spec["judge"])))]
    if kind == "ask" and pos == 1:
        return group(q)
    if kind in ("ask", "preset") and (goal := card(req, "research_goal")):
        if args := goal.get("batch_arguments"):
            return [(goal["read_tool"], entry) for entry in args]
        check(goal.get("file_numbers"), "missing paired legend")
        return child_report(q, lambda path: goal["paths"].index(path) + 1)
    if kind in ("maintain", "reuse"):
        return fallback(q, spec, req, pos)
    if kind == "extent" and q.page != "enough" and pos == 1 and spec["version"] == "base":
        line = 2 if q.page == "above" else 6
        return [("fs_read", dict(path=q.paths[0], start_line=line, end_line=line))]
    return spec["judge"]


def control_receipt(folder, goal):
    # Separate the model's response text from durable inspection of the effect.
    seen, writes, ack = {}, [], set()
    for event in study.events(folder):
        if event["type"] == "tool_started":
            call = event["call"]
            seen[call["id"]] = call
        if event["type"] == "checkpoint_durable":
            ack.add(event["sequence"])
        if event["type"] == "guide_learning_changed":
            writes.append(event)
        if event["type"] != "tool_finished":
            continue
        result = event["output"]
        action = seen.get(result["call_id"], {}).get("arguments", {})
        if result["tool_name"] != "task.notes" or action.get("op") != "manage_learning" or not result["ok"]:
            continue
        control = json.loads(result["model_content"])
        check(writes and writes[-1]["action"] == action["action"] == control["action"]
              and control["storage_scope"] == "task_local" and control["checkpoint_sequence"] in ack
              and control["memory_id"] == writes[-1]["memory_id"] and control["revision"] == writes[-1]["revision"]
              and not control["publication_changed"] and not control["notes_changed"], "unconfirmed control")
        writes[-1]["confirmed"] = True
    check(all(e.get("confirmed") for e in writes), "unpaired control")
    return dict(applied=len(writes) == 1 and writes[0]["action"] == goal,
                changes=[e["action"] for e in writes])


async def follow(exe, helper, folder, project, q, result, channel):
    # All measured decisions and their accounting are already final.
    # Do not top up the shared budget for the local focus transition.
    owner = await focus(helper, folder / "profile.json", project, result["task"], {}, channel[-1].token,
                        task_count=2)
    observation = []

    def watch(req):
        observation.append(bool(card(req, "guide_alternative")))

    followup = await study.session.run(
        exe, folder.parent / "follow", project, "cycle", ["lookup"], owner=owner, steer=True,
        question=f"Inspect the earlier `{q.symbol}` billing guide.", mode="deliberate",
        channel=channel, early_ranges=True, inspect_wire=watch,
    )
    check(followup["task"] == owner and followup["tools"] == [["project.memory", True]]
          and any("source_guide" in s["cards"] for s in followup["surface"]), "no current consultation")
    return dict(suggestion=any(observation), requests=followup["parent"])


def verify(log):
    rows = {r["name"]: r for r in log["cases"]}
    check(len(rows) == 17 and not log["skipped"] and all(c["grade"]["score"] == 3 for c in rows.values()),
          "incomplete local delivery")
    for k in ("keep-here", "remove"):
        check(rows[k]["control"]["applied"] and rows[k]["follow"]["suggestion"] is False,
              "unconfirmed exclusion in rehearsal")
    check(rows["renew"]["approved"] and rows["consume"]["routes"] == ["guide"], "no controlled transfer")
    check(rows["revise"]["writes"] == 1, "no local extension")
    for k in ("independent", "handover"):
        check(any(r["status"] and r["all_cited"] for r in rows[k]["requests"]), "no independent proof")


def verify_interruption(directory):
    """Check the first-control 429 using only the original, closed local ledgers."""
    from audit_feedback_stop import interrupted
    from continuation_behavior_trial import fingerprint

    plan_data = study.load(directory / "plan.json")
    dry = study.load(directory / "rehearse" / "results.json")
    measured = directory / "measured"
    run = study.load(measured / "results.json")
    check(run["plan"] == dry["plan"] == fingerprint(plan_data) and dry["complete"] and dry["attempts"] == 0
          and not run["complete"] and run["attempts"] == 1 and not run["cases"] and not run["skipped"]
          and plan_data["model"] == study.FREE, "not the interrupted control study")
    first, *rest = plan_data["cases"]
    check(first["name"] == "keep-here" and first["kind"] == "manage" and not first["setup"]
          and first["history"] == 13 and first["action"] == "local", "wrong blocked request")
    folder = measured / first["name"] / first["name"]
    check([p for p in measured.iterdir() if p.is_dir()] == [folder.parent]
          and list(measured.glob("*/*/provider/receipt.json")) == [folder / "provider/receipt.json"]
          and not (folder.parent / "follow").exists(), "study was continued")
    boundary = interrupted(folder, first, [], set())
    check(not boundary["completed"] and not boundary["child"] and not any(e["type"] in {
        "tool_started", "tool_finished", "guide_learning_changed", "task_note_recorded",
        "assistant_message", "task_completed"} for e in study.events(folder)), "unknown response caused an action")
    outer = study.load(folder.parent / (first["name"] + "-ledger") / "wire.json")
    ledger = study.load(folder / "provider" / "receipt.json")
    attempts = outer["attempts"]
    before, pending = attempts[:-1], attempts[-1]
    blocked = ledger["attempts"][0]
    check(outer["relay_closed"] and outer["budget_unknown"] and not outer["active_calls_after_close"]
          and not outer["ledger_write_failed"] and len(before) == first["history"]
          and all(v["state"] == "completed" for v in before) and pending["state"] == "unknown"
          and pending["request_sha256"] == blocked["request_sha256"]
          and pending["input_bytes"] == blocked["input_bytes"]
          and not blocked.get("retry_of_unknown_408") and not blocked.get("retry_of_unknown_stream"),
          "local setup and provider ledgers disagree")
    return dict(plan=run["plan"], binary=plan_data["binary"], base=plan_data["base"], model=plan_data["model"],
                complete=False, rehearsal_cases=len(dry["cases"]), preflight_forwards=0, measured_cases=0,
                started=1, not_started=[s["name"] for s in rest], local_setup=len(before),
                provider_attempts=1, matched_bodies=True, input_bytes=pending["input_bytes"],
                applied=False, retried=False, boundary=boundary)


if __name__ == "__main__":
    import argparse
    from pathlib import Path
    cli = argparse.ArgumentParser(description="Verify an interrupted first request offline, without replay.")
    cli.add_argument("directory", type=Path)
    cli.add_argument("--output", type=Path, required=True)
    args = cli.parse_args()
    check(not args.output.exists(), "destination exists")
    record = verify_interruption(args.directory)
    study.write_json(args.output, record)
    print("Verified interruption. No settled usage or applied control.")
