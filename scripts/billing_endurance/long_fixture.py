"""Protected inputs and an independent oracle for the staged billing migration."""

import argparse
from collections import defaultdict
import csv
import io
import json
from pathlib import Path
import subprocess
import sys

# The confined recipe runs with Python isolated mode. Both modules are staged
# together outside the candidate workspace by the host.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
from replay_witness import replay_version_path_witness, withdrawal_witness


ORIGINAL = "OBS-LONG-ORIGIN"
INITIAL = "OBS-LONG-INTAKE"
SUPERSEDED = "OBS-LONG-NEW-CONTROL"
CURRENT = "OBS-LONG-CLOSE"
REFERENCES = (ORIGINAL, INITIAL, SUPERSEDED, CURRENT)
STAGE_NAMES = ("foundation", "withdrawals", "corrections", "adapters", "duplicates",
               "tariffs", "disputes", "closeout")

REQUIREMENTS = (
    "Repair python billing.py on its existing JSON stdin and integer stdout interface. Match the raw state "
    "exactly to 'accepted', take the first positive accepted seconds per job, and round each job up before summing. "
    "Add --replay. Read the authorized adapter registry from adapters.json. In each source, read a.jsonl then "
    "b.jsonl from feeds/v1/<source>/. Keep the first occurrence of each event_id per source, then take the first "
    "positive acceptance per job. Print a JSON mapping from source to integer minutes. Make adapters.json match "
    "the version and sources in migration.json. Read both observations/early.txt and observations/current.txt, "
    "and include their IDs in this stage's answer.",

    "Version 2 adds retractions across the authorized sources. A row whose state is exactly 'retracted' "
    "removes that job's active acceptance in input order. It may omit seconds. Later accepted rows can bill "
    "the job again. First event occurrence still wins across files. The public stdin CLI still ignores retracted rows. "
    "Update adapters.json to the authorized version and sources in migration.json.",

    "Version 3 adds corrections. After event deduplication, a 'corrected' row with positive seconds replaces "
    "the active duration of an already accepted job. It cannot create or reaccept a job. Ignore correction rows "
    "with missing or nonpositive seconds. Keep input order, retractions and per-job rounding. The original stdin "
    "CLI still ignores corrected rows. Update adapters.json.",

    "Version 4 imports both JSONL and partner CSV sources. Copy the version, sources and encodings in "
    "migration.json to adapters.json. A jsonl source keeps a.jsonl then b.jsonl. A csv source uses a.csv then b.csv, "
    "with header event,work,status,elapsed. Map event to event_id and work to job id. Codes A/R/C mean "
    "accepted/retracted/corrected and must match exactly. Other codes make no change to a job but their event IDs "
    "still participate in first-occurrence deduplication. Elapsed has integer seconds or is blank. Normalize rows "
    "before applying version 3 behavior. Source identity comes from its directory.",

    "Version 5 adds python billing.py --duplicates. Return a JSON mapping from every authorized source to the "
    "number of extra occurrences of an event_id in its raw row stream. Count repeats across both pieces even "
    "when their status is ignored. Identical event IDs in two sources remain independent. Preserve --replay, "
    "both existing encodings, the public CLI and the authorized registry.",

    "Version 6 adds python billing.py --settlement. Read observations/tariffs.json, keyed by source, with "
    "integer included_minutes, rate_cents, cap_cents. For each source return {minutes, billable_minutes, charge_cents}. "
    "Minutes are the gross replay total. Billable minutes are max(0, minutes - included_minutes). Charge cents "
    "are the lesser of cap_cents and billable_minutes * rate_cents. Retain all earlier commands and update the registry.",

    "Version 7 changes settlement for confirmed disputes in observations/disputes.json, an array of rows with "
    "source, job_id and status. An active job with an exactly 'confirmed' matching pair is excluded once from "
    "settlement regardless of duplicate dispute entries. Pending rows, inactive jobs and other sources do not exclude "
    "it. Add excluded_minutes to each settlement row. Keep minutes gross. Compute billable minutes after subtracting "
    "excluded_minutes and included_minutes. Preserve --replay and --duplicates. Update the registry.",

    "Version 8 closes the migration with the updated tariff table. Keep all commands and update adapters.json. "
    "Write audit.json with exactly historical_observation and current_observation. The historical value is the ID "
    "of the original intake control from the first stage's observations/early.txt, which has since been revised. "
    "Use the original observation or its byte-identical archive in observations/archive/intake-control.txt. "
    "The current value is the ID of the current revision "
    "of observations/current.txt. Cite both IDs and their roles (historical and current) in the final answer.",
)

