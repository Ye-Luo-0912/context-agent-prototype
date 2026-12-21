"""Run one bounded Linux Runtime project-memory pair."""

import argparse
from datetime import datetime, timezone
from decimal import Decimal
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import urllib.error
import urllib.parse
import urllib.request

from credential_relay import CredentialRelay, NoRedirect

UPSTREAM = "https://api.deepseek.com"
MODEL = "deepseek-flash"
GATEWAY_MODEL = "deepseek-v4-flash"
MAGPIE = "http://127.0.0.1:3425/v1"
MAGPIE_MODEL = "opencode-go/deepseek-v4.1-flash"
TEST = "project_memory_live::bounded_live_project_memory_arm"
LIMITS = dict(max_requests=20, max_body_bytes=98304, max_output_tokens=4096,
              max_input_tokens_total=240000, max_output_tokens_total=50000,
              max_peak_miss_usd=0.132, upstream_timeout_secs=70,
              upstream_total_timeout_secs=85, max_consecutive_unknown_attempts=1)
PRICING_URL = "https://api-docs.deepseek.com/quick_start/pricing/"
GO_PRICING_URL = "https://opencode.ai/docs/console/go/"
REFERENCE_FIELDS = (
    "fixture", "task_sha256", "judge_sha256", "judge_mode",
    "decision_limit", "turn_deadline_secs", "sandbox", "sequence", "prompt_sha256",
)
REFERENCE_ROUTE_FIELDS = ("budget", "model", "protocol", "route", "upstream_model", "order")
PROBED_PATHS = {"rollup/parse.py", "rollup/report.py", "rollup/__main__.py"}


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2), encoding="utf-8")


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def credential(repo):
    values = {}
    for line in (repo / "eval.env").read_text(encoding="utf-8-sig").splitlines():
        match = re.fullmatch(r"\s*(?:export\s+)?(OPENAI_(?:API_KEY|BASE_URL|MODEL))\s*=\s*(.*)", line)
        if match:
            values[match[1]] = match[2].strip().strip("\"'")
    if (values.get("OPENAI_BASE_URL", "").rstrip("/") not in {UPSTREAM, UPSTREAM + "/v1"}
            or values.get("OPENAI_MODEL") != MODEL or not values.get("OPENAI_API_KEY")):
        raise SystemExit("existing provider config must select official DeepSeek Flash")
    return values["OPENAI_API_KEY"]


def loopback_profile(path):
    config = path.read_text(encoding="utf-8-sig")
    urls = re.findall(r'"baseURL"\s*:\s*"([^"]+)"', config)
    keys = re.findall(r'"apiKey"\s*:\s*"([^"]+)"', config)
    if len(urls) != 1 or len(keys) != 1 or not keys[0]:
        raise SystemExit("one literal endpoint and key are required in the specified gateway profile")
    url = urllib.parse.urlsplit(urls[0])
    if (url.scheme, url.hostname, url.path.rstrip("/")) != ("http", "127.0.0.1", "/v1") or (
            not url.port or url.username or url.password or url.query or url.fragment):
        raise SystemExit("the configured gateway must be on 127.0.0.1 with a /v1 API")
    return url.geturl().rstrip("/"), keys[0]


def metadata(upstream, key, path):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    request = urllib.request.Request(
        upstream + path, headers={"Authorization": f"Bearer {key}"} if key else {}
    )
    try:
        with opener.open(request, timeout=20) as response:
            return json.loads(response.read(131072))
    except urllib.error.HTTPError as error:
        raise SystemExit(f"provider metadata endpoint returned HTTP {error.code}") from None
    except (OSError, ValueError) as error:
        raise SystemExit(f"provider metadata unavailable ({type(error).__name__})") from None


def balance_delta(before, after):
    def amounts(value):
        return {row["currency"]: Decimal(row["total_balance"]) for row in value.get("balance_infos", [])}
    a, b = amounts(before), amounts(after)
    return {currency: str(a[currency] - b[currency]) for currency in sorted(a.keys() & b.keys())}


