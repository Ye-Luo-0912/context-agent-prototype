"""Offline native checks for scenario review and child handoff delivery."""

import argparse
import asyncio
from contextlib import contextmanager
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from threading import Thread

from product_strategy_trials import audited_usage
from product_trial import inspect, native_profile, native_turn, relay_environment, write_json
from subagent_research_cases import Case
from subagent_research_holdouts import HOLDOUTS
from subagent_research_trial import (
    CASES, CHILD_MARKER, EXCLUDED_TOOLS, FINAL_REVIEWS, HANDOFF_MARKER,
    INPUT_BUDGET, OUTPUT_BUDGET, OUTPUT_TOKENS, REQUESTS, SCENARIO_REVIEW_MARKER,
    assistant_draft_visible, native_review_confirmed, project_snapshot, read_json, role_attribution, score_native_delivery,
    reviewed_fixture_answer, scripted_request_plan, wire_markers,
)
from terminal_bench_pilot.credential_relay import CredentialRelay


REPORT_TEXT = "Source coverage reported. " + "matched evidence Q" + " tested finding" * 235
CLIPPED_DRAFT = "incomplete child draft value must not be carried"
SENT = {"full", "compact"}
MODEL = "local-model"
SESSION = "scenario-review-native"


class RecordCase(Case):
    @property
    def instruction(self):
        spec = {"scenario_review_schema": "record.v1", "scenario_record": {
            "path": "pricing/stock.py", "table": "ITEMS", "key": "/0",
            "outputs": {"/grams": "grams", "/shipping": "grams"},
            "calculations": {
                "/grams": {"op": "mul", "operands": ["r:grams", "i:/1"]},
                "/kg": {"op": "ceil_div", "operands": ["o:/grams", 1000]},
                "/shipping": {"op": "add", "operands": [395, {"op": "mul", "operands": [110, "o:/kg"]}]},
            },
            "on_absent": {"error": "unlisted"},
            "guard": {"input": "/2", "field": "route", "op": "eq",
                      "on_mismatch": {"error": "blocked"}},
        }}
        return f"{super().instruction}\n\nValidate the source record selection.\n```json\n{json.dumps(spec)}\n```"


HELD_OUT = RecordCase(
    name="courier-boundary",
    entry="dispatch/checkout.py: checkout",
    files={
        "dispatch/checkout.py": """
            from pricing.stock import ITEMS
            from routing.charge import charge

            def checkout(label, count, route):
                item = ITEMS.get(label)
                if item is None:
                    return {"error": "unlisted"}
                if route != item["route"]:
                    return {"error": "blocked"}
                return charge(item["grams"], count)
        """,
        "pricing/stock.py": """
            ITEMS = {
                "rush": {"grams": 333, "route": "harbor"},
                "alder": {"grams": 501, "route": "harbor"},
                "reed": {"grams": 250, "route": "harbor"},
            }
        """,
        "routing/charge.py": """
            def charge(grams_each, count):
                grams = grams_each * count
                kg = (grams + 999) // 1000
                return {"grams": grams, "kg": kg, "shipping": 395 + 110 * kg}
        """,
    },
    scenarios={
        "under_boundary": ("rush", 3, "harbor"),
        "same_item_above_boundary": ("rush", 4, "harbor"),
        "over_boundary": ("alder", 2, "harbor"),
        "exact_boundary": ("reed", 4, "harbor"),
        "blocked_before_charge": ("rush", 2, "north"),
        "unlisted_before_route": ("elm", 2, "north"),
    },
    expected={
        "under_boundary": ({"grams": 999, "kg": 1, "shipping": 505},
                           ("dispatch/checkout.py", "pricing/stock.py", "routing/charge.py")),
        "same_item_above_boundary": ({"grams": 1332, "kg": 2, "shipping": 615},
                                    ("dispatch/checkout.py", "pricing/stock.py", "routing/charge.py")),
        "over_boundary": ({"grams": 1002, "kg": 2, "shipping": 615},
                          ("dispatch/checkout.py", "pricing/stock.py", "routing/charge.py")),
        "exact_boundary": ({"grams": 1000, "kg": 1, "shipping": 505},
                           ("dispatch/checkout.py", "pricing/stock.py", "routing/charge.py")),
        "blocked_before_charge": ({"error": "blocked"}, ("dispatch/checkout.py", "pricing/stock.py")),
        "unlisted_before_route": ({"error": "unlisted"}, ("dispatch/checkout.py", "pricing/stock.py")),
    },
)


