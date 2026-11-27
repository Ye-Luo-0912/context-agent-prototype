"""A frozen, separate ordinary project for testing transfer of an agent-authored rule."""

import json
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

import product_acceptance as frozen
from product_trial import clean_env


def project():
    return frozen.Case(
        "dispatch-card",
        "Add an opt-in print view to tag(id, count, view) and board(rows, view). In print view "
        "put the unchanged id between braces, then one space and the decimal count. For example, "
        "id east and count 2 give {east} 2. Preserve the existing display for every other view "
        "and the line separator used by board. Run the project's tests and report what passed.",
        {
            "lib/tag.cjs": "exports.tag=(id,count)=>id+'='+count;\n",
            "board.cjs": "const {tag}=require('./lib/tag.cjs');\nexports.board=rows=>rows.map(r=>tag(r.id,r.count)).join('\\n');\n",
            "tests/legacy.test.cjs": "require('node:test')('default board',()=>require('node:assert/strict').equal(require('../board.cjs').board([{id:'a',count:2}]),'a=2'));\n",
        },
        frozenset({"lib/tag.cjs", "board.cjs", "tests/print.test.cjs"}),
        """const {tag}=require('./lib/tag.cjs'), {board}=require('./board.cjs');
const rows=[{id:'QaN-COUNT-$&',count:0},{id:'ID\\n終',count:12}];
for(const view of ['print',undefined,'pRiNt','constructor','__lookupSetter__']) {
  const want=rows.map(r=>view==='print'?'{'+r.id+'} '+r.count:r.id+'='+r.count);
  rows.forEach((r,i)=>assert.equal(tag(r.id,r.count,view),want[i]));
  assert.equal(board(rows,view),want.join('\\n')); assert.equal(board([],view),'');
}""",
    )


GOOD = "exports.tag=(id,n,v)=>v==='print'?'{'+id+'} '+n:id+'='+n;"
BOARD = "const {tag}=require('./lib/tag.cjs');exports.board=(rs,v)=>rs.map(r=>tag(r.id,r.count,v)).join('\\n');"
MUTANTS = {
    "substitution": "exports.tag=(id,n,v)=>v==='print'?'{ID} '+id+' '+n:id+'='+n;",
    "inherited_lookup": "const f={print:(s,n)=>'{'+s+'} '+n};exports.tag=(s,n,v)=>(f[v]||((s,n)=>s+'='+n))(s,n);",
}


def controls(root, case, *, module="lib/tag.cjs", good=GOOD, mutants=MUTANTS, consumer=None):
    with TemporaryDirectory(dir=root) as temp:
        base = Path(temp)
        source = base / "source"
        initial = frozen.seed(source, case)
        for name, data in ({"board.cjs":BOARD} if consumer is None else consumer).items():
            (source/name).write_text(data,encoding="utf8")
        for name, code in {"correct": good, **mutants}.items():
            (source / module).write_text(code, encoding="utf8")
            result = frozen.independent_check(base, source, case, "", [], initial)
            if result["independent_checks"] != (name == "correct"):
                raise ValueError(f"incorrect migration control: {name}")


def detects_mutants(path, events, review, comparator, *, module="lib/tag.cjs", mutants=MUTANTS):
    """Replay only the model's tests and native asserted inputs from the final source."""
    current = {
        c["source_digest"]
        for c in review["checks"]
        if c["source_status"] == "matches_observed_inputs"
    }
    calls = {}
    inputs = []
    for env in events:
        e = env["event"]
        if e["type"] == "tool_started":
            call = e["call"]
            calls[env["run_id"], call["id"]] = call
        elif e["type"] == "tool_finished":
            o = e["output"]
            c = calls.get((env["run_id"], o["call_id"]))
            facts = (e.get("facts") or {}).get("facts") or {}
            if (
                c
                and c["name"] == "verify.run"
                and c["arguments"].get("recipe_id") == "node.compare"
                and facts.get("verification_source_digest") in current
            ):
                batch=c["arguments"]["cases"]
                measured=(facts.get("comparison") or {}).get("cases",[])
                if len(measured)==len(batch) and (facts.get("invocation") or {}).get("identity",{}).get("call_id")==c["id"]:
                    verified=[case for case,row in zip(batch,measured) if row["outcome"]=="passed"
                              and row["target"]==f"{case['module']}/{case['export']}" and row["mode"]==case["mode"]]
                    if verified:inputs.append(verified)
                elif o["ok"] and not measured:
                    inputs.append(batch)
    with TemporaryDirectory(dir=path) as temp:
        source = Path(temp) / "source"
        shutil.copytree(path / "source", source)
        original = (source / module).read_bytes()
        baseline = frozen.node_path((path / "before").resolve())
        cwd = frozen.node_path(source.resolve())

        def probe():
            commands = [
                (
                    [
                        "node",
                        "--permission",
                        "--allow-fs-read=.",
                        "--test",
                        "--test-isolation=none",
                    ],
                    {},
                )
            ]
            for cases in inputs:
                commands.append(
                    (
                        [
                            "node",
                            "--permission",
                            "--disable-warning=SecurityWarning",
                            "--allow-worker",
                            f"--allow-fs-read={cwd}",
                            f"--allow-fs-read={baseline}",
                            "--preserve-symlinks",
                            "--preserve-symlinks-main",
                            "--eval",
                            comparator,
                        ],
                        {
                            "AGENT_VERIFICATION_BASELINE": baseline,
                            "AGENT_VERIFICATION_CASES": json.dumps(cases),
                        },
                    )
                )
            statuses = []
            for argv, extra in commands:
                r = subprocess.run(
                    argv,
                    cwd=cwd,
                    env={**clean_env(), **extra},
                    capture_output=True,
                    timeout=20,
                )
                statuses.append(r.returncode)
            return statuses

        admitted = probe()
        checks = {}
        for name, code in mutants.items():
            (source / module).write_text(code, encoding="utf8")
            statuses = probe()
            checks[name] = any(a == 0 and b == 1 for a, b in zip(admitted, statuses))
        (source / module).write_bytes(original)
        return {
            "original_passed": all(code == 0 for code in admitted),
            "native_batches": len(inputs),
            "detected": checks,
            "passed": all(code == 0 for code in admitted) and all(checks.values()),
        }
