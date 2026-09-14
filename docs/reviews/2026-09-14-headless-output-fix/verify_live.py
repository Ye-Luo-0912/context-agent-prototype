"""One post-fix real task, using the existing configured output budget."""
import ast
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import urlsplit

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
spec = importlib.util.spec_from_file_location(
    "task", REPO / "docs/reviews/2026-09-14-live-small-task/runner.py"
)
task = importlib.util.module_from_spec(spec)
spec.loader.exec_module(task)
task.RUN = REPO / "target/headless-output-fix/live"
task.ROOT = task.RUN / "workspace"


if __name__ == "__main__":
    # Fixed task and the same 9-green/4-red precondition, with a new workspace.
    task.prepare()
    config = {}
    for line in (REPO / "eval.env").read_text(encoding="utf-8-sig").splitlines():
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            key, value = line.removeprefix("export ").split("=", 1)
            config[key.strip()] = value.strip().strip('"').strip("'")
    if (urlsplit(config.get("OPENAI_BASE_URL", "")).hostname != "api.deepseek.com"
            or config.get("OPENAI_MODEL") != "deepseek-flash"
            or config.get("OPENAI_MAX_OUTPUT_TOKENS") != "32000"):
        raise SystemExit("Expected verified DeepSeek configuration; nothing sent")
    key = config.get("OPENAI_API_KEY")
    if not key:
        raise SystemExit("No configured credential; nothing sent")
    env = task.safe_test_env()
    env.pop("AGENT_DEMO", None)
    allowed = {"OPENAI_API_KEY", "OPENAI_BASE_URL", "OPENAI_MODEL", "OPENAI_API_PROTOCOL",
               "OPENAI_MAX_OUTPUT_TOKENS", "OPENAI_CONTEXT_WINDOW", "OPENAI_TEMPERATURE"}
    env.update({name: value for name, value in config.items() if name in allowed})
    env.update(AGENT_PYTHON=str(task.walk.PYTHON), OPENAI_PROMPT_CACHE_MODE="provider_default")
    task.walk.write_json(task.RUN / "manifest.json", {
        "base_sha": task.walk.git(REPO, "rev-parse", "HEAD"),
        "source_hashes": task.walk.source_manifest(),
        "binary_sha256": task.walk.sha(task.walk.BINARY),
        "runner_sha256": task.walk.sha(Path(__file__)),
        "model": "deepseek-flash", "protocol": env.get("OPENAI_API_PROTOCOL", "auto"),
        "output_tokens": 32_000, "model_rounds": 16, "timeout_seconds": 180,
        "context": "dynamic", "attempts": 1,
    })
    task.walk.PROMPTS["a"] = task.PROMPT
    result = task.walk.run_segment(task.ROOT, "a", "post-fix", env, key, 16, 180)
    start = json.loads((task.RUN / "start.json").read_text(encoding="utf-8"))
    verdict = task.walk.verify(task.ROOT, "a", "unused", start)
    def functions(text):
        return {node.name: ast.dump(node, include_attributes=False) for node in ast.parse(text).body
                if isinstance(node, ast.FunctionDef) and node.name != "check_links"}
    original = subprocess.check_output(["git", "show", "HEAD:scripts/doc_consistency.py"],
                                       cwd=task.ROOT, text=True, encoding="utf-8")
    verdict["unrelated_functions_unchanged"] = functions(original) == functions(
        (task.ROOT / "scripts/doc_consistency.py").read_text(encoding="utf-8"))
    check = subprocess.run([
        sys.executable, str(REPO / "docs/reviews/2026-09-14-live-small-task/verify_helper.py"),
        str(task.ROOT),
    ], env=task.safe_test_env(), capture_output=True, text=True, encoding="utf-8", timeout=30)
    verdict["independent_checks_exit"] = check.returncode
    verdict["independent_checks"] = check.stdout + check.stderr
    verdict["passed"] = (verdict["passed"] and verdict["unrelated_functions_unchanged"]
                         and check.returncode == 0 and result["exit_code"] == 0)
    task.walk.write_json(task.RUN / "verification.json", verdict)
    print(json.dumps({"passed": verdict["passed"], "model_calls": result["metrics"]["decision"]["calls"],
                      "wall_ms": result["wall_ms"], "exit": result["exit_code"]}))
    raise SystemExit(0 if verdict["passed"] else 1)
