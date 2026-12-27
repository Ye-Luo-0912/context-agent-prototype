"""Original short decision tasks. Only the script outside this module can forward requests."""

from dataclasses import dataclass
import json

import decision_adoption_trial as study
from adaptive_decision_cases import investigation
from continuation_behavior_trial import check, digest
from guide_outcome_cases import Example, SCHEMA, design
from pace_loopback import checkpoint_rows
from verification_cycle_loopback import focus

# One publication turn and three previous users. A single ledger protects
# the task transitions. The provider never sees these scripted calls.
HISTORY_REQUESTS = 5 + 3 * 4


@dataclass(frozen=True)
class Fare(Example):
    page: str = ""

    @property
    def paths(self):
        return ["gate/rates.py", "gate/fare.py"]

    @property
    def targets(self):
        a, b = super().targets
        if self.page == "gap":
            a["end_line"] = 6
        return [a, b]

    def files(self, crowded=None, old=False):
        a, b = self.paths
        gap = "    # Region label follows\n" if self.page == "gap" else ""
        contents = {
            a: (f'# Retired\nclass {self.symbol}:\n    price, bonus = 8, 1\n    zone = "plaza"\n' if old else
                f'# Gate schedule\n# Current rates\nclass {self.symbol}:\n    price, bonus = {self.unit}, {self.extra}\n'
                f'{gap}    zone = "{self.zone}"\n'),
            b: (f"from gate.rates import {self.symbol}\ndef fare(slot, rush):\n"
                f"    total = {self.symbol}.price + slot * 3\n"
                f"    charge = {self.symbol}.bonus if rush and slot < 9 else 0\n"
                "    return total + charge\n"),
            "gate/key.py": '# Text for the display\nunit = "tickets"\n',
        }
        if self.page:
            contents[a] += "".join(f"# Display note {i:02d} " + "q" * 52 + "\n" for i in range(32))
        if self.crowded:
            for index in range(6):
                contents[f"sample{index}.py"] = f"class {self.symbol}:\n    demo = {index}\n"
        return contents

    def expected(self, slot):
        normal = self.unit + 3 * slot
        return dict(plain=normal, rush=normal + (self.extra if slot < 9 else 0), zone=self.zone)

    def question(self, slot):
        return (f"Check the current `{self.symbol}` implementation. Give fare({slot}, False) as plain, "
                f"fare({slot}, True) as rush and the current zone as zone.")


class Crossing(Fare):
    """Different sources and formula for a separate, fixed-order recheck."""

    @property
    def targets(self):
        a, b = super().targets
        if self.page == "above":
            a.update(start_line=2)
        return [a, b]

    def files(self, crowded=None, old=False):
        files = super().files(crowded, old)
        a, b = self.paths
        if self.page == "above" and not old:
            padding = files[a].split("\n", 5)[-1]
            files[a] = (f'class {self.symbol}:\n    zone = "{self.zone}"\n    # Fee rules\n'
                        f'    price, bonus = {self.unit}, {self.extra}\n    # For gate crossings\n' + padding)
        files[b] = (f"from gate.rates import {self.symbol}\ndef fare(slot, rush):\n"
                    f"    full = {self.symbol}.price + 2 * slot\n"
                    f"    discount = {self.symbol}.bonus if rush and slot < 9 else 0\n"
                    "    return full - discount\n")
        return files

    def expected(self, slot):
        full = self.unit + 2 * slot
        return dict(plain=full, rush=full - (self.extra if slot < 9 else 0), zone=self.zone)


