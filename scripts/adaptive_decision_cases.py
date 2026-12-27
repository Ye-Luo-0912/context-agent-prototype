"""Fresh evidence-window, guide-choice and delegation cases for the free trial driver."""

from dataclasses import dataclass
import json

from continuation_behavior_trial import check
from guide_outcome_cases import Example, SCHEMA, design

LIMIT = 56


@dataclass(frozen=True)
class Pickup(Example):
    padded: bool = False

    @property
    def paths(self):
        return ["pickup/limits.py", "pickup/route.py"]

    def files(self, crowded=None, old=False):
        a, b = self.paths
        live = (f"# Delivery\n# Current contract\nclass {self.symbol}:\n"
                f'    unit, extra = {self.unit}, {self.extra}\n    zone = "{self.zone}"\n')
        previous = f'# History\nclass {self.symbol}:\n    unit, extra = 17, 4\n    zone = "rose"\n'
        contents = {
            a: previous if old else live,
            b: (f"from pickup.limits import {self.symbol}\n"
                "def ticks(size, rush):\n"
                f"    total = {self.symbol}.unit + 2 * size\n"
                f"    adjustment = {self.symbol}.extra if rush and size < 9 else 0\n"
                "    return total - adjustment\n"),
            "pickup/about.py": '# Display metadata\nunit_name = "ticks"\n',
        }
        if self.crowded:
            for index in range(6):
                contents[f"example{index}.py"] = f"class {self.symbol}:\n    example = {index}\n"
        if self.padded:
            contents[a] += "".join(f"# Display note {i:02d} " + "x" * 55 + "\n" for i in range(32))
        return contents

    def expected(self, slot):
        normal = self.unit + 2 * slot
        return dict(plain=normal, rush=normal - int(slot < 9) * self.extra, zone=self.zone)

    def question(self, slot):
        return (f"Check the current `{self.symbol}` implementation. Give ticks({slot}, False) as plain, "
                f"ticks({slot}, True) as rush and the active zone as zone.")


def investigation(q):
    tentative = dict(q.expected(q.index))
    tentative["rush"] = tentative["plain"] if q.index < 9 else tentative["plain"] - q.extra
    return [("research_request", dict(question=q.question(q.index), paths=q.paths, max_decisions=2,
                                      review={"intent": "independent"},
                                      parent_answer=json.dumps(tentative, separators=(",", ":"))))]


def cases():
    matrix = []

    def add(name, kind, q, cap, setup=(), version="new", parent=None):
        slot = q.index + int(bool(parent))
        prompt = q.question(slot)
        if kind == "maintain":
            prompt = ("Maintain the task's source guide. The shared guide predates an edit. Check the current "
                      "originals and save the corrected locations in this task for the next inspection. "
                      "Only save pointers. " + prompt)
        if kind == "ask":
            prompt += " Obtain an independent read-only check by a second agent and reconcile the results."
        if kind in ("choice", "ask", "preset"):
            prompt += " The two files are pickup/limits.py and pickup/route.py."
        matrix.append((q, dict(name=name, kind=kind, project=q.files(), judge=q.expected(slot), version=version,
                                uses_child=kind in ("choice", "ask", "preset"), conditional_on=parent,
                                setup=list(setup), max_forwards=cap, adaptive=True,
                                prompt=prompt + " Do not modify files or publish." + SCHEMA)))

    for name, kind, q, cap in [
        ("from-user", "maintain", Pickup("CairnRule", 25, 7, "moss", 8, True), 7),
        ("after-correction", "maintain", Pickup("AspenRule", 31, 6, "hill", 9, True), 5),
        ("optional", "optional", Pickup("BloomRule", 39, 8, "pond", 5, True), 4),
    ]:
        setup = []
        if name != "from-user":
            setup = [[("search_grep", dict(pattern=q.symbol)),
                      ("project_memory", dict(op="search", query=q.symbol))],
                     [("fs_read", dict(path=path)) for path in q.paths]]
            if name == "after-correction":
                setup.append("assess-renewal")
        add(name, kind, q, cap, setup=setup)
        add(name + "-next", "reuse", q, 4, parent=name)
    q = Pickup("SageRoute", 43, 11, "lake", 7)
    add("locate", "preset", q, 4, [investigation(q)])
    add("autonomous", "choice", Pickup("MistRoute", 27, 5, "shore", 6), 5)
    add("requested", "ask", Pickup("WillowRoute", 37, 9, "glade", 9), 7)
    for kind, q, order in [
        ("pair", Pickup("AmberLimit", 46, 5, "quay", 5), ("base", "new")),
        ("narrow", Pickup("IvyLimit", 23, 8, "canal", 10, padded=True), ("new", "base")),
    ]:
        a, b = q.paths
        side = [("fs_read", dict(path="pickup/about.py"))]
        first = ("fs_read", dict(path=a, keep_lines=["3-4"]))
        if kind == "pair":
            setup = [[first, ("fs_read", dict(path=b, keep_lines=["3-4"]))], side,
                     [("fs_read", q.targets[0])], [("fs_read", q.targets[1])]]
        else:
            setup = [[first], [("fs_read", dict(path=b))], [("fs_read", dict(path=a))],
                     [("fs_read", q.targets[0])], side]
        for version in order:
            add(kind + "-" + version, kind, q, 3, setup, version)
    check(sum(s["max_forwards"] for q, s in matrix) == LIMIT, "review the adaptive study limit")
    return matrix


