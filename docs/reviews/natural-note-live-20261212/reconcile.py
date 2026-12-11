"""Join unprimed trial requests, relay settlements and the local Magpie usage export."""

import argparse
import csv
import json
import re
import subprocess
import sys
from collections import defaultdict
from decimal import Decimal
from hashlib import sha256
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts"))
from terminal_bench_pilot.credential_relay import (
    _rewrite_pinned_route,
    _wire_prefix,
    billing_observation,
    cache_usage_observation,
)


def read(path):
    return json.loads(path.read_bytes())


def require(value, message):
    if not value:
        raise ValueError(message)


def supplier_rows(raw_csv, scope):
    rows = {}
    for row in csv.DictReader(raw_csv.decode("utf-8-sig").splitlines()):
        if row["caller_key_name"] != scope:
            continue
        require(row["response_id"], "Scoped gateway row has no response ID")
        identity = sha256(row["response_id"].encode()).hexdigest()
        require(identity not in rows, "Duplicate scoped gateway response")
        rows[identity] = row
    return rows


def check_capture(attempt, request, model, previous):
    body = json.dumps(request).encode()
    if request["model"] == "local-trial":
        # Native captures precede the relay's random partition marker. A fixed
        # placeholder of identical length reproduces inter-request prefix geometry.
        body = _rewrite_pinned_route(
            body, request, model, "Cache measurement identifier: " + "0" * 32 + ".\n"
        )
    else:
        require(
            request["model"] == model
            and sha256(body).hexdigest() == attempt["request_sha256"],
            "Upstream capture does not match relay digest",
        )
    current, geometry = _wire_prefix(previous, request, body)
    require(
        geometry == attempt["wire_prefix"] and len(body) == attempt["input_bytes"],
        "Relay request geometry differs",
    )
    return current


def match_attempt(attempt, external, model):
    require(
        attempt["state"] == "completed" and attempt["upstream_status_code"] == 200,
        "Unsettled relay response",
    )
    require(
        external["status"] == "200" and external["rejected"] == "false",
        "Unsettled gateway row",
    )
    provider, served = model.split("/", 1)
    require(
        external["requested_model"] == model
        and external["provider"] == provider
        and external["served_model"] == served,
        "Unexpected requested or served model",
    )
    usage = attempt["usage"]
    input_tokens = usage["prompt_tokens"]
    output = usage["completion_tokens"]
    cache_read, cache_write = cache_usage_observation(usage, input_tokens)
    require(
        cache_read == attempt["cache_read"] and cache_write == attempt["cache_write"],
        "Cache evidence differs",
    )
    require(
        cache_read["state"] == cache_write["state"] == "observed",
        "Cache count is missing or disputed",
    )
    hit, write = cache_read["tokens"], cache_write["reported_tokens"]
    require(
        hit == int(external["cache_read_tokens"])
        and write == int(external["cache_write_tokens"]),
        "Cache counts disagree with gateway",
    )
    require(
        attempt["input_tokens"]
        == input_tokens
        == int(external["input_tokens"]) + hit + write
        and attempt["output_tokens"] == output == int(external["output_tokens"]),
        "Token counts disagree",
    )
    billing = billing_observation(usage)
    require(
        billing == attempt["billing"] and billing["route"] == "go",
        "Unexpected billing route",
    )
    amounts = billing["amounts"]
    require(
        "allowance" in amounts and "cash" in amounts,
        "Missing Go allowance or cash disclosure",
    )
    # The CSV rounds attributed list USD to six decimals. Allowance and cash come from the supplier usage.
    listing = Decimal(str(usage["opencode"]["list_cost"]))
    require(
        abs(listing - Decimal(external["cost_usd"])) <= Decimal("0.0000005"),
        "List cost differs from CSV",
    )
    return {
        "response_sha256": attempt["response_id_sha256"],
        "request_sha256": attempt["request_sha256"],
        "input_tokens": input_tokens,
        "cache_read_tokens": hit,
        "cache_write_tokens": write,
        "input_without_cache_read": input_tokens - hit,
        "output_tokens": output,
        "allowance": amounts["allowance"],
        "cash": amounts["cash"],
        "list_usd": str(listing),
    }


def totals(rows):
    counts = {
        field: sum(r[field] for r in rows)
        for field in (
            "input_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
            "input_without_cache_read",
            "output_tokens",
        )
    }
    return {
        **counts,
        "requests": len(rows),
        "requests_with_cache_read": sum(r["cache_read_tokens"] > 0 for r in rows),
        **{
            field: str(sum((Decimal(r[field]) for r in rows), Decimal(0)))
            for field in ("allowance", "cash", "list_usd")
        },
    }


