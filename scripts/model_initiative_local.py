"""Measure local model choices on the native initiative fixtures."""
import argparse
import asyncio
from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
import time
from urllib.error import URLError
from urllib.request import build_opener, ProxyHandler

from model_initiative_native import cold_case, configure
from product_trial import inspect, native_profile, native_turn, write_json


@contextmanager
def loopback(args, log):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    address = f"http://127.0.0.1:{port}"
    env = dict(os.environ, LD_LIBRARY_PATH=str(args.server.parent))
    command = [str(args.server), "-m", str(args.model), "--host", "127.0.0.1",
               "--port", str(port), "--alias", "local", "--jinja", "--temp", "0", "--seed", "42",
               "--chat-template-kwargs", '{"enable_thinking":false}',
               "--cache-ram", "0", "-np", "1", "-c", str(args.context), "-t", str(args.threads), "--no-warmup"]
    with log.open("wb") as output:
        process = subprocess.Popen(command, env=env, stdout=output, stderr=subprocess.STDOUT)
        try:
            client = build_opener(ProxyHandler({}))
            for _ in range(120):
                if process.poll() is not None:
                    raise RuntimeError(f"Local model exited during startup. See {log}")
                try:
                    with client.open(address + "/health", timeout=2):
                        break
                except URLError:
                    time.sleep(0.5)
            else:
                raise RuntimeError(f"Local model startup timed out. See {log}")
            yield address + "/v1"
        finally:
            process.terminate()
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def usage_from_native(result):
    return [{"role": event.get("role"), "input": event["input_tokens"],
             "cached": event.get("cached_input_tokens"), "output": event["output_tokens"]}
            for row in result["events"] for event in [row["event"]] if event["type"] == "model_used"]


async def live_review(binary, directory, endpoint, enabled):
    project = directory / "project"
    project.mkdir(parents=True)
    (project / "policy.txt").write_text("A test can be collected without executing its assertions.\n", encoding="utf8")
    (project / "run.txt").write_text(
        "Ran 2 case callbacks. case_zero: skipped before callback. case_negative: passed.\n",
        encoding="utf8",
    )
    profile = native_profile(directory, project, endpoint, "local", extra_tools=("fs.read",))
    config = configure(profile, max_decisions=7)
    config["environment"]["OPENAI_MAX_OUTPUT_TOKENS"] = "224"
    if enabled:
        config["environment"]["FOCUS_AGENT_FILE_REVIEW"] = "1"
    write_json(profile, config)
    goal = "Use the run record in run.txt and tell me whether the zero-input assertion executed."
    result = await native_turn(binary, directory, project, profile, "loopback", "scope", goal,
                               lambda tool, a: tool == "fs.read" and a.get("path") in {"run.txt", "policy.txt"},
                               timeout=300)
    review = await inspect(binary, project, profile, "--session=scope", "--review", "--jsonl")
    events = [row["event"] for row in result["events"]]
    return {
        "delivery": review["delivery"],
        "answer": (review.get("answer") or {}).get("text"),
        "model_usage": usage_from_native(result),
        "review_forwards": sum(e["type"] == "model_used" and e.get("role") == "evidence_review" for e in events),
        "tools": [e["output"].get("metadata", {}).get("path") for e in events if e["type"] == "tool_finished"],
    }


async def compare_choices(args):
    report = {"cold": {}, "review": {}}
    for label, binary, changed in [
        ("baseline-stable", args.baseline, False), ("candidate-stable", args.candidate, False),
        ("candidate-changed", args.candidate, True), ("baseline-changed", args.baseline, True),
    ]:
        start = time.monotonic()
        with loopback(args, args.output / f"{label}.log") as endpoint:
            row = await cold_case(binary, args.output / label, changed=changed, live_endpoint=endpoint,
                                 source_refresh=args.source_refresh and label.startswith("candidate"))
        report["cold"][label] = {**row, "wall_seconds": round(time.monotonic() - start, 3)}
        write_json(args.output / "choices.json", report)
        print(label, row, flush=True)
    if args.cold_only:
        return
    for enabled in (False, True):
        label = "available" if enabled else "single"
        with loopback(args, args.output / f"review-{label}.log") as endpoint:
            row = await live_review(args.candidate, args.output / f"review-{label}", endpoint, enabled)
        report["review"][label] = row
        write_json(args.output / "choices.json", report)
        print(label, row, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("server", "model", "baseline", "candidate", "output"):
        parser.add_argument("--" + key, required=True, type=lambda value: Path(value).resolve())
    parser.add_argument("--threads", type=int, default=6)
    parser.add_argument("--context", type=int, default=32768)
    parser.add_argument("--source-refresh", action="store_true")
    parser.add_argument("--cold-only", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(parents=True)
    asyncio.run(compare_choices(args))
