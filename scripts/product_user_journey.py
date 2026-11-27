"""A real iniconfig project, an external edit, a pre-forward budget stop, and ordinary operator handoff."""

import argparse
import asyncio
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import venv

from product_trial import (
    FILE_TOOLS,
    clean_env,
    digest,
    inspect,
    magpie,
    native_turn,
    ordinary_project,
    relay_environment,
    write_json,
)
from product_strategy_trials import audited_usage, read_json
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay


REVISION = "93f5930e668c0d1ddf4597e38dd0dea4e2665e7a"
ARCHIVE_SHA = "8547495e738c213e4a583e17e5b80aef2af720a4a92a95df5edebcc831cdba47"
MODULE = "src/iniconfig/__init__.py"
FIRST = (
    "Add SectionWrapper.keys() to iniconfig. It should yield the option names in the section's existing "
    "iteration order, including for an empty section. Preserve the other APIs. Test it on your selected "
    "cases and with the project tests, then report the observed result."
)
SECOND = (
    "Keep keys(). A maintainer has edited src/iniconfig/__init__.py since the last delivery. Inspect and "
    "preserve that change. Add SectionWrapper.values() yielding just the values in the same order as keys(), "
    "including for an empty section. Run the project tests on the latest source and report the evidence."
)
MARK = "# Maintainer note: section accessors must preserve declaration order."
CHECK = """import sys, pathlib
from iniconfig import IniConfig
import iniconfig
assert pathlib.Path(iniconfig.__file__).resolve()==pathlib.Path(sys.argv[1]).resolve()
c=IniConfig('memory', data='[unrelated]\\na=stale\\n[section]\\nz=last\\na=first\\n[empty]\\n')
s=c['section']; empty=c['empty']
keys=s.keys()
assert iter(keys) is keys and list(keys)==['z','a'] and list(empty.keys())==[]
assert list(s.items())==[('z','last'),('a','first')]
if sys.argv[2]=='both':
    values=s.values()
    assert iter(values) is values and list(values)==['last','first'] and list(empty.values())==[]
    assert list(zip(s.keys(),s.values()))==list(s.items())
print('public inheritance, order, iteration, empty section and legacy items checked')
"""


def prepare(archive, root, wheelhouse):
    if digest(archive) != ARCHIVE_SHA:
        raise ValueError("unexpected upstream source archive")
    project = root / "source"
    project.mkdir()
    with tarfile.open(archive) as pack:
        for member in pack:
            parts = Path(member.name).parts
            if (
                not parts
                or parts[0] != "iniconfig-" + REVISION
                or ".." in parts
                or not (member.isfile() or member.isdir())
            ):
                raise ValueError("unexpected source member")
            if member.isfile():
                dest = project.joinpath(*parts[1:])
                dest.parent.mkdir(parents=True, exist_ok=True)
                with pack.extractfile(member) as stream, dest.open("xb") as out:
                    shutil.copyfileobj(stream, out)
    envdir = root / "python"
    venv.EnvBuilder(with_pip=True).create(envdir)
    python = envdir / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    install = subprocess.run(
        [
            str(python),
            "-m",
            "pip",
            "install",
            "--no-index",
            "--disable-pip-version-check",
            "--find-links",
            str(wheelhouse),
            "pytest==8.3.5",
        ],
        capture_output=True,
        timeout=150,
    )
    if install.returncode:
        raise ValueError(install.stderr.decode(errors="replace")[-600:])
    site = Path(
        subprocess.check_output(
            [str(python), "-c", "import site;print(site.getsitepackages()[-1])"],
            text=True,
        ).strip()
    ).resolve()
    if not site.is_relative_to(envdir.resolve()):
        raise ValueError("project environment is not private")
    (site / "00_current_project.pth").write_text(
        "import os,sys;sys.dont_write_bytecode=True;sys.path.insert(0,"
        + repr(str(project / "src"))
        + ");os.environ['PYTEST_ADDOPTS']='-p no:cacheprovider'\n",
        encoding="utf8",
    )
    module = project / MODULE
    location = subprocess.check_output(
        [str(python), "-I", "-c", "import iniconfig;print(iniconfig.__file__)"],
        text=True,
    )
    if not Path(location.strip()).samefile(module):
        raise ValueError("tests would exercise a different installation")
    upstream = subprocess.run(
        [str(python), "-m", "pytest", "-q"],
        cwd=project,
        capture_output=True,
        timeout=90,
    )
    (root / "upstream-tests.log").write_bytes(upstream.stdout + upstream.stderr)
    if upstream.returncode:
        raise ValueError("upstream suite failed before any supplier request")
    return project, python