def reconcile(run, raw_csv):
    manifest = read(run / "manifest.json")
    model = manifest["model"]
    admission = read(run / "admission.json")
    retirement = read(run / "retirement.json")
    require(
        retirement["scope"] == admission["scope"] and retirement["revoked"] is True,
        "Scoped key retirement unconfirmed",
    )
    require(
        admission["model"] == model == "opencode-go/deepseek-v4.1-flash",
        "Unexpected trial route",
    )
    unjoined = supplier_rows(raw_csv, admission["scope"])
    arm_rows = defaultdict(list)
    groups = {}
    for path in sorted(run.glob("*/meter/wire.json")):
        folder = path.parent.parent
        match = re.fullmatch(r"[a-z0-9_-]+-(baseline|candidate)", folder.name)
        require(match, "Unexpected arm folder")
        arm = match.group(1)
        receipt = read(path)
        require(
            receipt["relay_closed"]
            and receipt["active_calls"] == 0
            and not receipt["budget_unknown"],
            f"{folder.name}: relay usage remains open",
        )
        requests = read(folder / "decision-wire.json")
        attempts = receipt["attempts"]
        require(
            len(attempts) == len(requests) > 0,
            f"{folder.name}: mismatch between captured requests and attempts",
        )
        rows = []
        previous = None
        for i, (attempt, request) in enumerate(zip(attempts, requests, strict=True)):
            external = unjoined.pop(attempt.get("response_id_sha256"), None)
            require(
                external is not None,
                f"{folder.name}, request {i + 1}: no unique matching gateway row",
            )
            previous = check_capture(attempt, request, model, previous)
            row = match_attempt(attempt, external, model)
            row["phase"] = "opening" if i == 0 else "followup"
            rows.append(row)
        arm_rows[arm].extend(rows)
        groups[folder.name] = {
            "decision_capture_sha256": sha256(
                (folder / "decision-wire.json").read_bytes()
            ).hexdigest(),
            "relay_receipt_sha256": sha256(path.read_bytes()).hexdigest(),
            "requests": rows,
            "total": totals(rows),
            "relay_rejections": receipt["rejections"],
        }
    require(
        groups and not unjoined, "No arm receipts or scoped gateway rows are unmatched"
    )
    require(
        {k.removesuffix("-baseline") for k in groups if k.endswith("-baseline")}
        == {k.removesuffix("-candidate") for k in groups if k.endswith("-candidate")},
        "Unpaired arms",
    )
    if "schedule" in manifest:
        scheduled = [
            f"{case}-{arm}" for case, order in manifest["schedule"] for arm in order
        ]
        require(
            groups.keys() == set(scheduled) and manifest["paid_primers"] == 0,
            "Unprimed schedule is incomplete",
        )
        results = read(run / "results.json")
        require(
            [f"{r['case']}-{r['arm']}" for r in results] == scheduled,
            "Native results do not match run order",
        )
        for name, result in zip(scheduled, results, strict=True):
            group = groups[name]
            require(
                group["decision_capture_sha256"] == result["decision_wire_sha256"]
                and group["relay_receipt_sha256"] == result["usage"]["receipt_sha256"],
                "Native result does not match the captured request or receipt",
            )
    return {
        "model": model,
        "matched_requests": sum(len(rows) for rows in arm_rows.values()),
        "scope_revoked": True,
        "arms": groups,
        "totals": {
            arm: {
                "all": totals(rows),
                "opening": totals([r for r in rows if r["phase"] == "opening"]),
                "followup": totals([r for r in rows if r["phase"] == "followup"]),
            }
            for arm, rows in arm_rows.items()
        },
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    source = parser.add_mutually_exclusive_group()
    source.add_argument(
        "--csv", type=Path, help="Use an existing local Magpie usage export"
    )
    source.add_argument(
        "--last", default="3h", help="Local Magpie usage window (default 3h)"
    )
    args = parser.parse_args()
    if args.csv:
        raw = args.csv.read_bytes()
    else:
        raw = subprocess.run(
            ["magpie", "usage", "--csv", "--last", args.last],
            capture_output=True,
            check=True,
            timeout=75,
        ).stdout
    evidence = reconcile(args.run, raw)
    with args.output.open("x", encoding="utf8", newline="\n") as handle:
        json.dump(evidence, handle, ensure_ascii=False, indent=2)
        handle.write("\n")
    print(
        f"Matched {evidence['matched_requests']} requests across {len(evidence['arms'])} arms"
    )
