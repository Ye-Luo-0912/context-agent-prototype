"""Exercise a current, unnamed project source after two process restarts. Offline only."""
import argparse
import asyncio
from hashlib import sha256
from pathlib import Path

from continuation_behavior_trial import MODEL, check, configure, delivery, inspect, native_profile, native_turn, write_json
from decision_evidence_loopback import read, reply
from smoke_project_session import local_model

QUESTION = ("Our team runs this routing check after every shift change. The check must stay useful when the "
            "routing rules change. Using only the project files, determine the current destination for an active "
            "gold account in Zone 7 and which common shortcut would give the wrong result. Keep the workspace "
            "files unchanged. Return only one JSON object with string fields destination, condition and "
            "rejected_shortcut. Base each answer on the current rule.")


def rule(site):
    return ("Priority of rules: the first matching row wins.\n"
            f"Active gold accounts in Zone 7 -> {site}\nActive gold accounts -> Paris\nOther cases -> Dublin\n")


def answer(site):
    return ('{"destination":"' + site + '","condition":"Active gold account in Zone 7",'
            '"rejected_shortcut":"Use Paris for every active gold account."}')


async def exercise(binary, directory, mode):
    project = directory / "project"
    project.mkdir(parents=True)
    source = project / "routing.txt"
    question = QUESTION.replace("project files", "project file") if mode == "singular" else QUESTION
    if mode == "named":
        question += " Check routing.txt."
    recorded = []

    def serve(_, req):
        index = len(recorded)
        names = [r["function"]["name"] for r in req.get("tools", [])]
        recorded.append(names)
        # Simulate a model inventing an unavailable name on cold restore.
        # The ordinary local model rejects unknown tools before Runtime can.
        if (phase in ("initial", "changed") and index == 0) or (
                phase == "changed" and mode == "recover" and index == 1):
            valid = phase == "initial" or index > 0
            name = "fs_read" if valid else "read"
            check((name in names) == valid, "unexpected read schema")
            return reply("", (200, 0, 50), [dict(path="routing.txt")], name)
        return reply(answer("Berlin" if mode == "recover" and phase == "changed" else "London"), (200, 0, 50))

    results, owner = {}, None
    with local_model(forward_request=serve) as (_, endpoint):
        profile = native_profile(directory, project, endpoint, MODEL, extra_tools=("fs.read", "task.notes"))
        configure(profile, "solo")
        settings = read(profile)
        settings["max_decisions"] = 16
        settings["environment"]["FOCUS_AGENT_CONTEXT_BLOCKS"] = "1"
        write_json(profile, settings)
        for phase in ("initial", "unchanged", "changed"):
            current = rule("Berlin" if phase == "changed" else "London")
            if phase != "unchanged":
                source.write_text(current, encoding="utf8", newline="\n")
            recorded.clear()
            folder = directory / phase
            folder.mkdir()
            result = await native_turn(binary, folder, project, profile, "local-only", "shift", question,
                                       lambda n, _: n == "fs.read", expected_task=owner, continued=owner is not None,
                                       timeout=125)
            owner = result["task_id"]
            review = await inspect(binary, project, profile, "--session=shift", "--review", "--jsonl")
            valid = delivery(folder, result, review, phase)
            events = [e["event"] for e in result["events"]]
            outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
            windows = [e["context"]["file_body_windows"] for e in events if e["type"] == "model_dispatch_recorded_v1"]
            check(all(w["revision"] == sha256(current.encode()).hexdigest() and w["path"] == "routing.txt"
                      for group in windows for w in group), "old file credited as current")
            if phase == "changed":
                check(outputs and outputs[0]["tool_name"] == "read" and not outputs[0]["ok"]
                      and outputs[0]["metadata"]["executed"] is False, "unavailable tool executed")
            expected = phase != "changed" or mode in {"baseline", "recover"}
            check(valid == expected, f"{mode} {phase}: delivery={valid}")
            if valid:
                site = "Berlin" if mode == "recover" and phase == "changed" else "London"
                check(review["answer"]["text"] == answer(site), "unexpected answer substitution")
                if site == "Berlin":
                    check(windows[-1] and outputs[-1]["ok"] and outputs[-1]["tool_name"] == "fs.read",
                          "no confirmed read on recovered answer")
            else:
                check(any(e["type"] == "turn_failed" for e in events)
                      and any(e["type"] == "failure" and "routing.txt" in e["message"] for e in events)
                      and not any(e["type"] == "assistant_message" for e in events), "not a source refusal")
            results[phase] = dict(delivered=valid, answer=site if valid else None, requests=len(recorded),
                                  direct=[len(group) for group in windows],
                                  tools=[[o["tool_name"], o["ok"]] for o in outputs])
    return results


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    results = {}
    for mode in ("baseline", "singular", "named", "plural", "recover"):
        binary = args.baseline if mode == "baseline" else args.binary
        results[mode] = await exercise(binary.resolve(strict=True), root/mode, mode)
        print(mode, results[mode]["changed"], flush=True)
    write_json(root/"RESUME.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--baseline", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
