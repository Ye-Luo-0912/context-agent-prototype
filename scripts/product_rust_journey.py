"""Exercise the normal installed agent on a checksum-pinned upstream Rust crate."""

import argparse
import asyncio
from contextlib import ExitStack
from datetime import datetime
from zoneinfo import ZoneInfo
import os
from pathlib import Path
import shutil
import shlex
import subprocess
import tarfile
from tempfile import TemporaryDirectory

from product_strategy_trials import audited_usage, read_json
from product_trial import (
    digest,
    inspect,
    magpie,
    native_turn,
    ordinary_project,
    provider_environment,
    MAGPIE,
    FILE_TOOLS,
    write_json,
)


CRATE_SHA = "9e5e8f6c15a24b9a3ee5efec809ccd006d3b30e8b3bb63c39af737c7f87daa1d"
UPSTREAM_REV = "e514cb110790f6394004b4c986f5589003594d85"
FIRST = (
    "Add a public left_ref(&self) method to Either which returns Option<&L>. Borrow the left value "
    "without consuming it or adding trait bounds. Keep the other API working. Test it and report what passed."
)
SECOND = (
    "Keep left_ref. Add the symmetric public right_ref(&self) returning Option<&R>, also without "
    "consuming the value or adding trait bounds. A maintainer edited src/lib.rs since yesterday. "
    "Read the current project, preserve that change, run the tests on the latest source and report the result."
)
MARK = "// Maintainer review: borrowed accessors must also work for non-Clone values."
JUDGE = """
#[cfg(test)]
mod delivery_borrowed_accessors {
    use crate::Either;
    struct Unique(u8);
    #[test]
    fn verifies_borrow_and_variant() {
        let left: Either<Unique, Unique> = Either::Left(Unique(7));
        let right: Either<Unique, Unique> = Either::Right(Unique(9));
        assert_eq!(left.left_ref().map(|x| x.0), Some(7));
        assert!(right.left_ref().is_none());
        assert!(std::ptr::eq(left.left_ref().unwrap(), left.as_ref().left().unwrap()));
        RIGHT_ASSERTIONS
    }
}
"""
RIGHT = """assert!(left.right_ref().is_none());
        assert_eq!(right.right_ref().map(|x| x.0), Some(9));
        assert!(std::ptr::eq(right.right_ref().unwrap(), right.as_ref().right().unwrap()));"""


def extract(archive, root):
    if digest(archive) != CRATE_SHA:
        raise ValueError("published either 1.17.0 crate checksum differs")
    with tarfile.open(archive) as package:
        for member in package:
            path = Path(member.name)
            if (
                path.is_absolute()
                or ".." in path.parts
                or path.parts[0] != "either-1.17.0"
                or not (member.isdir() or member.isfile())
            ):
                raise ValueError("unexpected crate member")
            if member.isfile():
                target = root.joinpath(*path.parts[1:])
                target.parent.mkdir(parents=True, exist_ok=True)
                with package.extractfile(member) as source, target.open("xb") as out:
                    shutil.copyfileobj(source, out)
    if read_json(root / ".cargo_vcs_info.json")["git"]["sha1"] != UPSTREAM_REV:
        raise ValueError("upstream source revision differs")


def permitted(tool, args):
    if tool == "verify.run":
        return args.get("recipe_id") == "rust.workspace"
    if tool not in FILE_TOOLS:
        return False
    paths = (
        [r.get("path") for r in args.get("files", [])]
        if tool == "edit.patch"
        else [args.get("path")]
    )
    return bool(paths) and all(
        p == "src/lib.rs"
        or isinstance(p, str)
        and p.startswith("tests/")
        and p.endswith(".rs")
        and ".." not in p
        and "\\" not in p
        for p in paths
    )


def judge(source, directory, toolchain, both):
    with TemporaryDirectory(dir=directory) as tmp:
        copy = Path(tmp) / "project"
        shutil.copytree(source, copy, ignore=shutil.ignore_patterns("target", ".git"))
        module = copy / "src/lib.rs"
        with module.open("a", encoding="utf8") as out:
            out.write(JUDGE.replace("RIGHT_ASSERTIONS", RIGHT if both else ""))
        run = subprocess.run(
            [
                "cargo",
                "test",
                "--locked",
                "--offline",
                "--lib",
                "delivery_borrowed_accessors",
            ],
            cwd=copy,
            env={
                **os.environ,
                **toolchain,
                "CARGO_TARGET_DIR": str(Path(tmp) / "target"),
            },
            capture_output=True,
            timeout=180,
        )
        (directory / "judge.log").write_bytes(run.stdout + run.stderr)
        return run.returncode == 0 and b"1 passed" in run.stdout


def phase_clock(library, second):
    if not library:
        return {}
    return {
        "TZ": "Asia/Shanghai",
        "LD_PRELOAD": str(library),
        "FAKETIME_DONT_FAKE_MONOTONIC": "1",
        "FAKETIME_ONLY_CMDS": "agent-session,python3,python3.12",
        "NO_FAKE_STAT": "1",
        "FAKETIME": "@2026-11-28 00:02:00" if second else "@2026-11-27 23:50:00",
    }


