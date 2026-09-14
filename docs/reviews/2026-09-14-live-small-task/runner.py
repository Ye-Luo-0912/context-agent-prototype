"""Single real-model task, using the existing headless walkthrough harness."""
import ast
import hashlib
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
RUN = REPO / "target/live-small-task-20260914-df3ff371"
ROOT = RUN / "workspace"
SPEC = importlib.util.spec_from_file_location(
    "walk", REPO / "docs/reviews/2026-09-11-flash-workflow/run.py"
)
walk = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(walk)

PROMPT = """Refactor and fix the real documentation checker copied into this workspace.
Read README.md, scripts/doc_consistency.py and tests/test_links.py first.
Extract Markdown link validation into scripts/doc_links.py with public function
check_markdown_links(root, relative_paths, violations). Keep the existing
check_links(violations) entry point delegating with its current ROOT and LIVE_DOCS.
Preserve every unrelated checker function and all existing link behavior.
Add these behaviors: for local Markdown targets, ignore the URL query and fragment
when resolving the file, while percent-decoding the actual path; skip absolute
URI targets such as ftp:// and network references beginning // without reading
them from disk or fetching them. Keep the original target in broken-link errors.
The helper must work independently on any supplied root and relative path list.
Only scripts/doc_consistency.py and scripts/doc_links.py may be changed. Do not
edit tests, README, pytest.ini, or any other files. Do not use shell commands.
Run the trusted python.pytest recipe via verify.run (discover/load if necessary),
inspect git.diff, and finish with a concise explanation and the actual results.
The host owns the Python interpreter. Do not claim durable task completion;
deliver the patch for operator review. There are 13 fixed regression cases.
"""

EXTRA_TESTS = '''

@pytest.mark.parametrize("target", [
    "exists.md?download=1",
    "space%20name.md?view=1#details",
    "ftp://example.invalid/archive/file.md",
    "//example.invalid/docs/index.md",
])
def test_url_target_resolution(target, tmp_path):
    (tmp_path / "docs").mkdir()
    (tmp_path / "docs/exists.md").write_text("ok", encoding="utf-8")
    (tmp_path / "docs/space name.md").write_text("ok", encoding="utf-8")
    (tmp_path / "docs/index.md").write_text(f"[target]({target})", encoding="utf-8")
    checker.ROOT = str(tmp_path)
    checker.LIVE_DOCS = ["docs/index.md"]
    violations = []
    checker.check_links(violations)
    assert violations == []
'''


def safe_test_env():
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    for key in list(env):
        if "API_KEY" in key or key.startswith("OPENAI_"):
            env.pop(key)
    return env


def prepare():
    RUN.mkdir(parents=True, exist_ok=False)
    walk.seed(ROOT, "a", "unused")
    tests = ROOT / "tests/test_links.py"
    tests.write_text(tests.read_text(encoding="utf-8") + EXTRA_TESTS, encoding="utf-8")
    (ROOT / "README.md").write_text(
        "# Real checker modularization and URL handling\n"
        "Source: context-agent-prototype/scripts/doc_consistency.py.\n"
        "Extract link validation; preserve unrelated checks and error formatting.\n"
        "Resolve local URL paths without queries/fragments, decode percent escapes.\n"
        "Skip absolute URI and //network references. Never fetch remote content.\n"
        "13 immutable cases: 9 existing behaviors and 4 new URL cases.\n"
        "The host provides python.pytest through verify.run.\n",
        encoding="utf-8",
    )
    walk.git(ROOT, "add", ".")
    walk.git(ROOT, "-c", "user.name=Local Walkthrough", "-c",
             "user.email=walkthrough@invalid.local", "commit", "-qm", "Fixed 13-case task")
    start = {
        "commit": walk.git(ROOT, "rev-parse", "HEAD"),
        "files": {p: walk.sha(ROOT / p) for p in walk.git(ROOT, "ls-files").splitlines()},
    }
    walk.write_json(RUN / "start.json", start)
    (RUN / "prompt.txt").write_text(PROMPT, encoding="utf-8")
    baseline = subprocess.run(
        [str(walk.PYTHON), "-m", "pytest", "tests/test_links.py", "-q"],
        cwd=ROOT, env=safe_test_env(), capture_output=True, text=True,
        encoding="utf-8", timeout=30,
    )
    (RUN / "baseline.txt").write_text(baseline.stdout + baseline.stderr, encoding="utf-8")
    if baseline.returncode != 1 or "4 failed, 9 passed" not in baseline.stdout:
        raise RuntimeError("Unexpected baseline; see local baseline.txt; no API call made")
    walk.write_json(RUN / "manifest.json", {
        "source_sha": walk.git(REPO, "rev-parse", "HEAD"),
        "source_checker_sha256": walk.sha(REPO / "scripts/doc_consistency.py"),
        "runner_sha256": walk.sha(Path(__file__)),
        "task": "checker extraction and URL handling, 13 fixed cases",
        "limits": {"model_rounds": 16, "response_tokens": 4096, "timeout_seconds": 420},
    })
    print(json.dumps({"prepared": str(RUN), "baseline": "4 failed, 9 passed"}))


