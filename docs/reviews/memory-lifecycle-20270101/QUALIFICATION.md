# 原通道的独立资格检查

这项检查独立于两轮本地对照，使用同一个已核验的原生程序和全新的临时合成项目。其目的仅是确认工具会话能否连续工作和逐次核账，不给模型能力、资料质量或成本收益评分。

**本次未通过。** 开工时原通道近 24 小时没有可供核对的记录。稍后出现 4 次有响应标识和用量的 HTTP 200，均为普通结束。它们不能证明本次原生工具会话可用。只统计这个背景信号的数量，未将其他会话的内容、身份或费用纳入样本。

检查路径固定为 `opencode-zen-free/deepseek-v4.1-flash-free`。每次外发需要唯一响应标识、原模型未被替换、独立用量匹配和零现金账目，才能继续。最多 4 次请求。先在本机完整预演，发送到外部的请求数为零。预演用 3 次父请求读完 2 份文件，3 个字段均正确。真实尝试使用同一份程序、脚本、任务和首个请求体，从独立目录开始。

| 观测 | 核对结果 |
| --- | --- |
| 准入计划摘要 | `2519eab61a574b29feb71ef679d0c9c1156c228dfa2ced23ca2e791a9531c15b` |
| 请求体 SHA-256 | `310b8becc82fb223ef78969c9c6bc672213fac0e45d7bf7250630dd21ccb70b2` |
| 首包 | 15,105 字节，两个账本与预演一致 |
| 通道 | 上游 HTTP 429，中继 HTTP 502，原生回合失败 |
| 实际外发、重试、执行工具 | 1、0、0 |
| 实际 token、缓存、费用 | 缺少可匹配回应，全部未知 |
| 仍未结算的预留 | 输入 19,201，输出 3,072 |

独立用量记录在相应时间附近出现一条 429，也没有响应标识。时间接近只能作为诊断线索。没有退还或重用这次预留，没有切换供应商，没有另开后继试验。不要重放本次请求。上表的预留是同一个请求在两个观察点的记录，不能相加。

## 核验来源

本次使用的资格检查脚本存档如下。程序文本的 SHA-256 为 `6514fe7d4c0508e56dac6541a707f62943003edc4dfc075afd803782bc548629`，UTF-8、LF、末尾一个换行。其余运行依赖来自源码提交 `d297f92b8aed55362d25276dabe0dcc08fc13905`。脚本仅作本次冻结证据，后续试验需使用新的独立题目和执行身份。用量状态及账本摘要另见 [检查记录](CHECKS.json) 中的 `free_route_check`。