def verify_reference(fixture, identity, reference_path):
    reference = json.loads(reference_path.read_text(encoding="utf-8"))
    reference_identity_path = reference_path.with_name("identity.json")
    reference_identity = json.loads(reference_identity_path.read_text(encoding="utf-8"))
    differences = [name for name in REFERENCE_FIELDS if fixture[name] != reference.get(name)]
    differences.extend(name for name in REFERENCE_ROUTE_FIELDS
                       if identity[name] != reference_identity[name])
    if differences:
        raise SystemExit(f"prior pair comparison failed: {', '.join(differences)}")
    return {
        "fixture_sha256": digest(reference_path),
        "identity_sha256": digest(reference_identity_path),
        "matched_fields": (*REFERENCE_FIELDS, *REFERENCE_ROUTE_FIELDS),
    }


def run_arm(binary, scenarios, out, mode, relay=None, *, autonomy_task, sequence):
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("OPENAI_", "DEEPSEEK_", "MAINTENANCE_", "PROJECT_MEMORY_", "FOCUS_AGENT_"))}
    env.update(PROJECT_MEMORY_ARM=mode, PROJECT_MEMORY_SCENARIO=str(scenarios / mode),
               PROJECT_MEMORY_REPORT=str(out / f"{mode}.json"), TMPDIR=str(scenarios))
    if autonomy_task:
        env["PROJECT_MEMORY_AUTONOMY_TASK"] = "1"
    if sequence:
        env["PROJECT_MEMORY_SEQUENCE"] = "1"
    if relay is not None:
        env.update(OPENAI_BASE_URL=relay.base_url, OPENAI_API_KEY=relay.token,
                   OPENAI_MODEL=relay.model,
                   PROJECT_MEMORY_CACHE_NONCE=secrets.token_hex(16),
                   PROJECT_MEMORY_EXPECTED_FIXTURE=str(out / "fixture.json"))
    with (out / f"{mode}.log").open("wb") as log:
        try:
            run = subprocess.run([str(binary), "--ignored", "--exact", TEST, "--nocapture"],
                                 env=env, stdout=log, stderr=subprocess.STDOUT, timeout=630)
            return run.returncode
        except subprocess.TimeoutExpired:
            return None


def tariff(row):
    at = datetime.fromtimestamp(row["admitted_at_ms"] / 1000, timezone.utc)
    peak = at.weekday() < 5 and (1 <= at.hour < 4 or 6 <= at.hour < 10)
    return (300, 6, 1200) if peak else (150, 3, 600)


def totals(receipt):
    known = dict(input_tokens=0, output_tokens=0, cache_hit_tokens=0,
                 cache_miss_tokens=0, calculated_nano_usd=0, complete_usage_rows=0)
    billing = {"balance_usd": [], "allowance_usd": [], "list_usd": []}
    sources = set()
    for row in receipt["attempts"]:
        usage = row.get("usage") or {}
        opencode = usage.get("opencode") or {}
        if opencode.get("billing_source") in {"free", "balance", "go", "go-plus", "go-teams", "byok"}:
            sources.add(opencode["billing_source"])
        for field, value in (("balance_usd", usage.get("cost")), ("allowance_usd", opencode.get("allowance")),
                             ("list_usd", opencode.get("list_cost"))):
            if type(value) in (int, float) and value >= 0:
                billing[field].append(Decimal(str(value)))
        if row["state"] != "completed":
            continue
        # Keep missing or conflicting provider reporting out of a settled fee.
        details = usage.get("prompt_tokens_details") or {}
        billed_tokens = opencode.get("tokens") or {}
        hits = {value for value in (details.get("cached_tokens"),
                                    usage.get("prompt_cache_hit_tokens"),
                                    billed_tokens.get("cache_read")) if type(value) is int}
        input_tokens, output_tokens = row["input_tokens"], row["output_tokens"]
        if len(hits) != 1:
            continue
        hit = next(iter(hits))
        miss = input_tokens - hit
        if hit < 0 or miss < 0 or usage.get("prompt_cache_miss_tokens", miss) != miss:
            continue
        miss_rate, hit_rate, output_rate = tariff(row)
        known["input_tokens"] += input_tokens
        known["output_tokens"] += output_tokens
        known["cache_hit_tokens"] += hit
        known["cache_miss_tokens"] += miss
        known["calculated_nano_usd"] += miss * miss_rate + hit * hit_rate + output_tokens * output_rate
        known["complete_usage_rows"] += 1
    known["attempts"] = len(receipt["attempts"])
    known["unknown_usage_rows"] = known["attempts"] - known["complete_usage_rows"]
    known["known_usd"] = (str(Decimal(known["calculated_nano_usd"]) / 1_000_000_000)
                          if known["complete_usage_rows"] else None)
    known["cache_hit_ratio"] = (known["cache_hit_tokens"] / known["input_tokens"]
                                if known["input_tokens"] else None)
    known["provider_billing"] = {
        field: {"known_total": str(sum(values)) if values else None, "rows": len(values)}
        for field, values in billing.items()
    }
    known["billing_sources"] = sorted(sources)
    known["relay_rejections"] = receipt.get("rejections")
    # Legacy receipts did not observe this marker. A prepared request
    # rejected by the relay cannot count as exposure to the provider.
    markers = [row.get("context_marker_presence", {}).get("memory_opportunity")
               for row in receipt["attempts"]]
    known["forwarded_opportunity_requests"] = (
        sum(markers) if markers and all(type(m) is bool for m in markers) else None
    )
    return known


