"""Loopback provider cases for the public scenario contract and review scope."""
import argparse
import asyncio
from dataclasses import dataclass
import json
import os
from pathlib import Path

from product_trial import inspect, native_profile, native_turn, provider_environment, write_json
from smoke_project_session import local_model
from subagent_research_cases import Case
from subagent_research_trial import EXCLUDED_TOOLS, SCENARIO_REVIEW_MARKER, score_native_delivery


ENTRY = "calc/prices.py"
LIMITS = "calc/limits.json"
ENTRY_RULE = "def amount(q):\n    return {'amount': q * 2}\n"
COMMENTED = "# The amount is expressed in cents.\n" + ENTRY_RULE
OPAQUE_RULE = "import math\n\n" + COMMENTED
LIMIT = 2**53
RECORD_RULE = (
    "import json\nfrom pathlib import Path\n\n"
    "def amount(key, q):\n"
    "    row = json.loads(Path(__file__).with_name('limits.json').read_text())[key]\n"
    "    if q > row['limit']:\n"
    "        return {'status': 'over'}\n"
    "    return {'amount': row['amount']}\n"
)
RECORD = {"scenario_review_schema": "record.v1", "scenario_record": {
    "path": LIMITS, "key": "/0", "outputs": {"/amount": "amount"},
    "guard": {"input": "/1", "field": "limit", "op": "le", "on_mismatch": {"status": "over"}},
}}
SCHEMA = {"type": "object", "required": ["cases"], "properties": {
    "cases": {"type": "array", "items": {"type": "object",
        "required": ["id", "result", "sources"], "properties": {
            "id": {"type": "string"},
            "result": {"type": "object", "required": ["amount"],
                       "properties": {"amount": {"type": "integer"}}},
            "sources": {"type": "array", "items": {"type": "string"}},
        },
    }},
}}


@dataclass(frozen=True)
class Probe:
    name: str
    source: str
    inputs: str
    expected: dict
    draft: dict
    outcome: str
    contract: dict | None = None
    witness: str | None = None
    finding: str | None = None


PROBES = (
    Probe("commented-integer", COMMENTED, "[10]", {"amount": 20}, {"amount": 20.0},
          "confirmed", SCHEMA, witness="mul"),
    Probe("integral-float-input", COMMENTED.replace("q * 2", "int(q) * 2"),
          "[10.0]", {"amount": 20}, {"amount": 20}, "confirmed", witness="mul"),
    Probe("float-return", "def amount(q):\n    return {'amount': q * 2.0}\n",
          "[10]", {"amount": 20.0}, {"amount": 20.0}, "confirmed", witness="mul"),
    Probe("schema-type", OPAQUE_RULE, "[10]", {"amount": 20}, {"amount": "20"},
          "unconfirmed", SCHEMA, finding="output_schema_violation"),
    Probe("schema-required", OPAQUE_RULE, "[10]", {"amount": 20}, {},
          "unconfirmed", SCHEMA, finding="output_schema_violation"),
    Probe("evidence-without-result-proof", OPAQUE_RULE, "[10]", {"amount": 20}, {"amount": "20"},
          "evidence_checked"),
    Probe("wrong-formula-same-value", COMMENTED, "[2]", {"amount": 4}, {"amount": 4},
          "unconfirmed", witness="add", finding="calculation_mismatch"),
    Probe("binary64-boundary", RECORD_RULE, '["basic",9007199254740992.0]',
          {"amount": 7}, {"amount": 7}, "confirmed", RECORD, witness="record"),
    Probe("exact-integer-above-boundary", RECORD_RULE, '["basic",9007199254740993]',
          {"status": "over"}, {"status": "over"}, "confirmed", RECORD),
    Probe("rounded-float-wrong-branch", RECORD_RULE, '["basic",9007199254740993.0]',
          {"amount": 7}, {"status": "over"}, "unconfirmed", RECORD,
          finding="unconfirmed_record_selection"),
    Probe("rounded-float-correct-answer", RECORD_RULE, '["basic",9007199254740993.0]',
          {"amount": 7}, {"amount": 7}, "unconfirmed", RECORD, witness="record",
          finding="unconfirmed_record_selection"),
)