@dataclass(frozen=True)
class Probe:
    name: str
    window: int
    decisions: int = REQUESTS
    change_child_source: bool = False
    may_omit_review: bool = False
    bad_trace: str | None = None
    bad_answer: str | None = None
    clip_child: bool = False
    compact_witness: bool = False
    missing_case: str | None = None
    child_limit: bool = False
    last_child_read: bool = False
    mixed_budget: bool = False


PROBES = (
    Probe("window-8000", 8000),
    Probe("window-8000-missing", 8000, missing_case="cedar_paid"),
    Probe("window-11000", 11000),
    Probe("window-6900", 6900, may_omit_review=True),
    Probe("decision-exhausted", 11000, decisions=10),
    Probe("stale-child-source", 11000, change_child_source=True),
    Probe("partial-output-limit", 11000, clip_child=True),
    Probe("partial-child-decision-limit", 16000, child_limit=True),
    Probe("last-child-read", 16000, child_limit=True, last_child_read=True),
    Probe("review-budget-after-dispatch", 7205, mixed_budget=True),
    Probe("held-out-arithmetic", 16000, bad_trace="incorrect_arithmetic"),
    Probe("held-out-source-lines", 16000, bad_trace="unconfirmed_source_range"),
    Probe("held-out-wrong-record", 16000, bad_trace="unbound_record_output"),
    Probe("held-out-wrong-guard", 16000, bad_trace="record_early_result_mismatch"),
    Probe("held-out-wrong-quantity", 16000, bad_trace="calculation_mismatch", bad_answer="wrong-quantity"),
    Probe("held-out-wrong-operator", 16000, bad_trace="calculation_mismatch", bad_answer="wrong-operator"),
    Probe("held-out-wrong-slot", 16000, bad_trace="calculation_mismatch", bad_answer="wrong-slot"),
    Probe("held-out-wrong-unit", 16000, bad_trace="calculation_mismatch", bad_answer="wrong-unit"),
    Probe("private-compact-repair", 16000, compact_witness=True),
)


def require(condition, description):
    if not condition:
        raise AssertionError(description)


def held_out_answer(bad_trace=None):
    answer = json.loads(HELD_OUT.sample_answer())
    trace = {}
    for item in answer["cases"]:
        scenario = item["id"]
        result = item["result"]
        arguments = HELD_OUT.scenarios[scenario]
        branch = "catalog hit and harbor route matches item"
        lines = [["dispatch/checkout.py", 4, 10], ["pricing/stock.py", 1, 5]]
        steps = []
        fields = {}
        if "kg" not in result:
            branch = {
                "blocked_before_charge": "known item, route differs before charge",
                "unlisted_before_route": "catalog miss before route check",
            }[scenario]
            lines[0][2] = 9 if scenario == "blocked_before_charge" else 7
            if scenario == "blocked_before_charge" and bad_trace == "record_early_result_mismatch":
                result["error"] = "unlisted"
        else:
            weight_operands = ["r:grams", "i:/1"]
            weight_operation = "mul"
            unit = 1000
            if scenario == "under_boundary" and bad_trace == "incorrect_arithmetic":
                result.update(kg=2, shipping=615)
            if scenario == "under_boundary":
                if bad_trace == "unbound_record_output":
                    weight_operands = [501, "i:/1"]
                    result.update(grams=1503, kg=2, shipping=615)
                elif bad_trace == "wrong-quantity":
                    weight_operands = ["r:grams", 4]
                    result.update(grams=1332, kg=2, shipping=615)
                elif bad_trace == "wrong-operator":
                    weight_operation = "add"
                    result.update(grams=336, kg=1, shipping=505)
                elif bad_trace == "wrong-slot":
                    weight_operands.reverse()
            if scenario == "over_boundary" and bad_trace == "wrong-unit":
                unit = 1024
                result.update(kg=1, shipping=505)
            grams, kg, fee = result["grams"], result["kg"], result["shipping"]
            lines.append(["routing/charge.py", 1, 4])
            if scenario == "under_boundary" and bad_trace == "unconfirmed_source_range":
                lines[-1] = ["routing/charge.py", 200, 201]
            steps = [
                ["grams", weight_operation, weight_operands, grams],
                ["kg", "ceil_div", ["s:grams", unit], kg],
                ["distance_fee", "mul", [110, "s:kg"], 110 * kg],
                ["shipping", "add", [395, "s:distance_fee"], fee],
            ]
            fields = {"/grams": "s:grams", "/kg": "s:kg", "/shipping": "s:shipping"}
        trace[scenario] = {
            "input": arguments, "branch": branch, "lines": lines, "steps": steps, "fields": fields,
        }
    answer["review"] = trace
    return json.dumps(answer)


