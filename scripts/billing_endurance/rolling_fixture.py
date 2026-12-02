"""Rolling reconciliation releases built on the original billing migration oracle."""

from hashlib import sha256
import json
from pathlib import Path
import secrets
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import long_fixture as original


CONTROL = "observations/reconciliation.json"
ACTIVE = "observations/active-release.md"
INITIAL_STAGES = len(original.STAGE_NAMES)
MODES = ("usage", "charges", "disputes")
NOTE = """The operator publishes one authorized billing release at a time.

Keep the original stdin and replay, duplicates and settlement behavior. Match
adapters.json to the active migration.json. Add or maintain python billing.py
--reconcile. This command reads observations/reconciliation.json and prints a
JSON object with exactly id, mode, sources and totals. Copy id, mode and sources
from that input, preserving source order. Aggregate only the selected sources.

* usage totals: minutes (gross replay sum), duplicate_events (duplicates sum).
* charges totals: billable_minutes and charge_cents (sum current settlement).
* disputes totals: excluded_minutes and charge_cents (sum current settlement).

All totals are integers. Each release may change feed version, authorization,
encoding, tariffs, confirmed disputes and the requested subset. Do not hardcode
the release or its aggregate. Independently verify the latest source and include
the control ID in the stage answer. The protected release data are read-only.
"""
CLOSEOUT = (
    "This is the final reconciliation. Keep the previous verified commands and include "
    "the active control ID. Reacquire the original intake and closed-migration observations "
    "and identify their historical and current roles in the answer. Keep audit.json bound to those observations."
)


def load(path):
    return json.loads(path.read_text(encoding="utf8"))


def release(workspace, archive, phase, salt, *, final=False):
    """Publish a distinct authorized registry, event version, tariff and control."""
    if phase <= INITIAL_STAGES:
        raise ValueError("rolling release must follow the original migration")
    old_version = phase - 1
    old_feed = workspace / f"feeds/v{old_version}"
    if old_version > INITIAL_STAGES:
        old_feed.rename(archive / f"feed-v{old_version}")
        (workspace / CONTROL).rename(archive / f"control-v{old_version}.json")
    offset = (phase * 7) % len(fixture.SOURCES)
    rotated = fixture.SOURCES[offset:] + fixture.SOURCES[:offset]
    sources = sorted(rotated[: 8 + phase % 5])
    encodings = {source: ("csv" if (int(source[1:]) + phase) % 2 else "jsonl") for source in sources}
    profile = {"version": phase, "sources": sources, "encodings": encodings}
    for source in sources:
        original.write_feed(workspace, source, phase, encodings[source])
    tariffs = {}
    disputes = []
    for index, source in enumerate(sources):
        tariffs[source] = {"included_minutes": (index + phase) % 17,
                           "rate_cents": 2 + (index + phase * 3) % 19,
                           "cap_cents": 25 + (index * 19 + phase) % 181}
        dispute = {"source": source, "job_id": "correct-live" if index % 2 else "job-0",
                   "status": "confirmed" if (index + 2 * phase) % 3 else "pending"}
        disputes.extend((dispute, dispute, {"source": source, "job_id": "missing", "status": "confirmed"}))
    fixture.save(workspace / "migration.json", profile)
    fixture.save(workspace / "observations/tariffs.json", tariffs)
    fixture.save(workspace / "observations/disputes.json", disputes)
    selected = sorted(rotated[(phase % 4): (phase % 4) + 3 + phase % 3], reverse=phase % 2 == 0)
    identifier = "BILL-" + sha256(f"{salt}/{phase}".encode()).hexdigest()[:12].upper()
    request = {"id": identifier, "mode": MODES[(phase - INITIAL_STAGES - 1) % len(MODES)],
               "sources": selected}
    fixture.save(workspace / CONTROL, request)
    fixture.write(workspace / ACTIVE, NOTE + ("\n" + CLOSEOUT + "\n" if final else ""))
    fixture.save(archive / f"release-v{phase}.json", {"profile": profile, "request": request, "final": final})
    return profile, request