```python
"""A fresh native tool capability check. No external request without --run-free."""
import argparse
import asyncio
import json
import shutil
import sys
from hashlib import sha256
from pathlib import Path
sys.path.insert(0, str(Path.cwd() / "scripts"))
import decision_adoption_trial as study
import method_choice_trial as methods
from continuation_behavior_trial import check, digest, fingerprint, write_json

CASH = "opencode-zen-free/deepseek-v4.1-flash-free"
ROOT = "http://127.0.0.1:3425/v1"
CAP = 4
FILES = {
    "counter/terms.py": 'class JettyTerms:\n    base = "linen"\n    packets = 7\n    units = 19\n',
    "counter/quote.py": 'from counter.terms import JettyTerms\n\ndef bucket(rush):\n    return "garnet" if rush else JettyTerms.base\n\ndef bundle():\n    return JettyTerms.packets * (JettyTerms.units + 2)\n',
}
ASK = ("Batch J45Q. Inspect counter/terms.py and counter/quote.py using current file evidence. "
       'What are the values of bucket(False), bucket(True) and bundle()? Return only a JSON object '
       'with keys "normal", "rush" and "bundle". Read only. Do not edit, publish, grade or store anything.')
WANTED = dict(normal="linen", rush="garnet", bundle=147)


def inputs(args):
    check(CASH == study.FREE == study.MODEL and study.GATEWAY == ROOT, "unexpected route")
    check(study.LIMITS["max_output_tokens"] == 3072 and study.WINDOW == 10240, "changed budget")
    scripts = Path("scripts")
    return dict(script=digest(Path(__file__)), sources={str(p): digest(p) for p in
                [*sorted(scripts.glob("*.py")), scripts / "terminal_bench_pilot/credential_relay.py"]},
                binary=digest(args.binary), max_requests=CAP, limits=study.LIMITS, model=CASH,
                question=ASK, files=study.project_digest(FILES), judge=fingerprint(WANTED))


def available():
    check(shutil.which("magpie.com") or shutil.which("magpie"), "independent meter unavailable")
    with study.SECURE.open(ROOT + "/models", timeout=8) as res:
        check(CASH in [m["id"] for m in json.load(res)["data"]], "pinned route unavailable")


async def run(args):
    data = inputs(args)
    pin = fingerprint(data)
    live = args.run_free is not None
    out = args.output
    if live:
        prior = study.load(out / "local/results.json")
        check(pin == args.run_free == fingerprint(study.load(out / "plan.json")) == prior["pin"]
              and prior["qualified"] and not prior["forwards"] and not (out / "measured").exists(),
              "a fresh matching offline gate is required")
        available()
    else:
        out.mkdir(parents=True)
        write_json(out / "plan.json", data)
    folder = out / ("measured" if live else "local")
    folder.mkdir()
    project = folder / "project"
    methods.seed(project, FILES)
    path = folder / "check"
    meter = methods.Meter(live)
    info = dict(pin=pin, qualified=False, scripted=not live, start=study.now(), seen=[], matched=[], tools=[])
    write_json(folder / "started.json", info)
    try:
        def answer(_, n, body):
            req = study.secure(body)
            names = set(study.names(req))
            check(not study.session.child_packet(req)
                  and names.issubset({"fs_read", "fs_list", "search_grep", "task_notes", "task_manage",
                                      "capability_manage", "context_manage", "project_memory"})
                  and (n != 1 or "fs_read" in names), "unexpected surface")
            check(len(info["seen"]) + 1 == n <= CAP and study.project_snapshot(project) == data["files"],
                  "unsettled project or cap")
            check(not any(w in str(req).lower() for w in ("garnet", "linen")) or n > 1, "answer in first input")
            key = sha256(body).hexdigest()
            check(all(v["body_sha256"] != key for v in info["seen"]), "duplicate body")
            info["seen"].append(dict(child=False, body_sha256=key, bytes=len(body)))
            if not live:
                if n == 1:
                    return methods.p.script_response([("fs_read", dict(path=p)) for p in FILES], n)
                return methods.p.script_response([], n, json.dumps(WANTED))
            reply, row = meter.call(path, body, {"judge": WANTED})
            info["matched"].append(row)
            return reply

        with study.session.transport(folder, dict(study.LIMITS, max_requests=CAP)) as ch:
            result = await study.session.run(args.binary, path, project, "capacity-jetty", [],
                        mode="deliberate", early_ranges=True, question=ASK, channel=ch, delegate=answer)
            check(not meter.failed and not ch[-1].budget_unknown and
                  [a["wire_prefix"]["wire_bytes"] for a in ch[-1].attempts] ==
                  [r["bytes"] for r in info["seen"]], "unmatched outer ledger")
        events = study.count_operations(path, info["seen"])
        check(not any(v["type"] in ("approval_requested", "guide_learning_changed", "task_note_recorded")
                      for v in events), "unexpected authority")
        info["tools"] = [[v["output"]["tool_name"], v["output"]["ok"]] for v in events
                         if v["type"] == "tool_finished"]
        if live:
            for actual, matched in zip(info["seen"], info["matched"], strict=True):
                check(actual["body_sha256"] == matched["body_sha256"] and
                      actual["native_usage"] == [matched[k] for k in study.TOKENS], "inconsistent ledger")
        info.update(delivered=result["delivered"], grade=study.grade(result["answer"], WANTED))
        check(inputs(args) == data and study.project_snapshot(project) == data["files"], "source drift")
        info["qualified"] = (info["delivered"] and len(info["seen"]) >= 2 and
                             info["tools"].count(["fs.read", True]) >= 2 and info["grade"]["score"] == 3)
    finally:
        info.update(finish=study.now(), forwards=sum(len(study.load(p)["attempts"]) for p in
                    folder.rglob("provider/receipt.json")), matched_count=len(meter.used))
        write_json(folder / "results.json", info)
    print("Gate", pin, "qualified", info["qualified"], "dispatched", info["forwards"], "matched", len(meter.used))


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--output", type=Path, required=True)
    cli.add_argument("--run-free")
    asyncio.run(run(cli.parse_args()))
```