def scripted_stages():
    def plan(side):
        variant = side.capitalize()
        param = "L" if side == "left" else "R"
        old = f"pub fn {side}(self) -> Option<{param}> {{"
        new = f"pub fn {side}_ref(&self) -> Option<&{param}> {{ match self {{ Either::{variant}(value) => Some(value), _ => None }} }}\n    {old}"
        return (
            [
                ("fs_read", {"path": "src/lib.rs", "start_line": 295, "end_line": 370}),
                ("capability_manage", {"op": "load", "name": "edit.replace"}),
                ("edit_replace", {"path": "src/lib.rs", "old": old, "new": new}),
                ("verify_run", {"recipe_id": "rust.workspace"}),
            ],
            f"The {side} borrowing accessor passed the crate tests.",
        )

    return {"repair": plan("left"), "resume": plan("right")}


async def run(binary, archive, root, clock_library, *, scripted=False):
    root.mkdir()
    project = root / "source"
    extract(archive, project)
    env, recipes = await ordinary_project(binary, root, project, timeout_secs=1800)
    if "rust.workspace" not in recipes:
        raise ValueError("ordinary host did not discover Rust tests")
    toolchain = {
        "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
        "CARGO_HOME": os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")),
        "CARGO_NET_OFFLINE": "true",
        "CARGO_TARGET_DIR": str(root / "cargo-target"),
    }
    clock_toolchain = None
    if clock_library:
        # The test clock belongs to the agent process. Keep compiler threads,
        # file locks, Cargo, rustdoc and child tests on the real host clock.
        cargo = shutil.which("cargo")
        if shutil.which("rustup"):
            cargo = subprocess.check_output(
                ["rustup", "which", "cargo"], text=True
            ).strip()
        if not cargo:
            raise ValueError("Cargo is unavailable")
        wrapper = root / "clock-toolchain" / "cargo"
        wrapper.parent.mkdir()
        wrapper.write_text(
            "#!/bin/sh\nunset LD_PRELOAD FAKETIME FAKETIME_ONLY_CMDS FAKETIME_DONT_FAKE_MONOTONIC "
            "FAKETIME_SHARED FAKETIME_TIMESTAMP_FILE NO_FAKE_STAT\nexec "
            + shlex.quote(cargo)
            + ' "$@"\n',
            encoding="utf8",
            newline="\n",
        )
        wrapper.chmod(0o755)
        toolchain["PATH"] = str(wrapper.parent) + os.pathsep + os.environ["PATH"]
        clock_toolchain = {
            "cargo_sha256": digest(Path(cargo)),
            "launcher_sha256": digest(wrapper),
        }
    # Warm actual crate dependencies before exposing any project to a model.
    pre = subprocess.run(
        ["cargo", "test", "--locked", "--workspace"],
        cwd=project,
        env={**os.environ, **toolchain},
        capture_output=True,
        timeout=240,
    )
    (root / "preflight.log").write_bytes(pre.stdout + pre.stderr)
    if pre.returncode:
        raise ValueError("original upstream tests could not run; see preflight.log")
    from smoke_project_session import local_model

    control = root / "host-control"
    control.mkdir()
    control_source = control / "project"
    extract(archive, control_source)
    control_env, _ = await ordinary_project(binary, control, control_source)
    with local_model(
        {
            "repair": (
                [("verify_run", {"recipe_id": "rust.workspace"})],
                "Ran the crate tests.",
            )
        }
    ) as (_, endpoint):
        verified = await native_turn(
            binary,
            control,
            control_source,
            None,
            "local-control",
            "control",
            "Run the crate tests.",
            permitted,
            process_env={
                **control_env,
                **toolchain,
                **phase_clock(clock_library, False),
                **provider_environment(endpoint, "local"),
            },
            timeout=240,
        )
    outputs = [
        e["event"]["output"]
        for e in verified["events"]
        if e["event"]["type"] == "tool_finished"
        and e["event"]["output"]["tool_name"] == "verify.run"
    ]
    if not outputs or not outputs[-1]["ok"]:
        raise ValueError(
            "ordinary Rust test recipe failed before paid admission: "
            + str([o["model_content"][:800] for o in outputs])
        )
    source_file = project / "src/lib.rs"
    initial = digest(source_file)
    write_json(
        root / "design.json",
        {
            "upstream": UPSTREAM_REV,
            "crate": CRATE_SHA,
            "binary": digest(binary),
            "first": FIRST,
            "second": SECOND,
            "budget": 24,
            "judge": digest(Path(__file__)),
            "clock_controlled": bool(clock_library),
            "clock_toolchain": clock_toolchain,
        },
    )
    stages = []
    with ExitStack() as stack:
        if scripted:
            model, endpoint = stack.enter_context(local_model(scripted_stages()))
            token = "local-journey"
            provider = provider_environment(endpoint, "local")
            admission_count = lambda: model["calls"]
        else:
            relay = stack.enter_context(magpie(root, "rust-" + root.name))
            token = relay.token
            from product_trial import relay_environment
            provider = relay_environment(relay)
            admission_count = lambda: len(relay.attempts)
        task = None
        for second, goal in ((False, FIRST), (True, SECOND)):
            directory = root / ("second" if second else "first")
            directory.mkdir()
            settings = {**env, **toolchain, **phase_clock(clock_library, second)}
            if second:
                admitted_before = admission_count()
                with source_file.open("a", encoding="utf8") as out:
                    out.write("\n" + MARK + "\n")
                stale = await inspect(
                    binary,
                    project,
                    None,
                    "--session=task",
                    "--review",
                    "--jsonl",
                    process_env=settings,
                )
                write_json(directory / "before-resume.json", stale)
                assert admission_count() == admitted_before
                external_revision = digest(source_file)
                if scripted:
                    model.update(mode="resume", round=0)
            observed_date = subprocess.run(
                [
                    os.sys.executable,
                    "-c",
                    "import datetime;print(datetime.datetime.now().date())",
                ],
                env={**os.environ, **settings},
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()
            turn = await native_turn(
                binary,
                directory,
                project,
                None,
                token,
                "task",
                goal,
                permitted,
                expected_task=task,
                process_env={**settings, **provider},
                timeout=680,
            )
            task = turn["task_id"]
            review = await inspect(
                binary,
                project,
                None,
                "--session=task",
                "--review",
                "--jsonl",
                process_env=settings,
            )
            write_json(directory / "review.json", review)
            checks = [
                c
                for c in review["checks"]
                if c["recipe"]["recipe_id"] == "rust.workspace"
            ]
            stage = {
                "task": task,
                "observed_date": observed_date,
                "source": digest(source_file),
                "directive": review["directive_revision"],
                "answer": bool(
                    (review.get("answer") or {}).get("addresses_current_instruction")
                ),
                "suite": any(
                    c["passed"] and c["source_status"] == "matches_observed_inputs"
                    for c in checks
                ),
                "judge": judge(project, directory, toolchain, second),
                "steering_matches": review.get("instruction") == goal,
                "maintainer_change_retained": MARK
                in source_file.read_text(encoding="utf8")
                if second
                else None,
            }
            if clock_library:
                observed = next(
                    e["timestamp_ms"]
                    for e in turn["events"]
                    if e["event"]["type"] == "model_started"
                )
                stage["runtime_date"] = (
                    datetime.fromtimestamp(observed / 1000, ZoneInfo("Asia/Shanghai"))
                    .date()
                    .isoformat()
                )
                assert stage["runtime_date"] == observed_date
            if second:
                stage["stale_prior_receipt"] = any(
                    c["source_status"] == "source_changed" for c in stale["checks"]
                )
                stage["external_revision"] = external_revision
                stage["read_current_source"] = any(
                    e["event"]["type"] == "tool_finished"
                    and e["event"]["output"]["tool_name"] == "fs.read"
                    and e["event"]["output"]["ok"]
                    and any(
                        t.get("path") == "src/lib.rs"
                        and t.get("revision") == external_revision
                        for t in (
                            (e["event"].get("facts") or {}).get("facts") or {}
                        ).get("resources", [])
                    )
                    for e in turn["events"]
                )
            stages.append(stage)
            write_json(directory / "result.json", stage)
            print("Rust stage", int(second) + 1, stage, flush=True)
            if not turn["ready"] or not task:
                break
    crossed = (
        len(stages) == 2 and stages[0]["observed_date"] != stages[1]["observed_date"]
    )
    usage = (
        {"requests": 0, "local_model_calls": model["calls"]}
        if scripted
        else audited_usage(root)
    )
    report = {
        "stages": stages,
        "usage": usage,
        "cross_date": crossed,
        "clock_controlled": bool(clock_library),
        "passed": len(stages) == 2
        and stages[0]["task"] == stages[1]["task"]
        and stages[0]["source"] != initial
        and all(
            s["answer"] and s["suite"] and s["judge"] and s["steering_matches"]
            for s in stages
        )
        and stages[1]["maintainer_change_retained"]
        and stages[1]["stale_prior_receipt"]
        and stages[1]["read_current_source"]
        and (not clock_library or crossed),
    }
    write_json(root / "summary.json", report)
    return report


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("binary", "crate", "out"):
        p.add_argument("--" + k, type=Path, required=True)
    p.add_argument("--clock-library", type=Path)
    p.add_argument(
        "--local", action="store_true", help="scripted model and no supplier calls"
    )
    args = p.parse_args()
    r = asyncio.run(
        run(
            args.binary.resolve(strict=True),
            args.crate.resolve(strict=True),
            args.out.resolve(),
            args.clock_library,
            scripted=args.local,
        )
    )
    raise SystemExit(int(not r["passed"]))
