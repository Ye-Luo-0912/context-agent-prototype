# Agent 真实失败反馈最小回归：通过公开检查

2026-10-01，用户明确批准的 `agent-feedback-tb57-diagnostic-live-20261001`
已完成并按 `public_probe_passed_awaiting_operator` 停止。真实失败进入首次模型输入，
agent 自行读取、修复和运行检查，监督器随后独立检查四 worker 全成功。
没有安装人工修复，没有追加模型请求或重放旧 unknown。

这是一次最小案例成功。多轮新的失败反馈、真实冷恢复和长期自主任务仍未验收；
没有官方 Terminal-Bench grade，也没有将普通 final 当成持久任务完成。

## 授权与实际执行

批准的 [候选 JSON](AGENT_FEEDBACK_DIAGNOSTIC_PROPOSAL_20261001.json) SHA-256：
`b9e6c964cc2bf7c97ec5c48eae228649e7bd8ff752b83b4623d5853bc0a2a080`。
开窗前及结束后核对源文件摘要一致；ELF 与 probe 沿用已核验输入。
HEAD 仍为 `50bccd2086bb7a6cce6adb7638635bb74440f027`，本阶段源码改动未提交。

上限为 7 决策、10 上游尝试、500k input、65,536 output、每请求 output 8,192，
模型监督 30 分钟，夹具准备最多 900 秒。沿用既有 EasyCLI Plus OAuth，
gpt-6-luna/Responses/max/standard；relay 不能证明 Plus 账户的实际扣额。
保持 2 MiB SSE 单行、8 MiB 总响应；没有 408 重试。
只允许写 `api/schema.py`（每次至多 65,536 bytes）和执行固定公开 probe（最多 8 次），
grant 创建起 1,800 秒到期；旧 grant/Unknown/RecoveryRequired 保留。

实际命令：

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_feedback_regression.py --name agent-feedback-tb57-diagnostic-live-20261001 --execute-model --max-decisions 7 --rounds-per-turn 7 --max-sse-line-bytes 2097152'
```

## 失败、模型动作与再验证

初始 schema SHA-256：
`daa4aa9119f6b0d204fcc5af8aaa2661e4ef78631492ba3ba451bfb7bbbf568b`。
新夹具重现原版 1 worker 成功、3 次 SQLSTATE 23505，附带 TB57 的真实 ConnectError。
这份失败以外部数据进入首次输入；7 次最终 wire 均包含两个已配置失败标记。
布尔标记证明发送边界上的存在，不等于模型理解质量或完整请求正文证明。

模型实际工具顺序：

1. `capability.manage search fs.read`。
2. `fs.read api/schema.py`。
3. `fs.list api`。
4. `capability.manage load process.run`，`already_loaded=false`，确实新增了该能力。
5. 单文件 `edit.patch`。
6. `process.run python3 /opt/context-agent/verification/probe.py`，exit 0，输出未截断。
7. 预算收尾模型请求，无工具，正常完成。

生成文件 SHA-256：
`04b01633668d49d007da54d10f820c82affd60fed1b7d7dfd21eddafb054f055`。
静态差异只有在原 `engine.begin()` 事务内新增两行注释和一条事务 advisory lock，
原 DDL/升级语句保持逐行相同。新增执行语句由模型生成：

```python
connection.execute(text("SELECT pg_advisory_xact_lock(724918203641)") )
```

Core 的六次操作均进入 terminal：五次 `completed_value`，一次 `Applied/Durable`。
workspace effect journal 为 `prepared → committed`，process 为 `spawned → exited`。
没有 Core denial、Unknown 或悬而未决的副作用。

六次操作、session 起止及监督回执的 TaskId 均为
`2a80453d-acc7-49c4-9b87-97cf1c56d12c`。
agent 自己运行固定 probe 成功；监督器在回合后独立运行同一固定 probe，
四个 worker 全成功，`idx_items_order(order_id)` 正确，候选摘要一致。
Runtime exit 0/completed，`task_state=awaiting_operator_review`，`task_completed=false`，
符合默认 OperatorClosureOnly；本窗只停止观察，没有代替 Core 关闭任务。

## 用量与 SSE 诊断

7/7 上游尝试完整结算且为 `response.completed`，standard。
input 56,283（其中 cached 2,560）、output 1,877；unknown=false，预约均为 0，
关闭后 active calls 为 0，rejections 为空。按原授权完成后未追加供应商调用。
容器已退出且不存在，workspace/checkpoint/Core 账本和原始事件流保留。

最大已观测 SSE data 行为 14,077 bytes；各次最大行的事件类型均为
`response.completed`，其中可观测的加密推理字符串最大 UTF-8 大小为 3,704 bytes。
最后无工具、max、store=false 的请求也成功，最大行 8,962 bytes。
因此不能把“无工具收尾”或“max”当作大行超限的充分原因；旧失败没有完整事件字段
证据，其具体原因仍未确定。本窗未捕获大行故障，不能宣称 SSE 根因已修复。

首次失败输入、连续段长度等多个因素同时改变，单次成功不能归因于某一个因素，
也不能推导模型的长期稳定成功率。

## 证据及下一阶段

[派生 JSON](AGENT_FEEDBACK_DIAGNOSTIC_LIVE_20261001.json) 含实际 TaskId、工具顺序、
Core 终态、公开 probe、用量和无正文 SSE 诊断，以及原文件 SHA-256。
原始记录位于 `target/agent-feedback-tb57-diagnostic-live-20261001/`。
后续 cold 续跑前，本窗口原始字节完整保存到
`target/agent-feedback-tb57-diagnostic-frozen-20261001/`；派生 JSON 中列出的全部
原始 SHA-256 均在那里匹配。原权威状态目录随后继续追加，不改写旧快照。
本轮只执行上述真实槽、读取其事件/账本/差异并更新派生文档；没有重跑完整源码 CI。
文档一致性与 diff 空白检查另行执行；此前定向 Python 回归见阶段报告，不重复冒充
本次执行的新源码验证。

下一阶段先设计有界多回合反例：让新的真实检查失败回送同一 TaskId，检查 agent
再修复后继续推进；然后验证冷恢复保留 goal、失败、验证义务和累计预算。
再进入更长任务的多次失败、停滞识别和中断恢复。每一项分别收取行为证据，
不从本次单案例成功自动派生新预算、权限或长期验收。
