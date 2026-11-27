"""Run the same supplier-free product gates on a staged native package in CI and a clean checkout."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
from time import monotonic


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--receipt", type=Path, required=True)
    a = p.parse_args()
    binary = a.binary.resolve(strict=True)
    checks = [
        ["scripts/smoke_project_session.py", str(binary)],
        ["scripts/product_closeout_checks.py", "--binary", str(binary)],
        ["scripts/product_cache_trials.py", "--control", "--binary", str(binary)],
        ["scripts/product_acceptance.py", "--check-judges"],
        ["scripts/product_acceptance.py", "--fixture", "--binary", str(binary)],
        ["-m", "unittest", "discover", "-s", "scripts/tests", "-p", "test_product*.py"],
    ]
    record = {
        "schema": "agent.product.ci.v1",
        "platform": platform.platform(),
        "binary": sha256(binary.read_bytes()).hexdigest(),
        "package_source": (binary.parent / "SOURCE.txt")
        .read_text(encoding="utf8")
        .splitlines(),
        "supplier_calls": 0,
        "checks": [],
    }
    a.receipt.parent.mkdir(parents=True, exist_ok=True)
    for check in checks:
        start = monotonic()
        proc = subprocess.run(
            [sys.executable, "-B", *check],
            capture_output=True,
            timeout=300,
            env={**os.environ, "PYTHONUTF8": "1"},
        )
        log = proc.stdout + proc.stderr
        path = a.receipt.with_name(a.receipt.stem + f"-{len(record['checks']) + 1}.log")
        path.write_bytes(log)
        record["checks"].append(
            {
                "command": check,
                "exit": proc.returncode,
                "seconds": round(monotonic() - start, 3),
                "log": path.name,
                "digest": sha256(log).hexdigest(),
            }
        )
        record["passed"] = len(record["checks"]) == len(checks) and all(
            c["exit"] == 0 for c in record["checks"]
        )
        a.receipt.write_text(json.dumps(record, indent=2), encoding="utf8")
        print(check[0], proc.returncode, flush=True)
        if proc.returncode:
            return proc.returncode
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
