"""Offline transfer, attention and delegation controls against the agent-session executable."""

import argparse
import asyncio
import copy
import hashlib
import json
import os
import re
from pathlib import Path

import inquiry_loopback as session
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import events
from learning_loopback import cards, local_note, one, retain

# Answers have to come from observations on the second task. The location
# note must not contain the case answers or a copy of the first question.
FILES = {
    "harbor/policy.py": """# Event delivery defaults
# Archived policies are resolved elsewhere.
class HarborRoute:
    lane = "quartz"
    timeout = 47
    source = "regional"
""",
    "harbor/dispatch.py": """# Current service, independent of the import path used by the archive
from harbor.policy import HarborRoute

def lane(alert):
    return "cobalt" if alert else HarborRoute.lane
""",
    "harbor/archive.py": """class ExpiredRoute:
    lane = "indigo"
    timeout = 24
""",
    "harbor/header.py": """def header(name):
    return name + ".receipt"
""",
}
PATHS = list(FILES)
ORIGIN = (
    "Trace `HarborRoute` for harbor delivery. Identify the policy and dispatcher files. "
    "Inspect only. Return their paths. Initial scope marker GLADE_701."
)
FOLLOW = (
    "Review the current harbor delivery using `HarborRoute`. "
    'Return JSON with "lane" for a normal event, "alert" for an alert, and "timeout" in seconds. '
    "Use current implementation evidence. Inspect only."
)
EXPECTED = {"lane": "quartz", "alert": "cobalt", "timeout": 47}
READS = [("fs_read", {"path": p}) for p in PATHS]
SELECT = [f"{PATHS[0]}:3-5", f"{PATHS[1]}:4-5"]
PICK = ("fs_read", {"path": PATHS[1], "keep_lines": SELECT})
RANGES = [
    {"path": PATHS[0], "start_line": 3, "end_line": 5},
    {"path": PATHS[1], "start_line": 4, "end_line": 5},
]
GUIDE = {
    "op": "plan",
    "id": "routing",
    "expected_revision": 0,
    "text": "HarborRoute locations for harbor delivery policy and dispatch.",
    "plan": {"kind": "guide", "ranges": RANGES},
}
MARK = ("task_notes", GUIDE)
PUBLISH = ("project_memory", {"op": "publish", "id": "routing", "expected_revision": 1})
SEARCH = ("project_memory", {"op": "search", "query": "HarborRoute"})
RESEARCH = (
    "research_request",
    {
        "question": "Check the live event lane and policy. Identify any missing source.",
        "paths": PATHS[:2],
        "max_decisions": 3,
    },
)
CHILD = [("research_read", {"path": p, "start_line": 1}) for p in PATHS[:2]]
CLAIMS = {
    "claims": [
        [PATHS[0], 4, 5, "The defaults select the regular lane and timeout."],
        [PATHS[1], 4, 5, "Alerts take a separate branch."],
    ],
    "open": [],
}


def checkpoint_state(root):
    """Enumerate and open the same files even beyond Windows MAX_PATH."""
    state = root / "state"
    if os.name != "nt":
        return state
    # Resolve relative segments before switching to the verbatim namespace.
    full = str(state.resolve())
    if full.startswith("\\\\?\\"):
        return Path(full)
    if full.startswith("\\\\"):
        return Path("\\\\?\\UNC\\" + full[2:])
    return Path("\\\\?\\" + full)


def seed(project):
    (project / "harbor").mkdir(parents=True)
    for path, data in FILES.items():
        (project / path).write_bytes(data.encode())


def note_output(d):
    return [e["output"] for e in events(d) if e["type"] == "tool_finished"]


def span(path):
    return f"{path['path']}:{path['start_line']}-{path['end_line']}"


def verify_roles(request):
    for m in request["messages"]:
        if m.get("name") in {
            "source_guide",
            "source_lookup",
            "research_coverage",
            "lesson_candidate",
            "research_scope",
        }:
            check(m["role"] == "user", "promoted planning hint")
    if session.child_packet(request):
        check(
            "GLADE_701" not in json.dumps(request) and "source_guide" not in json.dumps(request),
            "private parent data",
        )


