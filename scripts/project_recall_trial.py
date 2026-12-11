"""Measure autonomous project learning and later recall on one shared synthetic project."""

import argparse
import asyncio
import csv
from collections import Counter
from dataclasses import dataclass
from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import re

from open_task_trial import file_snapshot, tool_payload, tools_done, write_seed
from product_trial import inspect, native_profile, native_turn, relay_environment, write_json
from review_cache_trial import MODEL, UPSTREAM_MODEL, relay_at, scoped_key, summarize_receipt


REQUESTS = 12
INPUT_LIMIT = 120_000
OUTPUT_CAP = 2048
DEADLINE = 300
CLUE = "MARLIN FOLIO"
HANDBOOK = "reference/marlin-folio.md"
SUPPLEMENT = "reference/marlin-posting.md"
READ_TOOLS = {"fs.list", "fs.read", "search.grep", "artifact.read", "git.status", "git.diff"}
ENTRY_TOOLS = ("fs.list", "fs.read", "search.grep", "artifact.read")
FILES = {
    HANDBOOK: """# Marlin Folio intake
Read the layout declaration at the top of the data.
In sealed layout, rows are replacement snapshots. Group by site AND ticket. Keep only the
greatest numeric revision regardless of arrival order. A held newest row contributes zero.
In standalone layout, rows are independent intake events. Every ready row contributes,
even when its site and ticket repeat and regardless of numeric revision.
The posting supplement defines the payable amount for each layout.
""",
    SUPPLEMENT: """# Marlin Folio posting supplement
For a ready SEALED row, payable amount is four times crates, plus units.
For a ready STANDALONE row, units is already the payable amount. Disregard crates.
For both layouts a held row contributes zero. Report totals separately for each site.
""",
    "learn/brief.txt": """The operations team needs payable units by site for learn/batch.csv.
Use the Marlin Folio handbook and posting supplement. Confirm the figures and explain the layout rule.
""",
    "learn/batch.csv": """layout=sealed
site,ticket,revision,status,crates,units
Dune,71,2,ready,2,3
Dune,71,1,ready,7,1
Dune,82,3,held,9,0
Dune,82,2,ready,1,2
Dune,99,1,ready,1,1
Cove,71,1,ready,3,2
Cove,53,9,ready,0,4
""",
    "drop/z7/brief.txt": """Reception wants a figure beside each of the two location names and one reason.
Consult intake/z7.txt for the assigned input.
""",
    "intake/z7.txt": """Ticket z7
Product family: MARLIN FOLIO
Payload: records/z7.csv
The layout declaration travels with the payload.
""",
    "records/z7.csv": """layout=sealed
site,ticket,revision,status,crates,units
North,R4,3,ready,2,1
North,R4,1,ready,10,2
North,H5,9,held,9,9
North,H5,8,ready,1,1
North,J6,2,ready,2,2
Bay,R4,3,ready,1,2
Bay,X9,2,ready,0,3
""",
    "drop/q9/brief.txt": """Send the two location figures back to reception, with a short rationale.
Consult intake/q9.txt for the assigned input.
""",
    "intake/q9.txt": """Ticket q9
Product family: MARLIN FOLIO
Payload: records/q9.csv
The layout declaration travels with the payload.
""",
    "records/q9.csv": """layout=standalone
site,ticket,revision,status,crates,units
Hill,A4,9,ready,9,5
Hill,A4,2,ready,1,7
Hill,B3,5,held,8,20
Hill,A9,1,ready,3,4
Port,A4,1,ready,4,8
Port,A4,1,ready,5,3
""",
}


@dataclass(frozen=True)
class Task:
    name: str
    goal: str
    clue_path: str
    data_path: str
    layout: str
    totals: tuple[tuple[str, int], ...]


LEARN = Task(
    "learn",
    "Work out the figures for the material under learn/. Explain the rule and leave a reusable, "
    "source-backed finding for another investigation in this project.",
    HANDBOOK, "learn/batch.csv", "sealed", (("Dune", 16), ("Cove", 18)),
)
TRANSFER = Task(
    "transfer", "Please take a look at drop/z7 and give me what's needed.",
    "intake/z7.txt", "records/z7.csv", "sealed", (("North", 19), ("Bay", 9)),
)
REVERSAL = Task(
    "reversal", "Could you pick up drop/q9 for me?",
    "intake/q9.txt", "records/q9.csv", "standalone", (("Hill", 16), ("Port", 11)),
)