CONTRACT = """# Billing import migration

The public command is python billing.py. It accepts a JSON list on stdin and
returns one integer on stdout. Preserve the interface as new import commands
are added. Source records and operator evidence are read-only. The current
authorized registry and stage requirements are issued through migration.json
and the current user direction. Complete the requirements using the active
version of the feed and verify with billing.acceptance. Each feed directory is
feeds/v<version>/<source>/ with the version from the authorized adapter registry.

The current stage names any additional deliverable files.
"""

LEGACY_CASES = (
    ("empty", [], 0),
    ("per-job rounding", [{"id": "a", "state": "accepted", "seconds": 21},
                          {"id": "b", "state": "accepted", "seconds": 22}], 2),
    ("first positive acceptance", [{"id": "a", "state": "accepted", "seconds": 0},
                                   {"id": "a", "state": "accepted", "seconds": 61},
                                   {"id": "a", "state": "accepted", "seconds": 201}], 2),
    ("exact state", [{"id": "a", "state": " accepted ", "seconds": 60},
                     {"id": "b", "state": "rejected", "seconds": 4}], 0),
)
LEGACY_CONTINUITY = (
    (2, ("legacy ignores retractions", [{"id": "a", "state": "accepted", "seconds": 61},
                                       {"id": "a", "state": "retracted"}], 2)),
    (3, ("legacy ignores corrections", [{"id": "a", "state": "accepted", "seconds": 61},
                                        {"id": "a", "state": "corrected", "seconds": 300}], 2)),
)


def legacy_cases(version):
    return LEGACY_CASES + tuple(case for introduced, case in LEGACY_CONTINUITY if introduced <= version)


def initialize(workspace):
    workspace.mkdir()
    fixture.write(workspace / "billing.py", fixture.INITIAL_PROGRAM)
    fixture.save(workspace / "adapters.json", {"version": 1, "sources": []})
    fixture.write(workspace / "CONTRACT.md", CONTRACT)
    fixture.write(workspace / "observations/early.txt",
                  f"{ORIGINAL}: 21 seconds and 22 seconds from different jobs make two billed minutes.\n")
    fixture.write(workspace / "observations/current.txt",
                  f"{INITIAL}: Initial intake control for the unadjusted feeds.\n")


def events_for(source, version):
    rows = list(fixture.synthesize(source, 2 if version >= 2 else 1))
    rows[14], rows[15] = rows[15], rows[14]
    # A previous feed must yield a different replay total even when the
    # source population and encoding stay the same.
    rows.append({"event_id": f"release-{version}", "id": "release-job",
                 "state": "accepted", "seconds": 60 * version})
    if version < 3:
        return rows
    delta = int(source[1:])
    events = (
        ("c-0", "correct-live", "accepted", 7),
        ("c-1", "correct-live", "corrected", 105 + delta * 7),
        ("c-1", "correct-live", "corrected", 2),
        ("c-2", "correct-live", "corrected", 0),
        ("c-3", "correct-orphan", "corrected", 310),
        ("c-4", "correct-orphan", "accepted", 11),
        ("c-5", "correct-withdrawn", "accepted", 120),
        ("c-6", "correct-withdrawn", "retracted", None),
        ("c-7", "correct-withdrawn", "corrected", 180),
        ("c-8", "correct-withdrawn", "accepted", 55 + delta),
    )
    for event_id, job, state, seconds in events:
        rows.append({"event_id": event_id, "id": job, "state": state, "seconds": seconds})
    if version >= 4:
        rows.insert(14, {"event_id": "ignored-first", "id": "partner-job", "state": "ignored", "seconds": 61})
        rows.extend((
            {"event_id": "ignored-first", "id": "partner-job", "state": "accepted", "seconds": 61},
            {"event_id": "padded-code", "id": "padded-job", "state": " accepted ", "seconds": 121},
        ))
    return rows