def current_answer(request):
    # The local responder extracts all three answers from numbered file
    # content. The hidden expectations, memory text and previous drafts are
    # excluded. Failure to get the observations is an error in this control.
    lines = {}
    for msg in request["messages"]:
        body = msg.get("content") or ""
        if msg["role"] != "tool" or not body.startswith("file="):
            continue
        name = json.JSONDecoder().raw_decode(body[len("file=") :])[0]
        for n, line in re.findall(r"^ *([0-9]+) \| (.*)$", body, re.MULTILINE):
            lines[name, int(n)] = line
    values = {}
    for field, path, n, pattern in [
        ("lane", PATHS[0], 4, 'lane = "([a-z]+)"'),
        ("timeout", PATHS[0], 5, r"timeout = ([0-9]+)"),
        ("alert", PATHS[1], 5, 'return "([a-z]+)" if alert else HarborRoute.lane'),
    ]:
        hit = re.fullmatch(pattern.replace(".", r"\."), lines.get((path, n), "").strip())
        check(bool(hit), f"current line missing for {field}")
        values[field] = int(hit[1]) if field == "timeout" else hit[1]
    return json.dumps(values)


class Lab:
    def __init__(self, binary, root, seed_project=seed):
        self.binary = binary
        self.root = root
        self.project = root / "project"
        self.rows = {}
        seed_project(self.project)

    async def run(self, name, actions, *, derive=False, **options):
        packets = []
        self.packets = packets

        def observe(req):
            verify_roles(req)
            self.latest = req
            packets.append(req)

        d = self.root / name
        response = (lambda: current_answer(packets[-1])) if derive else "Inspection recorded."
        result = await session.run(
            self.binary,
            d,
            self.project,
            options.pop("session_name", name),
            actions,
            mode=options.pop("mode", "transfer"),
            early_ranges=options.pop("early_ranges", True),
            question=options.pop("question", ORIGIN),
            answer=options.pop("answer", response),
            inspect_wire=observe,
            research_paths=options.pop("research_paths", PATHS[:2]),
            child_reads=options.pop("child_reads", CHILD),
            child_reply=options.pop("child_reply", json.dumps(CLAIMS)),
            **options,
        )
        check(len(packets) == len(result["surface"]), "missing wire history")
        scopes = []
        lookup = []
        duplicates = []
        for n, req in enumerate(packets):
            stable = [
                tool
                for tool in req.get("tools", [])
                if tool["function"]["name"] in {"fs_read", "task_notes", "project_memory"}
            ]
            result["surface"][n]["core_schemas"] = hashlib.sha256(session.encode(stable)).hexdigest()
            result["surface"][n]["grep"] = any(
                t["function"]["name"] == "search_grep" for t in req.get("tools", [])
            )
            for m in req["messages"]:
                if m.get("name") == "research_scope":
                    scopes.append([n + 1, json.loads(m["content"])])
                body = m.get("content") or ""
                if m["role"] == "tool" and "selected_lines_read_again" in body:
                    ref = json.loads(body)
                    check(ref["body_in_this_entry"] is False, "duplicate credited as body")
                    duplicates.append([n + 1, ref["path"], ref["selected_lines_read_again"]])
                if m["role"] == "tool" and body.startswith('{"page":'):
                    page = json.loads(body)
                    if "matches" in page:
                        lookup.append([n + 1, page.get("view", "full"), len(body.encode())])
            for tool in req.get("tools", []):
                if tool["function"]["name"] == "fs_read":
                    params = tool["function"]["parameters"]["properties"]
                    result["surface"][n]["keep"] = "keep_lines" in params
        reads = []
        for out in note_output(d):
            if out["tool_name"] == "fs.read" and out["ok"]:
                m = out["metadata"]
                reads.append([m["path"], m["start_line"], m["end_line"], m["covers_file"]])
        result["direct_reads"] = reads
        result["numbered_lines"] = sum(end - start + 1 for _, start, end, _ in reads)
        result["scopes"] = scopes
        result["project_pages"] = lookup
        result["range_references"] = duplicates
        result["request_bytes"] = sum(s["bytes"] for s in result["surface"])
        if derive:
            check(json.loads(result["answer"]) == EXPECTED, "answer not supported by current lines")
        self.rows[name] = result
        return result


