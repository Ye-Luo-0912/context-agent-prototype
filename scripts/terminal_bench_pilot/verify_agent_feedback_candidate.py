"""Read-only independent check of an agent artifact; no Runtime or provider.

The original task's Core fence and ledger are never mounted or modified.
Passing this check does not settle the unknown effect or complete that task.
"""
from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import time

from run_agent_feedback_regression import Environment, original_schema


async def run(args):
    repo = Path(__file__).resolve().parents[2]
    source = args.candidate.resolve()
    if not source.is_relative_to((repo / "target").resolve()):
        raise ValueError("candidate must be an existing isolated agent artifact")
    body = source.read_bytes()
    if len(body) > 65536 or hashlib.sha256(body).hexdigest() != args.sha256:
        raise ValueError("candidate identity or byte bound differs")
    output = repo / "target" / args.name
    output.mkdir()  # Refuse to overwrite any existing evidence.
    verification = output / "verification"
    verification.mkdir()
    (verification / "original_schema.py").write_bytes(original_schema(repo))
    for name in ("agent_feedback_startup_probe.py", "agent_feedback_fixture_boot.sh"):
        target = "probe.py" if name.endswith(".py") else "boot.sh"
        shutil.copy2(Path(__file__).with_name(name), verification / target)
    shutil.copy2(repo / "scripts/tests/fixtures/tb57_verifier_failure.json", verification)
    candidate = output / "candidate"
    candidate.mkdir()
    (candidate / "schema.py").write_bytes(body)
    logs = output / "logs"
    logs.mkdir()
    image = "harborframework/terminal-bench:live-database-cutover-verifier-414377563ab8198b"
    image_id = subprocess.check_output(["docker", "inspect", "--format", "{{.Id}}", image], text=True).strip()
    if image_id != "sha256:ef8c2eb446624c3e8a37f8487771b5b6dbe853e4b42cac856ef1f518b3a214ac":
        raise RuntimeError("verification image identity changed")
    receipt = {"identity": args.name, "supplier_calls": 0,
               "candidate_source": str(source.relative_to(repo)),
               "candidate_sha256": args.sha256, "candidate_mounted_readonly": True,
               "original_task_state_mounted": False, "official_benchmark_grade": False,
               "image_id": image_id, "status": "preparing",
               "verification_sha256": {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
                                       for p in verification.iterdir()}}
    created = False
    try:
        subprocess.run(["docker", "run", "-d", "--rm", "--name", args.name,
            "--memory", "4g", "-v", f"{verification}:/opt/context-agent/verification:ro",
            "-v", f"{candidate}:/app/api:ro", "-v", f"{logs}:/logs/agent",
            "-e", "PATH=/appvenv/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "--entrypoint", "bash", image, "/opt/context-agent/verification/boot.sh"],
            capture_output=True, check=True, timeout=60)
        created = True
        environment = Environment(args.name)
        deadline = time.monotonic() + 900
        while time.monotonic() < deadline:
            if (await environment.exec("test -f /tmp/agent-feedback-ready", timeout_sec=10)).return_code == 0:
                break
            await asyncio.sleep(2)
        else:
            raise TimeoutError("independent fixture did not become ready")
        result = await environment.exec("python3 /opt/context-agent/verification/probe.py", timeout_sec=60)
        (output / "probe.txt").write_text(result.stdout + result.stderr)
        observed = json.loads(result.stdout)
        if observed["candidate_sha256"] != args.sha256:
            raise RuntimeError("probe executed another candidate")
        receipt["probe"] = observed
        receipt["probe_exit_code"] = result.return_code
        receipt["status"] = "public_probe_passed" if result.return_code == 0 and observed["passed"] else "public_probe_failed"
        return 0 if receipt["status"] == "public_probe_passed" else 1
    finally:
        if created:
            cleanup = subprocess.run(["docker", "stop", "-t", "5", args.name],
                                     capture_output=True, timeout=30)
            receipt["cleanup_exit_code"] = cleanup.returncode
        receipt["source_unchanged"] = hashlib.sha256(source.read_bytes()).hexdigest() == args.sha256
        (output / "result.json").write_text(json.dumps(receipt, indent=2) + "\n")
        print(json.dumps(receipt), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--name", required=True)
    args = parser.parse_args()
    if not re.fullmatch(r"[a-f0-9]{64}", args.sha256):
        raise ValueError("a pinned candidate SHA-256 is required")
    if not re.fullmatch(r"agent-feedback-tb57-[a-z0-9-]{3,48}", args.name):
        raise ValueError("invalid isolated verification identity")
    raise SystemExit(asyncio.run(run(args)))


if __name__ == "__main__":
    main()