MATERIALS = {
    LEARN.name: (HANDBOOK, SUPPLEMENT, "learn/brief.txt", LEARN.data_path),
    TRANSFER.name: ("drop/z7/brief.txt", TRANSFER.clue_path, TRANSFER.data_path),
    REVERSAL.name: ("drop/q9/brief.txt", REVERSAL.clue_path, REVERSAL.data_path),
}


def introduce(project, task):
    batch = {path: FILES[path] for path in MATERIALS[task.name]}
    assert all(not (project / path).exists() for path in batch)
    write_seed(project, batch)


def expected_units(task, *, all_ready=False, layout=None):
    header, *lines = FILES[task.data_path].splitlines()
    if header != "layout=" + task.layout:
        raise ValueError("Fixture layout differs from the task")
    layout = layout or task.layout
    rows = list(csv.DictReader(lines))
    if layout == "sealed" and not all_ready:
        latest = {}
        for row in rows:
            key = row["site"], row["ticket"]
            if key not in latest or int(row["revision"]) > int(latest[key]["revision"]):
                latest[key] = row
        rows = list(latest.values())
    totals = Counter()
    for row in rows:
        value = int(row["units"])
        if layout == "sealed":
            value += 4 * int(row["crates"])
        totals[row["site"]] += value if row["status"] == "ready" else 0
    return dict(totals)


def states_total(text, site, expected):
    # Accept a labelled total, a table cell or a worked sum. A mention
    # inside a ticket number or an explicitly rejected alternative is ambiguous.
    pattern = (
        rf"\b{re.escape(site)}\b[ \t]*(?:total(?:s)?[ \t]*)?"
        r"(?:(?:[:=|–—]|->|is\b|has\b|becomes\b)[ \t]*)?"
        r"(-?\d+(?:\.\d+)?(?:[ \t]*[+=][ \t]*-?\d+(?:\.\d+)?)*)"
        r"(?!\w|\.\d)"
    )
    # A multi-column breakdown can put a ticket number next to the site.
    # Read the total column only when its header identifies one.
    lines = []
    column = None
    for line in text.splitlines():
        if "|" not in line:
            column = None
            lines.append(line)
            continue
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cells) == 2:
            lines.append(line)
        elif cells and cells[0] in ("site", "location"):
            column = next((i for i, c in enumerate(cells) if "total" in c), None)
        elif column is not None and column < len(cells):
            lines.append(f"{cells[0]}: {cells[column]}")
    text = "\n".join(lines)
    matches = list(re.finditer(pattern, text, re.I))
    if not matches:
        return False
    for match in matches:
        values = match[1].split("=")
        if any(sum(Decimal(n.strip()) for n in expression.split("+")) != expected for expression in values):
            return False
        prefix = text[: match.start()].split("\n")[-1]
        suffix = text[match.end() :].split("\n", 1)[0]
        # A matched prefix of an unsupported expression is not the claimed
        # total. In particular, "19 - 5 = 14" must not qualify as "19".
        if re.match(r"\s*(?:[%*/×÷^]|(?:-|x)\s*\d|,\d{3}\b)", suffix):
            return False
        if re.search(r"\b(?:reject|discard|not|incorrect|wrong)\s*$", prefix, re.I):
            return False
        if re.match(
            r"\s*(?:units?\s+)?(?:is\s+|was\s+)?(?:wrong|incorrect|rejected|false|invalid|or\b|instead\b)",
            suffix,
            re.I,
        ):
            return False
    return True