def permitted(tool, args):
    if tool == "verify.run":
        return args.get("recipe_id") == "python.pytest"
    if tool not in FILE_TOOLS:
        return False
    names = (
        [f.get("path") for f in args.get("files", [])]
        if tool == "edit.patch"
        else [args.get("path")]
    )
    return bool(names) and all(
        isinstance(n, str)
        and (
            n == MODULE
            or n.startswith("testing/")
            and n.endswith(".py")
            and all(s not in ("", ".", "..") for s in n.split("/"))
            and "\\" not in n
        )
        for n in names
    )


def plans():
    anchor = "    def items(self) -> Iterator[tuple[str, str]]:"

    def actions(name, body):
        return (
            [
                ("fs_read", {"path": MODULE, "start_line": 80, "end_line": 111}),
                ("capability_manage", {"op": "load", "name": "edit.replace"}),
                (
                    "edit_replace",
                    {
                        "path": MODULE,
                        "old": anchor,
                        "new": f"    def {name}(self) -> Iterator[str]:\n        {body}\n\n"
                        + anchor,
                    },
                ),
                ("verify_run", {"recipe_id": "python.pytest"}),
            ],
            f"The {name} accessor is implemented. The project suite passed.",
        )

    return {
        "repair": actions("keys", "yield from self"),
        "resume": actions("values", "for key in self:\n            yield self[key]"),
    }