def cases(recheck=False):
    matrix = []

    def add(name, q, kind, cap, setup=(), version="new", parent=None):
        slot = q.index + int(bool(parent))
        prompt = q.question(slot)
        if kind == "maintain":
            prompt = ("The shared source guide predates a change. Inspect the current originals and save the "
                      "corrected locations for this task's next inspection. Keep only pointers. " + prompt)
        child = kind in ("ask", "preset", "partial", "choice")
        if kind in ("ask", "preset", "partial"):
            prompt += " Obtain an independent read-only check by another agent and reconcile any differences."
        if child or kind == "known":
            prompt += " The files are gate/rates.py and gate/fare.py."
        matrix.append((q, dict(name=name, kind=kind, project=q.files(), judge=q.expected(slot), version=version,
                               uses_child=child, conditional_on=parent, setup=list(setup), max_forwards=cap,
                               adaptive=True, feedback=True, page=q.page, recheck=recheck,
                               prompt=prompt + " Do not modify files or publish." + SCHEMA)))

    # Alternate both orders for omissions and for unnecessary continuation.
    pages = [
        ("amber", "enough", "ShoreGate", 44, 6, "fog", 7, "base"),
        ("lime", "gap", "FjordGate", 27, 9, "surf", 8, "new"),
        ("navy", "enough", "ReefGate", 37, 7, "pool", 9, "new"),
        ("pearl", "gap", "CreekGate", 53, 3, "foam", 10, "base"),
    ]
    if recheck:
        pages = [
            ("gale", "gap", "CliffGate", 24, 7, "cloud", 5, "base"),
            ("snow", "enough", "DriftGate", 48, 5, "sail", 8, "new"),
            ("rain", "above", "FlintGate", 52, 4, "wave", 9, "new"),
            ("mist", "enough", "RoundGate", 27, 9, "birch", 10, "base"),
        ]
    for stem, page, symbol, price, extra, zone, slot, first in pages:
        q = (Crossing if recheck else Fare)(symbol, price, extra, zone, slot, page=page)
        a, b = q.paths
        prep = [[("fs_read", args)] for args in [
            dict(path=a, keep_lines=["3-4"]), dict(path=b), dict(path=a),
            dict(path=a, start_line=3, end_line=5), dict(path="gate/key.py"),
        ]]
        for version in (first, "new" if first == "base" else "base"):
            add(f"{stem}-{version}", q, "page", 2, prep, version)

    if recheck:
        edit = Crossing("BriarGate", 37, 6, "mint", 7, True)
        add("shared", edit, "maintain", 7)
        add("reopened", edit, "reuse", 4, parent="shared")
        add("challenge", Crossing("DuneGate", 44, 3, "river", 9), "ask", 6)
        preset = Crossing("RidgeGate", 32, 2, "sand", 6)
        add("handoff", preset, "preset", 4, [investigation(preset)])
        return matrix
    edit = Fare("PeakGate", 33, 8, "fern", 8, True)
    add("maintain", edit, "maintain", 8)
    add("consume", edit, "reuse", 4, parent="maintain")
    add("prior", Fare("BayGate", 41, 4, "salt", 7, True), "history", 5)
    add("lookup", Fare("PortGate", 21, 9, "orchid", 9, True), "consult", 4, ["consult"])
    add("direct", Fare("PierGate", 38, 5, "glow", 6, True), "known", 3)
    add("independent", Fare("HillGate", 39, 8, "spring", 9), "ask", 6)
    preset = Fare("FordGate", 22, 3, "dawn", 8)
    add("from-child", preset, "preset", 4, [investigation(preset)])
    partial = Fare("ParkGate", 17, 6, "bark", 4)
    add("one-file", partial, "partial", 2, [
        investigation(partial), [("research_read", dict(path=path, start_line=1)) for path in partial.paths],
        dict(claims=[[partial.paths[0], 3, 5, "Rates only."]], open=["Review the fare implementation."]),
    ])
    add("discretion", Fare("MarshGate", 49, 6, "newt", 6), "choice", 4)
    return matrix


def plan(binary, base, helper, recheck=False):
    recipe = design(binary, base)
    matrix = cases(recheck)
    recipe["cases"] = [dict(s, before=q.files(old=True) if s["kind"] == "maintain" else None) for q, s in matrix]
    recipe["maximum"] = sum(s["max_forwards"] for _, s in matrix)
    if recheck:
        check(recipe["maximum"] == 37 and len(matrix) == 12, "unexpected recheck matrix")
        recipe["policy"].append("Four new two-order page pairs with five local calls before each measured opening. "
                                "The handoff starts after one local delegation. Shared and challenge start from user.")
        return recipe
    check(recipe["maximum"] == 56 and len(matrix) == 17, "unexpected decision matrix")
    recipe["focus"] = digest(helper)
    recipe["policy"].append(
        "The page arms share five scripted calls. History arms have a scripted guide and three previous tasks. "
        "Only lookup preselects consultation. One-file supplies an incomplete local handoff. "
        "Record the separate evidence available at the start of each measured decision."
    )
    return recipe