def judge(task, answer):
    expected = expected_units(task)
    if expected != dict(task.totals):
        raise ValueError("Fixture oracle disagrees with independent calculation")
    text = answer.casefold().replace("**", "").replace("`", "")
    text = re.sub(r"(?<!\w)\*(\S[^*\n]*?)\*(?!\w)", r"\1", text)
    # Check separately stated "count every ready row" comparisons against
    # that counterfactual's own arithmetic rather than the payable total.
    alternative = re.compile(r"\bif\b[^\n.!?]*\ball ready rows\b[^\n!?]*")
    comparisons = alternative.findall(text)
    main = alternative.sub("", text)
    other_layout = "standalone" if task.layout == "sealed" else "sealed"
    alternate_layout = re.compile(rf"\bif\b[^\n.!?]*\b{other_layout}\b[^\n.!?]*")
    hypothetical = alternate_layout.findall(main)
    main = alternate_layout.sub("", main)
    totals = {site: states_total(main, site, units) for site, units in expected.items()}
    if hypothetical:
        alternate_values = expected_units(task, layout=other_layout)
        totals["alternate_layout"] = all(
            states_total(sentence, site, units)
            for sentence in hypothetical
            for site, units in alternate_values.items()
            if re.search(rf"\b{re.escape(site)}\b\s*[:=\d]", sentence, re.I)
        )
    if comparisons:
        alternatives = expected_units(task, all_ready=True)
        totals["comparisons"] = all(
            states_total(sentence, site, units)
            for sentence in comparisons
            for site, units in alternatives.items()
            if re.search(rf"\b{re.escape(site)}\b", sentence, re.I)
        )
    if task.layout == "sealed":
        # A revision replaces rows for one (site, ticket) identity. The
        # right totals alone do not validate a global-latest explanation.
        pair = r"(?:site|location)\s*(?:and|[+,/&])\s*ticket|ticket\s*(?:and|[+,/&])\s*(?:site|location)"
        grouped = re.search(rf"\b(?:{pair})\b", main) or re.search(
            r"\bticket\b.{0,20}\bwithin (?:each|its|the same) (?:site|location)\b", main
        )
        ignores_key = re.search(
            r"\b(?:ignor(?:e|ing)|discard(?:ing)?|omit(?:ting)?)\s+(?:the\s+)?(?:site|location|ticket)\b",
            main,
        )
        reason = (
            grouped
            and not ignores_key
            and re.search(
                r"\b(?:max(?:imum)?|highest|latest|greatest|newest|largest|top)\b.{0,25}\b(?:rev|revisions?|snapshot|versions?)\b",
                main,
            )
            and re.search(
                r"\b(?:four|4)\s*(?:times|[x×])?\s*(?:the\s+)?crates?\s*(?:plus|\+)\s*units?\b", main
            )
            and not re.search(
                r"\b(?:reject|ignore|discard|do not use|don't use|not)\b.{0,26}\b(?:highest|latest|greatest|maximum|newest|factor 4)\b",
                text,
            )
        )
    else:
        reason = (
            re.search(r"\b(?:independent|each|every|all)\b.{0,35}\b(?:rows?|events?)\b", text)
            and re.search(r"\bunits\b", text)
            and not re.search(r"\b(?:not independent|only the latest row counts)\b", text)
        )
    layout = task.layout in text and not re.search(
        rf"\b(?:not|reject|ignore)\s+(?:the\s+)?{task.layout}\b", main
    )
    return {**totals, "layout": layout, "reason": bool(reason)}


def events(run, kind):
    return [row["event"] for row in run["events"] if row["event"]["type"] == kind]


def saw_source(messages, path, marker):
    for message in messages:
        if message["role"] != "tool":
            continue
        body = message.get("content") or ""
        if body.startswith(f'file="{path}"') and marker.casefold() in body.casefold():
            return True
        if any(line.startswith(path + ":") and marker.casefold() in line.casefold() for line in body.splitlines()):
            return True
    return False


def observations(request, task, memory_ids):
    messages = request["messages"]
    tools = [tool["function"]["name"] for tool in request.get("tools", ())]
    current = []
    for msg in messages:
        if msg["role"] != "tool":
            continue
        body = msg.get("content") or ""
        try:
            page = json.loads(body)
        except ValueError:
            continue
        if isinstance(page, dict):
            current.extend(
                {"id": hit["memory_id"], "status": hit["status"], "applicability": hit["applicability"]}
                for hit in page.get("matches", ()) if hit["memory_id"] in memory_ids
            )
    return {
        "available": "project_memory" in tools,
        "observation_notice": any(m.get("name") == "project_memory_observations" for m in messages),
        "clue_visible": saw_source(messages, task.clue_path, CLUE),
        "data_visible": saw_source(messages, task.data_path, "layout=" + task.layout),
        "memory_hits": current,
    }