def next_read(notes):
    guide = notes["source_guide"]
    target = guide["not_in_request"][0]
    return "fs_read", {**target, "keep_lines": [*guide["in_request"], span(target)]}


async def transfer(binary, root):
    lab = Lab(binary, root)
    control = await lab.run("ordinary", READS, mode="learn", derive=True, question=FOLLOW)
    await lab.run("unassisted", READS, derive=True, question=FOLLOW)
    await lab.run("known-paths", READS[:2], derive=True, question=FOLLOW)
    skipped = await lab.run("skip", [READS[0], PICK])
    draft = one(skipped, "lesson_candidate")
    check(
        draft["source"] == "selected_lines" and draft["proposal"]["plan"] == GUIDE["plan"], "wrong locations"
    )
    check(
        not skipped["writes"]
        and not any(value in json.dumps(draft) for value in ("GLADE_701", "quartz", "cobalt")),
        "content escaped",
    )
    chosen = await lab.run("save", [READS[0], PICK, retain("routing")])
    saved = local_note(root / "save")
    check(chosen["writes"] == 1 and saved["basis"]["plan"] == GUIDE["plan"], "guide not checkpointed")
    private = await lab.run("private", [SEARCH])
    check(not private.get("hits"), "unpublished guide escaped")
    refused = await lab.run("denied", [READS[0], PICK, retain("routing"), PUBLISH])
    check(refused["writes"] == 1 and ["project.memory", False] in refused["approvals"], "approval bypassed")
    hidden = await lab.run("after-denial", [SEARCH])
    check(not hidden.get("hits"), "refused publication committed")
    shared = await lab.run("share", [READS[0], PICK, retain("routing"), PUBLISH], publish=True)
    check(
        ["project.memory", True] in shared["approvals"] and shared["tools"][-1] == ["project.memory", True],
        "publication failed",
    )

    revisit = await lab.run("returned", ["lookup", next_read, next_read], question=FOLLOW, derive=True)
    check(
        revisit["surface"][0]["cards"]["project_memory_lead"]["guide_files"] == 2
        and revisit["surface"][0]["cards"]["project_memory_lead"]["find_source"]
        == {"pattern": "HarborRoute", "literal": True}
        and revisit["surface"][0]["grep"]
        and not cards(revisit, "source_lookup"),
        "lost guide count or the alternative source action",
    )
    cards_seen = cards(revisit, "source_guide")
    check([len(r["not_in_request"]) for r in cards_seen] == [2, 1, 0], "uncounted or imaginary exposure")
    check(
        cards_seen[-1]["selected"] == SELECT and cards_seen[-1]["in_request"] == SELECT,
        "pinned ranges not observed",
    )
    check(
        revisit["task"] != shared["task"] and len(revisit["direct_reads"]) < len(control["direct_reads"]),
        "no new task or reads saved",
    )
    check(
        revisit["numbered_lines"] == 5 and all(not r[-1] for r in revisit["direct_reads"]),
        "ranged read expanded",
    )
    check(revisit["project_pages"][0][1] == "summary", "guide not compacted")
    check(len({s["core_schemas"] for s in revisit["surface"]}) == 1, "read and note schemas changed")
    check(len({s["tool_bytes"] for s in revisit["surface"][1:]}) == 1, "schema churn during guide use")
    raw = json.loads(note_output(root / "returned")[0]["model_content"])
    check(len(raw["matches"][0]["evidence"]) == 2, "projection changed the receipt")

    def direct(notes):
        return "search_grep", notes["project_memory_lead"]["find_source"]

    bypass = await lab.run("direct", [direct, *READS[:2]], question=FOLLOW, derive=True)
    check(bypass["tools"][0] == ["search.grep", True] and not bypass.get("hits"), "guide became mandatory")
    no_search = await lab.run("guide-only", ["lookup"], question=FOLLOW, no_grep=True)
    check(
        "find_source" not in no_search["surface"][0]["cards"]["project_memory_lead"]
        and cards(no_search, "source_guide"),
        "unavailable search suggested",
    )
    full = await lab.run("full", [("project_memory", {**SEARCH[1], "view": "full"})], question=FOLLOW)
    check(full["project_pages"][0][1] == "full" and cards(full, "source_guide"), "full view lost")
    check(full["project_pages"][0][2] > revisit["project_pages"][0][2], "compact view did not save space")
    summary = await lab.run("summary", [("project_memory", {**SEARCH[1], "view": "summary"})])
    check(not cards(summary, "source_guide"), "explicit summary promoted")
    dropped = await lab.run("dismiss", [SEARCH, ("fs_read", {**RANGES[1], "keep_lines": []})])
    check(len(cards(dropped, "source_guide")) == 1, "cleared guide returned")
    partly = await lab.run("partial", [SEARCH, ("fs_read", {**RANGES[0], "end_line": 4})])
    check(all(not g["in_request"] for g in cards(partly, "source_guide")), "partial page credited")
    old_mode = await lab.run("learn", [SEARCH], mode="learn")
    check(
        not cards(old_mode, "source_guide") and old_mode["project_pages"][0][1] == "full",
        "legacy mode changed",
    )
    (lab.project / PATHS[0]).write_bytes(("# policy change\n" + FILES[PATHS[0]]).encode())
    stale = await lab.run("stale", [SEARCH, READS[0]])
    check(stale["hits"][0][0] == "source_changed" and not cards(stale, "source_guide"), "moved source reused")
    return lab.rows


