"""Interleaved ordinary cold-resume runs with one fixed operator policy and per-attempt accounting."""

import argparse
import asyncio
from decimal import Decimal
import re
from pathlib import Path

import product_acceptance as frozen
from product_coverage_trials import run_case, validate_reference
from product_iteration import cost_vectors
from product_strategy_trials import audited_usage, read_json, read_phase, repair_trace
from product_trial import (
    digest,
    inspect,
    route_totals,
    write_json,
    ordinary_project,
    native_turn,
    provider_environment,
)


def rollout_decision(summary, pairs):
    normalized = {}
    for arm in ("off", "on"):
        group = summary[arm]
        cost = cost_vectors([group])
        if cost and group["qualified"]:
            normalized[arm] = {
                key: value / group["qualified"] for key, value in cost["totals"].items()
            }
    metered = (
        len(normalized) == 2
        and normalized["off"].keys() == normalized["on"].keys()
        and all(group["wire_join_complete"] == pairs for group in summary.values())
    )
    exposed = (
        summary["on"]["compact_receipt_requests"] > 0
        and not summary["off"]["compact_receipt_requests"]
    )
    quality = summary["on"]["qualified"] == pairs
    cheaper = (
        metered
        and all(normalized["on"][k] <= v for k, v in normalized["off"].items())
        and any(normalized["on"][k] < v for k, v in normalized["off"].items())
    )
    return {
        "exposed": exposed,
        "complete_metering": metered,
        "all_treated_qualified": quality,
        "actual_per_qualified": {
            arm: {k: str(v) for k, v in costs.items()}
            for arm, costs in normalized.items()
        },
        "disclosed_per_qualified": {
            arm: {
                route: {
                    unit: str(Decimal(data[unit]) / count)
                    for unit in ("allowance", "cash", "credit")
                    if unit in data and data.get(unit + "_receipts") == data["requests"]
                }
                for route, data in group["routes"].items()
                if route not in ("other", "unknown")
            }
            for arm, group in summary.items()
            if (count := group["qualified"])
        },
        "decision": "operator_trial_review"
        if exposed and quality and cheaper
        else "keep_default_off",
    }


def joined_attempts(path):
    phases = []
    for phase in ("first", "resumed"):
        if not (path / phase / "native.jsonl").is_file():
            continue
        last = "cold_resume" if phase == "resumed" else "instruction"
        active = None
        for envelope in read_phase(path / phase):
            e = envelope["event"]
            if e["type"] == "model_started":
                if active is not None:
                    raise ValueError("overlapping diagnostic operation")
                active = {"phase": phase, "after": last}
            elif e["type"] == "model_attempt" and active is not None:
                active["operation_id"] = e["attempt"]["operation_id"]
            elif e["type"] == "model_used" and active is not None:
                active.update(input=e["input_tokens"], output=e["output_tokens"])
                phases.append(active)
                active = None
            elif e["type"] == "autonomous_execution_reviewed":
                last = "final_review"
            elif e["type"] == "tool_finished":
                facts = (e.get("facts") or {}).get("facts") or {}
                last = (facts.get("verification_probe") or {}).get("recipe_id") or e[
                    "output"
                ]["tool_name"]
    attempts = read_json(path / "wire.json")["attempts"]
    if len(attempts) != len(phases):
        return {
            "complete": False,
            "reason": "native and physical counts differ",
            "physical": len(attempts),
        }
    rows = []
    for native, attempt in zip(phases, attempts):
        usage = attempt.get("usage") or {}
        if (
            attempt["state"] != "completed"
            or not native.get("operation_id")
            or (native["input"], native["output"])
            != (usage.get("prompt_tokens"), usage.get("completion_tokens"))
            or not attempt.get("wire_prefix")
        ):
            return {
                "complete": False,
                "reason": "unmatched operation or usage",
                "physical": len(attempts),
            }
        rows.append(
            {
                **native,
                "attempt": attempt["attempt"],
                "prefix": attempt["wire_prefix"],
                "routes": route_totals({"attempts": [attempt]}),
            }
        )
    return {"complete": True, "rows": rows}


