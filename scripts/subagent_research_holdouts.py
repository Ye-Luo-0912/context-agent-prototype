"""Independent short and long evidence fixtures for the read-only triad."""

from dataclasses import dataclass, replace
import json

from subagent_research_cases import Case


@dataclass(frozen=True)
class Holdout(Case):
    family: str
    length: str
    traces: dict[str, tuple[str, tuple[str, ...]]]

    def review_answer(self):
        answer = json.loads(self.sample_answer())
        answer["review"] = {
            name: {
                "input": self.scenarios[name],
                "branch": branch,
                "lines": [[path, self.rule_start, self.rule_end(path)]
                          for path in evidence],
                "steps": [],
                "fields": {},
            }
            for name, (branch, evidence) in self.traces.items()
        }
        return json.dumps(answer)

    @property
    def rule_start(self):
        if self.length == "short":
            return 1
        return 65

    def rule_end(self, path):
        return len(self.files[path].splitlines())


def fixture(family, entry, files, rows):
    scenarios = {name: arguments for name, arguments, _, _, _ in rows}
    expected = {name: ({"status": status, "handoff": handoff}, paths)
                for name, _, status, handoff, paths in rows}
    traces = {name: (f"The live rules returned {status} and handed off to {handoff}.", paths)
              for name, _, status, handoff, paths in rows}
    # Seed both variants with unambiguous UTF-8 and LF, using the same logic.
    return Holdout(f"{family}-short", entry, files, scenarios, expected, family, "short", traces)


ENTRY = "studio/entry.py"
MEMBERS = "membership/access.py"
SAFETY = "operations/safety.py"
SLOTS = "schedule/slots.py"
STUDIO = fixture("studio", ENTRY + ": decide", {
    ENTRY: (
        "from membership.access import active\n"
        "from operations.safety import safety\n"
        "from schedule.slots import window\n\n"
        "def decide(plan, trained, equipment, slot):\n"
        "    if not active(plan):\n"
        "        return {'status': 'reject', 'handoff': 'membership'}\n"
        "    lane = safety(trained, equipment)\n"
        "    if lane != 'clear':\n"
        "        return {'status': 'hold', 'handoff': lane}\n"
        "    if not window(plan, slot):\n"
        "        return {'status': 'hold', 'handoff': 'scheduler'}\n"
        "    return {'status': 'booked', 'handoff': 'studio'}\n"
    ),
    MEMBERS: (
        "def active(plan):\n"
        "    return plan in {'staff', 'resident', 'guest'}\n"
    ),
    SAFETY: (
        "def safety(trained, equipment):\n"
        "    if equipment == 'laser' and not trained:\n"
        "        return 'training'\n"
        "    if equipment == 'kiln':\n"
        "        return 'technician'\n"
        "    return 'clear'\n"
    ),
    SLOTS: (
        "def window(plan, slot):\n"
        "    if slot == 'night':\n"
        "        return plan in {'staff', 'resident'}\n"
        "    return slot == 'day'\n"
    ),
}, (
    ("expired", ("expired", True, "kiln", "night"), "reject", "membership", (ENTRY, MEMBERS)),
    ("laser-training", ("guest", False, "laser", "day"), "hold", "training", (ENTRY, MEMBERS, SAFETY)),
    ("kiln-escalation", ("staff", True, "kiln", "day"), "hold", "technician", (ENTRY, MEMBERS, SAFETY)),
    ("guest-night", ("guest", True, "laser", "night"), "hold", "scheduler", (ENTRY, MEMBERS, SAFETY, SLOTS)),
    ("resident-night", ("resident", True, "laser", "night"), "booked", "studio", (ENTRY, MEMBERS, SAFETY, SLOTS)),
))

ENTRY = "returns/entry.py"
WINDOW = "warranty/window.py"
INSPECTION = "intake/inspection.py"
CHANNEL = "claims/channel.py"
RETURNS = fixture("returns", ENTRY + ": route", {
    ENTRY: (
        "from warranty.window import eligible\n"
        "from intake.inspection import disposition\n"
        "from claims.channel import destination\n\n"
        "def route(plan, age_days, condition, channel):\n"
        "    if not eligible(plan, age_days):\n"
        "        return {'status': 'closed', 'handoff': 'warranty'}\n"
        "    lane = disposition(condition)\n"
        "    if lane != 'clear':\n"
        "        return {'status': 'hold', 'handoff': lane}\n"
        "    desk = destination(channel)\n"
        "    return {'status': 'accepted' if desk != 'triage' else 'hold', 'handoff': desk}\n"
    ),
    WINDOW: (
        "def eligible(plan, age_days):\n"
        "    cap = {'standard': 30, 'extended': 90}.get(plan)\n"
        "    return cap is not None and 0 <= age_days <= cap\n"
    ),
    INSPECTION: (
        "def disposition(condition):\n"
        "    if condition == 'opened':\n"
        "        return 'inspection'\n"
        "    if condition != 'sealed':\n"
        "        return 'exceptions'\n"
        "    return 'clear'\n"
    ),
    CHANNEL: (
        "def destination(channel):\n"
        "    return {'store': 'frontdesk', 'online': 'postal'}.get(channel, 'triage')\n"
    ),
}, (
    ("day-31", ("standard", 31, "sealed", "online"), "closed", "warranty", (ENTRY, WINDOW)),
    ("day-30", ("standard", 30, "sealed", "online"), "accepted", "postal", (ENTRY, WINDOW, INSPECTION, CHANNEL)),
    ("extended-open", ("extended", 90, "opened", "online"), "hold", "inspection", (ENTRY, WINDOW, INSPECTION)),
    ("unknown-condition", ("standard", 10, "wet", "store"), "hold", "exceptions", (ENTRY, WINDOW, INSPECTION)),
    ("partner", ("extended", 12, "sealed", "partner"), "hold", "triage", (ENTRY, WINDOW, INSPECTION, CHANNEL)),
    ("store", ("standard", 1, "sealed", "store"), "accepted", "frontdesk", (ENTRY, WINDOW, INSPECTION, CHANNEL)),
))


def long_evidence(case):
    files = {}
    for path, source in case.files.items():
        # Historical notes have different wording and must never act as the
        # current rule. Keep paths, real behavior and judge identical.
        previous_notes = "".join(
            f"# Historical training note {i:02d} for {path}: archived example only. "
            "Earlier trials varied default routing, exception priority and fallback lanes.\n"
            for i in range(64)
        )
        files[path] = previous_notes + source
    return replace(case, name=f"{case.family}-long", files=files, length="long")


HOLDOUTS = (STUDIO, long_evidence(STUDIO), RETURNS, long_evidence(RETURNS))