async def check(binary, base, probe):
    base.mkdir()
    project = base / "project"
    owner = base / "operator"
    owner.mkdir()
    files = {ENTRY: probe.source}
    if probe.contract == RECORD:
        files[LIMITS] = json.dumps({"basic": {"amount": 7, "limit": LIMIT}}) + "\n"
    ticks = chr(96) * 3
    arguments = tuple(json.loads(probe.inputs))

    class Scenario(Case):
        @property
        def instruction(self):
            parts = [f"Trace {chr(96)}{ENTRY}: amount{chr(96)} using verified source only.",
                     f'{ticks}json\n{{"sample":{probe.inputs}}}\n{ticks}',
                     'Return one JSON object with "cases" and one row with "id", "result", and "sources".']
            if probe.contract:
                parts.append(f"{ticks}json\n{json.dumps(probe.contract)}\n{ticks}")
            return "\n".join(parts)

    case = Scenario(probe.name, ENTRY + ": amount", files, {"sample": arguments},
                    {"sample": (probe.expected, tuple(files))})
    case.seed(project)
    draft = {"cases": [{"id": "sample", "result": probe.draft, "sources": list(files)}]}
    trace = {"input": "__RAW_INPUT__", "branch": "Follow the entry rule.",
             "lines": [[name, 1, len(source.splitlines())] for name, source in files.items()],
             "steps": [], "fields": {}}
    if probe.witness == "record":
        trace["fields"]["/amount"] = "r:amount"
    elif probe.witness:
        trace["steps"] = [["amount", probe.witness, ["i:/0", 2], int(probe.draft["amount"])]]
        trace["fields"]["/amount"] = "s:amount"
    public = json.dumps(draft)
    reviewed = json.dumps({**draft, "review": {"sample": trace}}).replace('"__RAW_INPUT__"', probe.inputs)
    actions = [("fs_read", {"path": path}) for path in files]
    plans = {"repair": (actions, public)}

    def respond(mode, index, request):
        reviewing = any(
            message.get("role") == "user" and SCENARIO_REVIEW_MARKER in str(message.get("content", ""))
            for message in request.get("messages", [])
        )
        plans[mode] = (actions, reviewed if reviewing else public)

    with local_model(plans, inspect_request=respond) as (_, endpoint):
        profile = native_profile(base, project, endpoint, "local-model", extra_tools=("fs.read",))
        settings = json.loads(profile.read_bytes())
        settings.update(max_decisions=12, timeout_secs=60, final_reviews=2,
                        disabled_tools=EXCLUDED_TOOLS, shell_enabled=False,
                        discover_project_recipes=False)
        write_json(profile, settings)
        owner_key = "LOCALAPPDATA" if os.name == "nt" else "HOME"
        env = {owner_key: str(owner), **provider_environment(endpoint, "local-model")}
        turn = await native_turn(binary, base, project, profile, "fixture", "contract-check",
                                 case.instruction, lambda *_: False, process_env=env, timeout=65)
        reopened = await inspect(binary, project, profile, "--session=contract-check", "--review", "--jsonl",
                                 process_env=env)
    events = [row["event"] for row in turn["events"]]
    outcome, = [row["outcome"] for row in events if row["type"] == "scenario_review_finished"]
    checks = [row["findings"] for row in events if row["type"] == "scenario_review_checked" and row["after_review"]]
    raw = [json.loads(line) for line in (base / "native.jsonl").read_bytes().splitlines()]
    delivery, grade = score_native_delivery(case, raw, reopened, turn["code"])
    detail = {"outcome": outcome, "checks": checks, "delivery": delivery, "original_judge_passed": grade["passed"]}
    write_json(base / "result.json", detail)
    assert delivery == "observed" and outcome["status"] == probe.outcome and checks, (probe.name, detail)
    assert reopened["scenario_review"] == outcome, (probe.name, reopened)
    if probe.finding:
        assert checks[-1].get(probe.finding) == 1, (probe.name, checks)
    assert grade["passed"] is (probe.outcome == "confirmed" or probe.draft == probe.expected), (probe.name, detail)
    return detail


async def run(binary, output):
    output.mkdir(parents=True)
    results = {}
    for probe in PROBES:
        results[probe.name] = await check(binary, output / probe.name, probe)
        print(f"{probe.name} {results[probe.name]['outcome']['status']}", flush=True)
    write_json(output / "summary.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    options = parser.parse_args()
    asyncio.run(run(options.binary.resolve(strict=True), options.output.resolve()))