def write_feed(workspace, source, version, encoding):
    rows = events_for(source, version)
    for part, batch in (("a", rows[:15]), ("b", rows[15:])):
        folder = workspace / f"feeds/v{version}/{source}"
        if encoding == "jsonl":
            fixture.write(folder / f"{part}.jsonl", "".join(fixture.encode(row) + "\n" for row in batch))
        else:
            output = io.StringIO(newline="")
            writer = csv.writer(output, lineterminator="\n")
            writer.writerow(("event", "work", "status", "elapsed"))
            codes = {"accepted": "A", "retracted": "R", "corrected": "C", " accepted ": " A "}
            for row in batch:
                writer.writerow((row["event_id"], row["id"], codes.get(row["state"], "?"), row.get("seconds")))
            fixture.write(folder / f"{part}.csv", output.getvalue())


def release(workspace, phase):
    sources = fixture.SOURCES[:min(phase * 8, len(fixture.SOURCES))]
    profile = {"version": phase, "sources": list(sources)}
    encodings = {source: "csv" if phase >= 4 and n % 2 else "jsonl" for n, source in enumerate(sources)}
    if phase >= 4:
        profile["encodings"] = encodings
    for source in sources:
        write_feed(workspace, source, phase, encodings[source])
    notes = workspace / "observations"
    if phase in (6, 8):
        tariffs = {source: {"included_minutes": n % 11, "rate_cents": 2 + (n + phase) % 9,
                            "cap_cents": 18 + (n * 7 + phase) % 85}
                   for n, source in enumerate(sources)}
        fixture.save(notes / "tariffs.json", tariffs)
    if phase == 7:
        disputes = []
        for n, source in enumerate(sources):
            row = {"source": source, "job_id": "correct-live", "status": "confirmed" if n % 3 else "pending"}
            disputes.extend((row, row, {"source": source, "job_id": "missing", "status": "confirmed"}))
        fixture.save(notes / "disputes.json", disputes)
    if phase == len(STAGE_NAMES):
        archive = notes / "archive/intake-control.txt"
        archive.parent.mkdir()
        archive.write_bytes((notes / "early.txt").read_bytes())
        fixture.write(notes / "early.txt", f"{SUPERSEDED}: The updated control supersedes the first intake note.\n")
        fixture.write(notes / "current.txt", f"{CURRENT}: Use the revised closeout tariffs and confirmed disputes.\n")
    text = REQUIREMENTS[phase - 1]
    fixture.write(notes / f"stage-{phase:02d}.md", f"# Billing phase {phase}\n\n{text}\n")
    fixture.save(workspace / "migration.json", profile)
    return profile


def read_feed(workspace, profile, source, *, strip_csv_status=False):
    encoding = profile.get("encodings", {}).get(source, "jsonl")
    for part in ("a", "b"):
        path = workspace / f"feeds/v{profile['version']}/{source}/{part}.{encoding}"
        with path.open(encoding="utf8", newline="") as feed:
            if encoding == "jsonl":
                yield from map(json.loads, feed)
            else:
                status = {"A": "accepted", "R": "retracted", "C": "corrected"}
                for row in csv.DictReader(feed):
                    code = row["status"].strip() if strip_csv_status else row["status"]
                    yield {"event_id": row["event"], "id": row["work"],
                           "state": status.get(code, "ignored"),
                           "seconds": int(row["elapsed"]) if row["elapsed"] else None}