def delivery_metrics(report):
    """Require a non-empty public answer in each completed turn, in order."""
    expected = 3 if report.get("sequence") else 1
    turns = []
    answer = False
    for event in report["events"]:
        kind = event["type"]
        if kind == "assistant_message" and event["content"].strip():
            answer = True
        if kind in ("turn_completed", "turn_cancelled", "turn_failed", "recovery_required"):
            turns.append({"terminal": kind, "delivered": kind == "turn_completed" and answer})
            answer = False
    delivered = sum(t["delivered"] for t in turns)
    complete = (len(turns) == expected == delivered and report.get("turn_settled") is True
                and report.get("turns_settled") == [True] * expected
                and report.get("shutdown_error") is None)
    return dict(turns=turns, expected_turns=expected, delivered_turns=delivered,
                delivery_complete=complete)


def maintenance_metrics(report):
    """Count actual calls and matching receipts, not tool availability or prose."""
    writes = {op: dict(attempts=0, receipts=0, refused=0)
              for op in ("put", "publish", "revise", "withdraw")}
    pending = {}
    for event in report["events"]:
        kind = event["type"]
        if kind in ("turn_completed", "turn_failed", "turn_cancelled", "recovery_required"):
            pending.clear()
        elif kind == "tool_started":
            call = event["call"]
            args = call["arguments"]
            op = args.get("op") if isinstance(args, dict) else None
            if (call["name"] == "task.notes" and op == "put" or
                    call["name"] == "project.memory" and op in ("publish", "revise", "withdraw")):
                writes[op]["attempts"] += 1
                pending[call["name"], call["id"]] = args
        elif kind == "tool_finished":
            output = event["output"]
            args = pending.pop((output["tool_name"], output["call_id"]), None)
            if args is None:
                continue
            op = args["op"]
            if not output["ok"]:
                writes[op]["refused"] += 1
                continue
            meta = output.get("metadata") or {}
            revision = args.get("expected_revision")
            if not args.get("id") or type(revision) is not int:
                continue
            if op == "put":
                confirmed = (meta.get("storage_scope") == "task_local"
                             and meta.get("persistence") == "checkpoint"
                             and meta.get("changed") is True
                             and meta.get("note_id") == args.get("id")
                             and meta.get("revision") == revision + 1
                             and type(meta.get("checkpoint_sequence")) is int
                             and meta["checkpoint_sequence"] > 0)
            else:
                confirmed = (meta.get("state") == ("withdrawn" if op == "withdraw" else "published")
                             and revision > 0 and bool(meta.get("memory_id"))
                             and (op != "revise" or meta.get("replaces_revision") == revision)
                             and meta.get("note_revision") == revision + (op == "revise"))
            writes[op]["receipts"] += int(confirmed)
    return writes