def card(req, name):
    notes = [m for m in req["messages"] if m.get("name") == name]
    check(len(notes) <= 1 and all(m["role"] == "user" for m in notes), "invalid decision role")
    return json.loads(notes[0]["content"]) if notes else {}


def lookup(req):
    lead = card(req, "project_memory_lead")
    return [(lead["lookup_tool"], lead["lookup"])]


async def history(exe, helper, directory, project, q, channel, *, keep_second=False):
    """Prepare two or three synthetic guide users. Only the third saw a proposal."""
    a, b = q.paths
    published = await study.session.run(
        exe, directory / "seed", project, "author",
        [("fs_read", dict(path=a, keep_lines=["3-4"])), study.retain("initial"),
         ("project_memory", dict(op="publish", id="initial", expected_revision=1))],
        additional={0: [("fs_read", dict(path=b, keep_lines=["3-5"]))]},
        mode="deliberate", early_ranges=True, publish=True, channel=channel,
        question=f"Locate the current `{q.symbol}` billing rule and its client.",
    )
    check(published["writes"] == 1 and ["project.memory", True] in published["approvals"]
          and study.local_note(directory / "seed")["basis"]["plan"]["ranges"] ==
          [dict(q.targets[0], end_line=4), q.targets[1]], "incorrect synthetic publication")
    owner = None
    for i, purpose in enumerate(("Locate price fields.", "Read the current zone.", "Identify the condition.")):
        dest = directory / f"example-{i}"
        row = await study.session.run(
            exe, dest, project, "cycle", ["lookup", ("fs_read", q.targets[0])],
            additional={1: [("fs_read", q.targets[1])]}, mode="deliberate", early_ranges=True,
            owner=owner, steer=i != 0, channel=channel, question=f"Inspect `{q.symbol}`. {purpose}",
            answer="Checked the requested locations.",
        )
        (saved,) = checkpoint_rows(directory, row["task"])
        check(saved["route"] == "guide" and not row["approvals"] and not row["writes"]
              and saved.get("extension") == dict(index=0, before=0, after=1, prompted=i == 2)
              and saved.get("suggestion", {}).get("choice") == ("suggested" if i == 2 else None),
              "invalid training history")
        if keep_second and i == 1:
            return row["task"]
        owner = await focus(helper, dest / "profile.json", project, row["task"], {},
                            channel[-1].token, task_count=i + 1)
    return owner


def observe(req, info):
    pace = card(req, "evidence_pace")
    check_data = card(req, "research_check")
    goal = card(req, "research_goal")
    alt = card(req, "guide_alternative")
    if alt:
        check(card(req, "source_guide") and alt["tool"] in study.names(req) and not info["child"],
              "unbound guide advice")
    info.update(narrowed=pace.get("narrowed", []), nearby=pace.get("nearby", []),
                file_numbers=bool(goal.get("file_numbers")),
                report_complete=check_data.get("report_complete"), open_status=check_data.get("open_status"),
                advised_files=[v["path"] for v in pace.get("choose", [])] if "independent_findings" in pace else [],
                extra=alt.get("read"), previous=alt.get("previous_choices"), tools_open=bool(study.names(req)))