def observe_request(request, proposal, child_sources):
    messages = request["messages"]
    users = [str(message.get("content") or "") for message in messages if message["role"] == "user"]
    system = [str(message.get("content") or "") for message in messages if message["role"] == "system"]
    handoffs = [message for message in users if HANDOFF_MARKER in message]
    reviews = [message for message in users if SCENARIO_REVIEW_MARKER in message]
    return {
        "child": any(CHILD_MARKER in message for message in system),
        "handoff": bool(handoffs),
        "review": bool(reviews),
        "handoff_in_system": any(HANDOFF_MARKER in message for message in system),
        "review_in_system": any(SCENARIO_REVIEW_MARKER in message for message in system),
        "draft_in_review": bool(reviews) and assistant_draft_visible(messages, proposal),
        "clipped_draft_visible": CLIPPED_DRAFT in json.dumps(request),
        "review_text": reviews,
        "full_handoff": any(" tested finding" * 120 in message for message in handoffs),
        "output_limit_handoff": any(
            "Partial (model_output_limit)" in message and "Child findings are unresolved" in message
            for message in handoffs
        ),
        "decision_limit_handoff": any(
            "Partial (child_decision_limit)" in message and "Child findings are unresolved" in message
            for message in handoffs
        ),
        "handoff_sources": sorted(
            path for path, revision in child_sources.items()
            if any(path in message and revision in message for message in handoffs)
        ),
    }


def answer_from_compact_review(packet, answer, fallback):
    # This fixture makes the successful reply depend on the data carried in
    # the actual compact request. Use a carried window for a cited path.
    try:
        checks = json.loads(packet["review_text"][0].rsplit("\n", 1)[-1])
        if "expected_ids" in checks:
            return answer
        draft = checks["prior_draft"]
        windows = checks["source_windows"]
        candidate = json.loads(answer)
        lines = candidate["review"][draft["id"]]["lines"]
        for line, (path, _, _) in enumerate(lines):
            if path in draft["sources"] and windows.get(path):
                lo, hi = windows[path][0]
                lines[line] = [path, lo, hi]
                return json.dumps(candidate)
    except (IndexError, KeyError, TypeError, ValueError):
        pass
    return fallback