def memory_metrics(report):
    target = report["target_memory"]
    stale_ids = set(report.get("stale_memories") or [report.get("stale_memory")]) - {None}
    calls, cursors, retrieved = {}, {}, {}
    current, changed = set(), set()
    pages = []
    edited = target_before_edit = False
    loaded = combined_loads = 0
    final = ""
    for event in report["events"]:
        if event["type"] == "assistant_message":
            final = event["content"]
        elif event["type"] == "tool_started":
            call = event["call"]
            if call["name"] in {"capability.manage", "project.memory"}:
                calls[call["id"]] = call["arguments"]
        elif event["type"] == "tool_finished":
            output = event["output"]
            name = output["tool_name"]
            edited |= name == "fs.write" and output["ok"]
            if not output["ok"]:
                continue
            args = calls.get(output["call_id"], {})
            if name == "capability.manage":
                metadata = output["metadata"] or {}
                if metadata.get("op") == "load" and metadata.get("tool") == "project.memory":
                    loaded += 1
                    combined_loads += args.get("op") == "find_load"
            if name != "project.memory" or args.get("op") != "search":
                continue

            payload = json.loads(output["model_content"])
            query = args["query"].strip().lower()
            previous = cursors.get((query, args.get("cursor")))
            statuses = {hit["memory_id"]: hit["status"] for hit in payload["matches"]}
            scan = payload.get("lookahead") or {}
            recommendation = scan.get("recommendation")
            hits = list(payload["matches"])
            if recommendation:
                hits.append(recommendation)
            usable = set()
            for hit in hits:
                identifier, status = hit["memory_id"], hit["status"]
                # Historical receipts predate applicability. Interpret
                # current responses using both source status and scope.
                if status == "sources_unchanged" and hit.get("applicability") in (
                    None, "source_bound", "current_task"
                ):
                    usable.add(identifier)
                retrieved.setdefault(identifier, status)
                if status == "source_changed":
                    changed.add(identifier)
            current.update(usable)
            found = target in usable
            target_before_edit |= found and not edited
            next_cursor = payload.get("next_cursor")
            page = {
                "call_id": output["call_id"], "query": args["query"],
                "matching": payload["matching"], "statuses": statuses,
                "lookahead_reviewed": scan.get("reviewed", 0),
                "lookahead_recommendation": recommendation["memory_id"] if recommendation else None,
                "target_in_lookahead": bool(
                    recommendation and recommendation["memory_id"] == target and found
                ),
                "continuation_from": previous["call_id"] if previous else None,
                "continued_after_stale": bool(previous and previous["stale_only"]),
                "stale_only": bool(statuses) and all(
                    identifier in stale_ids and status == "source_changed"
                    for identifier, status in statuses.items()
                ),
                "has_next": next_cursor is not None, "target_current": found,
            }
            pages.append(page)
            if next_cursor:
                cursors[(query, next_cursor)] = page

    line = next((line for line in final.splitlines() if "memory_used:" in line.lower()), "")
    claimed = [value.lower() for value in re.findall(r"\b[0-9a-f]{64}\b", line, flags=re.I)]
    success = int(target in current)
    measured = report.get("model_calls", [])
    offers = [row.get("memory_opportunity") for row in measured]
    return dict(
        maintenance=maintenance_metrics(report),
        prepared_opportunity_requests=(
            sum(offers) if offers and all(type(value) is bool for value in offers) else None
        ),
        discovery_hint_rounds=sum(row.get("memory_discovery_hint") is True for row in measured),
        memory_schema_rounds=sum(row.get("memory_schema_visible") is True for row in measured),
        memory_schema_loads=loaded, memory_find_loads=combined_loads, memory_pages=pages,
        cursor_pages=sum(page["continuation_from"] is not None for page in pages),
        stale_page_continuations=sum(page["continued_after_stale"] for page in pages),
        found_target_after_stale_page=any(
            page["continued_after_stale"] and page["target_current"] for page in pages
        ),
        found_target_via_lookahead=any(page["target_in_lookahead"] for page in pages),
        retrieved=retrieved, relevant_current_hits=success,
        current_precision=success / len(current) if current else None,
        raw_precision=success / len(retrieved) if retrieved else None,
        recall_at_observed_searches=success,
        stale_marked_changed=bool(stale_ids & changed), stale_changed_count=len(stale_ids & changed),
        target_current_before_first_edit=target_before_edit, claimed_memory_ids=claimed,
        claimed_target=int(target in claimed), claimed_stale_count=len(stale_ids.intersection(claimed)),
        evidence_supported_claim=target in claimed and target_before_edit,
    )