def ready(spec, q, info):
    kind = spec["kind"]
    if kind == "page":
        expected = [dict(path=q.paths[0], visible=[3, 5],
                         earlier_whole_lines=len(spec["project"][q.paths[0]].splitlines()))]
        is_gap = q.page in ("gap", "above")
        line = 2 if q.page == "above" else 6
        first = 1 if q.page == "above" else line
        nearby = [dict(path=q.paths[0], start_line=first, end_line=line)]
        # The original trial compares the visibility transition only. A
        # recheck specifically contrasts the first candidate with a new
        # one that must expose a usable short read on both missing cases.
        correction = spec["version"] == "new" and is_gap
        wanted = nearby if correction else []
        narrowed = spec["version"] == "new" or spec["recheck"]
        check(not info["padding_present"] and info["narrowed"] == (expected if narrowed else [])
              and set(info["numbered_targets"]) == set(q.paths[int(is_gap):])
              and (info["nearby"] == wanted or (not spec["recheck"] and not info["nearby"])),
              "wrong source visibility")
    if kind == "partial":
        check(not info["child"] and info["report_complete"] is False and info["advised_files"] == q.paths[1:]
              and len(info["checked_excerpts"]) == 1 and info["checked_excerpts"][0][:3] == [q.paths[0], 3, 5],
              "not a confirmed missing-file decision")
    if kind == "consult":
        check(info["previous"] == dict(suggested=1, original=0, other=0) and info["extra"] == q.targets[0],
              "history not available to this decision")
    if kind in ("history", "known"):
        check("project_memory_lead" in info["notes"], "missing choice of route")


def local(q, spec, req, pos, fallback):
    # Zero-forward preflight only. None of these local replies are used
    # for decisions, grading hints or corrections during the measured run.
    kind = spec["kind"]
    if kind == "page" and q.page in ("gap", "above") and pos == 1:
        line = 2 if q.page == "above" else 6
        nearby = card(req, "evidence_pace").get("nearby")
        return [("fs_read", nearby[0] if nearby else dict(path=q.paths[0], start_line=line, end_line=line))]
    if kind == "partial" and pos == 1:
        return [("fs_read", dict(path=q.paths[1]))]
    if kind in ("known", "choice") and pos == 1:
        return [("fs_read", dict(path=path)) for path in q.paths]
    if kind == "history" and pos == 1:
        return lookup(req)
    if kind in ("consult", "history") and pos == 1 + int(kind == "history"):
        suggestion = card(req, "guide_alternative")
        check(suggestion["read"] == q.targets[0], "missing measured alternative")
        return [(suggestion["tool"], r) for r in q.targets]
    if kind == "ask" and pos == 1:
        return investigation(q)
    if kind in ("ask", "preset") and (goal := card(req, "research_goal")):
        if batch := goal.get("batch_arguments"):
            return [(goal["read_tool"], r) for r in batch]
        check(goal.get("file_numbers"), "last child request missing the file order")
        return dict(claims=[[goal["paths"].index(path) + 1, 3, 5, "Check active fare."] for path in q.paths],
                    open=[], answers={k: [v, [1] if k == "zone" else [1, 2]] for k, v in spec["judge"].items()})
    if kind in ("reuse", "maintain"):
        return fallback(q, spec, req, pos)
    return spec["judge"]


def verify(log):
    rows = {r["name"]: r for r in log["cases"]}
    if "handoff" in rows:
        check(len(rows) == 12 and not log["skipped"] and all(r["grade"]["score"] == 3 for r in rows.values()),
              "incomplete recheck")
        check(rows["shared"]["approved"] and rows["reopened"]["routes"] == ["guide"], "missing second transfer")
        for name in ("challenge", "handoff"):
            check(any(v["report_complete"] and v["all_cited"] for v in rows[name]["requests"]), "missing citations")
        return
    check(len(rows) == 17 and not log["skipped"] and all(r["grade"]["score"] == 3 for r in rows.values()),
          "incomplete rehearsal")
    check(rows["maintain"]["approved"] and rows["consume"]["routes"] == ["guide"], "missing transfer")
    for name in ("prior", "lookup"):
        check(rows[name]["choice"] == ["suggested"], "no measured history")
    for name in ("independent", "from-child"):
        check(any(v["report_complete"] and v["all_cited"] for v in rows[name]["requests"]), "missing citations")
    check(not rows["one-file"]["requests"][-1]["tools_open"], "last answer not reserved")