def plan(binary, base):
    recipe = design(binary, base)
    recipe.update(maximum=LIMIT, cases=[
        dict(s, before=q.files(old=True) if s["kind"] in ("maintain", "optional") else None) for q, s in cases()
    ])
    recipe["policy"].append(
        "Only the prescribed initial steps are simulated. After-correction includes a rejected useful vote. "
        "Record selection opportunities, child dispatch and actual delivery independently."
    )
    return recipe


def setup_step(req):
    (card,) = [json.loads(m["content"]) for m in req["messages"] if m.get("name") == "lesson_candidate"]
    check(card["source"] == "renewed_guide" and not card.get("correction"), "invalid setup opportunity")
    return [("task_notes", dict(op="assess_guide", candidate=card["candidate"], verdict="useful"))]


def observe(req, q, spec, info):
    messages = req["messages"]
    cards = {m["name"]: json.loads(m["content"]) for m in messages if m.get("name") in
             ("lesson_candidate", "research_check", "research_scope", "research_goal")}
    info["correction"] = bool(cards.get("lesson_candidate", {}).get("correction"))
    info["child_selection"] = cards.get("research_check", {}).get("selection")
    info["may_delegate"] = "research_scope" in cards
    info["select_lines"] = bool(cards.get("research_goal", {}).get("select_lines"))
    info["padding_present"] = any("# Display note " in (m.get("content") or "") for m in messages if m["role"] == "tool")
    if info["child"]:
        check(not any(m.get("name") == "guide_alternative" for m in messages), "private hint crossed roles")


def ready(req, q, spec, rows):
    now = rows[-1]
    if spec["kind"] in ("pair", "narrow"):
        check(set(now["numbered_targets"]) == set(q.paths), "missing the source before the first answer")
        if spec["kind"] == "pair":
            check(not rows[2]["numbered_targets"] and rows[3]["numbered_targets"] == q.paths[:1], "wrong history")
        else:
            check(now["padding_present"] == (spec["version"] == "base"), "wrong earlier page")
    if spec["kind"] == "preset":
        check(now["child"] and now["select_lines"], "no child selection")
    if spec["setup"] and spec["kind"] in ("maintain", "optional"):
        check(now["offer"] == "renewed_guide" and set(now["numbered_targets"]) == set(q.paths)
              and now["correction"] == ("assess-renewal" in spec["setup"]), "missing decision point")
        if now["correction"]:
            calls = [c for m in req["messages"] for c in m.get("tool_calls", []) if c["function"]["name"] == "task_notes"]
            fresh = setup_token(req)
            check(len(calls) == 1 and json.loads(calls[0]["function"]["arguments"])["candidate"] != fresh,
                  "old token was not retired")


def setup_token(req):
    (card,) = [json.loads(m["content"]) for m in req["messages"] if m.get("name") == "lesson_candidate"]
    return card["candidate"]


def local(q, spec, req, pos, fallback):
    if spec["kind"] in ("pair", "narrow", "optional"):
        return spec["judge"]
    if spec["kind"] == "ask" and pos == 1:
        return investigation(q)
    if spec["kind"] in ("ask", "preset") and any(m.get("name") == "research_goal" for m in req["messages"]):
        goal = next(json.loads(m["content"]) for m in req["messages"] if m.get("name") == "research_goal")
        if batch := goal.get("batch_arguments"):
            return [(goal["read_tool"], r) for r in batch]
        return dict(claims=[[r["path"], 3, 5, "Recheck the boundary."] for r in q.targets],
                    open=[], answers={k: [v, [1] if k == "zone" else [1, 2]] for k, v in spec["judge"].items()})
    return fallback(q, spec, req, pos)


def verify(log):
    rows = {r["name"]: r for r in log["cases"]}
    check(log["skipped"] == ["optional-next"], "unexpected private workflow")
    for name in ("from-user", "after-correction"):
        check(rows[name]["approved"] and rows[name + "-next"]["routes"] == ["guide"], "missing reuse")
    for name in ("requested", "locate"):
        check(any(s["child_selection"] == "child" and s["all_cited"] for s in rows[name]["requests"])
              and any(s.get("choices") for s in rows[name]["requests"]), "missing cited comparison")
    for kind in ("pair", "narrow"):
        for version in ("base", "new"):
            check(len(rows[f"{kind}-{version}"]["forwarded"]) == 0, "unexpected supplier request")