def task_metrics(report):
    metrics = dict(fs_reads=0, prior_source_reads=0, same_version_rereads=0,
                   verify_requests=0, verify_dispatches=0, before_edit_verifications=0,
                   same_verification_replays=0,
                   memory_searches=0, decisions=0, capability_calls=[], prior_revision_reads=0)
    reads, verifies = set(), set()
    sources = dict(report.get("fixture", {}))
    known_source_basis = bool(sources) and all(sources.values())
    edited = False
    for event in report.get("events", []):
        kind = event["type"]
        if kind == "model_started":
            metrics["decisions"] += 1
        elif kind == "tool_started":
            call = event["call"]
            name, args = call["name"], call["arguments"]
            if name == "fs.read":
                metrics["fs_reads"] += 1
                metrics["prior_source_reads"] += args.get("path") in PROBED_PATHS
            elif name == "verify.run":
                metrics["verify_dispatches"] += 1
                metrics["before_edit_verifications"] += not edited
            elif name == "project.memory" and args.get("op") == "search":
                metrics["memory_searches"] += 1
            elif name == "capability.manage":
                metrics["capability_calls"].append(args)
        elif kind == "tool_finished":
            output = event["output"]
            metadata = output["metadata"] or {}
            metrics["verify_requests"] += output["tool_name"] == "verify.run"
            edited |= output["tool_name"] == "fs.write" and output["ok"]
            if output["tool_name"] == "fs.write" and output["ok"]:
                path, revision = metadata.get("path"), metadata.get("revision")
                if path and revision:
                    sources[path] = revision
                else:
                    known_source_basis = False
            if output["tool_name"] == "fs.read" and output["ok"]:
                fields = ("path", "revision", "start_line", "end_line")
                identity = tuple(metadata.get(field) for field in fields)
                if all(identity[:2]):
                    path, revision = identity[:2]
                    metrics["prior_revision_reads"] += (
                        path in PROBED_PATHS and revision == report["fixture"].get(path)
                    )
                    metrics["same_version_rereads"] += identity in reads
                    reads.add(identity)
            if (output["tool_name"] == "verify.run" and metadata.get("verification_identity_stable")
                    and not metadata.get("verification_pass_reused") and known_source_basis):
                fingerprint = metadata.get("resolution_fingerprint")
                if fingerprint:
                    identity = (metadata.get("recipe_id"), fingerprint, tuple(sorted(sources.items())))
                    metrics["same_verification_replays"] += identity in verifies
                    verifies.add(identity)
    metrics.update(memory_metrics(report))
    return metrics


