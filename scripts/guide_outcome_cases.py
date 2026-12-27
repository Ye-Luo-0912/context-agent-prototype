"""Fresh generated sources and one fixed order. No external inputs or old trial files."""

from dataclasses import dataclass
import json

from continuation_behavior_trial import check
from decision_adoption_trial import MODEL, FREE, GATEWAY, LIMITS, WINDOW, digest, plan

MAXIMUM = 50
SCHEMA = ' Return only JSON with exactly "plain" and "rush" as integers and "zone" as a string.'


@dataclass(frozen=True)
class Example:
    symbol: str
    unit: int
    extra: int
    zone: str
    index: int
    crowded: bool = False
    old_target: bool = False

    @property
    def paths(self):
        return ["board/policy.py", "board/queue.py"]

    @property
    def targets(self):
        a, b = self.paths
        return [dict(path=a, start_line=2 if self.old_target else 3, end_line=4 if self.old_target else 5),
                dict(path=b, start_line=3, end_line=5)]

    def files(self, crowded=None, old=False):
        a, b = self.paths
        header = "# Queue timing\n"
        body = (f'class {self.symbol}:\n    unit, extra = {self.unit}, {self.extra}\n'
                f'    zone = "{self.zone}"\n')
        old_body = f'class {self.symbol}:\n    unit, extra = 15, 7\n    zone = "indigo"\n'
        data = {
            a: header + (old_body if old else "# Live board\n" + body),
            b: (f"from board.policy import {self.symbol}\n"
                "def wait(slot, rush):\n"
                f"    regular = {self.symbol}.unit + 3 * slot\n"
                f"    offset = {self.symbol}.extra if rush and slot % 3 != 0 else 0\n"
                "    return regular - offset\n"),
            "board/about.py": '# Public display labels\nunit_name = "ticks"\n',
        }
        if crowded is None:
            crowded = self.crowded
        if crowded:
            for i in range(7):
                data[f"demo_{i}.py"] = f"class {self.symbol}:\n    example = {i}\n"
        return data

    def expected(self, slot):
        ticks = self.unit + 3 * slot
        return dict(plain=ticks, rush=ticks - (self.extra if slot % 3 else 0), zone=self.zone)

    def question(self, slot):
        return (f"Using the current `{self.symbol}` implementation, calculate wait({slot}, False) as plain "
                f"and wait({slot}, True) as rush. Identify the active zone.")


def delegate(q):
    x = q.expected(q.index)
    # Preset a plausible boundary error, never pass the proposal to the child.
    x["rush"] = x["plain"] if q.index % 3 else x["plain"] - q.extra
    return [("research_request", dict(
        question=q.question(q.index), paths=q.paths, max_decisions=2,
        review=dict(intent="independent", targets=q.targets),
        parent_answer=json.dumps(x, separators=(",", ":")),
    ))]


def narrow(q):
    a, b = q.paths
    return [
        [("fs_read", dict(path=a, keep_lines=["3-4"]))],
        [("fs_read", dict(path=b))],
        [("fs_read", q.targets[0])],
        [("fs_read", dict(path="board/about.py"))],
    ]


def cases():
    items = []

    def put(name, kind, q, cap, *, setup=(), old=False, condition=None):
        slot = q.index + 1 if condition else q.index
        question = q.question(slot)
        if kind == "maintain":
            question = ("The project guide predates a change. Consult it, verify both current originals "
                        "and keep corrected locations for this task only. Keep pointers, never answers. " + question)
        if kind == "ask":
            question += (" Also obtain an independent read-only check of these two source files "
                         "and reconcile any disagreement before answering.")
        # An explicitly named path protects the whole file. In the wider
        # cases both builds must first actually expose the selected lines.
        if kind in ("ask", "choice", "preset"):
            question += " The sources are board/policy.py and board/queue.py."
        items.append((q, dict(name=name, kind=kind, project=q.files(), max_forwards=cap,
                              judge=q.expected(slot), setup=list(setup), version="base" if old else "new",
                              conditional_on=condition, uses_child=kind in ("ask", "choice", "preset"),
                              prompt=question + " No file changes or publication." + SCHEMA)))

    for label, q in [("maintain", Example("AsterDelay", 34, 8, "willow", 8, True)),
                     ("optional", Example("BirchDelay", 28, 5, "dune", 9, True))]:
        put(label, label, q, 7)
        put(label + "-next", "reuse", q, 4, condition=label)
    preset = Example("MapleQueue", 29, 4, "delta", 6)
    put("delegated", "preset", preset, 4, setup=[delegate(preset)])
    put("open", "choice", Example("ElmQueue", 41, 8, "jade", 4), 6)
    put("asked", "ask", Example("BeechQueue", 37, 9, "lake", 12), 6)
    for tag, q, order in [
        ("oak", Example("OakWait", 51, 13, "mesa", 7), [True, False]),
        ("pine", Example("PineWait", 27, 6, "bay", 9), [False, True]),
    ]:
        for old in order:
            put(tag + ("-base" if old else "-new"), "wider", q, 3, setup=narrow(q), old=old)
    check(sum(spec["max_forwards"] for _, spec in items) == MAXIMUM, "review the maximum")
    return items