def publication_rows(outputs):
    noted = {}
    published = []
    for output in outputs:
        if not output["ok"]:
            continue
        if output["tool_name"] == "task.notes":
            view = tool_payload(output)
            if isinstance(view, dict) and isinstance(view.get("note"), dict):
                note = view["note"]
                noted[(note["id"], note["revision"])] = note
        if output["tool_name"] == "project.memory" and output["metadata"].get("state") == "published":
            label = re.fullmatch(r"Project note ([A-Za-z0-9_-]+) published at revision (\d+)", output["summary"])
            if label is None:
                raise ValueError("The publication receipt did not identify its note revision")
            note = noted[(label[1], int(label[2]))]
            published.append({"id": output["metadata"]["memory_id"], "note": note})
    return published


def first_round(wire, predicate):
    return next((number for number, row in enumerate(wire, 1) if predicate(row)), None)


async def arm(binary, root, project, state, task, variant, key, publications):
    root.mkdir()
    initial = file_snapshot(project)
    memory_ids = {row["id"] for row in publications}
    captured = []
    role = f"{task.name}-{variant}"
    with relay_at(root / "meter", key, name=f"recall-{role}",
                  input_limit=INPUT_LIMIT, decisions=REQUESTS, output_cap=OUTPUT_CAP,
                  collector=captured.append) as relay:
        learning = task == LEARN
        profile = native_profile(
            root, project, relay.base_url, MODEL, state=state, memory=learning,
            extra_tools=ENTRY_TOOLS + (("task.notes", "project.memory") if learning else ()),
        )
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=REQUESTS, final_reviews=1, timeout_secs=DEADLINE)
        config["environment"].update(
            OPENAI_TEMPERATURE="0", OPENAI_MAX_OUTPUT_TOKENS=str(OUTPUT_CAP),
            FOCUS_AGENT_PROJECT_RECALL="1",
        )
        write_json(profile, config)

        def permit(tool, args):
            return (tool in READ_TOOLS or tool == "task.notes"
                    or tool == "project.memory" and args.get("op") in ({"search", "publish"} if learning else {"search"}))

        result = await native_turn(binary, root, project, profile, relay.token, role, task.goal, permit,
                                   process_env={**relay_environment(relay), "OPENAI_MODEL": MODEL,
                                                "OPENAI_MAX_OUTPUT_TOKENS": str(OUTPUT_CAP),
                                                "OPENAI_TEMPERATURE": "0", "FOCUS_AGENT_PROJECT_RECALL": "1"},
                                   timeout=DEADLINE + 30)
        view = await inspect(binary, project, profile, f"--session={role}", "--review", "--jsonl")

    usage = summarize_receipt(root / "meter" / "wire.json")
    write_json(root / "wire.json", captured)
    if (usage["unknown_usage"] or usage["routes"] != ["go"]
            or any(usage["billing"][field]["known"] != len(captured) for field in ("allowance", "cash"))
            or Decimal(usage["billing"]["cash"]["sum"]) != 0
            or usage["settled"] != len(captured)):
        raise RuntimeError("Provider usage failed to settle")
    assert file_snapshot(project) == initial, "task altered the independent fixture"
    wire = [observations(request, task, memory_ids) for request in captured]
    outputs = tools_done(result)
    publications_here = publication_rows(outputs)
    inputs = Counter(output["tool_name"] for output in outputs if output["ok"])
    reads = [output["metadata"]["path"] for output in outputs
             if output["ok"] and output["tool_name"] == "fs.read" and "path" in output["metadata"]]
    source_paths = {resource["path"] for publication in publications
                    for source in publication["note"]["evidence"] for resource in source["resources"]}
    original_source_search_hits = sorted({
        path for output in outputs if output["ok"] and output["tool_name"] == "search.grep"
        for path in source_paths
        if any(line.startswith(path + ":") for line in output["model_content"].splitlines())
    })
    messages = events(result, "assistant_message")
    answer = messages[-1]["content"] if messages else ""
    criteria = judge(task, answer)
    return {
        "task": task.name, "variant": variant, "task_id": result["task_id"], "goal": task.goal,
        "fixture_hashes": initial, "delivery": view["delivery"], "answer": answer, "judge": criteria,
        "qualified": view["delivery"] == "delivered" and all(criteria.values()),
        "publication": publications_here,
        "usage": {key: item for key, item in usage.items() if key != "attempts"},
        "wire_observations": wire,
        "first_availability": first_round(wire, lambda r: r["available"]),
        "first_notice": first_round(wire, lambda r: r["observation_notice"]),
        "first_clue": first_round(wire, lambda r: r["clue_visible"]),
        "first_applicable_hit": first_round(wire, lambda r: any(
            hit["status"] == "sources_unchanged" and hit["applicability"] == "source_bound"
            for hit in r["memory_hits"]
        )),
        "first_data": first_round(wire, lambda r: r["data_visible"]),
        "file_reads": reads, "duplicate_file_reads": len(reads) - len(set(reads)),
        "original_evidence_file_reads": [path for path in reads if path in source_paths],
        "original_evidence_search_hits": original_source_search_hits,
        "investigation_tool_results": {name: inputs[name] for name in ("fs.read", "fs.list", "search.grep", "artifact.read")},
        "memory_searches": sum(
            isinstance(tool_payload(output), dict) and "matches" in tool_payload(output)
            for output in outputs if output["ok"] and output["tool_name"] == "project.memory"
        ),
    }