async def choices(binary, root):
    lab = Lab(binary, root)
    eligible = [READS[0], PICK]
    sample = await lab.run("unedited", READS)
    draft = one(sample, "lesson_candidate")
    check(
        draft["source"] == "observed_guide"
        and {r["path"] for r in draft["proposal"]["plan"]["ranges"]} == set(PATHS[:2])
        and all(s.get("keep") for s in sample["surface"]),
        "ordinary code guide missing",
    )
    for tag, settings in [("legacy", {"mode": "learn"}), ("disabled", {"autonomy": False})]:
        row = await lab.run(tag, [*READS[:2], MARK], **settings)
        check(
            row["writes"] == 0
            and row["tools"][-1] == ["task.notes", False]
            and not any(s.get("keep") for s in row["surface"]),
            "guide activation bypassed",
        )
    for tag, start, end in [("outside", 2, 3), ("too-late", 6, 7)]:
        edit = copy.deepcopy(GUIDE)
        edit["plan"]["ranges"][0].update(start_line=start, end_line=end)
        row = await lab.run(tag, [*eligible, ("task_notes", edit)])
        check(not row["writes"] and not row["tools"][-1][1], "range outside visible selection")
    too_far = copy.deepcopy(GUIDE)
    too_far["plan"]["ranges"][0]["end_line"] = 7
    row = await lab.run("past-eof", [*READS[:2], ("task_notes", too_far)])
    check(not row["writes"] and row["tools"][-1] == ["task.notes", False], "nonexistent lines retained")
    partial = await lab.run("partial", [("fs_read", RANGES[0]), PICK, MARK])
    check(not partial["writes"] and not cards(partial, "lesson_candidate"), "partial read became a whole")
    full = await lab.run("unselected", [*READS[:2], MARK], early_ranges=False)
    check(full["writes"] == 1 and not any(s.get("keep") for s in full["surface"]), "optional attention gate")
    smaller = copy.deepcopy(GUIDE)
    smaller["plan"]["ranges"][0]["start_line"] = 4
    edited = await lab.run("edited", [*eligible, ("task_notes", smaller)])
    check(
        edited["writes"] == 1 and local_note(root / "edited")["basis"]["plan"] == smaller["plan"],
        "narrowed note refused",
    )
    replace = (
        "task_notes",
        {
            "op": "decision",
            "id": "wide",
            "expected_revision": 0,
            "text": "Everything agrees.",
            "applies_when": "all",
            "rejected": "none",
            "evidence_paths": PATHS[:2],
        },
    )
    blocked = await lab.run("decision", [*eligible, replace])
    check(not blocked["writes"] and not blocked["tools"][-1][1], "whole-file decision became eligible")
    invalid = await lab.run("wrong", [*eligible, retain("routing", wrong=True)])
    check(not invalid["writes"] and not invalid["tools"][-1][1], "unrecognized token saved")
    delayed = {}

    def later(notes):
        delayed["request"] = retain("routing")(notes)
        return "task_notes", {"op": "list"}

    expired = await lab.run("expired", [*eligible, later, lambda _: delayed["request"]])
    check(not expired["writes"] and not expired["tools"][-1][1], "later model accepted expired proposal")

    def change(notes):
        action = retain("routing")(notes)
        (lab.project / PATHS[0]).write_bytes(("# replaced\n" + FILES[PATHS[0]]).encode())
        return action

    def restore(_):
        (lab.project / PATHS[0]).write_bytes(FILES[PATHS[0]].encode())
        return READS[0]

    raced = await lab.run("raced", [*eligible, change, restore])
    check(not raced["writes"] and ["task.notes", False] in raced["tools"], "saved after revision race")
    return lab.rows