def run(retry=False):
    segment = "model-output8192" if retry else "model-main"
    if (RUN / segment).exists():
        raise RuntimeError("Refuse to repeat a started model segment")
    if retry:
        initial = json.loads((RUN / "model-main/result.json").read_text(encoding="utf-8"))
        if initial["exit_code"] == 0 or initial["forced_tree_stop"]:
            raise RuntimeError("Retry requires a settled failed initial run")
        start = json.loads((RUN / "start.json").read_text(encoding="utf-8"))
        if any(walk.sha(ROOT / p) != h for p, h in start["files"].items()):
            raise RuntimeError("Initial run changed files; inspect rather than restart")
        if walk.git(ROOT, "ls-files", "--others", "--exclude-standard"):
            raise RuntimeError("Initial run created files; inspect rather than restart")
    config = {}
    for line in (REPO / "eval.env").read_text(encoding="utf-8-sig").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.removeprefix("export ").split("=", 1)
        config[key.strip()] = value.strip().strip('"').strip("'")
    key = config.get("OPENAI_API_KEY", "")
    if not key or urlsplit(config.get("OPENAI_BASE_URL", "")).hostname != "api.deepseek.com":
        raise RuntimeError("Expected existing DeepSeek credential configuration; nothing sent")
    if config.get("OPENAI_MODEL") != "deepseek-flash":
        raise RuntimeError("Provider/model configuration drift; nothing sent")
    env = safe_test_env()
    env.pop("AGENT_DEMO", None)
    allowed = {"OPENAI_API_KEY", "OPENAI_BASE_URL", "OPENAI_MODEL", "OPENAI_API_PROTOCOL",
               "OPENAI_TEMPERATURE", "OPENAI_CONTEXT_WINDOW"}
    env.update({k: v for k, v in config.items() if k in allowed})
    output_limit = 8192 if retry else 4096
    env.update(OPENAI_MAX_OUTPUT_TOKENS=str(output_limit), OPENAI_PROMPT_CACHE_MODE="provider_default",
               AGENT_PYTHON=str(walk.PYTHON))
    manifest = json.loads((RUN / "manifest.json").read_text(encoding="utf-8"))
    manifest.update(binary_sha256=walk.sha(walk.BINARY),
                    provider="DeepSeek", model="deepseek-flash",
                    protocol=env.get("OPENAI_API_PROTOCOL", "auto"))
    if retry:
        walk.write_json(RUN / "retry-manifest.json", {
            "reason": "initial Chat response hit 4096 output tokens before any writes",
            "max_output_tokens": output_limit,
            "runner_sha256": walk.sha(Path(__file__)),
            "same_prompt": True, "same_workspace_sources": True,
            "fresh_process_and_task": True, "checkpoint_restore": False,
        })
    else:
        walk.write_json(RUN / "manifest.json", manifest)
    walk.PROMPTS["a"] = PROMPT
    result = walk.run_segment(ROOT, "a", segment, env, key, 16, 420)
    start = json.loads((RUN / "start.json").read_text(encoding="utf-8"))
    verdict = walk.verify(ROOT, "a", "unused", start)
    # Preserve unrelated function implementations structurally, not by model claims.
    def functions(text):
        return {n.name: ast.dump(n, include_attributes=False) for n in ast.parse(text).body
                if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name != "check_links"}
    before = subprocess.check_output(
        ["git", "show", "HEAD:scripts/doc_consistency.py"], cwd=ROOT, text=True, encoding="utf-8")
    after = (ROOT / "scripts/doc_consistency.py").read_text(encoding="utf-8")
    verdict["unrelated_functions_unchanged"] = functions(before) == functions(after)
    verdict["main_repo_checker_unchanged"] = walk.sha(REPO / "scripts/doc_consistency.py") == manifest["source_checker_sha256"]
    verdict["passed"] = verdict["passed"] and verdict["unrelated_functions_unchanged"] and verdict["main_repo_checker_unchanged"]
    suffix = "-retry" if retry else ""
    walk.write_json(RUN / f"verification{suffix}.json", verdict)
    (RUN / f"final{suffix}.diff").write_text(walk.git(ROOT, "diff"), encoding="utf-8")
    print(json.dumps({"verification_passed": verdict["passed"], "exit_code": result["exit_code"],
                      "tests_unchanged": verdict["tests_unchanged"],
                      "unrelated_functions_unchanged": verdict["unrelated_functions_unchanged"]}))


if __name__ == "__main__":
    if sys.argv[1:] == ["--prepare"]:
        prepare()
    elif sys.argv[1:] == ["--run"]:
        run()
    elif sys.argv[1:] == ["--retry-output8192"]:
        run(retry=True)
    else:
        raise SystemExit("Use --prepare, then --run once. Credentials are read only in --run.")