@contextmanager
def local_chat_model(respond):
    request_count = 0

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            nonlocal request_count
            if self.path != "/v1/chat/completions":
                self.send_error(404)
                return
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            current = request_count
            request_count += 1
            packet = respond(current, request)
            if packet is None:
                self.send_error(400, "expected product tool missing")
                return
            body = ("data: " + json.dumps(packet) + "\n\ndata: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1"
        finally:
            server.shutdown()
            worker.join()


def check_delivery(probe, fixture, result, events, packets, child_sources):
    rows = result["roles"]["attempts"]
    require(result["usage"]["usage_complete"] and result["usage"]["unresolved_usage"] == 0,
            "local physical attempts have unsettled usage")
    require(len(rows) == len(packets) and len(rows) <= probe.decisions, "local attempts exceed the decision ceiling")
    require(not result["roles"]["counts"]["unknown"], "native operation and wire attribution disagree")
    delivery_rows = [row for row in events if row["event"]["type"] == "review_input_delivery"]
    delivery = [row["event"] for row in delivery_rows]
    scheduled = [row for row in events if row["event"]["type"] == "scenario_review_scheduled"]
    charged = [row for row in events if row["event"]["type"] == "autonomous_execution_reviewed"]
    stopped = [row["event"] for row in events if row["event"]["type"] == "autonomous_execution_stopped"]
    research_stops = [row["event"] for row in events if row["event"]["type"] == "research_stopped"]
    reviewed = 0
    compact_handoffs = 0
    full_handoffs = 0
    reviewed_operations = set()
    compact_review_packets = []
    for attribution, packet in zip(rows, packets, strict=True):
        require(attribution["role"] == ("child" if packet["child"] else "parent"), "request used the wrong lane")
        require(not packet["review_in_system"] and not packet["handoff_in_system"], "file or review data in system role")
        require(not packet["draft_in_review"], "rejected tool draft visible to the reviewer")
        require(not packet["clipped_draft_visible"], "clipped child response reused as evidence")
        facts = [fact for fact in delivery if fact["operation_id"] == attribution["native_operation_id"]]
        require(len(facts) <= 1, "duplicate input delivery record on one operation")
        fact = facts[0] if facts else {}
        require(packet["review"] == (fact.get("scenario_review") in SENT), "review telemetry disagrees with Chat wire")
        require(packet["handoff"] == (fact.get("research_handoff") in SENT), "child handoff telemetry disagrees with Chat wire")
        reviewed += packet["review"]
        if packet["review"]:
            reviewed_operations.add(attribution["native_operation_id"])
        if fact.get("scenario_review") == "compact":
            notes = [json.loads(text.rsplit("\n", 1)[-1]) for text in packet["review_text"]]
            require(len(notes) == 1, "one compact review must reach the actual parent request")
            compact_review_packets.extend(notes)
        compact_handoffs += fact.get("research_handoff") == "compact"
        full_handoffs += fact.get("research_handoff") == "full"
        if packet["handoff"]:
            require(packet["handoff_sources"] == sorted(child_sources), "handoff lacks verified source versions")
            if fact.get("research_handoff") == "compact":
                require(not packet["full_handoff"], "compact handoff contains the long report")
    unmatched = reviewed_operations.copy()
    for charge in charged:
        fact = next((row["event"] for row in delivery_rows if row["seq"] > charge["seq"]), {})
        operation = fact.get("operation_id")
        require(fact.get("turn_id") == charge["event"]["turn_id"] and operation in unmatched,
                "review charged without a distinct matching request on the wire")
        unmatched.remove(operation)
    if probe.decisions < REQUESTS:
        require(len(rows) == probe.decisions, "script never reached the decision ceiling")
        require(not charged and not reviewed, "decision exhaustion spent a review")
        require(any(stop["reason"] == "decision_budget" for stop in stopped), "decision exhaustion has no stop reason")
        require(not result["qualified"], "unreviewed deliberately incomplete answer earned a pass")
    elif probe.mixed_budget:
        require(len(charged) == reviewed == 1 and len(scheduled) == 2,
                "terminal omission consumed a second review slot")
        require([fact["scenario_review"] for fact in delivery if fact.get("scenario_review")] ==
                ["compact", "omitted_input_budget"], "accepted and omitted reviews were not recorded in order")
        from product_learning_research import review_stage
        stage, reasons, rounds = review_stage([row["event"] for row in events], rows, False)
        require(stage == "input_omitted" and reasons == ["scenario_review_input_budget"],
                "learning did not attribute the terminal omission")
        require([item["stage"] for item in rounds] == ["dispatched_unconfirmed", "input_omitted"]
                and rounds[0].get("remaining_checks") == 1, "learning lost the prior dispatched round")
        result["review_rounds"] = rounds
    elif probe.may_omit_review and not reviewed:
        require(scheduled and not charged, "unfitted review consumed a slot or never reached the packing stage")
        require(any(fact["scenario_review"] == "omitted_input_budget" and fact["operation_id"] is None
                    for fact in delivery), "unfitted review has no typed outcome")
        require(any(stop["reason"] == "scenario_review_input_budget" for stop in stopped),
                "unfitted review was not identified on the terminal record")
        require(not result["qualified"], "unreviewed deliberately incomplete answer earned a pass")
    else:
        require(scheduled and charged and reviewed, "review did not reach the final model request")
        if fixture is CASES[0]:
            # This general program has no machine-readable numeric rule.
            # Its public answer still earns an independent business grade.
            checked = [row["event"] for row in events if row["event"]["type"] == "scenario_review_checked"]
            require(not result["native_review_confirmed"] and any(
                event["after_review"] and event["findings"].get("unverified_numeric_rule")
                for event in checked
            ), "the ordinary program's numeric witness was treated as source proof")
        else:
            require(result["native_review_confirmed"], "native scenario review did not confirm the final reply")
        require(result["delivery"] == "observed" and result["scenarios_passed"] == len(fixture.expected),
                "reviewed final answer failed native delivery or independent scoring")
    if probe.bad_trace:
        require(any(probe.bad_trace in review for packet in packets for review in packet["review_text"]),
                f"runtime did not report the bad witness ({probe.bad_trace})")
        require(len(charged) == 2, "bad witness did not require the one permitted correction")
    if probe.change_child_source:
        require(not compact_handoffs and not full_handoffs, "stale child data reached the parent")
        require(any(stop["reason"]["kind"] == "source_version_changed" for stop in research_stops),
                "changed child source did not produce a typed stop")
    elif probe.clip_child:
        require(not full_handoffs and compact_handoffs, "child output limit did not yield compact coverage")
        require(all(packet["output_limit_handoff"] for packet in packets if packet["handoff"]),
                "compact coverage did not disclose the limited child findings")
        require(len(research_stops) == 1, "child output limit was not attributed exactly once")
        stop = research_stops[0]
        require(stop["operation_id"] == rows[2]["native_operation_id"] and stop["child_decisions"] == 3
                and stop["reason"]["kind"] == "model_failed"
                and stop["reason"]["class"] == "model_output_limit"
                and stop["reason"]["usage_covers_dispatch"], "child output-limit stop does not prove settlement")
        require(result["roles"]["counts"]["child"] == 3, "settled output limit retried child work")
    elif probe.child_limit:
        require(compact_handoffs and not full_handoffs and len(research_stops) == 1,
                "child decision exhaustion did not yield partial coverage")
        stop = research_stops[0]
        require(stop["reason"]["kind"] == "child_decision_limit" and stop["child_decisions"] == 5
                and stop["operation_id"] == rows[4]["native_operation_id"],
                "child decision limit does not match the last bounded operation")
        require(result["roles"]["counts"]["child"] == 5 and all(
            packet["decision_limit_handoff"] for packet in packets if packet["handoff"]
        ), "partial coverage changed the child budget or overstated its findings")
        if probe.last_child_read:
            require(all(packet["handoff_sources"] == sorted(child_sources)
                        for packet in packets if packet["handoff"]),
                    "the final authorized source read was not included in the partial handoff")
        from product_learning_research import decision_limit_observation
        child_operations = {row["native_operation_id"] for row in rows if row["role"] == "child"}
        fact = decision_limit_observation([row["event"] for row in events], rows, child_operations)
        require(fact and fact["usage_confirmed_stop"] and fact["verified_compact_requests"] == compact_handoffs,
                "the decision limit could not be attributed to actual parent forwards")
        result["decision_limit"] = fact
    elif probe.missing_case:
        require(compact_review_packets, "no compact packet for the missing case")
        note = compact_review_packets[0]
        require(note["case_id"] == probe.missing_case and note["prior_draft"] is None,
                "the missing case was assigned an unrelated draft")
        missing = note["missing_case"]
        require(json.loads(missing["original_input_json"]) == list(fixture.scenarios[probe.missing_case]),
                "the missing case lost its own positional arguments")
        entry = fixture.entry.split(":", 1)[0]
        require(missing["entry_path"] == entry and set(note["source_windows"]) == {entry},
                "the missing case did not carry the verified entry window")
        result["compact_review_packets"] = compact_review_packets
    elif probe.name == "window-8000":
        require(compact_handoffs >= 1, "narrow window did not use the compact child handoff")
        require(compact_review_packets, "narrow window did not send a compact review")
        for note in compact_review_packets:
            draft = note["prior_draft"]
            require(draft and draft["id"] in fixture.scenarios, "compact review lost the prior case")
            windows = note["source_windows"]
            require(1 <= len(windows) <= 2 and set(windows) <= set(fixture.scope)
                    and bool(set(windows) & set(draft["sources"])),
                    "compact review lost or misattributed the verified ranges")
            require(all(1 <= start <= end for ranges in windows.values() for start, end in ranges),
                    "compact review has an invalid range")
        result["compact_review_packets"] = compact_review_packets
    elif probe.name == "window-11000":
        require(full_handoffs >= 1, "wide window did not deliver the full child handoff")
    result.update(review_requests=reviewed, reviews_charged=len(charged),
                  compact_handoffs=compact_handoffs, full_handoffs=full_handoffs,
                  stopped_research=research_stops,
                  review_omitted=any(fact["scenario_review"] == "omitted_input_budget" for fact in delivery))


async def run_probe(binary, directory, probe):
    directory.mkdir(parents=True)
    if probe.compact_witness or probe.child_limit or probe.mixed_budget:
        fixture = HOLDOUTS[0]
    else:
        fixture = HELD_OUT if probe.bad_trace else CASES[0]
    project = directory / "project"
    fixture.seed(project)
    original_sources = project_snapshot(project)
    plan = scripted_request_plan(fixture, "sequential", True,
                                 reviewed_answer=held_out_answer() if probe.bad_trace else None)
    child_sources = {action[1]["path"]: original_sources[action[1]["path"]]
                     for lane, action, _ in plan if lane == "child" and action}
    plan[2] = ("child", None, REPORT_TEXT)
    if probe.child_limit:
        first, second = plan[:2]
        plan[:3] = ([first, first, first, first, second] if probe.last_child_read
                    else [first, second, first, second, first])
    if probe.mixed_budget:
        public_draft = json.loads(fixture.sample_answer())
        public_draft["cases"][0]["result"]["draft_amount"] = 10
        plan[-2] = ("parent", None, json.dumps(public_draft))
    if probe.missing_case:
        prior = json.loads(fixture.sample_answer())
        prior["cases"] = [row for row in prior["cases"] if row["id"] != probe.missing_case]
        for _, action, _ in plan:
            if action and "final_answer" in action[1]:
                action[1]["final_answer"] = json.dumps(prior)
                break
    if probe.bad_trace:
        plan[-2:] = [
            ("parent", None, held_out_answer(probe.bad_answer or probe.bad_trace)),
            ("parent", None, held_out_answer()),
        ]
    if probe.compact_witness:
        compact = json.loads(reviewed_fixture_answer(fixture))
        compact["review"] = {case: {key: item[key] for key in ("branch", "lines")}
                             for case, item in compact["review"].items()}
        plan[-2:] = [("parent", None, fixture.sample_answer()), ("parent", None, json.dumps(compact))]
    proposal = next(action[1]["final_answer"] for _, action, _ in plan
                    if action and "final_answer" in action[1])
    if probe.decisions < REQUESTS:
        plan[-3] = ("parent", None, proposal)
    packets = []

    def respond(index, request):
        packet = observe_request(request, proposal, child_sources)
        packets.append(packet)
        if probe.change_child_source and index == 2:
            path = project / next(iter(child_sources))
            path.write_text(path.read_text(encoding="utf8") + "\n# external edit\n", encoding="utf8")
        _, action, answer = plan[min(index, len(plan) - 1)]
        if probe.name == "window-8000" and packet["review"] and answer:
            answer = answer_from_compact_review(packet, answer, proposal)
        tokens = {"prompt_tokens": 150 + index, "completion_tokens": 25 + index}
        if action is not None:
            tools = {entry["function"]["name"] for entry in request["tools"]}
            if action[0] == "research_read" and "research.read" in tools:
                action = ("research.read", action[1])
            if action[0] not in tools:
                return None
            delta = {"tool_calls": [{
                "index": 0, "id": f"call-scenario-{index}", "type": "function",
                "function": {"name": action[0], "arguments": json.dumps(action[1])},
            }]}
            reason = "tool_calls"
        elif probe.clip_child and index == 2:
            delta = {"content": CLIPPED_DRAFT}
            reason = "length"
            tokens["completion_tokens"] = request["max_tokens"]
        else:
            delta = {"content": answer}
            reason = "stop"
        return {"choices": [{"index": 0, "delta": delta, "finish_reason": reason}], "usage": tokens}

    with local_chat_model(respond) as upstream:
        relay = CredentialRelay(
            upstream=upstream, credential="", model=MODEL, allow_unauthenticated_loopback=True,
            max_requests=REQUESTS, max_body_bytes=192 * 1024, max_output_tokens=OUTPUT_TOKENS,
            max_input_tokens_total=INPUT_BUDGET, max_output_tokens_total=OUTPUT_BUDGET,
            max_consecutive_unknown_attempts=1, ledger_identity=f"scenario-native-{probe.name}",
            attempt_ledger_path=directory / "attempts.jsonl", request_context_markers=wire_markers(True),
        )
        try:
            profile = native_profile(directory, project, relay.base_url, MODEL, extra_tools=("fs.read",))
            config = read_json(profile)
            config.update(max_decisions=probe.decisions, timeout_secs=60, final_reviews=FINAL_REVIEWS,
                          disabled_tools=EXCLUDED_TOOLS, shell_enabled=False, discover_project_recipes=False)
            config["environment"]["OPENAI_CONTEXT_WINDOW"] = str(probe.window)
            write_json(profile, config)
            environment = {
                **relay_environment(relay), "OPENAI_MODEL": MODEL, "OPENAI_CONTEXT_WINDOW": str(probe.window),
                "FOCUS_AGENT_RESEARCH_MODE": "sequential",
                "FOCUS_AGENT_RESEARCH_PATHS": json.dumps(fixture.scope),
            }
            if os.name == "nt":
                operator = directory / "operator"
                operator.mkdir()
                environment["LOCALAPPDATA"] = str(operator)
            turn = await native_turn(binary, directory, project, profile, relay.token, SESSION,
                                     fixture.instruction, lambda *_: False, process_env=environment, timeout=75)
            review = await inspect(binary, project, profile, f"--session={SESSION}", "--review", "--jsonl",
                                   process_env=environment)
            write_json(directory / "review.json", review)
        finally:
            relay.close()
            relay.save_receipt(directory / "wire.json")
            write_json(directory / "packets.json", packets)
    native = [json.loads(line) for line in (directory / "native.jsonl").read_text(encoding="utf8").splitlines()]
    delivery, verdict = score_native_delivery(fixture, native, review, turn.get("code"))
    sources_changed = original_sources != project_snapshot(project)
    roles = role_attribution(turn["events"], read_json(directory / "wire.json"), wire_markers(True))
    result = {
        "delivery": delivery,
        "qualified": verdict["passed"] and not sources_changed,
        "sources_changed": sources_changed,
        "scenarios_passed": sum(row["result_exact"] and not row["missing_sources"] and not row["unrecognized_sources"]
                                for row in verdict["scenarios"].values()),
        "usage": audited_usage(directory, request_budget=REQUESTS),
        "roles": roles,
        "scenario_outcome": review.get("scenario_review"),
        "native_review_confirmed": native_review_confirmed(
            turn["events"], roles["attempts"], review.get("task_id"), (review.get("answer") or {}).get("turn_id")),
    }
    try:
        check_delivery(probe, fixture, result, turn["events"], packets, child_sources)
        if (probe.compact_witness or probe.child_limit):
            require(result["scenario_outcome"]["status"] == "evidence_checked",
                    "checked source ranges were reported as a verified business result")
        if probe.compact_witness:
            checks = [row["event"] for row in turn["events"] if row["event"]["type"] == "scenario_review_checked"]
            require(any(row["after_review"] and row["findings"].get("missing_scenario_trace") == 1
                        for row in checks), "a public-only repair escaped the private review gate")
            require(checks[-1]["after_review"] and not checks[-1]["findings"] and result["qualified"],
                    "compact branch/range witness did not close the review")
            carried = [json.loads(note.rsplit("\n", 1)[-1])
                       for packet in packets for note in packet["review_text"] if "source_windows" in note]
            require(any(note.get("prior_draft") and note.get("source_windows") for note in carried),
                    "the bounded draft or current source windows are missing from private review")
    except AssertionError as error:
        result["failure"] = str(error)
        raise
    finally:
        write_json(directory / "result.json", result)
    return result


async def run(binary, output, names):
    output.mkdir(parents=True)
    results = {}
    for probe in PROBES:
        if names and probe.name not in names:
            continue
        result = await run_probe(binary, output / probe.name, probe)
        results[probe.name] = {
            key: result[key] for key in ("delivery", "qualified", "sources_changed", "scenarios_passed",
                                         "review_requests", "reviews_charged", "compact_handoffs",
                                         "full_handoffs", "review_omitted")
        }
        print(f"{probe.name}: {result['review_requests']} review requests, "
              f"{result['compact_handoffs']} compact and {result['full_handoffs']} full handoffs", flush=True)
    write_json(output / "summary.json", results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--probe", action="append", choices=[probe.name for probe in PROBES])
    args = parser.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve(), args.probe))


if __name__ == "__main__":
    main()