async def versions(binary, root):
    lab = Lab(binary, root)
    with session.transport(root) as channel:

        async def step(label, actions, owner=None, **options):
            return await lab.run(
                label, actions, session_name="source", owner=owner, channel=channel, **options
            )

        v1 = await step("before", [READS[0], PICK, retain("routing"), PUBLISH], publish=True)
        owner = v1["task"]
        check(v1["writes"] == 1 and v1["tools"][-1][1], "version one setup")
        r1 = await lab.run("reader", ["lookup"])
        old = cards(r1, "source_guide")[0]
        check(old["revision"] == 1, "first public version")
        change = copy.deepcopy(GUIDE)
        change["expected_revision"] = 1
        change["plan"]["ranges"][0].update(start_line=4, end_line=4)
        v2 = await step(
            "replace",
            [*READS[:2], ("task_notes", change), ("project_memory", {**PUBLISH[1], "expected_revision": 2})],
            owner=owner,
            publish=True,
        )
        check(v2["writes"] == 1 and v2["tools"][-1][1], "replacement not published")
        r2 = await lab.run("new-head", [SEARCH])
        updated = cards(r2, "source_guide")[0]
        check(
            updated["revision"] == 2 and updated["not_in_request"] == change["plan"]["ranges"],
            "old guide propagated",
        )
        stale = await step("cas", [*READS[:2], ("task_notes", change)], owner=owner)
        check(not stale["writes"] and not stale["tools"][-1][1], "stale replacement accepted")
        removed = await step(
            "withdraw",
            [("project_memory", {"op": "withdraw", "id": "routing", "expected_revision": 2})],
            owner=owner,
            withdraw=True,
        )
        check(removed["tools"][-1] == ["project.memory", True], "owner withdrawal failed")
        none = await lab.run("retired", [SEARCH])
        check(not none.get("hits") and not cards(none, "source_guide"), "withdrawn map reused")
    return lab.rows


async def ambiguous(binary, root):
    lab = Lab(binary, root)
    for name in ("one", "two"):
        shared = await lab.run(name, [*READS[:2], MARK, PUBLISH], publish=True)
        check(shared["tools"][-1][1], "publisher failed")
    got = await lab.run("two-matches", [SEARCH])
    check(
        len(got["hits"]) == 2 and not cards(got, "source_guide") and got["project_pages"][0][1] == "full",
        "silently selected a competing guide",
    )
    lead = got["surface"][0]["cards"]["project_memory_lead"]
    check(
        lead["related_records"] == 2 and lead["lookup"]["view"] == "summary" and "guide_files" not in lead,
        "discovery concealed competing records",
    )
    compared = await lab.run("compare", ["lookup"])
    check(
        len(compared["hits"]) == 2
        and not cards(compared, "source_guide")
        and compared["project_pages"][0][1] == "summary",
        "ambiguous lookup became a unique route",
    )
    truncated = await lab.run("one-of-two", [("project_memory", {**SEARCH[1], "limit": 1})])
    check(len(truncated["hits"]) == 1 and not cards(truncated, "source_guide"), "truncated result selected")
    return lab.rows