async def check_projection(binary, root, *, live_projection=False):
    from smoke_project_session import local_model

    directory = root / "projection-control"
    directory.mkdir()
    workspace = directory / "source"
    frozen.seed(workspace, frozen.CASES[1])
    env, _ = await ordinary_project(
        binary, directory, workspace,
        compact_restored=not live_projection, compact_live=live_projection,
    )
    first = directory / "first"
    first.mkdir()
    second = directory / "resumed"
    second.mkdir()
    cases = [
        {
            "module": "src/message.cjs",
            "export": "render",
            "mode": "preserve",
            "args": [{"team": f"area-{i}-queue", "total": i}],
        }
        for i in range(8)
    ]
    # A concrete value from the changed behavior must survive in the receipt
    # itself, even when identical expected/current strings are shown only once.
    cases[-1] = {
        "module": "src/message.cjs",
        "export": "render",
        "mode": "change",
        "args": [{"team": "[FIELD]", "total": 7}],
        "expected": "[FIELD]: 7",
    }
    actions = [
        ("verify_run", {"recipe_id": "node.compare", "cases": cases}),
        ("artifact_read", {"reference": "pending"}),
    ]
    plans = {
        "repair": (
            actions if live_projection else [("fs_read", {"path": "src/message.cjs"})],
            "I inspected the renderer.",
        ),
        "resume": (actions, "I retrieved and checked the full eight-case receipt."),
    }
    seen = {}

    def capture(mode, turn, request):
        if mode != "resume" and not live_projection:
            return
        for m in request.get("messages", []):
            body = m.get("content", "")
            if m.get("role") != "tool" or not isinstance(body, str):
                continue
            if body.startswith("Verified comparison cases on source "):
                seen[f"projected_in_{mode}"] = True
                seen["concrete_change_visible"] = '"[FIELD]: 7"' in body
                ref = re.search(r"Full output: (artifact://\S+)", body)
                if ref:
                    seen["reference"] = ref[1]
                    actions[1] = ("artifact_read", {"reference": ref[1]})
            if m.get("name") == "artifact_read" and "NODE COMPARISON checked=8" in body:
                seen["read_back"] = True

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        settings = {**env, **provider_environment(endpoint, "local")}
        allow = lambda name, args: name in {"fs.read", "verify.run", "artifact.read"}
        a = await native_turn(
            binary,
            first,
            workspace,
            None,
            "local",
            "task",
            "Inspect the renderer and check its preserved outputs.",
            allow,
            process_env=settings,
        )
        model.update(mode="resume", round=0)
        b = await native_turn(
            binary,
            second,
            workspace,
            None,
            "local",
            "task",
            "",
            allow,
            expected_task=a["task_id"],
            continued=True,
            process_env=settings,
        )
        for row in b["events"]:
            event = row["event"]
            if (
                event["type"] == "tool_finished"
                and event["output"]["tool_name"] == "artifact.read"
                and event["output"]["ok"]
                and "NODE COMPARISON checked=8" in event["output"]["model_content"]
            ):
                seen["read_back"] = True
    write_json(
        directory / "result.json",
        {**seen, "same_task": a["task_id"] == b["task_id"], "supplier_calls": 0},
    )
    if not (
        seen.get("reference")
        and seen.get("concrete_change_visible")
        and seen.get("read_back")
        and a["task_id"] == b["task_id"]
        and (not live_projection or seen.get("projected_in_repair"))
    ):
        raise ValueError(
            "cold wire projection or reading its sealed original was not observed"
        )