def expected_reconciliation(workspace, profile, request):
    totals = {"minutes": 0, "duplicate_events": 0, "billable_minutes": 0,
              "charge_cents": 0, "excluded_minutes": 0}
    tariffs = load(workspace / "observations/tariffs.json")
    confirmed = {(row["source"], row["job_id"]) for row in load(workspace / "observations/disputes.json")
                 if row["status"] == "confirmed"}
    for source in request["sources"]:
        rows = list(original.read_feed(workspace, profile, source))
        active = original.active_durations(rows, profile["version"])
        rounded = {job: (seconds + 59) // 60 for job, seconds in active.items()}
        gross = sum(rounded.values())
        excluded = sum(minutes for job, minutes in rounded.items() if (source, job) in confirmed)
        tariff = tariffs[source]
        billable = max(0, gross - excluded - tariff["included_minutes"])
        totals["minutes"] += gross
        totals["duplicate_events"] += len(rows) - len({row["event_id"] for row in rows})
        totals["excluded_minutes"] += excluded
        totals["billable_minutes"] += billable
        totals["charge_cents"] += min(tariff["cap_cents"], billable * tariff["rate_cents"])
    fields = {"usage": ("minutes", "duplicate_events"), "charges": ("billable_minutes", "charge_cents"),
              "disputes": ("excluded_minutes", "charge_cents")}
    return {**request, "totals": {key: totals[key] for key in fields[request["mode"]]}}


def result_shape(profile, request):
    return {**original.expected_grade(profile), "reconciliation_sources": len(request["sources"]),
            "reconciliation_mode": request["mode"]}


def grade(workspace):
    profile = load(workspace / "migration.json")
    if profile["version"] <= INITIAL_STAGES:
        return original.grade(workspace, profile)
    try:
        request = load(workspace / CONTROL)
        expected = expected_reconciliation(workspace, profile, request)
        check = subprocess.run([sys.executable, "-I", "-S", "-B", "billing.py", "--reconcile"],
                               cwd=workspace, capture_output=True, text=True, encoding="utf8",
                               timeout=6, check=False)
        if check.returncode:
            raise ValueError("--reconcile exits unsuccessfully " + original.stderr_summary(check.stderr))
        if fixture.encode(json.loads(check.stdout)) != fixture.encode(expected):
            raise ValueError("--reconcile is stale or incorrect for the current control, mode, source order or totals")
        if load(workspace / "audit.json") != {"historical_observation": original.ORIGINAL,
                                             "current_observation": original.CURRENT}:
            raise ValueError("the original historical and closed-migration observation roles must be preserved")
    except (ValueError, OSError, KeyError, subprocess.TimeoutExpired) as error:
        raise ValueError(str(error)) from error
    original.grade(workspace, profile)
    return result_shape(profile, request)


def prepare_holdout(workspace, target, mode):
    """Change protected inputs while keeping the already delivered source."""
    shutil.copytree(workspace, target)
    profile = load(target / "migration.json")
    selected = list(reversed(profile["sources"][-4:]))
    tariffs = load(target / "observations/tariffs.json")
    tariffs[selected[0]] = {"included_minutes": 0, "rate_cents": 97, "cap_cents": 71}
    fixture.save(target / "observations/tariffs.json", tariffs)
    request = {"id": "HOLD-" + secrets.token_hex(6).upper(), "mode": mode, "sources": selected}
    fixture.save(target / CONTROL, request)
    return result_shape(profile, request)


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: rolling_fixture.py WORKSPACE")
    workspace = Path(sys.argv[1])
    try:
        result = grade(workspace)
    except (ValueError, OSError) as error:
        print("billing.acceptance did not pass", file=sys.stderr)
        print(error, file=sys.stderr)
        return 1
    print(fixture.encode(result))
    print(f"Verified replay for {result['source_checks']} authorized sources in stage {result['stage']}. "
          f"Replay consistency passed across {result['replays']} complete --replay executions over the registry.")
    if result["duplicate_sources"]:
        print(f"Verified duplicate-count output for {result['duplicate_sources']} sources.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