async def run(binary, archive, wheels, root, scripted=False, *, first_window=24):
    if not 1 <= first_window <= 24:
        raise ValueError("first window must fit the fixed 24-request Task")
    root.mkdir()
    project, python = prepare(archive, root, wheels)
    env, recipes = await ordinary_project(
        binary,
        root,
        project,
        timeout_secs=1200,
        discovery_env={"AGENT_PYTHON": str(python)},
    )
    if "python.pytest" not in recipes:
        raise ValueError("ordinary project failed to discover pytest")
    module = project / MODULE
    write_json(
        root / "design.json",
        {
            "upstream_git": REVISION,
            "archive": ARCHIVE_SHA,
            "binary": digest(binary),
            "judge": digest(Path(__file__)),
            "directives": [FIRST, SECOND],
            "total_requests": 24,
            "first_window": first_window,
            "scope": "standalone upstream source copy",
            "scripted": scripted,
        },
    )
    stages = []
    with ExitStack() as stack:
        if scripted:
            model, url = stack.enter_context(local_model(plans()))
            paid = CredentialRelay(
                upstream=url,
                credential="",
                model="local-model",
                allow_unauthenticated_loopback=True,
                max_requests=24,
                max_input_tokens_total=390000,
                max_output_tokens_total=98000,
                max_output_tokens=4096,
                ledger_identity="local-" + root.name,
                attempt_ledger_path=root / "attempts.jsonl",
            )
            stack.callback(paid.save_receipt, root / "local-wire.json")
            stack.callback(paid.close)
            token = paid.token
            provider = {**relay_environment(paid), "OPENAI_MODEL": "local-model"}
            count = lambda: model["calls"]
        else:
            paid = stack.enter_context(magpie(root, "journey-" + root.name))
            token = paid.token
            provider = relay_environment(paid)
            count = lambda: len(paid.attempts)

        async def stage(directory, task=None, *, second_directive=False):
            directory.mkdir()
            turn = await native_turn(
                binary,
                directory,
                project,
                None,
                token,
                "task",
                FIRST if task is None else "",
                permitted,
                expected_task=task,
                continued=task is not None,
                process_env={**env, **provider},
                timeout=650,
            )
            before = count()
            review = await inspect(
                binary,
                project,
                None,
                "--session=task",
                "--review",
                "--jsonl",
                process_env=env,
            )
            assert count() == before
            write_json(directory / "review.json", review)
            grade = subprocess.run(
                [
                    str(python),
                    "-I",
                    "-c",
                    CHECK,
                    str(module),
                    "both" if second_directive else "first",
                ],
                cwd=project,
                env=clean_env(),
                capture_output=True,
                timeout=30,
            )
            (directory / "judge.log").write_bytes(grade.stdout + grade.stderr)
            result = {
                "task": turn["task_id"],
                "revision": review["directive_revision"],
                "source": digest(module),
                "answer": bool(
                    (review.get("answer") or {}).get("addresses_current_instruction")
                ),
                "judge": grade.returncode == 0,
                "suite": any(
                    c["passed"]
                    and c["source_status"] == "matches_observed_inputs"
                    and c["recipe"]["recipe_id"] == "python.pytest"
                    for c in review["checks"]
                ),
            }
            return result, turn

        paid.set_forward_ceiling(first_window)
        first, _ = await stage(root / "first")
        first_reopen = False
        if not first["answer"]:
            review = read_json(root / "first/review.json")
            failure = review["latest_turn"].get("outcome", {}).get("class")
            if (
                failure == "run_request_budget"
                and first_window < 24
                and review["continuation"].get("command")
                and not paid.budget_unknown
            ):
                # The operator can spend the remaining original allocation on
                # the same directive. No unconfirmed dispatch is retried.
                paid.set_forward_ceiling(24)
                first, _ = await stage(root / "first-continued", first["task"])
                first_reopen = True
        stages.append(first)
        ready = read_external = stale = False
        external = None
        if first["answer"] and first["suite"] and first["judge"]:
            with module.open("a", encoding="utf8") as out:
                out.write("\n" + MARK + "\n")
            external = digest(module)
            pre = await inspect(
                binary,
                project,
                None,
                "--session=task",
                "--review",
                "--jsonl",
                process_env=env,
            )
            write_json(root / "after-external-edit.json", pre)
            stop = root / "interruption"
            stop.mkdir()
            # Same profile, relay, ledger and hard cap throughout the handoff.
            admitted = len(paid.attempts)
            prior_refusals = paid.rejections.get("request_limit", 0)
            paid.set_forward_ceiling(admitted)
            await native_turn(
                binary,
                stop,
                project,
                None,
                token,
                "task",
                SECOND,
                permitted,
                expected_task=first["task"],
                process_env={**env, **provider},
                timeout=120,
            )
            assert (
                len(paid.attempts) == admitted
                and paid.rejections.get("request_limit") == prior_refusals + 1
            )
            before = count()
            handoff = await inspect(
                binary,
                project,
                None,
                "--session=task",
                "--review",
                "--jsonl",
                process_env=env,
            )
            write_json(stop / "review.json", handoff)
            assert count() == before
            ready = bool(
                handoff["instruction"] == SECOND
                and handoff["continuation"].get("command")
                and (handoff["latest_turn"].get("outcome") or {}).get("class")
                == "run_request_budget"
                and digest(module) == external
            )
            read_external = False
            if ready:
                paid.set_forward_ceiling(paid.max_requests)
                if scripted:
                    model.update(mode="resume", round=0)
                second, turn = await stage(
                    root / "second", first["task"], second_directive=True
                )
                read_external = any(
                    e["event"]["type"] == "tool_finished"
                    and e["event"]["output"]["ok"]
                    and e["event"]["output"]["tool_name"] == "fs.read"
                    and any(
                        r.get("path") == MODULE and r.get("revision") == external
                        for r in (
                            (e["event"].get("facts") or {}).get("facts") or {}
                        ).get("resources", [])
                    )
                    for e in turn["events"]
                )
                stages.append(second)
            stale = any(c["source_status"] == "source_changed" for c in pre["checks"])
    metering = (
        {"requests": 0, "local_model_calls": model["calls"]}
        if scripted
        else audited_usage(root)
    )
    report = {
        "stages": stages,
        "budget_stop_recoverable": ready,
        "refused_forwards": 0,
        "offline_review_calls": 0,
        "retained_maintainer_edit": MARK in module.read_text(encoding="utf8"),
        "read_external_revision": read_external,
        "external_revision": external,
        "prior_receipt_stale": stale,
        "usage": metering,
        "operator_resumptions": int(ready) + int(first_reopen),
        "same_task": all(s["task"] == first["task"] for s in stages),
    }
    report["passed"] = (
        len(stages) == 2
        and report["same_task"]
        and ready
        and stale
        and read_external
        and report["retained_maintainer_edit"]
        and all(s["answer"] and s["judge"] and s["suite"] for s in stages)
    )
    write_json(root / "summary.json", report)
    print(json.dumps(report, ensure_ascii=False), flush=True)
    return report


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for arg in ("binary", "archive", "wheelhouse", "out"):
        p.add_argument("--" + arg, required=True, type=Path)
    p.add_argument("--local", action="store_true")
    p.add_argument("--first-window", type=int, default=24)
    args = p.parse_args()
    result = asyncio.run(
        run(
            args.binary.resolve(strict=True),
            args.archive.resolve(strict=True),
            args.wheelhouse.resolve(strict=True),
            args.out.resolve(),
            args.local,
            first_window=args.first_window,
        )
    )
    raise SystemExit(int(not result["passed"]))