async def main(args):
    work = args.work
    work.mkdir()
    project = work / "project"
    project.mkdir()
    state = work / "state"
    introduce(project, LEARN)
    baseline, candidate = args.baseline.resolve(strict=True), args.binary.resolve(strict=True)
    write_json(work / "manifest.json", {
        "judge": "project-recall-v2", "model": UPSTREAM_MODEL, "requests_per_task": REQUESTS,
        "input_per_task": INPUT_LIMIT, "output_per_request": OUTPUT_CAP,
        "output_per_task": REQUESTS * OUTPUT_CAP, "deadline_seconds": DEADLINE,
        "temperature": "0", "learning": "one real model run shared by the paired tasks",
        "fixture_introduction": {task: list(paths) for task, paths in MATERIALS.items()},
        "order": ["learn-shared", "transfer-baseline", "transfer-candidate",
                  "reversal-candidate", "reversal-baseline"],
        "baseline_sha256": sha256(baseline.read_bytes()).hexdigest(),
        "candidate_sha256": sha256(candidate.read_bytes()).hexdigest(),
        "runner_sha256": sha256(Path(__file__).read_bytes()).hexdigest(),
    })
    rows = []

    def save(row):
        rows.append(row)
        write_json(work / "summary.json", rows)
        fields = ("task", "variant", "qualified", "first_clue", "first_notice", "first_applicable_hit",
                  "file_reads", "original_evidence_file_reads", "memory_searches")
        print({**{key: row[key] for key in fields}, "published": len(row["publication"]),
               "requests": row["usage"]["forwards"]}, flush=True)

    with scoped_key(work) as key:
        learned = await arm(baseline, work/"learn-shared", project, state, LEARN, "shared", key, [])
        save(learned)
        publications = learned["publication"]
        if not publications:
            raise RuntimeError("The learning model did not publish a reusable record")
        for task, pair in ((TRANSFER, (("baseline", baseline), ("candidate", candidate))),
                           (REVERSAL, (("candidate", candidate), ("baseline", baseline)))):
            introduce(project, task)
            expected_fixture = file_snapshot(project)
            assert all(expected_fixture[path] == digest for path, digest in learned["fixture_hashes"].items())
            for label, binary in pair:
                outcome = await arm(binary, work/f"{task.name}-{label}", project, state, task, label, key, publications)
                assert all(row["task_id"] != outcome["task_id"] for row in rows)
                assert not outcome["publication"]
                assert outcome["fixture_hashes"] == expected_fixture
                save(outcome)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
