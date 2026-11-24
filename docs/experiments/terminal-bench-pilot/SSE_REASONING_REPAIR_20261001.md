# Responses SSE 有界兼容修复与服务评测

2026-10-01。本次按用户“继续，并解决 SSE；可恢复操作无需再询问”的要求推进。
共享工作树基线为 main `50bccd2086bb7a6cce6adb7638635bb74440f027`，保留已有未提交改动。

## 原服务窗口的真实停点

`target/agent-service-tb57-live-20261001/result.json` 为 `failed_closed`，共 7 次供应商请求。
前 6 次完整结算：input 61,018，cached 7,680，output 570。
第 7 次是 tools=0、reasoning=max、store=false、未请求 encrypted reasoning 的收尾请求。
未完成行达到 2,110,695 bytes，超过 2 MiB；累计收到 2,131,173 bytes。
根事件类型提示为 `response.output_item.done`，但当时未取得完整 JSON，
不能由这个提示断言超限字段。保留 input 63,153/output 8,192 预约及 unknown，不重放。
原 Core 状态、冻结证据和 agent 产物均不重写。

## 生产接线与边界

Rust `crates/provider-openai/src/responses.rs::ResponsesAccumulator::apply` 消费文本、
函数调用、usage 和终态；没有消费/回送 `reasoning.encrypted_content`。
完整读取了该映射的相关分支以及 relay 的请求转换、接收、结算和异常冻结路径；
其他 Rust 生产改动只局部阅读相关 diff，本片没有修改它们。

`scripts/terminal_bench_pilot/credential_relay.py::_BoundedSseLines` 改为 bytearray 增量接收，
分割小 transport chunk，避免对增长的 pending 行反复复制和扫描。
新的显式 `discard_unrequested_encrypted_reasoning` 只允许 Responses typed rewrite 入口启用。
调用方请求了 `reasoning.encrypted_content` 时不启用兼容处理。

超原行上限的候选事件仍受原 8 MiB 总响应上限约束。只有取得完整、合法 JSON 后，
才能从 output_item 或终态 response.output 中的 `type=reasoning` 对象移除字符串
`encrypted_content`；移除后整个事件必须重新满足原行上限。
普通文本、工具参数、函数调用身份、usage、错误与终态均保留。
不解析/修补残缺大行，不从 prefix hint 当作合法事件；异常、正文超限、总响应超限仍保留预约并冻结。
只保存事件标签、字段大小、移除计数，不保存原始加密正文。

已接入 service regression、feedback regression 和 Responses 配对 runner。
两种 feedback/service 的普通行上限配置保持原值，本次 service 为 2 MiB；总响应仍为 8 MiB。
主程序、Core grants、模型、reasoning effort 和普通 final 的任务关闭语义不变。

## 本地行为验证

Windows 实际命令：

```text
python -B -m unittest discover -s scripts/tests -p test_terminal_bench_relay.py
python -B -m unittest discover -s scripts/tests -p test_terminal_bench_pilot.py
python -B -m unittest discover -s scripts/tests -p test_terminal_bench_feedback_loop.py
git diff --check
```

relay 32/32，pilot 28 通过/1 POSIX 跳过，feedback 9/9，共 69 通过/1 跳过。
WSL Ubuntu 使用 `/home/ye_luo/.venvs/harbor-0.23.0/bin/python -B` 执行相同三个测试文件，
共 70/70 通过。diff whitespace 检查通过。

同一合成流先在旧策略超过 2 MiB 冻结，再在新策略完整结算；两个超大 reasoning
事件（output_item.done 与 response.completed 的重复快照）得到处理，文本、调用身份、
参数、usage 和 standard 元数据保持。请求 encrypted reasoning、普通文本/参数过大、
伪装在非 reasoning 对象上的字段、移除后仍超限、畸形 JSON、未完成大行和总量超限
均冻结且后续请求返回 423。逐字节边界和 CRLF 接收也通过。

## 新真实窗口

新身份 `agent-service-tb57-ssefix-live-20261001` 从原 API seed 和独立数据库开始，
未给模型安装人工修题补丁；原 unknown 任务不恢复或重放。
仍是最多 21 决策/30 请求/1.5M input/196,608 output/每次 8,192/30 分钟，
每段 7 决策、最多三个反馈回合；只写 schema.py/main.py、只运行固定 probe。
任一 unknown、Core denial/RecoveryRequired 或预算边界即停。

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_service_regression.py --name agent-service-tb57-ssefix-live-20261001 --execute-model --max-decisions 21'
```

实际结果：`supervision_finished`，清理 exit 0；同一 TaskId
`23c361ce-ae33-4890-8c46-2a74b40e0282`，第一回合 7 决策、第二回合 5 决策，共 12。
12/12 请求全部为 `response.completed` 并完整结算：input 159,147、cached 8,192、
output 4,737，unknown=false、input/output 预约均为 0。第 7 次无工具预算收尾也完成。

模型自行写 schema.py 后，独立 probe-01 四 worker 全成功；queue p95 56.434 ms
仍超过 20 ms，失败正文进入第 8–12 次最终请求（queue_failure 和 failure_feedback_01
标记均存在）。模型再自行修改 main.py；独立 probe-02 的四 worker 全成功，
queue p95 **1.024 ms**，冻结数据及六类边界语义全部一致。
模型共调用 capability.manage 3 次、fs.list 3 次、fs.read 9 次、edit.patch 2 次、
process.run 2 次；两次 process probe 失败是修复过程中的真实 queue 失败。
最终已保存 checkpoint，Runtime awaiting_operator_review、task_completed=false。
按公开 probe PASS 停止，没有用剩余额度追加请求。

本窗最大原始 SSE 行 **22,988 bytes**，compacted_reasoning_events=0；
真实大行兼容分支 **未触发**。因此可声明完整服务反馈闭环和正常链路通过，
不能把本窗成功当作旧超限字段的直接归因或真实超大行修复验证。
大行分支目前由上述合成 HTTP 回归证明；旧字段来源、供应商偶发行为仍未确定。
这是接收器的有界兼容修复，不是对供应商异常大小的根因修复。

派生事实、source/evidence SHA-256 及回合/检查结果见
[数值回执](SSE_REASONING_REPAIR_20261001.json)。原始回执留在上述 target 新身份目录。
这不是新的正式 Harbor 迁移成绩，也不证明长期稳定性、供应商降本或 CI 全量通过。