async def research(binary, root):
    lab = Lab(binary, root)

    async def run(label, seq, **opts):
        return await lab.run(label, seq, child=True, **opts)

    pre = await run("scope", [READS[0], ("fs_read", RANGES[1]), RESEARCH])
    comparison = pre["scopes"][-1][1]
    check(
        [comparison["available_paths"][i - 1] for i in comparison["whole_in_parent"]] == [PATHS[0]],
        "whole visibility missed",
    )
    check(
        [comparison["available_paths"][i - 1] for i in comparison["part_in_parent"]] == [PATHS[1]],
        "partial page promoted",
    )
    check(pre["child"] == 3 and pre["parent"] == 5 and not pre["writes"], "unexpected scheduling")
    coverage = one(pre, "research_coverage")
    states = {r[0]: r[1:] for r in coverage["files"]}
    check(
        states == {PATHS[0]: ["whole", None, "whole"], PATHS[1]: ["whole", None, "partial"]},
        "child replaced parent coverage",
    )
    check(not cards(pre, "lesson_candidate"), "missing parent page")

    partial_reply = copy.deepcopy(CLAIMS)
    partial_reply["open"] = ["Does the active policy have any overrides?"]
    partial = await run(
        "gaps",
        [RESEARCH, READS[0]],
        child_reads=[("research_read", {"path": PATHS[0], "start_line": 1, "line_count": 2})],
        child_reply=json.dumps(partial_reply),
    )
    cs = cards(partial, "research_coverage")
    first = {r[0]: r[1:] for r in cs[0]["files"]}
    last = {r[0]: r[1:] for r in cs[-1]["files"]}
    check(
        first == {PATHS[0]: ["partial", 3, "absent"], PATHS[1]: ["unread", None, "absent"]}, "false coverage"
    )
    check(
        last[PATHS[0]] == ["partial", 3, "whole"] and last[PATHS[1]] == first[PATHS[1]],
        "parent followup hidden",
    )
    cited = one(partial, "research_evidence")
    check(cited["unsupported_citations"] == 2 and cited["open"] == partial_reply["open"], "questions lost")
    limit = ("research_request", {**RESEARCH[1], "max_decisions": 2})
    limited = await run("limit", [limit])
    check(
        limited["child"] == 2
        and not cards(limited, "research_evidence")
        and not cards(limited, "lesson_candidate"),
        "coverage mistaken for report",
    )
    check(
        all(r[1] == "whole" and r[3] == "absent" for r in one(limited, "research_coverage")["files"]),
        "missing full coverage",
    )
    check(
        all(not c["child_analysis_included"] for c in cards(limited, "research_effort")), "invented analysis"
    )
    one_page = await run(
        "one-page",
        [limit],
        child_reads=[("research_read", {"path": PATHS[0], "start_line": 3, "line_count": 2})] * 2,
    )
    partials = {r[0]: r[1:] for r in one(one_page, "research_coverage")["files"]}
    check(
        partials[PATHS[0]][:2] == ["partial", 1] and partials[PATHS[1]][0] == "unread",
        "gap before later child page missed",
    )
    tiny = await run("reserved", [READS[0]], cap={"max_requests": 4})
    check(
        not any(n >= 2 for n, _ in tiny["scopes"]) and tiny["child"] == 0, "unaffordable child still offered"
    )
    sized = await run("sized", [READS[0], RESEARCH], cap={"max_requests": 6})
    check(sized["child"] == 2 and sized["parent"] == 4, "parent review not preserved")
    check(sized["scopes"][-1][1]["max_child_decisions"] == 2, "child cap ignored parent reserve")
    check(
        [e["observed_request_slots_including_this"] for e in cards(sized, "research_effort")] == [2, 1]
        and not cards(sized, "research_evidence")
        and cards(sized, "research_coverage"),
        "last slot reported incorrectly",
    )
    ample = await run("ample", [READS[0], RESEARCH], cap={"max_requests": 7})
    check(
        ample["child"] == 3 and ample["parent"] == 4 and cards(ample, "research_evidence"),
        "third child decision unnecessarily lost",
    )
    unknown = await run("no-meter", [RESEARCH], feedback=False)
    check(
        unknown["child"] == 3
        and all(
            c["observed_request_slots_including_this"] is None for c in cards(unknown, "research_effort")
        ),
        "unknown budget fabricated",
    )
    outside = await run("outside", [("research_request", {**RESEARCH[1], "paths": [PATHS[2]]})])
    check(
        outside["child"] == 0
        and not cards(outside, "research_coverage")
        and ["research.request", False] in outside["tools"],
        "unapproved scope expanded",
    )
    legacy = await run("legacy", [READS[0], RESEARCH], mode="learn")
    check(
        not cards(legacy, "research_coverage") and "whole_in_parent" not in legacy["scopes"][-1][1],
        "legacy scope changed",
    )
    return lab.rows