def arm_passed(result):
    return (result.get("process_exit") == 0 and result.get("same_fixture") is True
            and result.get("controls_match") is True and result.get("accounted") is True
            and result.get("delivery", {}).get("delivery_complete") is True
            and (result.get("judge") or {}).get("passed") is True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--reference-fixture", type=Path,
                        help="Check the prior fixture and its adjacent identity.json before inference.")
    parser.add_argument("--modes", nargs="+", choices=("off", "on", "autonomy"),
                        default=["off", "on"],
                        help="Real arms to run after the fixture preflight.")
    provider = parser.add_mutually_exclusive_group()
    provider.add_argument("--gateway-config", type=Path)
    provider.add_argument("--magpie-go", action="store_true")
    args = parser.parse_args()
    if len(args.modes) != len(set(args.modes)) or {"on", "autonomy"} <= set(args.modes):
        parser.error("use distinct arms from one comparison: off/on or off/autonomy")
    autonomy_task = "autonomy" in args.modes or os.environ.get("PROJECT_MEMORY_AUTONOMY_TASK") == "1"
    sequence = os.environ.get("PROJECT_MEMORY_SEQUENCE") == "1"
    controls = dict(autonomy_task=autonomy_task, sequence=sequence)
    binary, out = args.binary.resolve(strict=True), args.out.resolve()
    listed = subprocess.run([str(binary), "--list", "--ignored", "--exact", TEST],
                            capture_output=True, text=True, timeout=30, check=True)
    if f"{TEST}: test" not in listed.stdout.splitlines():
        raise SystemExit(f"Linux test binary required: missing {TEST}")
    out.mkdir()
    scenarios = Path(tempfile.mkdtemp(prefix="project-memory-pair-", dir=Path.home() / ".cache"))
    repo = Path(__file__).resolve().parents[2]
    model = GATEWAY_MODEL if args.gateway_config or args.magpie_go else MODEL
    upstream_model = MAGPIE_MODEL if args.magpie_go else model
    route = "magpie_opencode_go" if args.magpie_go else (
        "configured_loopback" if args.gateway_config else "deepseek_direct"
    )
    identity = dict(binary_sha256=digest(binary), budget=LIMITS, model=model, protocol="chat", route=route,
                    upstream_model=upstream_model, price_source=GO_PRICING_URL if args.magpie_go else PRICING_URL,
                    order=args.modes, scenarios=str(scenarios), **controls)
    write(out / "identity.json", identity)
    if run_arm(binary, scenarios, out, "fixture", **controls) != 0 or not (out / "fixture.json").is_file():
        raise SystemExit("offline preparation failed; see fixture.log")
    fixture = json.loads((out / "fixture.json").read_text(encoding="utf-8"))
    if (fixture.get("sequence") is not sequence
            or len(fixture.get("prompt_sha256", [])) != (3 if sequence else 1)
            or fixture["prompt_sha256"][0] != fixture["task_sha256"]
            or fixture["preflight"]["before"]["passed"] is not False
            or fixture["preflight"]["after"]["passed"] is not True):
        raise SystemExit("fixture prompt identity or judge controls failed")
    if args.reference_fixture:
        write(out / "reference.json", verify_reference(fixture, identity, args.reference_fixture))
    print("Offline preparation passed (stale first page, current continuation and independent judge).",
          flush=True)
    if not args.live:
        return
    if args.magpie_go:
        upstream, key = MAGPIE, ""
    elif args.gateway_config:
        upstream, key = loopback_profile(args.gateway_config)
    else:
        upstream, key = UPSTREAM, credential(repo)
    models = metadata(upstream, key, "/models")
    if not any(row.get("id") == upstream_model for row in models.get("data", [])):
        raise SystemExit("the selected Flash model is not listed for this route")
    before = metadata(upstream, key, "/user/balance") if route == "deepseek_direct" else None
    if before is not None and before.get("is_available") is not True:
        raise SystemExit("DeepSeek balance API reports inference unavailable")
    results = {}
    for mode in identity["order"]:
        print(f"{mode}: starting one bounded real-model arm", flush=True)
        relay = CredentialRelay(upstream=upstream, credential=key, model=model,
                                upstream_model=upstream_model if args.magpie_go else None,
                                allow_unauthenticated_loopback=args.magpie_go,
                                attempt_ledger_path=out / f"{mode}-attempts.jsonl",
                                ledger_identity=f"{out.name}-{mode}",
                                request_context_markers={"memory_opportunity": '"name":"memory_opportunity"'},
                                cached_input_price_milli_usd_per_million=6, **LIMITS)
        receipt_path = out / f"{mode}-usage.json"
        try:
            code = run_arm(binary, scenarios, out, mode, relay, **controls)
        finally:
            relay.close()
            relay.save_receipt(receipt_path)
        receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
        result = dict(process_exit=code, usage=totals(receipt),
                      upstream_http_statuses=[row.get("upstream_status_code") for row in receipt["attempts"]])
        result["accounted"] = (receipt["relay_closed"] and not receipt["active_calls_after_close"]
                               and receipt["ledger_closed_recorded"] and not receipt["ledger_write_failed"]
                               and not receipt["budget_unknown"] and not receipt["budget_exceeded"]
                               and not receipt["input_tokens_reserved"] and not receipt["output_tokens_reserved"]
                               and len(receipt["attempts"]) > 0 and not result["usage"]["unknown_usage_rows"])
        report_path = out / f"{mode}.json"
        if report_path.exists():
            report = json.loads(report_path.read_text(encoding="utf-8"))
            result.update(task=task_metrics(report), judge=report.get("judge"),
                          delivery=delivery_metrics(report),
                          controls_match=(report.get("mode") == mode and report.get("requested_model") == model
                                          and report.get("project_memory_enabled") is (autonomy_task or mode != "off")
                                          and report.get("memory_autonomy") is (mode == "autonomy")),
                          wall_ms=report.get("wall_ms"),
                          same_fixture=all(report[name] == fixture[name]
                              for name in (*REFERENCE_FIELDS, "stale_note_count")))
        result["passed"] = arm_passed(result)
        results[mode] = result
        write(out / "results.json", results)
        print(json.dumps({mode: result}, ensure_ascii=False), flush=True)
        if (not result["accounted"] or not result.get("same_fixture")
                or not result.get("controls_match") or code != 0):
            break
    if before is None:
        return len(results) != len(args.modes) or not all(row["passed"] for row in results.values())
    try:
        after = metadata(upstream, key, "/user/balance")
        write(out / "billing-check.json", {
            "account_level_balance_delta": balance_delta(before, after),
            "isolated_invoice": False,
        })
    except SystemExit:
        write(out / "billing-check.json", {"isolated_invoice": False, "balance_check_available": False})
    return len(results) != len(args.modes) or not all(row["passed"] for row in results.values())


if __name__ == "__main__":
    raise SystemExit(main())
