"""Local-only sensitivity check for the recorded checkout read sequence. No model or answer scoring."""
import argparse
import asyncio
import csv
from pathlib import Path

from audit_continuation_behavior import missing_rules, read
from continuation_behavior_trial import LIMITS, MODEL, WINDOW, cases, check, configure, design, instruction
from product_trial import native_profile, native_turn, write_json
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay


def read_batches(folder, case):
    with (folder / "REQUESTS.csv").open(encoding="utf8", newline="") as f:
        rows = [r for r in csv.DictReader(f) if r["arm"] == "choice" and r["phase"] == "initial"]
    # Replay only the uninterrupted read prefix through the first proposed answer.
    first_answer = next(i for i, r in enumerate(rows) if not r["reads"])
    batches = []
    paths = {Path(p).stem: p for p in case.files}
    for row in rows[:first_answer]:
        batch = []
        for item in row["reads"].split():
            name, lines = item.split("@")
            lo, hi = map(int, lines.split("-"))
            path = paths[name]
            check(1 <= lo <= hi <= len(case.files[path].splitlines()), "out-of-bounds read")
            args = {"path": path}
            # Native calls in batches 1, 2 and 12 requested the whole file implicitly.
            if int(row["attempt"]) not in (1, 2, 12):
                args.update(start_line=lo, end_line=hi)
            batch.append(args)
        batches.append(batch)
    return rows, batches


async def replay(binary, folder, source, window, narrow):
    folder.mkdir()
    case = cases()[0]
    rows, batches = read_batches(source, case)
    project = folder / "project"
    project.mkdir()
    case.seed(project)
    revisions = read(source / "PLAN.json")["phases"]["initial"]["sources"]
    actions = {}
    for i, batch in enumerate(batches):
        if narrow and i >= 2:
            for call in batch:
                if call["path"] == "price/catalog.py":
                    call.update(start_line=1, end_line=4)
                elif call["path"] == "fulfill/region.py":
                    call.update(start_line=147, end_line=152)
        actions[i] = [("fs_read", call) for call in batch]

    def usage(i, _):
        # Fixed synthetic counters for all arms, even with a different context size.
        prompt, output = int(rows[i]["input_tokens"]), int(rows[i]["output_tokens"])
        return dict(prompt_tokens=prompt, completion_tokens=output, total_tokens=prompt + output)

    plans = {"repair": ([calls[0] for calls in actions.values()], "Scripted end of read sequence.")}
    with local_model(plans, additional_calls_for_request=lambda i, _: actions[i][1:],
                     usage_for_request=usage) as (_, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="scripted", model=MODEL,
                                attempt_ledger_path=folder / "attempts.jsonl",
                                ledger_identity=folder.name, **LIMITS)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            settings = read(profile)
            settings["environment"]["OPENAI_CONTEXT_WINDOW"] = str(window)
            write_json(profile, settings)
            result = await native_turn(binary, folder, project, profile, relay.token, "audit",
                                       instruction(case, "initial"), lambda name, _: name == "fs.read", timeout=90)
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")
    events = [e["event"] for e in result["events"]]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    expected = [call for batch in batches for call in batch]
    check(result["code"] == 0 and len(outputs) == len(expected) and not any(
        e["type"] in {"turn_failed", "recovery_required", "turn_cancelled"} for e in events), "replay failed")
    for o, args in zip(outputs, expected, strict=True):
        meta, path = o["metadata"], args["path"]
        check(o["ok"] and o["tool_name"] == "fs.read" and meta["revision"] == revisions[path]
              and meta["path"] == path and meta["start_line"] == args.get("start_line", 1)
              and meta["end_line"] == args.get("end_line", len(case.files[path].splitlines())), "unexpected read")
    contexts = [e["context"] for e in events if e["type"] == "model_dispatch_recorded_v1"]
    k = len(batches) + 1
    check(len(contexts) == len(relay.attempts) >= k and all(a["state"] == "completed" for a in relay.attempts),
          "incomplete scripted exchanges")
    missing, sizes = [], []
    for c, a in zip(contexts[:k], relay.attempts[:k], strict=True):
        absent = missing_rules(c["file_body_windows"], case, revisions)
        missing.append(" ".join(Path(p).stem for p in absent))
        sizes.append(a["input_bytes"])
    return dict(window=window, targeted_rereads=narrow, reads=len(outputs), local_requests=len(contexts),
                missing_by_dispatch=missing, bytes_by_dispatch=sizes, bytes_through_proposal=sum(sizes),
                complete_after_first_reads=missing[2:].count(""), matches_original=missing == [
                    r["missing_rules"] for r in rows[:k]])


async def main(args):
    source, binary, out = args.source.resolve(), args.binary.resolve(), args.output.resolve()
    check(design(binary) == read(source / "PLAN.json"), "source or binary drift")
    out.mkdir(parents=True, exist_ok=False)
    results = {}
    for name, window, narrow in (("original", WINDOW, False), ("larger", 16384, False), ("ranges", WINDOW, True)):
        results[name] = await replay(binary, out / name, source, window, narrow)
        print(name, results[name])
    write_json(out / "WINDOWS.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--source", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