async def run(binary, reference, root, *, live_projection=False):
    root.mkdir()
    await check_projection(binary, root, live_projection=live_projection)
    case = frozen.CASES[1]
    identity = validate_reference(reference, frozen.CASES)[case.name]
    # Use a private discovered profile solely to read the packaged default policy.
    setup = root / "pin"
    setup.mkdir()
    project = setup / "source"
    frozen.seed(project, case)
    env, _ = await ordinary_project(binary, setup, project)
    pin = (await inspect(binary, project, None, "--check-settings", process_env=env))[
        "system_policy_sha256"
    ]
    versions = {arm: {"sha256": pin} for arm in ("off", "on")}
    schedule = [["off", "on"], ["on", "off"], ["off", "on"]]
    write_json(
        root / "design.json",
        {
            "binary": digest(binary),
            "identity": identity,
            "schedule": schedule,
            "pin": pin,
            "treatment": "same_projection_before_and_after_reopen" if live_projection else "restore_only",
        },
    )
    rows = []
    for index, order in enumerate(schedule, 1):
        for arm in order:
            path = root / f"round-{index}" / f"compat-{arm}"
            r = await run_case(
                binary,
                path,
                case,
                arm,
                identity,
                None,
                "ordinary",
                check_holdout=True,
                rollout={"new_sessions": arm, "versions": versions},
                compact_restored=arm == "on" and not live_projection,
                compact_live=arm == "on" and live_projection,
            )
            r.update(audited_usage(path))
            joined = joined_attempts(path)
            write_json(path / "attempt-analysis.json", joined)
            r["wire_join_complete"] = joined["complete"]
            r["compact_receipt_requests"] = sum(
                x["prefix"]["compact_receipts"] > 0 for x in joined.get("rows", [])
            )
            if any(
                x["prefix"]["compact_receipts"]
                for x in joined.get("rows", [])
                if arm == "off" or (not live_projection and x["phase"] == "first")
            ):
                raise ValueError(
                    "wire treatment appeared outside its assigned cold arm"
                )
            r["repair"] = (
                repair_trace(
                    read_phase(path / "resumed"),
                    read_json(path / "delivery.json"),
                    {"src/message.cjs", "src/cli.cjs"},
                )
                if r["recovered_with_correction"]
                else None
            )
            r["qualified"] = bool(
                r["passed"]
                and r["repair"]
                and r["repair"]["confirmed"]
                and r["format_holdout"]["passed"]
            )
            rows.append(
                {**r, "round": index, "path": path.relative_to(root).as_posix()}
            )
            write_json(root / "runs.json", rows)
            print(
                "cache",
                index,
                arm,
                "accepted",
                r["passed"],
                "qualified",
                r["qualified"],
                "requests",
                r["requests"],
                flush=True,
            )
    summary = {}
    for arm in versions:
        group = [r for r in rows if r["arm"] == arm]
        attempts = [
            a
            for r in group
            for a in read_json(root / r["path"] / "wire.json")["attempts"]
        ]
        summary[arm] = {
            k: sum(
                bool(r[k])
                if k in ("passed", "qualified", "wire_join_complete")
                else r[k]
                for r in group
            )
            for k in (
                "passed",
                "qualified",
                "wire_join_complete",
                "compact_receipt_requests",
                "requests",
                "final_reviews",
            )
        }
        summary[arm]["routes"] = route_totals({"attempts": attempts})
    write_json(root / "summary.json", summary)
    write_json(root / "decision.json", rollout_decision(summary, len(schedule)))
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument(
        "--control",
        action="store_true",
        help="local cold-resume proof and artifact readback only",
    )
    parser.add_argument("--reference", type=Path)
    parser.add_argument(
        "--replay-archive",
        type=Path,
        help="offline identical-source replay of previously exposed result bodies",
    )
    parser.add_argument("--out", type=Path)
    parser.add_argument("--live-projection", action="store_true",
                        help="compare normal receipts against the same compact projection across both session boots")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.replay_archive:
        if args.control or args.reference or args.live_projection or not args.out:
            parser.error("paired offline replay requires --replay-archive and --out")
        from product_projection_replay import replay

        result = asyncio.run(
            replay(binary, args.replay_archive.resolve(strict=True), args.out.resolve())
        )
        print(
            "Matched native receipts, tool-body bytes avoided",
            result["tool_body_bytes_avoided"],
        )
    elif args.control:
        from tempfile import TemporaryDirectory
        from smoke_project_session import long_path_temp_root

        if args.out:
            root = args.out.resolve()
            root.mkdir()
            asyncio.run(check_projection(binary, root, live_projection=args.live_projection))
        else:
            with TemporaryDirectory(prefix="ca-c-", dir=long_path_temp_root()) as scratch:
                asyncio.run(check_projection(binary, Path(scratch), live_projection=args.live_projection))
        print("Cold wire projection and original artifact readback passed with zero supplier calls.")
    elif args.reference and args.out:
        asyncio.run(
            run(binary, args.reference.resolve(strict=True), args.out.resolve(),
                live_projection=args.live_projection)
        )
    else:
        parser.error("live pairs require both --reference and --out")