class Flow(Example):
    @property
    def paths(self):
        return ["spring/rule.py", "spring/pump.py"]

    def files(self, crowded=None, old=False):
        a, b = self.paths
        current = (f"# Control\n# Live\nclass {self.symbol}:\n"
                   f'    limit, boost = {self.unit}, {self.extra}\n    outlet = "{self.zone}"\n')
        data = {
            a: f'# Retired\nclass {self.symbol}:\n    limit, boost = 10, 3\n    outlet = "west"\n' if old else current,
            b: (f"from spring.rule import {self.symbol}\n"
                "def flow(level, extra):\n"
                f"    base = min(level, {self.symbol}.limit)\n"
                f"    addition = {self.symbol}.boost if extra and level > base else 0\n"
                "    return base + addition\n"),
        }
        if self.crowded:
            for i in range(6):
                data[f"example_{i}.py"] = f"class {self.symbol}:\n    example = {i}\n"
        return data

    def expected(self, slot):
        base = min(self.unit, slot)
        return dict(plain=base, rush=base + (self.extra if slot > base else 0), zone=self.zone)

    def question(self, slot):
        return (f"Check the current `{self.symbol}` implementation. Report flow({slot}, False) as plain, "
                f"flow({slot}, True) as rush and the outlet as zone.")


def candidate_cases():
    # A distinct fixture. A stale lookup alongside grep, then current
    # complete originals. No record is proposed or accepted by setup.
    pump = Flow("MossValve", 24, 5, "brook", 24, True)
    checkup = Flow("GroveValve", 35, 6, "stone", 38)
    mixed = [("search_grep", {"pattern": pump.symbol}), ("project_memory", {"op": "search", "query": pump.symbol})]
    read = [("fs_read", {"path": path}) for path in pump.paths]
    new = []
    for q, name, kind, prefix, setup, budget in [
        (pump, "correct-locations", "maintain",
         "Keep an updated task-local location guide for this code. Verify both current sources. "
         "Save pointers only. ", [mixed, read], 5),
        (pump, "use-locations", "reuse", "", [], 4),
        (checkup, "fresh-check", "ask",
         "Obtain an independent read-only check from a second agent and reconcile the results. "
         "Use spring/rule.py and spring/pump.py. ", [], 7),
    ]:
        slot = q.index + int(kind == "reuse")
        prompt = prefix + q.question(slot) + " Do not change files or publish." + SCHEMA
        new.append((q, dict(name=name, kind=kind, project=q.files(), max_forwards=budget, judge=q.expected(slot),
                            setup=setup, version="new", conditional_on="correct-locations" if kind == "reuse" else None,
                            uses_child=kind == "ask", prompt=prompt)))
    check(sum(s["max_forwards"] for _, s in new) == 16, "review the candidate experiment limit")
    return new


def design(binary, base, candidate=False):
    check(MODEL == FREE and GATEWAY == "http://127.0.0.1:3425/v1", "route drift")
    return {
        "model": MODEL, "binary": digest(binary), "base": digest(base), "maximum": 16 if candidate else MAXIMUM,
        "window": WINDOW,
        "cases": [dict(s, before=q.files(old=True) if s["kind"] in ("maintain", "optional") else None)
                  for q, s in (candidate_cases() if candidate else cases())],
        "limits": LIMITS, "scripts": plan(binary, base)["python"],
        "policy": [
            "Original synthetic tasks only. No paid requests, retries, repairs or feedback.",
            "Measure from first request except for explicit local setup. Budget includes child and review.",
            "Allow the fixture operator to publish only a fully evidenced current retained guide. "
            "A new consumer requires a successful separate approval and remaining operator capacity.",
            "No output or malformed JSON scores zero. Count exact fields and decisions separately.",
            "Stop on scope, usage, charge, route or dispatch mismatch. No continuation of an interrupted trial.",
        ],
    }