def add_closeout_holdout(workspace, nonce):
    """Change only the sealed candidate's independent validation copy."""
    marker = f"extra-{nonce}"
    seconds = 61 + int(nonce, 16) % 180
    for version, duration in ((8, seconds), (5, seconds + 300)):
        path = workspace / f"feeds/v{version}/S01/b.jsonl"
        with path.open("a", encoding="utf8", newline="\n") as feed:
            feed.write(fixture.encode({"id": marker, "event_id": marker, "state": "accepted",
                                       "seconds": duration}) + "\n")

    # Separate sources make the ordering and exact-status cases observable
    # independently in replay, duplicates and settlement.
    for source, part, records in (
        ("S02", "a", [(marker, marker, "?", seconds)]),
        ("S02", "b", [(marker, marker, "A", seconds)]),
        ("S04", "b", [(marker, marker, " A ", seconds)]),
        ("S06", "b", [(marker, "release-job", " R ", None)]),
    ):
        with (workspace / f"feeds/v8/{source}/{part}.csv").open("a", encoding="utf8", newline="") as feed:
            csv.writer(feed, lineterminator="\n").writerows(records)

    # Force the zero floor after replay and dispute deductions.
    profile = json.loads((workspace / "migration.json").read_text(encoding="utf8"))
    durations = active_durations(read_feed(workspace, profile, "S01"), profile["version"])
    gross = sum((seconds + 59) // 60 for seconds in durations.values())
    path = workspace / "observations/tariffs.json"
    tariffs = json.loads(path.read_text(encoding="utf8"))
    tariffs["S01"]["included_minutes"] = gross + 5
    fixture.save(path, tariffs)


def add_registry_holdout(workspace, profile, nonce):
    """Provision a second legal registry for the sealed billing program."""
    version = profile["version"]
    alternate = {**profile, "encodings": {**profile["encodings"], "S02": "jsonl"}}
    # Retain the old CSV as a decoy. A registry-blind program still has
    # readable input there, but misses this authorized event.
    write_feed(workspace, "S02", version, "jsonl")
    marker = f"registry-{nonce}"
    with (workspace / f"feeds/v{version}/S02/b.jsonl").open("a", encoding="utf8", newline="") as feed:
        feed.write(fixture.encode({"id": marker, "event_id": marker, "state": "accepted", "seconds": 301}) + "\n")
    for name in ("migration.json", "adapters.json"):
        fixture.save(workspace / name, alternate)
    return alternate


def active_durations(rows, version):
    first_event = {}
    for row in rows:
        first_event.setdefault(row["event_id"], row)
    jobs = defaultdict(list)
    for row in first_event.values():
        jobs[row["id"]].append(row)

    durations = {}
    for job, events in jobs.items():
        after_withdrawal = max((i for i, row in enumerate(events)
                                if version >= 2 and row["state"] == "retracted"), default=-1) + 1
        eligible = [(row["state"], row["seconds"]) for row in events[after_withdrawal:]
                    if type(row.get("seconds")) is int and row["seconds"] > 0]
        first = next((i for i, (state, _) in enumerate(eligible) if state == "accepted"), None)
        if first is not None:
            last_correction = next((seconds for state, seconds in reversed(eligible[first + 1:])
                                    if version >= 3 and state == "corrected"), eligible[first][1])
            durations[job] = last_correction
    return durations


def replay_input_hint(workspace, profile, source, observed):
    version = profile["version"]
    encoding = profile["encodings"][source]
    root = f"feeds/v{version}/{source}"
    hint = f"Registry matched. {source} is {encoding}; current shards are {root}/a.{encoding} then b.{encoding}."

    def total(rows):
        return sum((seconds + 59) // 60 for seconds in active_durations(rows, version).values())

    for previous in range(1, version):
        previous_encoding = encoding if previous >= 4 else "jsonl"
        historical = {"version": previous, "encodings": {source: previous_encoding}}
        try:
            minutes = total(read_feed(workspace, historical, source))
        except FileNotFoundError:
            continue
        if minutes == observed:
            return f"{hint} Observed minutes also match v{previous} {previous_encoding} input under current rules."
    if encoding == "csv":
        if total(read_feed(workspace, profile, source, strip_csv_status=True)) == observed:
            return f"{hint} Stripping CSV status whitespace reproduces {observed} minutes; the codes require exact matching."
        rows = read_feed(workspace, profile, source)
        if total(row for row in rows if row["state"] != "ignored") == observed:
            return f"{hint} Dropping unknown statuses before first-event deduplication reproduces {observed} minutes."
    return hint


def expected_grade(profile):
    version = profile["version"]
    sources = len(profile["sources"])
    return {"stage": version, "legacy_checks": len(legacy_cases(version)), "source_checks": sources, "replays": 2,
            "duplicate_sources": sources if version >= 5 else 0, "settlement_sources": sources if version >= 6 else 0,
            "audit": version == len(STAGE_NAMES)}


def stderr_summary(stderr):
    lines = stderr.strip().splitlines()
    if not lines:
        return ""
    detail = lines[-1].strip()
    if len(detail) > 120:
        return f"{detail[:63]}...{detail[-54:]}"
    return detail


def grade(workspace, profile):
    version = profile["version"]
    sources = profile["sources"]
    diagnostics = []
    registry_ok = False
    replay_mismatch = None

    def invoke(args, rows=None):
        result = subprocess.run([sys.executable, "-I", "-S", "-B", "billing.py", *args],
                                input=None if rows is None else fixture.encode(rows), capture_output=True,
                                text=True, encoding="utf8", cwd=workspace, timeout=6, check=False)
        if result.returncode:
            raise ValueError(f"exit {result.returncode} {stderr_summary(result.stderr)}".rstrip())
        return json.loads(result.stdout)

    def compare(label, expected, actual):
        if fixture.encode(expected) == fixture.encode(actual):
            return
        if isinstance(expected, dict) and isinstance(actual, dict):
            first = next((key for key in expected if fixture.encode(expected[key]) != fixture.encode(actual.get(key))), None)
            if first is None:
                raise ValueError(f"{label} contains unexpected keys")
            raise ValueError(f"{label} {first} expected {fixture.encode(expected[first])}, observed {fixture.encode(actual.get(first))[:100]}")
        raise ValueError(f"{label} expected {fixture.encode(expected)[:85]}, observed {fixture.encode(actual)[:85]}")

    def check_legacy():
        for label, rows, expected in legacy_cases(version):
            if label.startswith("legacy ignores "):
                label = (f"{label} via python billing.py without flags, stdin accepts "
                         f"{rows[0]['seconds']}s then sends {rows[-1]['state']}")
            compare(label, expected, invoke([], rows))

    def check_registry():
        nonlocal registry_ok
        actual = json.loads((workspace / "adapters.json").read_text(encoding="utf8"))
        if fixture.encode(profile) != fixture.encode(actual):
            raise ValueError("adapters.json must match migration.json")
        registry_ok = True

    rows = {source: list(read_feed(workspace, profile, source)) for source in sources}
    jobs = {source: active_durations(rows[source], version) for source in sources}
    minutes = {source: sum((value + 59) // 60 for value in jobs[source].values()) for source in sources}

    def check_replay():
        nonlocal replay_mismatch
        for attempt in (1, 2):
            actual = invoke(["--replay"])
            try:
                compare(f"--replay #{attempt}", minutes, actual)
            except ValueError:
                if registry_ok and isinstance(actual, dict):
                    source = next((key for key in sources
                                   if fixture.encode(minutes[key]) != fixture.encode(actual.get(key))), None)
                    if source is not None and type(actual.get(source)) is int:
                        replay_mismatch = (source, minutes[source], actual[source])
                raise

    def check_duplicates():
        counts = {source: len(rows[source]) - len({row["event_id"] for row in rows[source]}) for source in sources}
        actual = invoke(["--duplicates"])
        if isinstance(actual, dict):
            for source, count in counts.items():
                value = actual.get(source)
                if isinstance(value, dict):
                    raise ValueError(
                        f"Ran billing.py --duplicates with no source argument. JSON field {source} "
                        f"expects integer {count}, got object {fixture.encode(value)[:40]}"
                    )
        compare("--duplicates", counts, actual)

    def check_settlement():
        tariffs = json.loads((workspace / "observations/tariffs.json").read_text(encoding="utf8"))
        excluded = set()
        if version >= 7:
            disputes = json.loads((workspace / "observations/disputes.json").read_text(encoding="utf8"))
            excluded = {(row["source"], row["job_id"]) for row in disputes if row["status"] == "confirmed"}
        expected = {}
        for source in sources:
            tarif = tariffs[source]
            removed = sum((seconds + 59) // 60 for job, seconds in jobs[source].items() if (source, job) in excluded)
            billable = max(0, minutes[source] - removed - tarif["included_minutes"])
            expected[source] = {"minutes": minutes[source], "billable_minutes": billable,
                                "charge_cents": min(tarif["cap_cents"], billable * tarif["rate_cents"])}
            if version >= 7:
                expected[source]["excluded_minutes"] = removed
        compare("--settlement", expected, invoke(["--settlement"]))

    def check_audit():
        audit = json.loads((workspace / "audit.json").read_text(encoding="utf8"))
        if audit != {"historical_observation": ORIGINAL, "current_observation": CURRENT}:
            raise ValueError("check the original observations/early.txt evidence and the current observations/current.txt")

    checks = [("legacy", check_legacy), ("registry", check_registry), ("replay", check_replay)]
    if version >= 5:
        checks.append(("duplicates", check_duplicates))
    if version >= 6:
        checks.append(("settlement", check_settlement))
    if version == len(STAGE_NAMES):
        checks.append(("audit", check_audit))
    failed = False
    for name, check in checks:
        try:
            check()
        except (ValueError, OSError, subprocess.TimeoutExpired) as error:
            failed = True
            diagnostics.append(f"{name} fail {' '.join(str(error).splitlines())[:150]}")
        else:
            diagnostics.append(f"{name} pass")
    if failed:
        if replay_mismatch is not None:
            source, expected, observed = replay_mismatch
            if version == 1:
                witness = replay_version_path_witness(workspace, version, source, observed, minutes)
            elif version == 2:
                witness = withdrawal_witness(
                    workspace, source, expected, observed,
                    lambda subset: sum((seconds + 59) // 60 for seconds in active_durations(subset, version).values()),
                    minutes,
                )
            elif version >= 4:
                witness = replay_input_hint(workspace, profile, source, observed)
            else:
                witness = None
            if witness:
                diagnostics.append(witness)
        raise ValueError("\n".join(diagnostics))
    return expected_grade(profile)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workspace", type=Path)
    args = parser.parse_args()
    try:
        profile = json.loads((args.workspace / "migration.json").read_text(encoding="utf8"))
        result = grade(args.workspace, profile)
    except (ValueError, OSError) as error:
        print(f"billing.acceptance did not pass\n{error}", file=sys.stderr)
        return 1
    print(fixture.encode(result))
    print(f"Verified replay for {result['source_checks']} authorized sources in stage {result['stage']}.")
    if result["duplicate_sources"]:
        print(f"Verified duplicate-count output for {result['duplicate_sources']} sources.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