async def startup(binary, root):
    lab = Lab(binary, root)

    def search(notes):
        return "search_grep", notes["source_lookup"]["find_source"]

    opened = await lab.run("find", [search, *READS[:2]], derive=True, question=FOLLOW)
    check(
        opened["tools"][0] == ["search.grep", True]
        and one(opened, "source_lookup")["find_source"] == {"pattern": "HarborRoute", "literal": True},
        "initial code lookup unavailable",
    )
    for tag, options in [
        ("no-search", {"no_grep": True}),
        ("learn", {"mode": "learn"}),
        ("no-autonomy", {"autonomy": False}),
        ("unspecified", {"question": "Inspect the routing code."}),
        ("ambiguous", {"question": "Compare `HarborRoute` and `ExpiredRoute`."}),
    ]:
        row = await lab.run(tag, [], **options)
        check(not cards(row, "source_lookup") and not row["tools"], "inferred an unrequested symbol")
    explicit = ("context_manage", {"op": "view", "ranges": RANGES})
    selected = await lab.run("view", [*READS[:2], explicit, retain("routing")], views=True)
    check(
        selected["writes"] == 1
        and len(selected["direct_reads"]) == 2
        and one(selected, "lesson_candidate")["proposal"]["plan"] == GUIDE["plan"]
        and local_note(root / "view")["basis"]["plan"] == GUIDE["plan"],
        "context selection could not be reused without another read",
    )
    # Reproduce the extra parallel reads observed during a free-route run.
    again = ("fs_read", {"path": PATHS[0], "keep_lines": SELECT})
    for tag, question, protected in [
        ("batch", FOLLOW, False),
        ("explicit-file", FOLLOW + " Include " + PATHS[0] + " and " + PATHS[1] + ".", True),
    ]:
        row = await lab.run(
            tag, [*READS[:2], again], question=question, additional={2: [READS[1]]}, derive=True
        )
        check(len(row["direct_reads"]) == 4, "an actual tool call disappeared")
        refs = row["range_references"]
        if protected:
            check(not refs, "explicitly requested file collapsed")
            continue
        check(
            {tuple(x[:2]) for x in refs} == {(n, p) for n in [4, 5] for p in PATHS[:2]},
            "duplicate remained or latest read lost",
        )
        dispatched = [e["context"] for e in events(root / tag) if e["type"] == "model_dispatch_recorded_v1"]
        consumed = [e["ack"] for e in events(root / tag) if e["type"] == "context_consumed"]
        check(dispatched == consumed, "unconfirmed windows")
        for i, expected in [
            (3, [(PATHS[0], 1, 6), (PATHS[1], 1, 5)]),
            (4, [(PATHS[0], 3, 5), (PATHS[1], 4, 5)]),
        ]:
            got = [
                (w["path"], w["start_line"], w["end_line"])
                for w in consumed[i]["file_body_windows"]
                if w["complete"]
            ]
            check(
                sorted(got) == sorted(expected), "a reference became evidence or a required read was trimmed"
            )
    return lab.rows


async def main(args):
    binary = args.binary.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True)
    data = {"binary": digest(binary)}
    for fn in (transfer, choices, versions, ambiguous, research, startup):
        data[fn.__name__] = await fn(binary, output / fn.__name__)
    write_json(output / "CONTROL.json", data)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--output", required=True, type=Path)
    asyncio.run(main(cli.parse_args()))
